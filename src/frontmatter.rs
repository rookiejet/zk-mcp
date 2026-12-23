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
    /// The note body with any leading YAML frontmatter block removed.
    /// When the file has no frontmatter this is the whole file unchanged.
    pub content: String,
}

/// The title a note carries in its own text: the first level-1 heading,
/// if the body opens with one. Notebooks without frontmatter carry the
/// title this way (the zk template renders `# {{title}}`), so reads and
/// title-based heuristics look here before falling back to the slug.
pub fn heading_title(content: &str) -> Option<&str> {
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("# ") {
            let rest = rest.trim();
            if !rest.is_empty() {
                return Some(rest);
            }
        }
        // The first non-empty line decides: an H1 there or no H1 at all.
        return None;
    }
    None
}

/// Serialize `fm` as a YAML frontmatter block, delimiters included.
/// Returns an empty string when there is nothing worth writing, so a
/// notebook whose template carries no frontmatter never grows one.
pub fn render(fm: &Frontmatter) -> String {
    let mut map = serde_yaml::Mapping::new();
    if let Some(title) = &fm.title {
        map.insert(
            serde_yaml::Value::String("title".to_string()),
            serde_yaml::Value::String(title.clone()),
        );
    }
    if let Some(created) = &fm.created {
        map.insert(
            serde_yaml::Value::String("created".to_string()),
            serde_yaml::Value::String(created.clone()),
        );
    }
    if let Some(tags) = &fm.tags
        && !tags.is_empty()
    {
        let tag_seq: Vec<serde_yaml::Value> = tags
            .iter()
            .map(|t| serde_yaml::Value::String(t.clone()))
            .collect();
        map.insert(
            serde_yaml::Value::String("tags".to_string()),
            serde_yaml::Value::Sequence(tag_seq),
        );
    }
    for (key, value) in &fm.extra {
        map.insert(serde_yaml::Value::String(key.clone()), value.clone());
    }
    if map.is_empty() {
        return String::new();
    }
    match serde_yaml::to_string(&map) {
        Ok(yaml) => format!("---\n{}---\n", yaml),
        Err(_) => String::new(),
    }
}

/// Assemble a whole note file from an optional frontmatter block and a
/// body, with exactly one blank line between them and a trailing newline.
/// An empty block renders as no block at all, so frontmatter-free notes
/// stay frontmatter-free.
pub fn assemble(block: &str, body: &str) -> String {
    let body = body.trim_start_matches('\n');
    let mut out = String::new();
    out.push_str(block);
    if !block.is_empty() && !body.is_empty() {
        out.push('\n');
    }
    out.push_str(body);
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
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

    #[test]
    fn test_heading_title_from_first_line_h1() {
        assert_eq!(heading_title("# My Title\n\nBody."), Some("My Title"));
        assert_eq!(heading_title("\n\n# Spaced\nBody."), Some("Spaced"));
        assert_eq!(heading_title("## Subtitle first\n# Later"), None);
        assert_eq!(heading_title("Plain opening line.\n# Later"), None);
        assert_eq!(heading_title(""), None);
        // Not an H1: "##" must not be read as "# " plus a title.
        assert_eq!(heading_title("##NoSpace"), None);
    }

    #[test]
    fn test_render_empty_when_no_fields() {
        assert_eq!(render(&Frontmatter::default()), "");
        let fm = Frontmatter {
            title: Some("T".to_string()),
            created: None,
            tags: Some(vec!["a".to_string()]),
            extra: BTreeMap::new(),
        };
        let out = render(&fm);
        assert!(out.starts_with("---\ntitle: T\n"));
        assert!(out.contains("- a"));
        assert!(out.ends_with("---\n"));
    }

    #[test]
    fn test_assemble_without_block_adds_no_frontmatter() {
        // The regression this guards: rendering a frontmatter block for a
        // note whose template has none must never invent one.
        assert_eq!(assemble("", "# Title\n\nBody."), "# Title\n\nBody.\n");
        assert_eq!(assemble("", "\n\n# Title"), "# Title\n");
        assert_eq!(assemble("", ""), "");
    }

    #[test]
    fn test_assemble_with_block_separates_by_one_blank_line() {
        let fm = Frontmatter {
            title: Some("T".to_string()),
            created: None,
            tags: None,
            extra: BTreeMap::new(),
        };
        let block = render(&fm);
        let out = assemble(&block, "Body text.");
        assert_eq!(out, "---\ntitle: T\n---\n\nBody text.\n");
    }

    #[test]
    fn test_round_trip_no_frontmatter_unchanged() {
        let input = "# Heading Title\n\nBody.\n";
        let parsed = parse_note(input);
        assert!(parsed.frontmatter.is_none());
        let out = assemble(
            &render(&parsed.frontmatter.unwrap_or_default()),
            &parsed.content,
        );
        assert_eq!(out, input);
    }
}
