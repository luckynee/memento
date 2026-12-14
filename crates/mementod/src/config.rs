use std::{env, net::SocketAddr, path::PathBuf};

use anyhow::{Context, Result};
use memento_core::key::POSSIBLE_PREVIOUS_THRESHOLD;

#[derive(Debug, Clone)]
pub struct Config {
    pub bind: SocketAddr,
    pub sqlite_path: PathBuf,
    pub token: Option<String>,
    pub cache_dir: Option<PathBuf>,
    pub duplicate_cosine_threshold: f32,
    pub duplicate_jaccard_threshold: f32,
    pub possible_previous_threshold: f32,
    pub stale_secs: u64,
    pub stale_sweep_secs: u64,
    pub idle_exit_secs: u64,
    pub lock_path: Option<PathBuf>,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        validate_store_selection()?;
        Ok(Self {
            bind: env::var("MEMENTO_BIND")
                .unwrap_or_else(|_| "127.0.0.1:7377".into())
                .parse()
                .context("invalid MEMENTO_BIND")?,
            sqlite_path: sqlite_path()?,
            token: env::var("MEMENTO_TOKEN")
                .ok()
                .filter(|value| !value.is_empty()),
            cache_dir: Some(cache_dir()?),
            duplicate_cosine_threshold: env::var("MEMENTO_DUPLICATE_COSINE_THRESHOLD")
                .unwrap_or_else(|_| "0.95".into())
                .parse()
                .context("invalid MEMENTO_DUPLICATE_COSINE_THRESHOLD")?,
            duplicate_jaccard_threshold: env::var("MEMENTO_DUPLICATE_JACCARD_THRESHOLD")
                .unwrap_or_else(|_| "0.8".into())
                .parse()
                .context("invalid MEMENTO_DUPLICATE_JACCARD_THRESHOLD")?,
            possible_previous_threshold: possible_previous_threshold(
                env::var("MEMENTO_POSSIBLE_PREVIOUS_THRESHOLD")
                    .ok()
                    .as_deref(),
            )?,
            stale_secs: stale_seconds(
                env::var("MEMENTO_STALE_SECS").ok().as_deref(),
                env::var("MEMENTO_STALE_DAYS").ok().as_deref(),
            )?,
            stale_sweep_secs: env::var("MEMENTO_STALE_SWEEP_SECS")
                .unwrap_or_else(|_| "3600".into())
                .parse::<u64>()
                .context("invalid MEMENTO_STALE_SWEEP_SECS")?
                .max(1),
            idle_exit_secs: env::var("MEMENTO_IDLE_EXIT_SECS")
                .unwrap_or_else(|_| "0".into())
                .parse()
                .context("invalid MEMENTO_IDLE_EXIT_SECS")?,
            lock_path: env::var_os("MEMENTO_LOCK_PATH")
                .filter(|path| !path.is_empty())
                .map(PathBuf::from),
        })
    }
}

fn possible_previous_threshold(value: Option<&str>) -> Result<f32> {
    let threshold = match value {
        Some(value) => value
            .parse::<f32>()
            .context("invalid MEMENTO_POSSIBLE_PREVIOUS_THRESHOLD")?,
        None => POSSIBLE_PREVIOUS_THRESHOLD,
    };
    if !threshold.is_finite() || !(-1.0..=1.0).contains(&threshold) {
        anyhow::bail!("MEMENTO_POSSIBLE_PREVIOUS_THRESHOLD must be finite and between -1 and 1");
    }
    Ok(threshold)
}

pub fn validate_store_selection() -> Result<()> {
    let legacy_settings = ["MEMENTO_QDRANT_URL", "MEMENTO_COLLECTION_PREFIX"]
        .iter()
        .any(|name| env::var_os(name).is_some_and(|value| !value.is_empty()));
    validate_store_value(env::var("MEMENTO_STORE"), legacy_settings)
}

