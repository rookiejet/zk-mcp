# Tag Validation and Normalization Module Design

## Overview

The `zk-mcp` tag processing pipeline. When notes are created or updated,
tags are automatically normalized, and mismatches with existing tags are
detected through validation.

## Tag processing pipeline

```
Input tags
  │
  ▼
┌──────────────┐
│ 1. Normalization │  Rule-based automatic conversion
│  Normalizer      │  (uppercase → lowercase, spaces → hyphens, etc.)
└───────┬──────┘
        │
        ▼
┌──────────────┐
│ 2. Alias        │  Unify known spelling variants to the canonical name
│  Alias Map       │  (typescript → ts, csharp → c-sharp, etc.)
└───────┬──────┘
        │
        ▼
┌──────────────┐
│ 3. Validation   │  Match against existing tags
│  Validator       │  → match: OK
└───────┬──────┘   → mismatch: present candidates via fuzzy matching
        │           → new: allow with a warning
        ▼
  Normalized tags + warnings
```

## 1. Normalizer (normalization rules)

Can be toggled on/off in the configuration file. All enabled by default.
The rules are applied in the order: lowercase, hyphen separator, collapse
hyphens, normalize hierarchy, trim delimiters.

```rust
/// Tag normalization rules (one boolean per rule, from config)
pub struct TagNormalizer {
    lowercase: bool,
    hyphen_separator: bool,
    collapse_hyphens: bool,
    trim_delimiters: bool,
    normalize_hierarchy: bool,
}
```

**Conversion examples:**

| Input | After normalization | Rules applied |
|------|---------|-----------|
| `TypeScript` | `typescript` | Lowercase |
| `audio plugin` | `audio-plugin` | HyphenSeparator |
| `Audio_Plugin` | `audio-plugin` | Lowercase + HyphenSeparator |
| `dev//rust/` | `dev/rust` | NormalizeHierarchy |
| `--mcp--` | `mcp` | CollapseHyphens + TrimDelimiters |
| `DEV/Rust` | `dev/rust` | Lowercase + NormalizeHierarchy |

## 2. Alias Map (unifying spelling variants)

A mapping that automatically converts common spelling variants to canonical
tags. Users can freely add to and edit it in the configuration file.

```toml
# ~/.config/zk-mcp/config.toml

[tags.aliases]
# Spelling variants of language names
typescript = "ts"
javascript = "js"
csharp = "c-sharp"
"c#" = "c-sharp"
golang = "go"
cplusplus = "cpp"
"c++" = "cpp"

# Tool names
neovim = "nvim"
"visual-studio-code" = "vscode"
bitwig-studio = "bitwig"

# Unifying concepts
"machine-learning" = "ml"
"artificial-intelligence" = "ai"
```

```rust
use std::collections::HashMap;

pub struct AliasMap {
    /// alias → canonical tag
    aliases: HashMap<String, String>,
}

impl AliasMap {
    /// Resolve an alias to its canonical tag name.
    /// Returns the input unchanged if no alias is found.
    pub fn resolve(&self, tag: &str) -> String {
        self.aliases.get(tag).cloned().unwrap_or_else(|| tag.to_string())
    }
}
```

**Important design decision**: aliases are applied **after** normalization.
`"TypeScript"` → (normalization) → `"typescript"` → (alias) → `"ts"`

## 3. Validator (validation)

Matches against the existing tag list and classifies the result into three
categories.

```rust
use strsim::jaro_winkler;

pub struct TagValidator {
    /// Existing tags with their use counts, from `zk tag list`
    existing_tags: Vec<(String, u32)>,
    /// Fuzzy-match threshold (0.0 - 1.0)
    similarity_threshold: f64,  // default: 0.85
}

#[derive(Debug)]
pub enum TagValidation {
    /// Exact match with an existing tag
    Valid(String),

    /// No match, but similar tags exist → present candidates
    SimilarFound {
        input: String,
        candidates: Vec<TagCandidate>,
    },

    /// Completely new tag (no similar tags found)
    NewTag(String),
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct TagCandidate {
    pub tag: String,
    pub score: f64,     // Jaro-Winkler similarity
    pub note_count: u32, // Number of uses of that tag
}
```

**Fuzzy-match algorithm:** Jaro-Winkler is the sole criterion. It emphasizes
prefix matches, which matter for tags (`dev/rust` vs `dev/ruby`), and
candidates at or above the threshold are kept (top 3, by score).

```rust
impl TagValidator {
    pub fn validate(&self, tag: &str) -> TagValidation {
        // Exact match
        if let Some((name, _)) = self.existing_tags.iter().find(|(name, _)| name == tag) {
            return TagValidation::Valid(name.clone());
        }

        // Fuzzy match
        let mut candidates: Vec<TagCandidate> = self.existing_tags.iter()
            .filter_map(|(existing, count)| {
                let score = jaro_winkler(tag, existing);
                if score >= self.similarity_threshold {
                    Some(TagCandidate {
                        tag: existing.clone(),
                        score,
                        note_count: *count,
                    })
                } else {
                    None
                }
            })
            .collect();

        candidates.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        candidates.truncate(3);

        if candidates.is_empty() {
            TagValidation::NewTag(tag.to_string())
        } else {
            TagValidation::SimilarFound {
                input: tag.to_string(),
                candidates,
            }
        }
    }
}
```

### Hierarchical tags

