# タグバリデーション・正規化モジュール設計

## 概要

`zk-mcp` のタグ処理パイプライン。ノート作成・更新時にタグを自動正規化し、
既存タグとの不一致をバリデーションで検出する。

## タグ処理パイプライン

```
入力タグ
  │
  ▼
┌─────────────┐
│ 1. 正規化    │  ルールベースの自動変換
│  Normalizer  │  (大文字→小文字, スペース→ハイフン, etc.)
└──────┬──────┘
       │
       ▼
┌─────────────┐
│ 2. エイリアス │  既知の表記揺れを正規名に統一
│  Alias Map   │  (typescript → ts, csharp → c-sharp, etc.)
└──────┬──────┘
       │
       ▼
┌─────────────┐
│ 3. バリデーション │  既存タグとの照合
│  Validator       │  → 一致: OK
└──────┬──────┘   → 不一致: ファジーマッチで候補提示
       │           → 新規: 警告付きで許可
       ▼
  正規化済みタグ + warnings
```

## 1. Normalizer (正規化ルール)

設定ファイルで有効/無効を切り替え可能。デフォルト全有効。

```rust
/// タグ正規化ルール
pub struct TagNormalizer {
    rules: Vec<NormalizationRule>,
}

#[derive(Debug, Clone)]
pub enum NormalizationRule {
    /// 全て小文字に変換: "TypeScript" → "typescript"
    Lowercase,

    /// スペース・アンダースコアをハイフンに: "audio plugin" → "audio-plugin"
    HyphenSeparator,

    /// 連続ハイフンを1つに: "audio--plugin" → "audio-plugin"
    CollapseHyphens,

    /// 前後の空白・ハイフン除去: "-rust-" → "rust"
    TrimDelimiters,

    /// スラッシュ階層の正規化: "dev//rust/" → "dev/rust"
    NormalizeHierarchy,
}
```

**変換例:**

| 入力 | 正規化後 | 適用ルール |
|------|---------|-----------|
| `TypeScript` | `typescript` | Lowercase |
| `audio plugin` | `audio-plugin` | HyphenSeparator |
| `Audio_Plugin` | `audio-plugin` | Lowercase + HyphenSeparator |
| `dev//rust/` | `dev/rust` | NormalizeHierarchy |
| `--mcp--` | `mcp` | CollapseHyphens + TrimDelimiters |
| `DEV/Rust` | `dev/rust` | Lowercase + NormalizeHierarchy |

## 2. Alias Map (表記揺れ統一)

よくある表記揺れを正規タグに自動変換するマッピング。
設定ファイルでユーザーが自由に追加・編集できる。

```toml
# ~/.config/zk-mcp/config.toml

[tags.aliases]
# 言語名の表記揺れ
typescript = "ts"
javascript = "js"
csharp = "c-sharp"
"c#" = "c-sharp"
golang = "go"
cplusplus = "cpp"
"c++" = "cpp"

# ツール名
neovim = "nvim"
"visual-studio-code" = "vscode"
bitwig-studio = "bitwig"

# 概念の統一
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

**重要な設計判断**: エイリアスは正規化の**後**に適用する。
`"TypeScript"` → (正規化) → `"typescript"` → (エイリアス) → `"ts"`

## 3. Validator (バリデーション)

既存タグ一覧と照合し、結果を3つに分類する。

```rust
use strsim::jaro_winkler;

pub struct TagValidator {
    /// zk tag list から取得した既存タグ一覧
    existing_tags: Vec<String>,
    /// ファジーマッチの閾値 (0.0 - 1.0)
    similarity_threshold: f64,  // デフォルト: 0.85
}

#[derive(Debug)]
pub enum TagValidation {
    /// 既存タグに完全一致
    Valid(String),

    /// 一致しないが類似タグあり → 候補を提示
    SimilarFound {
        input: String,
        candidates: Vec<TagCandidate>,
    },

    /// 完全に新規のタグ → 警告付きで許可
    NewTag(String),
}

