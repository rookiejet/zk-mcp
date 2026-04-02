use std::collections::HashMap;

use crate::config::TagsConfig;

/// Maps alias tag names to their canonical form.
pub struct AliasMap {
    aliases: HashMap<String, String>,
}

impl AliasMap {
    pub fn from_config(config: &TagsConfig) -> Self {
        Self {
            aliases: config.aliases.clone(),
        }
    }

    /// Resolve an alias to its canonical tag name.
    /// Returns the input unchanged if no alias is found.
    pub fn resolve(&self, tag: &str) -> String {
        self.aliases
            .get(tag)
            .cloned()
            .unwrap_or_else(|| tag.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_known_alias() {
        let mut aliases = HashMap::new();
        aliases.insert("typescript".to_string(), "ts".to_string());
        aliases.insert("golang".to_string(), "go".to_string());

        let map = AliasMap { aliases };
        assert_eq!(map.resolve("typescript"), "ts");
        assert_eq!(map.resolve("golang"), "go");
    }

    #[test]
    fn test_resolve_unknown() {
        let map = AliasMap {
            aliases: HashMap::new(),
        };
        assert_eq!(map.resolve("rust"), "rust");
    }
}
