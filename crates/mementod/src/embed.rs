use std::{
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result};
use async_trait::async_trait;
use candle_core::{DType, Device};
use fastembed::BertTextEmbedding;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

pub const DEFAULT_DIMENSIONS: usize = 384;
const INFERENCE_CHUNK: usize = 2;
pub const EMBEDDING_MODEL: &str = "Snowflake/snowflake-arctic-embed-s";
pub const LEGACY_EMBEDDING_MODEL: &str = "BAAI/bge-small-en-v1.5";
pub const FAKE_EMBEDDING_MODEL: &str = "memento/fake-embedder-v1";
const DEFAULT_QUERY_PREFIX: &str = "Represent this sentence for searching relevant passages: ";
const MODEL_FILES: [&str; 3] = ["config.json", "tokenizer.json", "model.safetensors"];

pub struct PreparedEmbeddingModel {
    model_id: String,
    query_prefix: String,
    _local_cache: Option<TempDir>,
}

impl PreparedEmbeddingModel {
    pub fn from_env(cache: &Path) -> Result<Self> {
        let model = match env::var("MEMENTO_EMBEDDING_MODEL") {
            Ok(model) => model,
            Err(env::VarError::NotPresent) => EMBEDDING_MODEL.to_owned(),
            Err(error) => return Err(error).context("reading MEMENTO_EMBEDDING_MODEL"),
        };
        let query_prefix = resolve_query_prefix(env::var("MEMENTO_EMBEDDING_QUERY_PREFIX"))?;
        if Path::new(&model).is_absolute() {
            return Self::from_directory(&model, query_prefix);
        }
        validate_repository_id(&model)?;
        if model.starts_with("local/") {
            validate_cached_model(cache, &model)?;
        }
        Ok(Self {
            model_id: model,
            query_prefix,
            _local_cache: None,
        })
    }

    fn from_directory(directory: &str, query_prefix: String) -> Result<Self> {
        let source = PathBuf::from(directory);
        let local_cache = tempfile::Builder::new()
            .prefix("memento-embedding-")
            .tempdir()
            .context("creating private embedding cache")?;
        let snapshot = local_cache
            .path()
            .join("models--local--pending/snapshots/local");
        fs::create_dir_all(&snapshot).context("creating private embedding snapshot")?;
        for name in MODEL_FILES {
            fs::copy(source.join(name), snapshot.join(name))
                .with_context(|| format!("copying local embedding file {name}"))?;
        }
        let digest = digest_model_files(&snapshot)?;
        let model_id = format!("local/{digest}");
        let cache_root = local_cache.path().join(format!("models--local--{digest}"));
        let pending_root = local_cache.path().join("models--local--pending");
        fs::rename(&pending_root, &cache_root).context("naming private embedding cache")?;
        fs::create_dir_all(cache_root.join("refs"))
            .context("creating private embedding cache refs")?;
        fs::write(cache_root.join("refs/main"), "local")
            .context("writing private embedding cache revision")?;
        Ok(Self {
            model_id,
            query_prefix,
            _local_cache: Some(local_cache),
        })
    }

    pub fn model_id(&self) -> &str {
        &self.model_id
    }

    pub fn staged_cache_path(&self) -> Option<&Path> {
        self._local_cache.as_ref().map(TempDir::path)
    }
}

fn validate_repository_id(model: &str) -> Result<()> {
    anyhow::ensure!(
        !model.is_empty(),
        "MEMENTO_EMBEDDING_MODEL must not be empty"
    );
    let components: Vec<_> = model.split('/').collect();
    anyhow::ensure!(
        components.len() == 2
            && components.iter().all(|part| {
                !part.is_empty()
                    && *part != "."
                    && *part != ".."
                    && part.chars().all(|character| {
                        character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
                    })
            }),
        "invalid MEMENTO_EMBEDDING_MODEL repository id"
    );
    anyhow::ensure!(
        !model.contains(".."),
        "invalid MEMENTO_EMBEDDING_MODEL repository id"
    );
    Ok(())
}

fn validate_cached_model(cache: &Path, model: &str) -> Result<()> {
    let cache_name = format!("models--{}", model.replace('/', "--"));
    let cache_model = cache.join(cache_name);
    let revision = fs::read_to_string(cache_model.join("refs/main"))
        .context("local embedding model is not cached: missing refs/main")?;
    anyhow::ensure!(
        !revision.is_empty()
            && revision == revision.trim()
            && revision != "."
            && revision != ".."
            && !revision.contains(['/', '\\']),
        "invalid cached local embedding revision"
    );
    let snapshot = cache_model.join("snapshots").join(revision);
    for name in MODEL_FILES {
        anyhow::ensure!(
            snapshot.join(name).is_file(),
            "local embedding model is not cached: missing {name}"
        );
    }
    Ok(())
}

