use std::collections::HashMap;
use std::path::PathBuf;

use serde::Deserialize;

use crate::error::ZkMcpError;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub general: GeneralConfig,
    pub tags: TagsConfig,
    pub health: HealthConfig,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct HealthConfig {
    pub stub_threshold_words: u32,
    pub max_notes_scan: usize,
}

impl Default for HealthConfig {
    fn default() -> Self {
        Self {
            stub_threshold_words: 50,
            max_notes_scan: 5000,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    pub notebook_dir: PathBuf,
    pub zk_bin: Option<PathBuf>,
    pub default_limit: usize,
    pub max_content_length: usize,
    pub auto_backlinks: bool,
    /// Offer the write tools. When false the server is read-only and the
    /// write tools are not offered at all. Set by --read-only, with
    /// ZK_ALLOW_WRITES as the environment form.
    pub allow_writes: bool,
    /// Offer the destructive write tools (update, delete, move). When unset
    /// the value follows allow_writes. Set by --disable-destructive, with
    /// ZK_ALLOW_DESTRUCTIVE as the environment form.
    pub allow_destructive: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct TagsConfig {
    pub normalize_lowercase: bool,
    pub normalize_hyphen_separator: bool,
    pub normalize_collapse_hyphens: bool,
    pub normalize_trim_delimiters: bool,
    pub normalize_hierarchy: bool,
    pub similarity_threshold: f64,
    pub max_hierarchy_depth: usize,
    pub warn_on_new_tag: bool,
    pub aliases: HashMap<String, String>,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            notebook_dir: default_notebook_dir(),
            zk_bin: None,
            default_limit: 20,
            max_content_length: 10000,
            auto_backlinks: true,
            allow_writes: true,
            allow_destructive: None,
        }
    }
}

impl Default for TagsConfig {
    fn default() -> Self {
        Self {
            normalize_lowercase: true,
            normalize_hyphen_separator: true,
            normalize_collapse_hyphens: true,
            normalize_trim_delimiters: true,
            normalize_hierarchy: true,
            similarity_threshold: 0.85,
            max_hierarchy_depth: 3,
            warn_on_new_tag: true,
            aliases: HashMap::new(),
        }
    }
}

fn default_notebook_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join("notebook")
}

fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
        PathBuf::from(home).join(rest)
    } else {
        PathBuf::from(path)
    }
}

fn config_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home)
        .join(".config")
        .join("zk-mcp")
        .join("config.toml")
}

impl Config {
    /// Load config from file, CLI args, and environment variables.
    /// Priority: CLI args > env vars > config file > defaults.
    pub fn load() -> Result<Self, ZkMcpError> {
        let mut config = Self::load_from_file()?;

        // Override notebook_dir from env
        if let Ok(dir) = std::env::var("ZK_NOTEBOOK_DIR") {
            config.general.notebook_dir = expand_tilde(&dir);
        }

        // Override notebook_dir from CLI args (--notebook <path>)
        if let Some(notebook) = Self::parse_notebook_arg() {
            config.general.notebook_dir = expand_tilde(&notebook);
        }

        // Expand tilde in notebook_dir
        let dir_str = config.general.notebook_dir.to_string_lossy().to_string();
        config.general.notebook_dir = expand_tilde(&dir_str);

        // Access policy: a CLI flag beats its environment variable, which
        // beats the config value. The destructive flag defaults to
        // following the write flag, so it is resolved after both.
        if let Some(enabled) = parse_bool_env("ZK_ALLOW_WRITES") {
            config.general.allow_writes = enabled;
        }
        if has_flag("--read-only") {
            config.general.allow_writes = false;
        }
        if let Some(enabled) = parse_bool_env("ZK_ALLOW_DESTRUCTIVE") {
            config.general.allow_destructive = Some(enabled);
        }
        if has_flag("--disable-destructive") {
            config.general.allow_destructive = Some(false);
        }
        if config.general.allow_destructive.is_none() {
            config.general.allow_destructive = Some(config.general.allow_writes);
        }

        Ok(config)
    }

    /// The access mode resolved from flags, environment, and config.
    pub fn access(&self) -> crate::access::Access {
        crate::access::Access::new(
            self.general.allow_writes,
            self.general
                .allow_destructive
                .unwrap_or(self.general.allow_writes),
        )
    }

    fn load_from_file() -> Result<Self, ZkMcpError> {
        let path = config_path();
        if !path.exists() {
            return Ok(Self::default());
        }

        let content = std::fs::read_to_string(&path).map_err(|e| {
            ZkMcpError::ConfigError(format!("failed to read {}: {}", path.display(), e))
        })?;

        toml::from_str(&content).map_err(|e| {
            ZkMcpError::ConfigError(format!("failed to parse {}: {}", path.display(), e))
        })
    }

    fn parse_notebook_arg() -> Option<String> {
        let args: Vec<String> = std::env::args().collect();
        for i in 0..args.len() {
            if args[i] == "--notebook" {
                return args.get(i + 1).cloned();
            }
        }
        None
    }
}

/// Whether the given flag appears in the process arguments.
fn has_flag(flag: &str) -> bool {
    std::env::args().any(|arg| arg == flag)
}

/// Parse a boolean environment variable. Accepts true/false (any case) and
/// 1/0; anything else leaves the existing value alone.
fn parse_bool_env(name: &str) -> Option<bool> {
    let value = std::env::var(name).ok()?;
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_config() {
        let config = Config::default();
        assert_eq!(config.general.default_limit, 20);
        assert_eq!(config.general.max_content_length, 10000);
        assert!(config.general.auto_backlinks);
        assert!(config.tags.normalize_lowercase);
        assert_eq!(config.tags.similarity_threshold, 0.85);
    }

    #[test]
    fn test_parse_toml() {
        let toml_str = r#"
[general]
notebook_dir = "/tmp/test-notebook"
default_limit = 50

[tags]
similarity_threshold = 0.9
normalize_lowercase = false

[tags.aliases]
typescript = "ts"
golang = "go"
"#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(
            config.general.notebook_dir,
            PathBuf::from("/tmp/test-notebook")
        );
        assert_eq!(config.general.default_limit, 50);
        assert_eq!(config.general.max_content_length, 10000); // default
        assert!(!config.tags.normalize_lowercase);
        assert_eq!(config.tags.similarity_threshold, 0.9);
        assert_eq!(config.tags.aliases.get("typescript").unwrap(), "ts");
        assert_eq!(config.tags.aliases.get("golang").unwrap(), "go");
    }

    #[test]
    fn default_access_allows_writes_and_destructive() {
        let config = Config::default();
        assert!(config.access().writes);
        assert!(config.access().destructive);
    }

    #[test]
    fn config_writes_flag_parses() {
        let config: Config = toml::from_str("[general]\nallow_writes = false\n").unwrap();
        assert!(!config.access().writes);
        assert!(!config.access().destructive);
    }

    #[test]
    fn config_destructive_flag_parses() {
        let config: Config =
            toml::from_str("[general]\nallow_writes = true\nallow_destructive = false\n").unwrap();
        assert!(config.access().writes);
        assert!(!config.access().destructive);
    }

    #[test]
    fn test_expand_tilde() {
        let path = expand_tilde("/absolute/path");
        assert_eq!(path, PathBuf::from("/absolute/path"));

        // With tilde, it should expand to HOME
        let path = expand_tilde("~/notebook");
        let home = std::env::var("HOME").unwrap();
        assert_eq!(path, PathBuf::from(home).join("notebook"));
    }
}