fn validate_store_value(
    selection: std::result::Result<String, env::VarError>,
    legacy_settings: bool,
) -> Result<()> {
    match selection {
        Ok(value) if value == "sqlite" => Ok(()),
        Ok(value) if value == "qdrant" => anyhow::bail!(
            "MEMENTO_STORE=qdrant is no longer supported; use the versioned legacy migration image and unset MEMENTO_STORE"
        ),
        Ok(value) => anyhow::bail!("invalid MEMENTO_STORE: {value}; supported value: sqlite"),
        Err(env::VarError::NotPresent) if legacy_settings => anyhow::bail!(
            "legacy Qdrant settings detected; migrate before removing MEMENTO_QDRANT_URL and MEMENTO_COLLECTION_PREFIX or explicitly select SQLite"
        ),
        Err(env::VarError::NotPresent) => Ok(()),
        Err(error) => Err(error).context("reading MEMENTO_STORE"),
    }
}

pub fn sqlite_path() -> Result<PathBuf> {
    if let Some(path) = env::var_os("MEMENTO_SQLITE_PATH") {
        return Ok(path.into());
    }
    let data = match env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => {
            PathBuf::from(env::var_os("HOME").context("HOME is required for default SQLite path")?)
                .join(".local/share")
        }
    };
    Ok(data.join("memento/memento.db"))
}

pub fn cache_dir() -> Result<PathBuf> {
    if let Some(path) = env::var_os("FASTEMBED_CACHE_DIR") {
        return Ok(path.into());
    }
    let cache = match env::var_os("XDG_CACHE_HOME").filter(|value| !value.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => {
            PathBuf::from(env::var_os("HOME").context("HOME is required for default model cache")?)
                .join(".cache")
        }
    };
    Ok(cache.join("memento/models"))
}

const DEFAULT_STALE_DAYS: u64 = 30;

fn stale_seconds(seconds: Option<&str>, days: Option<&str>) -> Result<u64> {
    if let Some(seconds) = seconds.and_then(|value| value.parse::<u64>().ok()) {
        return Ok(seconds);
    }
    let days = match days {
        Some(days) => days.parse::<u64>().context("invalid MEMENTO_STALE_DAYS")?,
        None => DEFAULT_STALE_DAYS,
    };
    days.checked_mul(86_400)
        .context("MEMENTO_STALE_DAYS is too large")
}

#[cfg(test)]
mod tests {
    use super::{possible_previous_threshold, stale_seconds, validate_store_value};
    use std::env;

    #[test]
    fn sqlite_is_the_only_supported_explicit_store() {
        assert!(validate_store_value(Err(env::VarError::NotPresent), false).is_ok());
        assert!(validate_store_value(Err(env::VarError::NotPresent), true).is_err());
        assert!(validate_store_value(Ok("sqlite".into()), true).is_ok());
        let error = validate_store_value(Ok("qdrant".into()), false).unwrap_err();
        assert!(error.to_string().contains("no longer supported"));
        assert!(
            validate_store_value(Ok("unknown".into()), false)
                .unwrap_err()
                .to_string()
                .contains("supported value: sqlite")
        );
    }

    #[test]
    fn stale_seconds_precedence_and_parsing() {
        assert_eq!(stale_seconds(None, None).unwrap(), 2_592_000);
        assert_eq!(stale_seconds(None, Some("7")).unwrap(), 604_800);
        assert_eq!(stale_seconds(None, Some("0")).unwrap(), 0);
        assert_eq!(stale_seconds(Some("2"), Some("invalid")).unwrap(), 2);
        assert_eq!(stale_seconds(Some("0"), Some("7")).unwrap(), 0);
        assert_eq!(stale_seconds(Some("-1"), Some("2")).unwrap(), 172_800);
        assert_eq!(stale_seconds(Some("bad"), None).unwrap(), 2_592_000);
        assert!(stale_seconds(None, Some("bad")).is_err());
    }

    #[test]
    fn possible_previous_threshold_defaults_and_validates_cosine_range() {
        assert_eq!(
            possible_previous_threshold(None).unwrap(),
            memento_core::key::POSSIBLE_PREVIOUS_THRESHOLD
        );
        assert_eq!(possible_previous_threshold(Some("-1")).unwrap(), -1.0);
        assert_eq!(possible_previous_threshold(Some("1")).unwrap(), 1.0);
        assert_eq!(possible_previous_threshold(Some("0.7")).unwrap(), 0.7);
        for value in ["NaN", "inf", "-inf", "-1.01", "1.01", "invalid"] {
            assert!(possible_previous_threshold(Some(value)).is_err());
        }
    }
}