#[derive(Debug)]
pub struct TagCandidate {
    pub tag: String,
    pub score: f64,     // Jaro-Winkler 類似度
    pub note_count: u32, // そのタグの使用回数
}
```

**ファジーマッチのアルゴリズム選定:**

| アルゴリズム | 用途 | 理由 |
|---|---|---|
| Jaro-Winkler | メイン判定 | 先頭一致を重視。タグは接頭辞が重要 (`dev/rust` vs `dev/ruby`) |
| レーベンシュタイン | 補助 (タイポ検出) | 1-2文字の挿入・削除・置換に強い (`rustts` → `rust`) |

```rust
impl TagValidator {
    pub fn validate(&self, tag: &str) -> TagValidation {
        // 完全一致チェック
        if self.existing_tags.contains(&tag.to_string()) {
            return TagValidation::Valid(tag.to_string());
        }

        // ファジーマッチ: 類似タグを探す
        let mut candidates: Vec<TagCandidate> = self.existing_tags.iter()
            .filter_map(|existing| {
                let score = jaro_winkler(tag, existing);
                if score >= self.similarity_threshold {
                    Some(TagCandidate {
                        tag: existing.clone(),
                        score,
                        note_count: 0, // zk tag list から取得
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

### 階層タグの追加バリデーション

スラッシュ階層タグには追加チェックを行う:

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

    // 親タグの存在チェック: "dev/rust/wasm" → "dev/rust" が存在するか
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

## 統合: TagPipeline

3つのステージを統合したパイプライン:

```rust
pub struct TagPipeline {
    normalizer: TagNormalizer,
    alias_map: AliasMap,
    validator: TagValidator,
}

#[derive(Debug)]
pub struct TagResult {
    /// 正規化済みタグ (バリデーション通過分)
    pub accepted: Vec<String>,
    /// 要確認タグ (類似タグが見つかった)
    pub needs_review: Vec<TagReviewItem>,
    /// 新規タグ (既存に存在しない)
    pub new_tags: Vec<String>,
    /// 適用された変換のログ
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

            // Step 1: 正規化
            let normalized = self.normalizer.normalize(tag);

            // Step 2: エイリアス解決
            let resolved = self.alias_map.resolve(&normalized);

            // 変換ログ記録
            if resolved != original {
                result.transformations.push(TagTransformation {
                    original: original.clone(),
                    result: resolved.clone(),
                    rules_applied: vec![], // 詳細は省略
                });
            }

            // Step 3: バリデーション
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

## MCP Tool レスポンスへの統合

`create_note` のレスポンスにバリデーション結果を含める:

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

Claudeはこのレスポンスを受け取り、以下のように対話できる:
- `needs_review` があれば「"rustts" は "rust" のタイポですか？」と確認
- `new_tags` があれば「"clap-plugin" は新しいタグですが、作成しますか？」と確認
- `transformations` は自動適用し、必要に応じて報告

## 設定ファイル

```toml
# ~/.config/zk-mcp/config.toml

[tags]
# 正規化ルール (全てデフォルトで有効)
normalize_lowercase = true
normalize_hyphen_separator = true
normalize_collapse_hyphens = true
normalize_trim_delimiters = true
normalize_hierarchy = true

# バリデーション
similarity_threshold = 0.85   # ファジーマッチ閾値
max_hierarchy_depth = 3       # 階層タグの最大深さ
warn_on_new_tag = true        # 新規タグ作成時に警告

[tags.aliases]
typescript = "ts"
javascript = "js"
csharp = "c-sharp"
golang = "go"
neovim = "nvim"
bitwig-studio = "bitwig"
```

## 追加 crate 依存

```toml
[dependencies]
strsim = "0.11"   # Jaro-Winkler, Levenshtein
toml = "0.8"      # 設定ファイルパース
```

## ファイル構成への追加

```
src/
├── tags/
│   ├── mod.rs          # TagPipeline (統合)
│   ├── normalizer.rs   # 正規化ルール
│   ├── alias.rs        # エイリアスマップ
│   └── validator.rs    # バリデーション + ファジーマッチ
```
