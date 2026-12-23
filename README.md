# zk-mcp

An MCP (Model Context Protocol) server that exposes [zk](https://github.com/zk-org/zk) Zettelkasten notebooks to Claude Desktop and Claude Code via stdio transport.

## Overview

zk-mcp bridges your zk knowledge base with Claude, enabling full-text search, note creation, tag management, and knowledge graph exploration — all through natural conversation.

```
Claude Desktop/Code  ←— stdio (JSON-RPC) —→  zk-mcp (Rust)
                                                  │
                                        ┌─────────┴─────────┐
                                        │                    │
                                   zk CLI              Direct FS I/O
                              (search/list/create)     (read/write notes)
                                        │
                                     SQLite (zk DB)
```

## Prerequisites

- [Rust](https://rustup.rs/) toolchain (edition 2024)
- [zk](https://github.com/zk-org/zk) CLI installed and available in `$PATH`
- An existing zk notebook (initialized with `zk init`)

## Installation

Build and install from source:

```bash
cargo install --path .
```

Or build without installing:

```bash
cargo build --release
# Binary at target/release/zk-mcp
```

## Quick Start

### 1. Generate configuration files

Run `init-claude` in your project directory to generate `.mcp.json` and a `CLAUDE.md` template:

```bash
zk-mcp init-claude
```

### 2. Configure for Claude Desktop

Add to your Claude Desktop config (`claude_desktop_config.json`):

```json
{
  "mcpServers": {
    "zk": {
      "command": "zk-mcp",
      "args": ["--notebook", "/path/to/your/notebook"]
    }
  }
}
```

### 3. Configure for Claude Code

Add to your project's `.mcp.json`:

```json
{
  "mcpServers": {
    "zk": {
      "command": "zk-mcp",
      "args": ["--notebook", "/path/to/your/notebook"]
    }
  }
}
```

Alternatively, set the notebook path via environment variable:

```bash
export ZK_NOTEBOOK_DIR=/path/to/your/notebook
```

## Configuration

Config file: `~/.config/zk-mcp/config.toml`

| Section | Key | Default | Description |
|---------|-----|---------|-------------|
| `general` | `notebook_dir` | `~/notebook` | Path to zk notebook |
| `general` | `allow_writes` | `true` | Offer the write tools (`--read-only`, `ZK_ALLOW_WRITES`) |
| `general` | `allow_destructive` | follows `allow_writes` | Offer update/delete/move (`--disable-destructive`, `ZK_ALLOW_DESTRUCTIVE`) |
| `general` | `default_limit` | `20` | Max search results |
| `general` | `max_content_length` | `10000` | Max characters returned per note |
| `general` | `auto_backlinks` | `true` | Auto-fetch backlinks on read |
| `tags` | `similarity_threshold` | `0.85` | Jaro-Winkler fuzzy match threshold |
| `tags` | `warn_on_new_tag` | `true` | Warn in the pipeline result for each new tag |
| `tags.aliases` | — | — | Custom tag mappings (e.g., `typescript = "ts"`) |
| `health` | `stub_threshold_words` | `50` | Min words for non-stub notes |

Priority: CLI args > environment variables > config file > defaults.

## MCP Tools

| Tool | Description |
|------|-------------|
| `search_notes` | Full-text search with FTS syntax, tag and date filtering |
| `read_note` | Read note content (with parsed frontmatter where the note has one) and optional backlinks |
| `list_notes` | List notes with filters (path, tag, date, orphan status) |
| `list_tags` | List all tags with usage counts |
| `get_recent_notes` | Get notes from a time period (today, this week, etc.) |
| `get_backlinks` | Explore incoming and outgoing links for a note |
| `create_note` | Create a new note from the notebook's zk template, with automatic tag normalization |
| `append_note` | Append content to an existing note |
| `notebook_health` | Check for stubs, orphans, tagless notes, and broken links |
| `tag_stats` | Tag statistics with co-occurrence analysis |
| `find_related_context` | Find related notes by keyword with relevance scoring |

## MCP Prompts

| Prompt | Description | Arguments |
|--------|-------------|-----------|
| `daily_review` | Summarize today's notes and extract tasks | — |
| `knowledge_lookup` | Cross-topic knowledge search | `topic` |
| `note_from_conversation` | Structure current conversation as a note | — |
| `weekly_retrospective` | Weekly reflection and knowledge growth analysis | — |
| `project_context` | Load project-relevant knowledge | `project_keywords` |

## MCP Resources

**Static resources:**

| URI | Description |
|-----|-------------|
| `zk://tags` | All tags with usage counts |
| `zk://recent` | Recent notes (past week) |
| `zk://recent/today` | Today's journal entries |
| `zk://health` | Notebook health summary |
| `zk://stats` | Tag statistics summary |

**Resource templates:**

| URI | Description |
|-----|-------------|
| `zk://tags/{tag_name}` | Notes with a specific tag |
| `zk://note/{path}` | Content of a specific note |

## Note structure

Note structure follows the notebook's own zk template, not a fixed
frontmatter format. `create_note` runs `zk new`, which renders the
template configured in the notebook's `.zk/config.toml` (for example a
`# {{title}}` heading), and splices the given body content into the body
region the template leaves. The template is the authority:

- A template that opens with a YAML frontmatter block keeps that block;
  the requested title and the processed tags are recorded there.
- A template without frontmatter never gains one. The title lives in the
  template's heading, and tags are appended as `#hashtag`s at the foot of
  the note (the placement hashtags-enabled notebooks use).
- `update_note` replaces only the body, preserving any frontmatter the
  note already has. `update_frontmatter` edits an existing block in
  place and, on a frontmatter-free note, adds/removes `#hashtag`s
  instead of creating a block.

`content` for `create_note`/`smart_create_note` is therefore the note
body only: no frontmatter delimiters and no repeated title heading (a
leading H1 is dropped where the template already supplies one).

## Tag Pipeline

Notes created through `create_note` pass through a three-stage tag normalization pipeline:

1. **Normalizer** — Lowercases, converts spaces/underscores to hyphens, normalizes hierarchy separators
2. **Alias Map** — Resolves known variants (e.g., `typescript` → `ts`, `golang` → `go`), configurable in `config.toml`
3. **Validator** — Checks against existing tags using Jaro-Winkler similarity; flags close matches for review

## Permissions

Every tool carries MCP annotations, and two flags scope what a launch offers:

| Flag | Effect |
|---|---|
| `--read-only` | No write tools are offered: `create_note`, `append_note`, `update_note`, `delete_note`, `update_frontmatter`, `move_note`, `smart_create_note` are removed. |
| `--disable-destructive` | Keeps the additive writers (`create_note`, `append_note`, `smart_create_note`) but removes the ones that overwrite or remove existing notes (`update_note`, `delete_note`, `update_frontmatter`, `move_note`). |

Environment equivalents: `ZK_ALLOW_WRITES=false`, `ZK_ALLOW_DESTRUCTIVE=false`. Config equivalents: `allow_writes`, `allow_destructive` under `[general]`. Priority: CLI flag > environment > config > default (every tool offered).

Read-only tools are annotated `readOnlyHint: true`; the destructive writers are annotated `destructiveHint: true`. Harnesses such as [meka](https://github.com/k4yt3x/meka) run read-only tools at a lower permission level and the rest at a higher one, so a read-only session can use this server without approval while writes still require it. See [meka](docs/meka.md) for the harness setup.

## Development

```bash
cargo build              # Debug build
cargo build --release    # Release build
cargo test               # Run all tests
cargo clippy             # Lint
cargo fmt                # Format
```

## License

This project is licensed under the [GNU General Public License v3.0](LICENSE), the same license as [zk](https://github.com/zk-org/zk).
