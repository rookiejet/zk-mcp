# zk-mcp: Zettelkasten MCP Server 設計書

## 概要

`zk-mcp` は [zk-org/zk](https://github.com/zk-org/zk) のナレッジベースを Claude Desktop / Claude Code から透過的に利用するための MCP (Model Context Protocol) サーバー。Rust で実装し、stdio トランスポートで動作する。

## ゴール

Claude が以下を自然にできるようにする：

1. **検索・参照** — 過去ノートの全文検索、タグ検索、日付範囲フィルタ
2. **作成・追記** — 新規ノート作成、既存ノートへの追記
3. **タグブラウジング** — タグ一覧取得、タグ別ノート一覧
4. **コンテキスト注入** — 会話に関連するナレッジを自動的に引き出す

## アーキテクチャ

```
┌─────────────────┐     stdio (JSON-RPC)     ┌──────────────┐
│  Claude Desktop  │ ◄──────────────────────► │   zk-mcp     │
│  / Claude Code   │                          │  (Rust bin)  │
└─────────────────┘                          └──────┬───────┘
                                                     │
                                          ┌──────────┴──────────┐
                                          │                     │
                                    ┌─────▼─────┐       ┌──────▼──────┐
                                    │  zk CLI   │       │  直接FS読み書き │
                                    │ (検索/一覧) │       │  (ノート本文)  │
                                    └───────────┘       └─────────────┘
                                          │
                                    ┌─────▼─────┐
                                    │  SQLite   │
                                    │  (zk DB)  │
                                    └───────────┘
```

### 方針

- **zk CLI ラッパー**: 検索・フィルタ・タグ一覧など複雑なクエリは `zk list` を活用
- **直接ファイルアクセス**: ノート本文の読み書きは `tokio::fs` で直接実行（CLIのオーバーヘッド回避）
- **新規作成**: `zk new` を使ってテンプレート機能を活かす

## 技術スタック

| コンポーネント | 選択 | 理由 |
|---|---|---|
| MCP SDK | `rmcp` (公式 Rust SDK) | modelcontextprotocol 公式、`#[tool]` マクロ対応 |
| async runtime | `tokio` | rmcp の依存 |
| CLI実行 | `tokio::process::Command` | zk コマンドの非同期実行 |
| FS操作 | `tokio::fs` | ノート読み書き |
| シリアライズ | `serde` / `serde_json` | JSON-RPC、frontmatter パース |
| frontmatter パース | `gray_matter` or 自前 | YAML frontmatter 抽出 |
| エラー処理 | `anyhow` / `thiserror` | |

### Cargo.toml (想定)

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
chrono = { version = "0.4", features = ["serde"] }
```

## MCP Tools 設計

### 1. `search_notes` — 全文検索

ノートの全文検索。zk の FTS エンジンを活用。

```json
{
  "name": "search_notes",
  "description": "ナレッジベースのノートを全文検索する。キーワード、フレーズ、FTS演算子(OR, NOT)に対応。",
  "inputSchema": {
    "type": "object",
    "properties": {
      "query": {
        "type": "string",
        "description": "検索クエリ。FTS構文対応 (例: 'rust OR typescript', 'title: playcanvas')"
      },
      "tag": {
        "type": "string",
        "description": "タグでフィルタ (例: 'dev', 'music, production')"
      },
      "created_after": {
        "type": "string",
        "description": "作成日フィルタ (例: 'last week', '2026-03-01')"
      },
      "created_before": {
        "type": "string",
        "description": "作成日上限フィルタ"
      },
      "limit": {
        "type": "integer",
        "description": "最大件数 (デフォルト: 20)",
        "default": 20
      },
      "sort": {
        "type": "string",
        "description": "ソート基準 (created, modified, title, relevance, random)",
        "default": "relevance"
      }
    },
    "required": ["query"]
  }
}
```

**実装**: `zk list --match "{query}" --tag "{tag}" --created-after "{created_after}" --format json --limit {limit} --sort {sort}`

### 2. `read_note` — ノート本文読み取り

```json
{
  "name": "read_note",
  "description": "指定パスのノート本文を取得する。frontmatter のメタデータも含む。",
  "inputSchema": {
    "type": "object",
    "properties": {
      "path": {
        "type": "string",
        "description": "ノートのパス (例: 'journal/2026/03/18/1315.md') またはパスプレフィックス"
      }
    },
    "required": ["path"]
  }
}
```

**実装**: `tokio::fs::read_to_string` で直接読み取り + frontmatter パース

### 3. `list_notes` — ノート一覧

```json
{
  "name": "list_notes",
  "description": "条件に基づいてノート一覧を取得する。パス、タグ、日付でフィルタ可能。",
  "inputSchema": {
    "type": "object",
    "properties": {
      "path": {
        "type": "string",
        "description": "ディレクトリパス (例: 'journal/2026/03')"
      },
      "tag": {
        "type": "string",
        "description": "タグフィルタ"
      },
      "created_after": { "type": "string" },
      "created_before": { "type": "string" },
      "sort": {
        "type": "string",
        "default": "created-"
      },
      "limit": {
        "type": "integer",
        "default": 30
      },
      "orphan": {
        "type": "boolean",
        "description": "リンクされていない孤立ノートのみ表示"
      }
    }
  }
}
```

**実装**: `zk list --format json --sort {sort} --limit {limit} {path}`

### 4. `list_tags` — タグ一覧

```json
{
  "name": "list_tags",
  "description": "ナレッジベースの全タグとその使用回数を取得する。",
  "inputSchema": {
    "type": "object",
    "properties": {
      "sort": {
        "type": "string",
        "description": "ソート (name, count)",
        "default": "name"
      }
    }
  }
}
```

**実装**: `zk tag list --format json --sort {sort}`

### 5. `create_note` — 新規ノート作成

```json
{
  "name": "create_note",
  "description": "新規ノートを作成する。zkのテンプレートシステムを活用。",
  "inputSchema": {
    "type": "object",
    "properties": {
      "title": {
        "type": "string",
        "description": "ノートタイトル"
      },
      "content": {
        "type": "string",
        "description": "ノート本文 (Markdown)"
      },
      "tags": {
        "type": "array",
        "items": { "type": "string" },
        "description": "付与するタグ"
      },
      "group": {
        "type": "string",
        "description": "ノートグループ/ディレクトリ (例: 'journal')",
        "default": "journal"
      }
    },
    "required": ["title", "content"]
  }
}
```

**実装**: `zk new --title "{title}" --group {group} --print-path` → パス取得 → `tokio::fs::write` で本文書き込み

### 6. `append_note` — 既存ノートに追記

```json
{
  "name": "append_note",
  "description": "既存ノートの末尾にコンテンツを追記する。",
  "inputSchema": {
    "type": "object",
    "properties": {
      "path": {
        "type": "string",
        "description": "追記先ノートのパス"
      },
      "content": {
        "type": "string",
        "description": "追記する内容 (Markdown)"
      }
    },
    "required": ["path", "content"]
  }
}
```

**実装**: `tokio::fs::OpenOptions` で append モード

### 7. `get_recent_notes` — 最近のノート取得

```json
{
  "name": "get_recent_notes",
  "description": "最近作成・更新されたノートを取得する。今日のジャーナルや直近の作業メモの確認に便利。",
  "inputSchema": {
    "type": "object",
    "properties": {
      "period": {
        "type": "string",
        "description": "期間 (例: 'today', 'last 3 days', 'this week')",
        "default": "today"
      },
      "limit": {
        "type": "integer",
        "default": 10
      }
    }
  }
}
```

**実装**: `zk list --created-after "{period}" --sort created- --limit {limit} --format json`

## MCP Resources 設計

ノートブックの構造を Resources として公開し、Claude がブラウジングできるようにする。

```
zk://tags                → タグ一覧
zk://tags/{tag_name}     → 特定タグのノート一覧
zk://recent              → 最近のノート
zk://journal/today       → 今日のジャーナルエントリ
zk://note/{path}         → 特定ノートの内容
```

## MCP Prompts 設計

よく使うワークフローを Prompts として定義：

### `daily_review`
「今日のノートを要約し、未完了のタスクを抽出して」

### `knowledge_lookup`
「{topic} に関する過去のナレッジを探して関連情報をまとめて」

### `note_from_conversation`
「この会話の内容をzkノートとしてまとめて保存して」

## 設定

`~/.config/zk-mcp/config.toml` で管理：

```toml
# zk ノートブックのルートパス
notebook_dir = "~/notebook"

# zk バイナリのパス (省略時は PATH から検索)
# zk_bin = "/usr/local/bin/zk"

# zk list の出力フォーマット
# list_format = "{{path}}\t{{title}}\t{{tags}}\t{{created}}"

# 検索結果のデフォルト上限
default_limit = 20

# ノート本文を返す際の最大文字数 (トークン節約)
max_content_length = 10000
```

## Claude Desktop 設定

`~/Library/Application Support/Claude/claude_desktop_config.json`:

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

## zk list JSON フォーマット

`zk list --format json` が使えない場合のカスタムフォーマット：

```bash
zk list --quiet --format '{"path":"{{path}}","title":"{{title}}","tags":"{{tags}}","created":"{{created}}","modified":"{{modified}}","word_count":{{word-count}}}' --delimiter '\n'
```

→ 1行1JSON で出力 → Rust側で行ごとにパース

## 実装フェーズ

### Phase 1: MVP (検索 + 読み取り) — 1-2日

- [ ] プロジェクトスキャフォルド (rmcp + tokio)
- [ ] `ZkRunner` 構造体: zk CLI 実行のラッパー
- [ ] `search_notes` ツール実装
- [ ] `read_note` ツール実装
- [ ] `list_tags` ツール実装
- [ ] stdio トランスポート + Claude Desktop 接続テスト

### Phase 2: 書き込み + ブラウジング — 1-2日

- [ ] `create_note` ツール実装
- [ ] `append_note` ツール実装
- [ ] `list_notes` ツール実装
- [ ] `get_recent_notes` ツール実装
- [ ] Resources 実装 (tags, recent)

### Phase 3: Prompts + 設定 — 1日

- [ ] Prompts 実装 (daily_review, knowledge_lookup, note_from_conversation)
- [ ] 設定ファイル対応 (config.toml)
- [ ] エラーハンドリング強化

### Phase 4: Claude Code 統合 — 1日

- [ ] CLAUDE.md テンプレート生成コマンド
- [ ] `.mcp.json` 生成コマンド (Claude Code のプロジェクト設定)

## クレート構造

```
zk-mcp/
├── Cargo.toml
├── src/
│   ├── main.rs           # エントリポイント、CLI引数パース、サーバー起動
│   ├── server.rs         # MCP ServerHandler 実装
│   ├── tools/
│   │   ├── mod.rs
│   │   ├── search.rs     # search_notes
│   │   ├── read.rs       # read_note
│   │   ├── list.rs       # list_notes, get_recent_notes
│   │   ├── tags.rs       # list_tags
│   │   ├── create.rs     # create_note
│   │   └── append.rs     # append_note
│   ├── resources/
│   │   ├── mod.rs
│   │   └── templates.rs  # Resource URI handlers
│   ├── prompts/
│   │   ├── mod.rs
│   │   └── workflows.rs  # Prompt definitions
│   ├── zk_runner.rs      # zk CLI ラッパー
│   ├── config.rs         # 設定ファイルパース
│   └── frontmatter.rs    # YAML frontmatter パーサー
├── config/
│   └── default.toml      # デフォルト設定
└── README.md
```

## Claude Code 連携: CLAUDE.md テンプレート

zk-mcp がインストールされている環境で `zk-mcp init-claude` を実行すると、
プロジェクトの CLAUDE.md に以下のようなセクションを追記する：

```markdown
## ナレッジベース (zk)

このプロジェクトでは zk-mcp を通じてナレッジベースにアクセスできます。

### 使い方
- 過去の設計判断や技術メモを探すとき: `search_notes` で検索
- 新しい知見を記録するとき: `create_note` で作成
- 今日の作業ログを確認: `get_recent_notes`

### ノート構造
- パス: `journal/YYYY/MM/DD/HHMM.md`
- フォーマット: YAML frontmatter + Markdown
- タグ: YAML frontmatter の `tags` フィールド
```

## claude.ai 用スキル (将来)

MCP が使えない claude.ai 環境向けには、スキルとして以下を提供する構想：

```
zk-knowledge/
├── SKILL.md              # zk ノートの構造・活用方法ガイド
└── references/
    └── zk-cheatsheet.md  # zk CLI コマンドリファレンス
```

スキルのトリガー条件:
- ユーザーが「ナレッジ」「メモ」「zk」「ノート」に言及
- ユーザーがアップロードした .md ファイルに YAML frontmatter が含まれる

→ ただし claude.ai からはローカル zk にアクセスできないため、
  ノートをアップロードしてもらう or R2 経由で取得するワークフローが必要。
