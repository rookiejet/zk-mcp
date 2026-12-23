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

```rust
/// Tag normalization rules
pub struct TagNormalizer {
    rules: Vec<NormalizationRule>,
}

#[derive(Debug, Clone)]
pub enum NormalizationRule {
    /// Convert everything to lowercase: "TypeScript" → "typescript"
    Lowercase,

    /// Spaces and underscores to hyphens: "audio plugin" → "audio-plugin"
    HyphenSeparator,

    /// Collapse consecutive hyphens into one: "audio--plugin" → "audio-plugin"
    CollapseHyphens,

    /// Remove leading/trailing whitespace and hyphens: "-rust-" → "rust"
    TrimDelimiters,

    /// Normalize slash hierarchies: "dev//rust/" → "dev/rust"
    NormalizeHierarchy,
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
    /// Existing tag list obtained from zk tag list
    existing_tags: Vec<String>,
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

    /// Completely new tag → allow with a warning
    NewTag(String),
}

#[derive(Debug)]
pub struct TagCandidate {
    pub tag: String,
    pub score: f64,     // Jaro-Winkler similarity
    pub note_count: u32, // Number of uses of that tag
}
```

**Fuzzy-match algorithm selection:**

| Algorithm | Use | Rationale |
|---|---|---|
| Jaro-Winkler | Main judgment | Emphasizes prefix matches. Prefixes matter for tags (`dev/rust` vs `dev/ruby`) |
| Levenshtein | Auxiliary (typo detection) | Strong against 1-2 character insertions, deletions, and substitutions (`rustts` → `rust`) |

```rust
impl TagValidator {
    pub fn validate(&self, tag: &str) -> TagValidation {
        // Exact-match check
        if self.existing_tags.contains(&tag.to_string()) {
            return TagValidation::Valid(tag.to_string());
        }

        // Fuzzy matching: look for similar tags
        let mut candidates: Vec<TagCandidate> = self.existing_tags.iter()
            .filter_map(|existing| {
                let score = jaro_winkler(tag, existing);
                if score >= self.similarity_threshold {
                    Some(TagCandidate {
                        tag: existing.clone(),
                        score,
                        note_count: 0, // obtained from zk tag list
                    })
                } else {
                    None
                }
            })
            .collect();

        candidates.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap());

        if candidates.is_empty() {
            TagValidation::NewTag(tag.to_string())
        } else {
            TagValidation::SimilarFound {
                input: tag.to_string(),
                candidates: candidates.into_iter().take(3).collect(),
            }
        }
    }
}
```

### Additional validation for hierarchical tags

Additional checks are performed for slash-hierarchy tags:

```rust
pub fn validate_hierarchy(&self, tag: &str) -> Vec<HierarchyWarning> {
    let mut warnings = vec![];
    let parts: Vec<&str> = tag.split('/').collect();

    if parts.len() > 3 {
        warnings.push(HierarchyWarning::TooDeep {
            tag: tag.to_string(),
            depth: parts.len(),
        });
    }

    // Parent-tag existence check: for "dev/rust/wasm", check whether "dev/rust" exists
    for i in 1..parts.len() {
        let parent = parts[..i].join("/");
        if !self.existing_tags.iter().any(|t| t == &parent || t.starts_with(&format!("{}/", parent))) {
            warnings.push(HierarchyWarning::OrphanParent {
                tag: tag.to_string(),
                missing_parent: parent,
            });
        }
    }

    warnings
}
```

## Integration: TagPipeline

A pipeline integrating the three stages:

```rust
pub struct TagPipeline {
    normalizer: TagNormalizer,
    alias_map: AliasMap,
    validator: TagValidator,
}

#[derive(Debug)]
pub struct TagResult {
    /// Normalized tags (those that passed validation)
    pub accepted: Vec<String>,
    /// Tags needing review (similar tags found)
    pub needs_review: Vec<TagReviewItem>,
    /// New tags (not present in existing tags)
    pub new_tags: Vec<String>,
    /// Log of applied transformations
    pub transformations: Vec<TagTransformation>,
}

#[derive(Debug)]
pub struct TagReviewItem {
    pub original: String,
    pub normalized: String,
    pub candidates: Vec<TagCandidate>,
}

#[derive(Debug)]
pub struct TagTransformation {
    pub original: String,
    pub result: String,
    pub rules_applied: Vec<String>,
}

impl TagPipeline {
    pub fn process(&self, input_tags: &[String]) -> TagResult {
        let mut result = TagResult {
            accepted: vec![],
            needs_review: vec![],
            new_tags: vec![],
            transformations: vec![],
        };

        for tag in input_tags {
            let original = tag.clone();

            // Step 1: normalization
            let normalized = self.normalizer.normalize(tag);

            // Step 2: alias resolution
            let resolved = self.alias_map.resolve(&normalized);

            // Record the transformation log
            if resolved != original {
                result.transformations.push(TagTransformation {
                    original: original.clone(),
                    result: resolved.clone(),
                    rules_applied: vec![], // details omitted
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
                    result.new_tags.push(tag);
                }
            }
        }

        result
    }
}
```

## Integration into MCP tool responses

Include validation results in `create_note`'s response:

```json
{
  "created_path": "journal/2026/04/03/1420.md",
  "tags": {
    "accepted": ["dev", "rust", "mcp"],
    "transformations": [
      {
        "original": "Rust",
        "result": "rust",
        "rules": ["lowercase"]
      },
      {
        "original": "TypeScript",
        "result": "ts",
        "rules": ["lowercase", "alias: typescript → ts"]
      }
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
max_hierarchy_depth = 3       # maximum depth of hierarchical tags
warn_on_new_tag = true        # warn when creating a new tag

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
strsim = "0.11"   # Jaro-Winkler, Levenshtein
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
