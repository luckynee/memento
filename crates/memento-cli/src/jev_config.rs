use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

const DEFAULT_COOLDOWN_MS: u64 = 600_000;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JevEndpoint {
    pub url: String,
    pub model: String,
    pub api_key_env: Option<String>,
    pub api_key_file: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JevConfig {
    pub enabled: bool,
    pub cooldown_ms: u64,
    pub primary: Option<JevEndpoint>,
    pub fallback: Option<JevEndpoint>,
}

impl Default for JevConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            cooldown_ms: DEFAULT_COOLDOWN_MS,
            primary: None,
            fallback: None,
        }
    }
}

pub fn default_path() -> Result<PathBuf, String> {
    let root = match env::var_os("XDG_CONFIG_HOME").filter(|path| !path.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(env::var_os("HOME").ok_or("HOME is not set")?).join(".config"),
    };
    Ok(root.join("memento/jev.json"))
}

fn endpoint(value: Option<&Value>) -> (Option<JevEndpoint>, bool) {
    let Some(object) = value.and_then(Value::as_object) else {
        return (None, false);
    };
    let string = |name| {
        object
            .get(name)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let Some(url) = string("url") else {
        return (None, false);
    };
    let Some(model) = string("model") else {
        return (None, true);
    };
    (
        Some(JevEndpoint {
            url,
            model,
            api_key_env: string("apiKeyEnv"),
            api_key_file: string("apiKeyFile"),
        }),
        false,
    )
}

pub fn load_from_path(path: &Path) -> JevConfig {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return JevConfig::default(),
        Err(_) => {
            eprintln!("warning: cannot read Jev configuration; using defaults");
            return JevConfig::default();
        }
    };
    let object = match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(object)) => object,
        _ => {
            eprintln!("warning: invalid Jev configuration; using defaults");
            return JevConfig::default();
        }
    };
    let (primary, invalid_primary) = endpoint(object.get("primary"));
    let (fallback, invalid_fallback) = endpoint(object.get("fallback"));
    if invalid_primary {
        eprintln!("warning: Jev primary URL requires a model; Jev disabled");
    }
    if invalid_fallback {
        eprintln!("warning: Jev fallback URL requires a model; fallback disabled");
    }
    JevConfig {
        enabled: object
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true)
            && !invalid_primary,
        cooldown_ms: object
            .get("cooldownMs")
            .and_then(Value::as_u64)
            .filter(|value| *value <= MAX_SAFE_INTEGER)
            .unwrap_or(DEFAULT_COOLDOWN_MS),
        primary,
        fallback,
    }
}

pub fn load() -> JevConfig {
    match default_path() {
        Ok(path) => load_from_path(&path),
        Err(_) => JevConfig::default(),
    }
}

impl JevEndpoint {
    pub fn api_key(&self) -> Result<Option<String>, &'static str> {
        self.api_key_with_home(env::var_os("HOME").as_deref().map(Path::new))
    }

    fn api_key_with_home(&self, home: Option<&Path>) -> Result<Option<String>, &'static str> {
        let value = match (&self.api_key_env, &self.api_key_file) {
            (Some(_), Some(_)) => return Err("multiple API key sources"),
            (Some(name), None) => {
                env::var(name).map_err(|_| "API key environment variable unavailable")?
            }
            (None, Some(file)) => {
                let path = if file == "~" {
                    home.ok_or("home directory unavailable")?.to_path_buf()
                } else if let Some(rest) = file.strip_prefix("~/") {
                    home.ok_or("home directory unavailable")?.join(rest)
                } else {
                    PathBuf::from(file)
                };
                fs::read_to_string(path).map_err(|_| "API key file unavailable")?
            }
            (None, None) => return Ok(None),
        };
        let value = value.trim();
        if value.is_empty() || value.contains(['\r', '\n']) {
            return Err("API key is invalid");
        }
        Ok(Some(value.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_invalid_configuration() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("jev.json");
        assert_eq!(load_from_path(&path), JevConfig::default());
        for input in ["{", "[]", "null"] {
            fs::write(&path, input).unwrap();
            assert_eq!(load_from_path(&path), JevConfig::default());
        }
        fs::write(
            &path,
            r#"{"enabled":false,"cooldownMs":-1,"primary":{"url":"x"},"fallback":{"url":"y"}}"#,
        )
        .unwrap();
        let config = load_from_path(&path);
        assert!(!config.enabled);
        assert_eq!(config.cooldown_ms, DEFAULT_COOLDOWN_MS);
        assert!(config.primary.is_none() && config.fallback.is_none());
        fs::write(
            &path,
            r#"{"cooldownMs":9007199254740992,"primary":{"url":"x","model":"m"}}"#,
        )
        .unwrap();
        let config = load_from_path(&path);
        assert!(config.enabled);
        assert_eq!(config.cooldown_ms, DEFAULT_COOLDOWN_MS);
        assert_eq!(config.primary.unwrap().model, "m");
        fs::write(
            &path,
            r#"{"cooldownMs":0,"fallback":{"url":"y","model":"n"}}"#,
        )
        .unwrap();
        let config = load_from_path(&path);
        assert_eq!(config.cooldown_ms, 0);
        assert_eq!(config.fallback.unwrap().url, "y");
    }

    #[test]
    fn key_file_expansion_and_multiple_sources() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("key"), " secret \n").unwrap();
        let mut endpoint = JevEndpoint {
            url: "http://localhost".into(),
            model: "model".into(),
            api_key_env: None,
            api_key_file: Some("~/key".into()),
        };
        assert_eq!(
            endpoint
                .api_key_with_home(Some(temp.path()))
                .unwrap()
                .as_deref(),
            Some("secret")
        );
        endpoint.api_key_env = Some("EXAMPLE_KEY".into());
        assert!(endpoint.api_key_with_home(Some(temp.path())).is_err());
        endpoint.api_key_env = None;
        fs::write(temp.path().join("key"), "a\nb").unwrap();
        assert!(endpoint.api_key_with_home(Some(temp.path())).is_err());
    }
}
