# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project Overview

`zk-mcp` is an MCP (Model Context Protocol) server written in Rust that exposes [zk-org/zk](https://github.com/zk-org/zk) Zettelkasten knowledge bases to Claude Desktop / Claude Code via stdio transport (JSON-RPC).

## Build & Run

```bash
cargo build              # Debug build
cargo build --release    # Release build
cargo run                # Run (stdio transport)
cargo test               # Run all tests
cargo test <test_name>   # Run a single test
cargo clippy             # Lint
cargo fmt                # Format
```

## Architecture

```
Claude Desktop/Code  ←— stdio (JSON-RPC) —→  zk-mcp (Rust)
                                                  │
                                        ┌─────────┴─────────┐
                                        │                    │
                                   zk CLI              直接 FS 読み書き
                                (検索/一覧/新規作成)     (ノート本文)
                                        │
                                     SQLite (zk DB)
```

- **zk CLI ラッパー (`zk_runner.rs`)**: 検索・フィルタ・タグ一覧など複雑クエリは `zk list` を非同期実行
- **直接ファイルアクセス**: ノート本文の読み書きは `tokio::fs` で実行（CLI オーバーヘッド回避）
- **新規作成**: `zk new` でテンプレート機能を活用

### MCP Tools (7つ)

| Tool | 目的 | 実装方式 |
|------|------|---------|
| `search_notes` | 全文検索 (FTS) | `zk list --match` |
| `read_note` | ノート本文読み取り | `tokio::fs` 直接 |
| `list_notes` | 条件付きノート一覧 | `zk list` |
| `list_tags` | タグ一覧 + 使用回数 | `zk tag list` |
| `create_note` | 新規ノート作成 | `zk new` + `tokio::fs` |
| `append_note` | 既存ノート追記 | `tokio::fs` append |
| `get_recent_notes` | 最近のノート取得 | `zk list --created-after` |

### Tag Pipeline (`src/tags/`)

ノート作成・更新時のタグ処理は3段パイプライン:
1. **Normalizer** — ルールベース正規化 (小文字化、ハイフン統一、階層整理)
2. **Alias Map** — 表記揺れ解決 (`typescript` → `ts`)、設定ファイルでカスタマイズ可能
3. **Validator** — 既存タグとの照合、Jaro-Winkler ファジーマッチで類似候補提示

### Planned Module Structure

```
src/
├── main.rs           # エントリポイント、サーバー起動
├── server.rs         # MCP ServerHandler 実装
├── tools/            # 各 MCP Tool の実装
├── tags/             # タグ正規化・バリデーション
├── resources/        # MCP Resources (zk://tags, zk://recent, etc.)
├── prompts/          # MCP Prompts (daily_review, knowledge_lookup)
├── zk_runner.rs      # zk CLI ラッパー
├── config.rs         # 設定ファイル (~/.config/zk-mcp/config.toml)
└── frontmatter.rs    # YAML frontmatter パーサー
```

## Tech Stack

- **MCP SDK**: `rmcp` (公式 Rust SDK、`#[tool]` マクロ対応)
- **Async runtime**: `tokio`
- **CLI 実行**: `tokio::process::Command`
- **Fuzzy match**: `strsim` (Jaro-Winkler)
- **Serialization**: `serde` / `serde_json`
- **Error handling**: `anyhow` / `thiserror`

## Configuration

設定ファイル: `~/.config/zk-mcp/config.toml`

主要設定: `notebook_dir` (zk ノートブックのパス), タグエイリアス, 正規化ルール, ファジーマッチ閾値

## Design Documents

- `docs/SPEC.md` — 全体設計書 (MCP Tools/Resources/Prompts 定義、実装フェーズ)
- `docs/TAG.md` — タグバリデーション・正規化モジュール設計