Slash hierarchies are normalized in stage 1 (collapsing `//` and stripping a
trailing `/`). No depth limit or parent-existence check is performed; zk
treats tags as flat strings in any case.

## Integration: TagPipeline

A pipeline integrating the three stages:

```rust
pub struct TagPipeline {
    normalizer: TagNormalizer,
    alias_map: AliasMap,
    validator: TagValidator,
    warn_on_new_tag: bool,
}

#[derive(Debug, serde::Serialize)]
pub struct TagResult {
    /// Normalized tags (those that passed validation)
    pub accepted: Vec<String>,
    /// Tags needing review (similar tags found)
    pub needs_review: Vec<TagReviewItem>,
    /// New tags (not present in existing tags)
    pub new_tags: Vec<String>,
    /// Log of applied transformations
    pub transformations: Vec<TagTransformation>,
    /// Advisory notes (new tags when `warn_on_new_tag` is set).
    /// Never blocks a tag by itself.
    pub warnings: Vec<String>,
}

#[derive(Debug)]
pub struct TagReviewItem {
    pub original: String,
    pub normalized: String,
    pub candidates: Vec<TagCandidate>,
}

#[derive(Debug, serde::Serialize)]
pub struct TagTransformation {
    pub original: String,
    pub result: String,
}

impl TagPipeline {
    pub fn process(&self, input_tags: &[String]) -> TagResult {
        let mut result = TagResult {
            accepted: vec![],
            needs_review: vec![],
            new_tags: vec![],
            transformations: vec![],
            warnings: vec![],
        };

        for tag in input_tags {
            let original = tag.clone();

            // Step 1: normalization
            let normalized = self.normalizer.normalize(tag);

            // Step 2: alias resolution
            let resolved = self.alias_map.resolve(&normalized);

            // Record the transformation
            if resolved != original {
                result.transformations.push(TagTransformation {
                    original: original.clone(),
                    result: resolved.clone(),
                });
            }

            // Step 3: validation
            match self.validator.validate(&resolved) {
                TagValidation::Valid(tag) => {
                    result.accepted.push(tag);
                }
                TagValidation::SimilarFound { input, candidates } => {
                    result.needs_review.push(TagReviewItem {
                        original,
                        normalized: input,
                        candidates,
                    });
                }
                TagValidation::NewTag(tag) => {
                    if self.warn_on_new_tag {
                        result.warnings.push(format!("new tag \"{}\" not in existing tags", tag));
                    }
                    result.new_tags.push(tag);
                }
            }
        }

        result
    }
}
```

## Where processed tags land

The pipeline only classifies; storage follows the notebook's structure
(template authority, not a fixed frontmatter format):

- `create_note` / `smart_create_note`: when the notebook's zk template
  carries a frontmatter block, `accepted` + `new_tags` merge into its
  `tags` list. When it does not, they are appended as `#hashtag`s at the
  foot of the note (existing hashtags are kept; missing ones are added).
  No frontmatter block is ever created where the template has none.
- `update_frontmatter`: `add_tags` merge into the frontmatter tag list
  where the note has one, or as `#hashtag`s where it does not;
  `remove_tags` remove from the list, or strip the `#tag` text.

## Integration into MCP tool responses

Include validation results in `create_note`'s response:

```json
{
  "created_path": "journal/2026/04/03/1420.md",
  "tags": {
    "accepted": ["dev", "rust", "mcp"],
    "transformations": [
      { "original": "Rust", "result": "rust" },
      { "original": "TypeScript", "result": "ts" }
    ],
    "needs_review": [
      {
        "original": "rustts",
        "normalized": "rustts",
        "candidates": [
          { "tag": "rust", "score": 0.92, "note_count": 47 },
          { "tag": "rust-ts", "score": 0.88, "note_count": 3 }
        ]
      }
    ],
    "new_tags": ["clap-plugin"]
  }
}
```

Claude receives this response and can interact as follows:
- If there are `needs_review` items, ask: "Is \"rustts\" a typo of \"rust\"?"
- If there are `new_tags` items, ask: "\"clap-plugin\" is a new tag; shall I create it?"
- `transformations` are applied automatically and reported as needed

Note: only `accepted` and `new_tags` are written to the note (merged and
deduplicated). A `needs_review` tag is left out of the note entirely until
the caller resubmits it; the pipeline result in the response is the only
place it appears.

## Configuration file

```toml
# ~/.config/zk-mcp/config.toml

[tags]
# Normalization rules (all enabled by default)
normalize_lowercase = true
normalize_hyphen_separator = true
normalize_collapse_hyphens = true
normalize_trim_delimiters = true
normalize_hierarchy = true

# Validation
similarity_threshold = 0.85   # fuzzy-match threshold
warn_on_new_tag = true        # adds a warning for each new tag

[tags.aliases]
typescript = "ts"
javascript = "js"
csharp = "c-sharp"
golang = "go"
neovim = "nvim"
bitwig-studio = "bitwig"
```

## Additional crate dependencies

```toml
[dependencies]
strsim = "0.11"   # Jaro-Winkler
toml = "0.8"      # configuration file parsing
```

## Additions to the file layout

```
src/
├── tags/
│   ├── mod.rs          # TagPipeline (integration)
│   ├── normalizer.rs   # normalization rules
│   ├── alias.rs        # alias map
│   └── validator.rs    # validation + fuzzy matching
```
