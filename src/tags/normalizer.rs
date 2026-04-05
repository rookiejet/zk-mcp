use crate::config::TagsConfig;

/// Tag normalization rules applied in sequence.
pub struct TagNormalizer {
    lowercase: bool,
    hyphen_separator: bool,
    collapse_hyphens: bool,
    trim_delimiters: bool,
    normalize_hierarchy: bool,
}

impl TagNormalizer {
    pub fn from_config(config: &TagsConfig) -> Self {
        Self {
            lowercase: config.normalize_lowercase,
            hyphen_separator: config.normalize_hyphen_separator,
            collapse_hyphens: config.normalize_collapse_hyphens,
            trim_delimiters: config.normalize_trim_delimiters,
            normalize_hierarchy: config.normalize_hierarchy,
        }
    }

    pub fn normalize(&self, tag: &str) -> String {
        let mut result = tag.to_string();

        if self.lowercase {
            result = result.to_lowercase();
        }

        if self.hyphen_separator {
            result = result.replace([' ', '_'], "-");
        }

        if self.collapse_hyphens {
            while result.contains("--") {
                result = result.replace("--", "-");
            }
        }

        if self.normalize_hierarchy {
            // Collapse multiple slashes
            while result.contains("//") {
                result = result.replace("//", "/");
            }
            // Remove trailing slash
            result = result.trim_end_matches('/').to_string();
        }

        if self.trim_delimiters {
            result = result.trim_matches('-').to_string();
            // Also trim hyphens adjacent to slashes: "/-dev/" -> "/dev"
            result = result.replace("/-", "/").replace("-/", "/");
        }

        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_normalizer() -> TagNormalizer {
        TagNormalizer::from_config(&TagsConfig::default())
    }

    #[test]
    fn test_lowercase() {
        assert_eq!(default_normalizer().normalize("TypeScript"), "typescript");
    }

    #[test]
    fn test_hyphen_separator() {
        assert_eq!(
            default_normalizer().normalize("audio plugin"),
            "audio-plugin"
        );
        assert_eq!(
            default_normalizer().normalize("Audio_Plugin"),
            "audio-plugin"
        );
    }

    #[test]
    fn test_collapse_hyphens() {
        assert_eq!(
            default_normalizer().normalize("audio--plugin"),
            "audio-plugin"
        );
        assert_eq!(default_normalizer().normalize("--mcp--"), "mcp");
    }

    #[test]
    fn test_normalize_hierarchy() {
        assert_eq!(default_normalizer().normalize("dev//rust/"), "dev/rust");
        assert_eq!(default_normalizer().normalize("DEV/Rust"), "dev/rust");
    }

    #[test]
    fn test_trim_delimiters() {
        assert_eq!(default_normalizer().normalize("-rust-"), "rust");
    }

    #[test]
    fn test_combined() {
        assert_eq!(
            default_normalizer().normalize("  Audio_Plugin  "),
            "audio-plugin"
        );
    }
}