fn digest_model_files(snapshot: &Path) -> Result<String> {
    let mut digest = Sha256::new();
    for name in MODEL_FILES {
        let mut file = fs::File::open(snapshot.join(name))
            .with_context(|| format!("opening local embedding file {name}"))?;
        digest.update(name.as_bytes());
        digest.update(
            file.metadata()
                .context("reading local embedding metadata")?
                .len()
                .to_be_bytes(),
        );
        let mut buffer = [0; 64 * 1024];
        loop {
            let bytes_read = file
                .read(&mut buffer)
                .with_context(|| format!("reading local embedding file {name}"))?;
            if bytes_read == 0 {
                break;
            }
            digest.update(&buffer[..bytes_read]);
        }
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn resolve_query_prefix(prefix: std::result::Result<String, env::VarError>) -> Result<String> {
    match prefix {
        Ok(prefix) => Ok(prefix),
        Err(env::VarError::NotPresent) => Ok(DEFAULT_QUERY_PREFIX.to_owned()),
        Err(error) => Err(error).context("reading MEMENTO_EMBEDDING_QUERY_PREFIX"),
    }
}

#[async_trait]
pub trait Embedder: Send + Sync {
    fn model_id(&self) -> &str;
    fn dimensions(&self) -> usize;
    async fn embed_documents(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>>;

    async fn embed_query(&self, text: String) -> Result<Vec<f32>> {
        self.embed_documents(vec![text])
            .await?
            .pop()
            .context("embedder returned no query vector")
    }
}

pub struct CandleEmbedder {
    model: Arc<tokio::sync::Mutex<BertTextEmbedding>>,
    model_id: String,
    query_prefix: String,
    dimensions: usize,
    _local_cache: Option<TempDir>,
}

impl CandleEmbedder {
    pub async fn new(selection: PreparedEmbeddingModel) -> Result<Self> {
        let model_id = selection.model_id.clone();
        let model = tokio::task::spawn_blocking(move || {
            BertTextEmbedding::from_hf(&model_id, &Device::Cpu, DType::F32, 512)
                .context("initializing Candle embedding model")
        })
        .await
        .context("joining Candle embedding initialization")??;
        let mut embedder = Self {
            model: Arc::new(tokio::sync::Mutex::new(model)),
            model_id: selection.model_id,
            query_prefix: selection.query_prefix,
            dimensions: DEFAULT_DIMENSIONS,
            _local_cache: selection._local_cache,
        };
        if embedder.model_id != EMBEDDING_MODEL {
            embedder.dimensions = embedder.probe_dimensions().await?;
        }
        Ok(embedder)
    }

    async fn probe_dimensions(&self) -> Result<usize> {
        let dimensions = self
            .embed_documents(vec!["memento embedding dimension check".into()])
            .await?
            .first()
            .map_or(0, Vec::len);
        anyhow::ensure!(
            dimensions > 0,
            "embedding model must produce a non-empty vector"
        );
        Ok(dimensions)
    }
}

#[async_trait]
impl Embedder for CandleEmbedder {
    fn model_id(&self) -> &str {
        &self.model_id
    }

    fn dimensions(&self) -> usize {
        self.dimensions
    }

    async fn embed_documents(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
        let mut vectors = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(INFERENCE_CHUNK) {
            let chunk = chunk.to_vec();
            let guard = Arc::clone(&self.model).lock_owned().await;
            let embedded = tokio::task::spawn_blocking(move || {
                guard
                    .embed(&chunk)
                    .context("embedding documents with Candle")
            })
            .await
            .context("joining Candle embedding inference")??;
            vectors.extend(embedded);
        }
        Ok(vectors)
    }

    async fn embed_query(&self, text: String) -> Result<Vec<f32>> {
        self.embed_documents(vec![format!("{}{text}", self.query_prefix)])
            .await?
            .pop()
            .context("embedder returned no query vector")
    }
}

#[derive(Default)]
pub struct FakeEmbedder;

#[async_trait]
impl Embedder for FakeEmbedder {
    fn model_id(&self) -> &str {
        FAKE_EMBEDDING_MODEL
    }

    fn dimensions(&self) -> usize {
        DEFAULT_DIMENSIONS
    }

    async fn embed_documents(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
        Ok(fake_vectors(texts, DEFAULT_DIMENSIONS))
    }
}

pub struct SizedFakeEmbedder {
    model_id: String,
    dimensions: usize,
}

impl SizedFakeEmbedder {
    pub fn new(model_id: impl Into<String>, dimensions: usize) -> Self {
        Self {
            model_id: model_id.into(),
            dimensions,
        }
    }
}

#[async_trait]
impl Embedder for SizedFakeEmbedder {
    fn model_id(&self) -> &str {
        &self.model_id
    }

    fn dimensions(&self) -> usize {
        self.dimensions
    }

    async fn embed_documents(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
        anyhow::ensure!(self.dimensions > 0, "fake embedder needs dimensions");
        Ok(fake_vectors(texts, self.dimensions))
    }
}

fn fake_vectors(texts: Vec<String>, dimensions: usize) -> Vec<Vec<f32>> {
    texts
        .into_iter()
        .map(|text| {
            let mut vector = vec![0.0; dimensions];
            for word in text
                .split(|c: char| !c.is_alphanumeric())
                .filter(|word| !word.is_empty())
            {
                let hash = word
                    .to_lowercase()
                    .bytes()
                    .fold(14695981039346656037u64, |hash, byte| {
                        (hash ^ u64::from(byte)).wrapping_mul(1099511628211)
                    });
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "the remainder is below the usize dimension count, so it fits in usize"
                )]
                let bucket = (hash % dimensions as u64) as usize;
                vector[bucket] += 1.0;
            }
            if vector.iter().all(|value| *value == 0.0) {
                vector[0] = 1.0;
            }
            vector
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[tokio::test]
    async fn fake_vectors_are_deterministic() {
        let embedder = FakeEmbedder;
        let first = embedder.embed_query("segment.rs".into()).await.unwrap();
        assert_eq!(first.len(), DEFAULT_DIMENSIONS);
        assert_eq!(
            first,
            embedder.embed_query("segment.rs".into()).await.unwrap()
        );
        assert_ne!(
            first,
            embedder.embed_query("different".into()).await.unwrap()
        );
    }

    #[tokio::test]
    #[ignore]
    async fn real_model_loads() {
        let selection = PreparedEmbeddingModel {
            model_id: EMBEDDING_MODEL.into(),
            query_prefix: DEFAULT_QUERY_PREFIX.into(),
            _local_cache: None,
        };
        let embedder = CandleEmbedder::new(selection).await.unwrap();
        assert_eq!(
            embedder.embed_query("test".into()).await.unwrap().len(),
            DEFAULT_DIMENSIONS
        );
    }

    #[test]
    fn custom_directory_identity_tracks_model_files() {
        let directory = tempfile::tempdir().unwrap();
        for name in MODEL_FILES {
            fs::write(directory.path().join(name), name).unwrap();
        }
        let first = digest_model_files(directory.path()).unwrap();
        fs::write(directory.path().join("model.safetensors"), "changed").unwrap();
        assert_ne!(first, digest_model_files(directory.path()).unwrap());
    }

    #[test]
    fn repository_ids_reject_empty_and_unsafe_paths() {
        for model in [
            "",
            "../model",
            "local/../model",
            "org/name/extra",
            "org\\name",
        ] {
            assert!(validate_repository_id(model).is_err(), "{model}");
        }
        assert!(validate_repository_id("local/example-v1").is_ok());
    }

    #[test]
    fn local_repository_requires_all_cached_files() {
        let cache = tempfile::tempdir().unwrap();
        let model = cache.path().join("models--local--example-v1");
        let snapshot = model.join("snapshots/local");
        fs::create_dir_all(model.join("refs")).unwrap();
        fs::create_dir_all(&snapshot).unwrap();
        fs::write(model.join("refs/main"), "local").unwrap();
        fs::write(snapshot.join("config.json"), "{}").unwrap();
        fs::write(snapshot.join("tokenizer.json"), "{}").unwrap();
        assert!(validate_cached_model(cache.path(), "local/example-v1").is_err());
        fs::write(snapshot.join("model.safetensors"), "weights").unwrap();
        fs::write(model.join("refs/main"), "local\n").unwrap();
        assert!(validate_cached_model(cache.path(), "local/example-v1").is_err());
        fs::write(model.join("refs/main"), "local").unwrap();
        assert!(validate_cached_model(cache.path(), "local/example-v1").is_ok());
    }

    #[test]
    fn directory_model_stages_validated_private_cache() {
        let source = tempfile::tempdir().unwrap();
        for name in MODEL_FILES {
            fs::write(source.path().join(name), name).unwrap();
        }
        let selection =
            PreparedEmbeddingModel::from_directory(source.path().to_str().unwrap(), String::new())
                .unwrap();
        let cache = selection.staged_cache_path().unwrap();
        validate_cached_model(cache, &selection.model_id).unwrap();
    }

    #[test]
    fn query_prefix_override_accepts_empty_string() {
        assert_eq!(resolve_query_prefix(Ok(String::new())).unwrap(), "");
        assert_eq!(
            resolve_query_prefix(Err(env::VarError::NotPresent)).unwrap(),
            DEFAULT_QUERY_PREFIX
        );
    }
}
