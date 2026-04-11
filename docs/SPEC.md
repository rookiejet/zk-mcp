# zk-mcp: Zettelkasten MCP Server 設計書 v2

## 概要

`zk-mcp` は [zk-org/zk](https://github.com/zk-org/zk) のナレッジベースを
Claude Desktop / Claude Code から透過的に利用するための MCP サーバー。
Rust で実装し、stdio トランスポートで動作する。

## ゴール

Claude が以下を自然にできるようにする：

1. **検索・参照** — 全文検索、タグ検索、日付範囲フィルタ、バックリンク表示
2. **作成・編集・削除** — 新規ノート作成（タグ正規化付き）、既存ノートの更新・追記・削除
3. **タグブラウジング** — タグ一覧、タグ統計、共起分析
4. **コンテキスト注入** — プロジェクトに応じた関連ナレッジの自動提示
5. **会話→ナレッジ変換** — Claude との対話内容をノートとして蓄積
6. **ノートブック管理** — スタブ検出、孤立ノート、ハウスキーピング

---

## アーキテクチャ

```
┌─────────────────┐     stdio (JSON-RPC)     ┌──────────────┐
│  Claude Desktop  │ ◄──────────────────────► │   zk-mcp     │
│  / Claude Code   │                          │  (Rust bin)  │
└─────────────────┘                          └──────┬───────┘
                                                     │
                                    ┌────────────────┼────────────────┐
                                    │                │                │
                              ┌─────▼─────┐   ┌─────▼──────┐  ┌─────▼─────┐
                              │  zk CLI   │   │  tokio::fs  │  │  Config   │
                              │ 検索/タグ   │   │  読み書き    │  │  TOML     │
                              └─────┬─────┘   └─────┬──────┘  └───────────┘
                                    │               │
                              ┌─────▼───────────────▼─────┐
                              │  notebook/                │
                              │  Markdown + YAML + SQLite │
                              └───────────────────────────┘
```

### 方針

- **zk CLI ラッパー**: 検索・フィルタ・タグ一覧・リンク解析は `zk list` を活用
- **直接ファイルアクセス**: ノート本文の読み書きは `tokio::fs` で実行
- **新規作成**: `zk new` でテンプレート機能を活かす
- **タグパイプライン**: 正規化→エイリアス→バリデーションの3段処理

---

## 技術スタック

| コンポーネント | 選択 | 理由 |
|---|---|---|
| MCP SDK | `rmcp` (公式 Rust SDK) | modelcontextprotocol 公式、`#[tool]` マクロ |
| async runtime | `tokio` | rmcp の依存 |
| CLI実行 | `tokio::process::Command` | zk コマンドの非同期実行 |
| FS操作 | `tokio::fs` | ノート読み書き |
| シリアライズ | `serde` / `serde_json` | JSON-RPC、frontmatter パース |
| ファジーマッチ | `strsim` | Jaro-Winkler、レーベンシュタイン |
| 設定 | `toml` | config.toml パース |
| エラー処理 | `anyhow` / `thiserror` | |

### Cargo.toml

```toml
[package]
name = "zk-mcp"
version = "0.1.0"
edition = "2021"

[dependencies]
rmcp = { version = "0.16", features = ["server", "transport-io"] }
tokio = { version = "1", features = ["full"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
schemars = "1"
anyhow = "1"
thiserror = "2"
chrono = { version = "0.4", features = ["serde"] }
strsim = "0.11"
toml = "0.8"
```

---

## MCP Tools 設計

### Core Tools (Phase 1)

#### 1. `search_notes` — 全文検索

```
入力: query (FTS構文), tag?, created_after?, created_before?, limit?, sort?
実装: zk list --match "{query}" --tag "{tag}" --format json --limit {limit}
```

#### 2. `read_note` — ノート本文読み取り

```
入力: path, include_backlinks? (default: true)
実装: tokio::fs::read_to_string + frontmatter パース
      + zk list --link-to "{path}" でバックリンク取得
出力: { content, frontmatter, backlinks: [{ path, title }] }
```

バックリンク付きで返すことで、Claude がノートのネットワーク構造を理解できる。

#### 3. `list_notes` — ノート一覧

```
入力: path?, tag?, created_after?, created_before?, sort?, limit?, orphan?
実装: zk list --format json {options}
```

#### 4. `list_tags` — タグ一覧

```
入力: sort? (name | count)
実装: zk tag list --format json --sort {sort}
```

### Write Tools (Phase 2)

#### 5. `create_note` — 新規ノート作成（タグパイプライン付き）

```
入力: title, content, tags?, group?
処理: tags → TagPipeline (正規化→エイリアス→バリデーション)
      → zk new --title "{title}" --group {group}
      → tokio::fs::write で本文書き込み
出力: {
    created_path,
    tags: { accepted, needs_review, new_tags, transformations }
  }
```

#### 6. `append_note` — 既存ノートに追記

```
入力: path, content
実装: tokio::fs::OpenOptions (append)
```

#### 7. `get_recent_notes` — 最近のノート

```
入力: period? ("today", "last 3 days", "this week"), limit?
実装: zk list --created-after "{period}" --sort created- --limit {limit}
```

#### 8. `update_note` — 既存ノートの内容更新

```
入力: path, content, preserve_frontmatter? (default: true)
実装:
  preserve_frontmatter=true の場合:
    既存ファイルを読み取り → frontmatter パース → frontmatter を保持して本文のみ差し替え
  preserve_frontmatter=false の場合:
    ファイル全体を content で上書き
出力: { path, bytes_written }
```

フロントマターを保持しつつ本文を更新する。CRUD の Update 操作。

#### 9. `delete_note` — ノート削除

```
入力: path, confirm (必須、true を要求)
実装:
  1. validate_note_path でパス検証
  2. get_backlinks で被リンク確認
  3. confirm=true の場合のみ tokio::fs::remove_file で削除
出力: {
    path,
    deleted: true,
    had_backlinks: bool,
    backlink_sources: [{ path, title }]  // 削除前に参照していたノートの情報
  }
```

安全弁として `confirm: true` を必須とし、バックリンクがある場合は警告情報も返す。

#### 10. `update_frontmatter` — フロントマターのアトミック編集

```
入力: path, set? (key-value マップ), delete? (キー配列), add_tags? (配列), remove_tags? (配列)
実装:
  1. validate_note_path でパス検証
  2. 既存ファイルを読み取り → frontmatter パース
  3. set: 指定キーの値を追加/上書き
  4. delete: 指定キーを削除
  5. add_tags: TagPipeline を通してタグ追加
  6. remove_tags: 指定タグを削除
  7. frontmatter を再構築して書き戻し（本文は保持）
出力: { path, frontmatter (更新後), tag_pipeline_result? }
```

タグ操作時は TagPipeline を適用し、正規化・バリデーション結果を返す。

#### 11. `move_note` — ノートの移動・リネーム

```
入力: path, new_path
実装:
  1. validate_note_path で元パス検証
  2. 移動先の親ディレクトリが存在しなければ作成
  3. tokio::fs::rename で移動
  4. get_backlinks で被リンクを確認し、警告として返す
出力: {
    old_path, new_path,
    had_backlinks: bool,
    backlink_sources: [{ path, title }]  // リンク更新が必要なノート
  }
```

リンク自動更新は複雑なため、警告のみ返して呼び出し側に委ねる。

### Utility Tools (Phase 5)

#### 12. `batch_read_notes` — 複数ノートの一括読み取り

```
入力: paths (配列), include_backlinks? (default: false)
実装: 全パスを並列に tokio::fs::read_to_string + frontmatter パース
出力: [{ path, frontmatter, content, backlinks? }]
```

MCP Prompt の内部でも活用でき、ラウンドトリップ削減に寄与。

#### 13. `list_directories` — ディレクトリ構造の閲覧

```
入力: path? (default: ルート), depth? (default: 1)
実装: tokio::fs::read_dir で再帰的にディレクトリを列挙
出力: [{
    path, type ("directory" | "file"),
    children?: [...]  // depth > 1 の場合
  }]
```

ノートブックのフォルダ構造を把握するためのツール。

### Smart Tools (Phase 6)

#### 14. `note_templates` — テンプレートシステム

```
入力: template_type ("journal", "decision-record", "til", "meeting", "bug-report")
実装: 静的テンプレート文字列を match で返す
出力: { template_type, content }
```

ノートの種類に応じた構造化テンプレートを返す。スキルや Prompt から利用。

#### 15. `extract_todos` — TODO 横断抽出

```
入力: path? (検索範囲), include_done? (default: false), limit? (default: 50)
実装:
  list_notes で全ノート取得 → 各ファイルを読み取り
  正規表現で TODO パターンを抽出:
    - [ ] (未完了), - [x] (完了), TODO:, FIXME:, HACK:
出力: { total, items: [{ path, title, line, text, done }] }
```

ノートブック横断で未完了タスクを一覧化。

#### 16. `suggest_links` — リンク候補提案

```
入力: path, limit? (default: 5)
実装:
  1. 対象ノートを読み取り → タイトル + タグ + 本文からキーワード抽出
  2. キーワードで search_notes を実行
  3. 自分自身と既存リンク (outgoing) を除外
  4. スコアリング (キーワード一致数 + 共有タグ数)
出力: { path, suggestions: [{ path, title, relevance_score, shared_tags }] }
```

Zettelkasten の「つなげる」哲学に直結。

#### 17. `find_duplicates` — 重複・類似ノート検出

```
入力: path? (特定ノート or 全体), threshold? (default: 0.7), limit? (default: 10)
実装:
  特定ノート指定時:
    タイトル + タグでキーワード検索 → Jaro-Winkler 類似度 + 共有タグ率でスコアリング
  全体スキャン時:
    全ノートのタイトルでペアワイズ Jaro-Winkler 比較
出力: { pairs: [{ note_a: {path, title}, note_b: {path, title}, similarity, shared_tags }] }
```

同じ知見の二重記録を防ぐ。smart_create_note の内部でも使用。

#### 18. `notebook_timeline` — 時系列アクティビティ

```
入力: period? (default: "this week"), group_by? ("day" | "tag", default: "day")
実装:
  list_notes で期間内のノートを取得
  group_by=day: created の日付部分でグルーピング
  group_by=tag: タグごとにグルーピング
出力: {
    period, total_notes,
    groups: [{ key, count, notes: [...], top_tags: [...] }]
  }
```

ナレッジの成長トレンドを可視化。

#### 19. `smart_create_note` — スマートノート作成

```
入力: title, content, group?, tags?, template_type?,
      auto_tag? (default: true), find_related? (default: true), check_duplicates? (default: true)
実装:
  1. check_duplicates → タイトルで重複チェック (find_duplicates 相当)
  2. auto_tag → 本文 + タイトルから既存タグとマッチングして候補提案
  3. tags → TagPipeline で正規化
  4. zk new + frontmatter + content でノート作成
  5. find_related → 関連ノート + リンク候補を検索
出力: {
    created_path,
    tags: { accepted, needs_review, new_tags, suggested_tags, transformations },
    duplicates: [{ path, title, similarity }],
    related_notes: [{ path, title, relevance_score }],
    suggested_links: [{ path, title }]
  }
```

タグ自動提案・重複チェック・リンク候補提示を一気通貫で実行。

### Analysis Tools (Phase 3)

#### 8. `get_backlinks` — バックリンク・関連ノート

```
入力: path
実装: zk list --link-to "{path}" (被リンク)
      + zk list --linked-by "{path}" (発リンク)
出力: {
    linked_from: [{ path, title, context_snippet }],
    links_to: [{ path, title }],
    related_count: N
  }
```

`read_note` の `include_backlinks` とは別に、リンクグラフの詳細分析用に独立ツールとしても提供。

#### 9. `notebook_health` — ノートブックヘルスチェック

```
入力: checks? (stubs | orphans | tagless | broken_links)
実装:
  stubs:    zk list --format '{{word-count}}\t{{path}}' | filter < 50 words
  orphans:  zk list --orphan
  tagless:  zk list --tagless
  broken:   zk list でリンク先が存在しないものを検出
出力: {
    stubs: [{ path, title, word_count }],
    orphans: [{ path, title, created }],
    tagless: [{ path, title }],
    broken_links: [{ source, target }]
  }
```

#### 10. `tag_stats` — タグ統計・ナレッジマップ

```
入力: period?, top_n?
実装:
  - zk tag list でタグ別カウント
  - zk list --tag "{tag}" --format json で時系列集計
  - タグ共起: 同一ノートに含まれるタグペアをカウント
出力: {
    total_notes: N,
    total_tags: N,
    top_tags: [{ tag, count }],
    recent_trend: [{ tag, count, period }],
    co_occurrence: [{ tag_a, tag_b, count }]
  }
```

#### 11. `find_related_context` — プロジェクトコンテキスト検索

```
入力: keywords[] (プロジェクト名、依存名、技術名など)
実装: keywords を OR で zk list --match に渡す
      + 結果をスコアリング (一致キーワード数 × ノートの新しさ)
出力: [{ path, title, relevance_score, matching_keywords, snippet }]
```

Claude Code 連携時に、Cargo.toml のパッケージ名や依存から
自動的にキーワードを抽出して呼び出す想定。

---

## タグパイプライン

(別紙 zk-mcp-tags-design.md の内容を統合)

### 処理フロー

```
入力タグ → Normalizer → Alias Map → Validator → 結果
```

### Normalizer (正規化ルール)

| ルール | 変換例 | デフォルト |
|---|---|---|
| Lowercase | `TypeScript` → `typescript` | ON |
| HyphenSeparator | `audio plugin` → `audio-plugin` | ON |
| CollapseHyphens | `audio--plugin` → `audio-plugin` | ON |
| TrimDelimiters | `-rust-` → `rust` | ON |
| NormalizeHierarchy | `dev//rust/` → `dev/rust` | ON |

### Alias Map (表記揺れ統一)

```toml
[tags.aliases]
typescript = "ts"
javascript = "js"
csharp = "c-sharp"
golang = "go"
neovim = "nvim"
bitwig-studio = "bitwig"
```

### Validator (ファジーマッチ)

- Jaro-Winkler (閾値 0.85) でメイン判定
- レーベンシュタインでタイポ検出補助
- 階層タグの親存在チェック、深さ制限 (max 3)
- 結果: `accepted` / `needs_review` (候補付き) / `new_tag` (警告)

---

## MCP Resources

```
zk://tags                  → タグ一覧 + 使用回数
zk://tags/{tag_name}       → 特定タグのノート一覧
zk://recent                → 最近のノート (今日〜1週間)
zk://recent/today          → 今日のジャーナルエントリ
zk://note/{path}           → 特定ノートの内容
zk://health                → ノートブックヘルスサマリー
zk://stats                 → タグ統計サマリー
zk://todos                 → 未完了 TODO 一覧 (上位20件)
zk://timeline              → 今週のアクティビティサマリー
```

---

## MCP Prompts

### `daily_review`
**説明**: 今日のノートを要約し、未完了タスクを抽出
**流れ**:
1. `get_recent_notes(period: "today")` でノート取得
2. 各ノートの内容を読み取り
3. タスク・決定事項・学びを構造化して提示

### `knowledge_lookup`
**説明**: 特定トピックの過去ナレッジを横断検索
**引数**: topic (string)
**流れ**:
1. `search_notes(query: topic)` で全文検索
2. 上位結果の `get_backlinks` でリンクネットワークを辿る
3. 関連情報を統合して提示

### `note_from_conversation`
**説明**: 現在の会話内容を構造化してzkノートに保存
**流れ**:
1. Claude が会話から以下を抽出:
   - 決定事項 (decisions)
   - 学んだこと (learnings)
   - 未解決の問い (open_questions)
   - 参考リンク (references)
2. タグを自動推定 → TagPipeline で正規化
3. `create_note` でノート作成
4. 関連する既存ノートへのリンクを提案

### `weekly_retrospective`
**説明**: 週間の活動を振り返り、ナレッジの成長を可視化
**流れ**:
1. `get_recent_notes(period: "this week")`
2. `tag_stats(period: "this week")`
3. `notebook_health(checks: ["stubs", "orphans"])`
4. 週のテーマ、成果、来週の注力ポイントをまとめる

### `project_context`
**説明**: 現在のプロジェクトに関連するナレッジをロード
**引数**: project_keywords[] (自動検出 or 手動指定)
**流れ**:
1. `find_related_context(keywords)` で関連ノート検索
2. 上位5件の内容を読み取り
3. プロジェクトに関連するコンテキストとして提示

---

## 設定ファイル

`~/.config/zk-mcp/config.toml`

```toml
[general]
# zk ノートブックのルートパス
notebook_dir = "~/notebook"
# zk バイナリのパス (省略時は PATH から検索)
# zk_bin = "/usr/local/bin/zk"
# 検索結果のデフォルト上限
default_limit = 20
# ノート本文を返す際の最大文字数 (トークン節約)
max_content_length = 10000
# read_note でバックリンクを自動取得
auto_backlinks = true

[tags]
# 正規化ルール
normalize_lowercase = true
normalize_hyphen_separator = true
normalize_collapse_hyphens = true
normalize_trim_delimiters = true
normalize_hierarchy = true
# バリデーション
similarity_threshold = 0.85
max_hierarchy_depth = 3
warn_on_new_tag = true

[tags.aliases]
typescript = "ts"
javascript = "js"
csharp = "c-sharp"
golang = "go"
neovim = "nvim"
bitwig-studio = "bitwig"

[health]
# スタブ判定の最小ワード数
stub_threshold_words = 50
# ヘルスチェックのキャッシュ秒数
cache_ttl_secs = 300

[context]
# find_related_context のデフォルトキーワード
# (Claude Code 連携時に自動追加される)
default_keywords = []
# 関連ノートの最大取得数
max_related_notes = 10
```

---

## Claude Desktop 設定

```json
{
  "mcpServers": {
    "zk": {
      "command": "/path/to/zk-mcp",
      "args": ["--notebook", "/path/to/notebook"],
      "env": {
        "ZK_NOTEBOOK_DIR": "/path/to/notebook"
      }
    }
  }
}
```

---

## Claude Code 連携

### CLAUDE.md テンプレート

`zk-mcp init-claude` コマンドで以下を生成:

```markdown
## ナレッジベース (zk)

zk-mcp を通じてナレッジベースにアクセスできます。

### 使い方
- 過去の設計判断や技術メモを探す → search_notes
- 新しい知見を記録する → create_note (タグ自動正規化あり)
- 今日の作業ログを確認 → get_recent_notes
- プロジェクト関連のナレッジをロード → find_related_context
- 会話の内容をノートに保存 → note_from_conversation prompt

### ノート構造
- パス: journal/YYYY/MM/DD/HHMM.md
- フォーマット: YAML frontmatter + Markdown
- タグ: 小文字、ハイフン区切り、スラッシュ階層 (dev/rust)

### 注意
- create_note の戻り値に needs_review があればユーザーに確認を取る
- 新規タグ作成時は既存タグとの重複を確認する
```

### .mcp.json (Claude Code プロジェクト設定)

```json
{
  "mcpServers": {
    "zk": {
      "command": "/path/to/zk-mcp",
      "args": ["--notebook", "/path/to/notebook"]
    }
  }
}
```

---

## zk list 出力フォーマット

zk が JSON 出力に対応していないため、カスタムフォーマットを使用:

```bash
# 検索結果用
zk list --quiet --format '{"path":"{{path}}","title":"{{title}}","tags":"{{tags}}","created":"{{created}}","modified":"{{modified}}","word_count":{{word-count}}}' --delimiter '\n'

# バックリンク用
zk list --link-to "{path}" --quiet --format '{"path":"{{path}}","title":"{{title}}"}' --delimiter '\n'

# ヘルスチェック用
zk list --quiet --format '{{word-count}}\t{{path}}\t{{title}}' --delimiter '\n'
```

Rust 側で行ごとにパースし、構造体にデシリアライズする。

---

## クレート構造

```
zk-mcp/
├── Cargo.toml
├── src/
│   ├── main.rs              # エントリポイント、CLI引数、サーバー起動
│   ├── server.rs            # MCP ServerHandler 実装
│   │
│   ├── tools/
│   │   ├── mod.rs           # Tool 登録
│   │   ├── search.rs        # search_notes
│   │   ├── read.rs          # read_note (バックリンク付き)
│   │   ├── list.rs          # list_notes, get_recent_notes
│   │   ├── tags.rs          # list_tags
│   │   ├── create.rs        # create_note (タグパイプライン統合)
│   │   ├── append.rs        # append_note
│   │   ├── backlinks.rs     # get_backlinks
│   │   ├── health.rs        # notebook_health
│   │   ├── stats.rs         # tag_stats
│   │   └── context.rs       # find_related_context
│   │
│   ├── tags/
│   │   ├── mod.rs           # TagPipeline (統合)
│   │   ├── normalizer.rs    # 正規化ルール
│   │   ├── alias.rs         # エイリアスマップ
│   │   └── validator.rs     # バリデーション + ファジーマッチ
│   │
│   ├── resources/
│   │   ├── mod.rs           # Resource 登録
│   │   └── handlers.rs      # zk:// URI ハンドラ
│   │
│   ├── prompts/
│   │   ├── mod.rs           # Prompt 登録
│   │   ├── daily_review.rs
│   │   ├── knowledge_lookup.rs
│   │   ├── note_from_conversation.rs
│   │   ├── weekly_retrospective.rs
│   │   └── project_context.rs
│   │
│   ├── zk_runner.rs         # zk CLI ラッパー
│   ├── config.rs            # 設定ファイルパース
│   └── frontmatter.rs       # YAML frontmatter パーサー
│
├── config/
│   └── default.toml         # デフォルト設定
└── README.md
```

---

## 実装フェーズ

### Phase 1: MVP — 検索 + 読み取り + タグ基盤 (2-3日)

**ゴール**: Claude Desktop から「ノート探して」「タグ一覧見せて」ができる

- [ ] プロジェクトスキャフォルド (rmcp + tokio)
- [ ] `ZkRunner` 構造体: zk CLI 実行ラッパー + 出力パーサー
- [ ] `config.rs`: TOML 設定ファイル読み込み
- [ ] `frontmatter.rs`: YAML frontmatter パーサー
- [ ] **Tools**:
  - [ ] `search_notes` (FTS検索)
  - [ ] `read_note` (本文取得、バックリンクなし)
  - [ ] `list_tags` (タグ一覧)
- [ ] **Tags**:
  - [ ] `normalizer.rs` (正規化ルール5種)
  - [ ] `validator.rs` (ファジーマッチ、Jaro-Winkler)
- [ ] stdio トランスポート + Claude Desktop 接続テスト

### Phase 2: 書き込み + バックリンク (2-3日)

**ゴール**: ノート作成がタグ正規化付きでできる、リンク構造が見える

- [ ] **Tags**:
  - [ ] `alias.rs` (エイリアスマップ、config.toml連携)
  - [ ] `TagPipeline` 統合 (normalizer → alias → validator)
- [ ] **Tools**:
  - [ ] `create_note` (タグパイプライン統合)
  - [ ] `append_note`
  - [ ] `update_note` (フロントマター保持オプション付き)
  - [ ] `delete_note` (バックリンク警告 + confirm 必須)
  - [ ] `list_notes` (条件付き一覧)
  - [ ] `get_recent_notes`
  - [ ] `read_note` にバックリンク追加
  - [ ] `get_backlinks` (独立ツール)

### Phase 3: 分析 + ヘルスチェック (2-3日)

**ゴール**: ナレッジの構造分析とメンテナンスができる

- [ ] **Tools**:
  - [ ] `notebook_health` (stubs, orphans, tagless, broken_links)
  - [ ] `tag_stats` (統計、トレンド、共起分析)
  - [ ] `find_related_context` (キーワードベース関連ノート検索)
- [ ] **Resources**:
  - [ ] `zk://tags`, `zk://tags/{name}`
  - [ ] `zk://recent`, `zk://recent/today`
  - [ ] `zk://note/{path}`
  - [ ] `zk://health`, `zk://stats`

### Phase 4: Prompts + Claude Code 連携 (1-2日)

**ゴール**: 定型ワークフローが一言で起動、開発中に自動コンテキスト注入

- [ ] **Prompts**:
  - [ ] `daily_review`
  - [ ] `knowledge_lookup`
  - [ ] `note_from_conversation`
  - [ ] `weekly_retrospective`
  - [ ] `project_context`
- [ ] **Claude Code 連携**:
  - [ ] `zk-mcp init-claude` コマンド (CLAUDE.md + .mcp.json 生成)
  - [ ] プロジェクトメタデータ自動キーワード抽出

### Phase 5: 磨き込み (継続)

- [ ] ヘルスチェック結果のキャッシュ
- [ ] tag_stats の共起分析最適化
- [ ] エラーメッセージの改善
- [ ] ログ出力 (tracing crate)
- [ ] README + ドキュメント整備
- [ ] Homebrew / cargo install 対応
