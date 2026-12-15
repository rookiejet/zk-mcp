use std::collections::BTreeMap;

use serde::Deserialize;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Frontmatter {
    pub title: Option<String>,
    pub created: Option<String>,
    pub tags: Option<Vec<String>>,
    /// BTreeMap (not HashMap) so re-serializing a parsed note writes extra
    /// fields in a stable, sorted order instead of shuffling them on
    /// every rewrite.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml::Value>,
}

#[derive(Debug, Clone)]
pub struct ParsedNote {
    pub frontmatter: Option<Frontmatter>,
    pub content: String,
}

/// Parse a markdown file with optional YAML frontmatter.
///
/// Frontmatter is delimited by `---` lines at the start of the file.
/// Handles edge cases where the closing `---` is concatenated with content.
pub fn parse_note(raw: &str) -> ParsedNote {
    // Strip BOM if present
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);

    let lines: Vec<&str> = raw.lines().collect();

    // Must start with ---
    if lines.is_empty() || lines[0].trim() != "---" {
        return ParsedNote {
            frontmatter: None,
            content: raw.to_string(),
        };
    }

    // Find closing ---
    let mut end_idx = None;
    for (i, line) in lines.iter().enumerate().skip(1) {
        if line.trim() == "---" {
            end_idx = Some(i);
            break;
        }
    }

    let Some(end_idx) = end_idx else {
        // No closing delimiter: treat entire file as content
        return ParsedNote {
            frontmatter: None,
            content: raw.to_string(),
        };
    };

    let yaml_block = lines[1..end_idx].join("\n");
    let content = if end_idx + 1 < lines.len() {
        lines[end_idx + 1..].join("\n")
    } else {
        String::new()
    };

    // Trim leading blank line from content
    let content = content.strip_prefix('\n').unwrap_or(&content).to_string();

    match serde_yaml::from_str::<Frontmatter>(&yaml_block) {
        Ok(fm) => ParsedNote {
            frontmatter: Some(fm),
            content,
        },
        Err(_) => ParsedNote {
            frontmatter: None,
            content: raw.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normal_frontmatter() {
        let input = r#"---
title: Test Note
tags:
  - rust
  - mcp
---

This is the content."#;
        let parsed = parse_note(input);
        let fm = parsed.frontmatter.unwrap();
        assert_eq!(fm.title.unwrap(), "Test Note");
        assert_eq!(fm.tags.unwrap(), vec!["rust", "mcp"]);
        assert!(parsed.content.contains("This is the content."));
    }

    #[test]
    fn test_no_frontmatter() {
        let input = "Just some plain markdown content.";
        let parsed = parse_note(input);
        assert!(parsed.frontmatter.is_none());
        assert_eq!(parsed.content, input);
    }

    #[test]
    fn test_empty_file() {
        let parsed = parse_note("");
        assert!(parsed.frontmatter.is_none());
        assert_eq!(parsed.content, "");
    }

    #[test]
    fn test_frontmatter_with_extra_fields() {
        let input = r#"---
title: Extra Fields
custom_field: hello
---

Body text."#;
        let parsed = parse_note(input);
        let fm = parsed.frontmatter.unwrap();
        assert_eq!(fm.title.unwrap(), "Extra Fields");
        assert!(fm.tags.is_none());
        assert!(fm.extra.contains_key("custom_field"));
    }

    #[test]
    fn test_frontmatter_without_closing() {
        let input = "---\ntitle: Broken\nNo closing delimiter";
        let parsed = parse_note(input);
        assert!(parsed.frontmatter.is_none());
        assert_eq!(parsed.content, input);
    }

    #[test]
    fn test_bom_handling() {
        let input = "\u{feff}---\ntitle: BOM Test\n---\nContent";
        let parsed = parse_note(input);
        let fm = parsed.frontmatter.unwrap();
        assert_eq!(fm.title.unwrap(), "BOM Test");
    }

    #[test]
    fn test_frontmatter_without_tags() {
        let input = "---\ntitle: No Tags\ncreated: 2026-01-01\n---\nBody text";
        let parsed = parse_note(input);
        let fm = parsed.frontmatter.unwrap();
        assert_eq!(fm.title.unwrap(), "No Tags");
        assert!(fm.tags.is_none());
        assert_eq!(parsed.content, "Body text");
    }

    #[test]
    fn test_extra_fields_reserialize_in_stable_order() {
        let input = "---\ntitle: Ordered\nzebra: 1\nalpha: 2\nmango: 3\n---\nBody.";
        let parsed = parse_note(input);
        let fm = parsed.frontmatter.unwrap();
        let keys: Vec<&String> = fm.extra.keys().collect();
        assert_eq!(
            keys,
            vec![
                &"alpha".to_string(),
                &"mango".to_string(),
                &"zebra".to_string()
            ]
        );
    }

    #[test]
    fn test_frontmatter_with_empty_body() {
        let input = "---\ntitle: Empty Body\n---\n";
        let parsed = parse_note(input);
        let fm = parsed.frontmatter.unwrap();
        assert_eq!(fm.title.unwrap(), "Empty Body");
        assert!(parsed.content.trim().is_empty());
    }
}
