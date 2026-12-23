# zk-mcp: Zettelkasten MCP Server Design Document v2

## Overview

`zk-mcp` is an MCP server that lets Claude Desktop / Claude Code use the
[zk-org/zk](https://github.com/zk-org/zk) knowledge base transparently.
Implemented in Rust, running over the stdio transport.

## Goals

Enable Claude to do the following naturally:

1. **Search and reference** — full-text search, tag search, date-range filtering, backlink display
2. **Create, edit, and delete** — create new notes (with tag normalization); update, append to, and delete existing notes
3. **Tag browsing** — tag lists, tag statistics, co-occurrence analysis
4. **Context injection** — automatic presentation of project-relevant knowledge
5. **Conversation-to-knowledge conversion** — store Claude conversation content as notes
6. **Notebook management** — stub detection, orphan notes, housekeeping

---

## Architecture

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
                              │ search/tags│   │  read/write │  │  TOML     │
                              └─────┬─────┘   └─────┬──────┘  └───────────┘
                                    │               │
                              ┌─────▼───────────────▼─────┐
                              │  notebook/                │
                              │  Markdown + YAML + SQLite │
                              └───────────────────────────┘
```

### Approach

- **zk CLI wrapper**: use `zk list` for search, filtering, tag listing, and link analysis
- **Direct file access**: read and write note bodies with `tokio::fs`
- **New note creation**: use the `zk new` template feature
- **Tag pipeline**: three-stage processing — normalization → alias → validation

---

## Tech stack

| Component | Choice | Rationale |
|---|---|---|
| MCP SDK | `rmcp` (official Rust SDK) | modelcontextprotocol official, `#[tool]` macro |
| async runtime | `tokio` | rmcp dependency |
| CLI execution | `tokio::process::Command` | asynchronous zk command execution |
| FS operations | `tokio::fs` | note read/write |
| Serialization | `serde` / `serde_json` / `serde_yaml` | JSON-RPC, frontmatter parsing |
| Fuzzy match | `strsim` | Jaro-Winkler |
| Configuration | `toml` | config.toml parsing |
| Error handling | `anyhow` / `thiserror` | |

### Cargo.toml

```toml
[package]
name = "zk-mcp"
version = "0.1.0"
edition = "2024"
license = "GPL-3.0-only"

[dependencies]
rmcp = { version = "1", features = ["server", "macros", "transport-io"] }
tokio = { version = "1", features = ["full"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
serde_yaml = "0.9"
schemars = "1"
anyhow = "1"
thiserror = "2"
strsim = "0.11"
toml = "0.8"
chrono = { version = "0.4", features = ["serde"] }
tracing = "0.1"
tracing-subscriber = "0.3"
futures = "0.3.32"
```

---

## MCP Tools design

### Core Tools (Phase 1)

#### 1. `search_notes` — full-text search

```
Input: query (FTS syntax), tag?, created_after?, created_before?, limit?, sort?
Implementation: zk list --match "{query}" --tag "{tag}" --format jsonl --limit {limit}
```

#### 2. `read_note` — read note body

```
Input: path, include_backlinks? (default: true)
Implementation: tokio::fs::read_to_string + frontmatter parsing
      + backlink lookup via zk list --link-to "{path}"
Output: { content, frontmatter, backlinks: [{ path, title }] }
```

Returning backlinks lets Claude understand the note's network structure.

#### 3. `list_notes` — note list

```
Input: path?, tag?, created_after?, created_before?, sort?, limit?, orphan?
Implementation: zk list --format jsonl {options}
```

#### 4. `list_tags` — tag list

```
Input: sort? (name | count)
Implementation: zk tag list --format json --sort {sort}
```

### Write Tools (Phase 2)

#### 5. `create_note` — create a new note (with tag pipeline)

```
Input: title, content?, tags?, group?
Processing: tags → TagPipeline (normalization → alias → validation)
      → zk new --title "{title}" --group {group}
      → splice content into the rendered template's body region (template
        authority: a frontmatter block is kept only where the template
        defines one; tags go into that block, or as `#hashtag`s at the
        foot of the note where it does not)
      → write with tokio::fs::write
Output: {
    created_path,
    tags: { accepted, needs_review, new_tags, transformations }
  }
```

#### 6. `append_note` — append to an existing note

```
Input: path, content
Implementation: tokio::fs::OpenOptions (append)
```

#### 7. `get_recent_notes` — recent notes

```
Input: period? ("today", "last 3 days", "this week", "this month"; default "this week"), limit?
Implementation: zk list --created-after "{period}" --sort created- --limit {limit}
```

#### 8. `update_note` — update an existing note

```
Input: path, content, preserve_frontmatter? (default: true)
Implementation:
  preserve_frontmatter=true:
    read existing file → parse frontmatter → keep frontmatter, replace body only
    (frontmatter-free notes keep their opening title heading, which holds
    the title where the template renders one; a duplicate H1 in the new
    content is dropped)
  preserve_frontmatter=false:
    overwrite the whole file with content
Output: { path, bytes_written }
```

Update the body while preserving frontmatter. The Update operation in CRUD.

#### 9. `delete_note` — delete a note

```
Input: path, confirm (required, must be true)
Implementation:
  1. validate the path with validate_note_path
  2. check backlinks with get_backlinks
  3. delete with tokio::fs::remove_file only when confirm=true
Output: {
    path,
    deleted: true,
    had_backlinks: bool,
    backlink_sources: [{ path, title }]  // notes that referenced it before deletion
  }
```

`confirm: true` is mandatory as a safety valve, and backlinks are returned as warning information.

#### 10. `update_frontmatter` — atomic frontmatter editing

```
Input: path, set? (key-value map), delete? (key array), add_tags? (array), remove_tags? (array)
Implementation:
  1. validate the path with validate_note_path
  2. read existing file → parse frontmatter
  3. set: add/overwrite the specified keys' values (frontmatter notes only;
     on a frontmatter-free note these fields are ignored)
  4. delete: remove the specified keys (frontmatter notes only)
  5. add_tags: add tags through the TagPipeline (into the frontmatter tag
     list, or as `#hashtag`s at the foot of a frontmatter-free note)
  6. remove_tags: remove the specified tags (from frontmatter, or as
     `#tag` text where the note has none)
  7. rebuild frontmatter and write it back (body preserved); a note with
     no frontmatter never gains one
Output: { path, frontmatter (updated), tag_pipeline_result? }
```

Apply the TagPipeline to tag operations and return normalization/validation results.

#### 11. `move_note` — move or rename a note

```
Input: path, new_path
Implementation:
  1. validate the source path with validate_note_path
  2. create the destination's parent directory if it does not exist
  3. move with tokio::fs::rename
  4. check backlinks with get_backlinks and return them as a warning
Output: {
    old_path, new_path,
    had_backlinks: bool,
    backlink_sources: [{ path, title }]  // notes whose links need updating
  }
```

Automatic link updating is complex, so only a warning is returned and the caller decides.

### Utility Tools (Phase 5)

#### 12. `batch_read_notes` — batch read of multiple notes

```
Input: paths (array), include_backlinks? (default: false)
Implementation: read all paths in parallel with tokio::fs::read_to_string + frontmatter parsing
Output: [{ path, frontmatter, content, backlinks? }]
```

Also usable inside MCP Prompts, reducing round trips.

#### 13. `list_directories` — browse directory structure

```
Input: path? (default: root), depth? (default: 1)
Implementation: enumerate directories recursively with tokio::fs::read_dir
Output: [{
    path, type ("directory" | "file"),
    children?: [...]  // when depth > 1
  }]
```

A tool for understanding the notebook's folder structure.

### Smart Tools (Phase 6)

#### 14. `note_templates` — template system

```
Input: template_type ("journal", "decision-record", "til", "meeting", "bug-report")
Implementation: return static template strings via match
Output: { template_type, content }
```

Return structured templates per note type. Used from skills and Prompts.

#### 15. `extract_todos` — notebook-wide TODO extraction

```
Input: path? (search scope), include_done? (default: false), limit? (default: 50)
Implementation:
  get all notes with list_notes → read each file
  extract TODO patterns with regular expressions:
    - [ ] (unfinished), - [x] (done), TODO:, FIXME:, HACK:
Output: { total, items: [{ path, title, line, text, done }] }
```

List unfinished tasks across the notebook.

#### 16. `suggest_links` — link candidate suggestions

```
Input: path, limit? (default: 5)
Implementation:
  1. read the target note → extract keywords from title + tags + body
  2. run search_notes with the keywords
  3. exclude itself and existing outgoing links
  4. scoring (keyword match count + shared tag count)
Output: { path, suggestions: [{ path, title, relevance_score, shared_tags }] }
```

Directly tied to the Zettelkasten philosophy of "making connections".

#### 17. `find_duplicates` — duplicate/similar note detection

```
Input: path? (specific note or whole notebook), threshold? (default: 0.7), limit? (default: 10)
Implementation:
  with a specific note:
    keyword search on title + tags → score by Jaro-Winkler similarity + shared tag ratio
  whole-notebook scan:
    pairwise Jaro-Winkler comparison of all note titles
Output: { pairs: [{ note_a: {path, title}, note_b: {path, title}, similarity, shared_tags }] }
```

Prevents recording the same knowledge twice. Also used inside smart_create_note.

#### 18. `notebook_timeline` — chronological activity

```
Input: period? (default: "this week"), group_by? ("day" | "tag", default: "day")
Implementation:
  get notes in the period with list_notes
  group_by=day: group by the date part of created
  group_by=tag: group by tag
Output: {
    period, total_notes,
    groups: [{ key, count, notes: [...], top_tags: [...] }]
  }
```

Visualize knowledge growth trends.

#### 19. `smart_create_note` — smart note creation

```
Input: title, content, group?, tags?,
      auto_tag? (default: true), find_related? (default: true), check_duplicates? (default: true)
Implementation:
  1. check_duplicates → duplicate check by title (equivalent to find_duplicates)
  2. auto_tag → match existing tags against body + title and suggest candidates
  3. tags → normalize with the TagPipeline
  4. create the note with zk new; splice content into the rendered template
     (frontmatter kept only where the template defines one, as in create_note)
  5. find_related → search for related notes + link candidates
Output: {
    created_path,
    tags: { accepted, needs_review, new_tags, suggested_tags, transformations },
    duplicates: [{ path, title, similarity }],
    related_notes: [{ path, title, relevance_score }],
    suggested_links: [{ path, title }]
  }
```

Run tag auto-suggestion, duplicate checks, and link candidate presentation end to end.

### Analysis Tools (Phase 3)

#### 8. `get_backlinks` — backlinks and related notes

```
Input: path
Implementation: zk list --link-to "{path}" (incoming links)
      + zk list --linked-by "{path}" (outgoing links)
Output: {
    path,
    incoming: [{ path, title, created, modified, word_count, tags, snippet }],
    outgoing: [{ path, title, created, modified, word_count, tags, snippet }],
    incoming_count: N,
    outgoing_count: N
  }
```

Provided as an independent tool for detailed link-graph analysis, in addition to `read_note`'s `include_backlinks`.

#### 9. `notebook_health` — notebook health check

```
Input: checks? (stubs | orphans | tagless | broken_links; default: all), limit? (default: 20)
Implementation:
  stubs:        list notes sorted by word count, keep those under the configured threshold
  orphans:      zk list --orphan
  tagless:      keep listed notes whose tags are empty
  broken_links: zk list --broken-links (notes containing links to missing notes)
Output: {
    stubs?:        [{ path, title, created, modified, word_count, tags, snippet }],
    orphans?:      [{ path, title, created, modified, word_count, tags, snippet }],
    tagless?:      [{ path, title, created, modified, word_count, tags, snippet }],
    broken_links?: [{ path, title, created, modified, word_count, tags, snippet }]
  }
```

#### 10. `tag_stats` — tag statistics and knowledge map

```
Input: top_n? (default: 20)
Implementation:
  - per-tag counts with zk tag list
  - tag co-occurrence: count tag pairs within the same note (all listed notes)
Output: {
    total_notes: N,
    total_tags: N,
    top_tags: [{ tag, count }],
    co_occurrence: [{ tag_a, tag_b, count }]
  }
```

#### 11. `find_related_context` — project context search

```
Input: keywords[] (project names, dependency names, technology names, etc.), limit? (default: 10)
Implementation: pass keywords with OR to zk list --match
      + score results by matching keyword count against title, snippet, and tags
Output: [{ path, title, created, relevance_score, matching_keywords, snippet }]
```

Intended to be called with keywords automatically extracted from package names
and dependencies in Cargo.toml when integrating with Claude Code.

---

## Tag pipeline

(Consolidated from the separate zk-mcp-tags-design.md)

### Processing flow

```
Input tags → Normalizer → Alias Map → Validator → result
```

### Normalizer (normalization rules)

| Rule | Conversion example | Default |
|---|---|---|
| Lowercase | `TypeScript` → `typescript` | ON |
| HyphenSeparator | `audio plugin` → `audio-plugin` | ON |
| CollapseHyphens | `audio--plugin` → `audio-plugin` | ON |
| TrimDelimiters | `-rust-` → `rust` | ON |
| NormalizeHierarchy | `dev//rust/` → `dev/rust` | ON |

### Alias Map (unifying variant spellings)

```toml
[tags.aliases]
typescript = "ts"
javascript = "js"
csharp = "c-sharp"
golang = "go"
neovim = "nvim"
bitwig-studio = "bitwig"
```

### Validator (fuzzy matching)

- Main judgment with Jaro-Winkler (threshold 0.85)
- Result: `accepted` / `needs_review` (with candidates) / `new_tag` (warning when `warn_on_new_tag` is set)

---

## MCP Resources

```
zk://tags                  → tag list + usage counts
zk://tags/{tag_name}       → notes for a specific tag
zk://recent                → recent notes (today through one week)
zk://recent/today          → today's journal entries
zk://note/{path}           → specific note content
zk://health                → notebook health summary
zk://stats                 → tag statistics summary
zk://todos                 → unfinished TODO list (top 20)
zk://timeline              → this week's activity summary
```

---

## MCP Prompts

### `daily_review`
**Description**: summarize today's notes and extract unfinished tasks
**Flow**:
1. Get notes with `get_recent_notes(period: "today")`
2. Read each note's content
3. Present tasks, decisions, and learnings in structured form

### `knowledge_lookup`
**Description**: cross-search past knowledge on a specific topic
**Argument**: topic (string)
**Flow**:
1. Full-text search with `search_notes(query: topic)`
2. Follow the link network of the top results with `get_backlinks`
3. Consolidate and present the related information

### `note_from_conversation`
**Description**: structure the current conversation and save it as a zk note
**Flow**:
1. Claude extracts the following from the conversation:
   - decisions
   - learnings
   - open_questions
   - references (links)
2. Tags are automatically inferred → normalized via the TagPipeline
3. Create the note with `create_note`
4. Suggest links to related existing notes

### `weekly_retrospective`
**Description**: review the week's activity and visualize knowledge growth
**Flow**:
1. `get_recent_notes(period: "this week")`
2. `tag_stats(period: "this week")`
3. `notebook_health(checks: ["stubs", "orphans"])`
4. Summarize the week's themes, achievements, and next week's focus points

### `project_context`
**Description**: load knowledge related to the current project
**Argument**: project_keywords[] (automatically detected or manual)
**Flow**:
1. `find_related_context(keywords)`
2. Read the top 5 results' content
3. Present them as project-related context

---

## Configuration file

`~/.config/zk-mcp/config.toml`

```toml
[general]
# Root path of the zk notebook
notebook_dir = "~/notebook"
# Path to the zk binary (if omitted, searched in PATH)
# zk_bin = "/usr/local/bin/zk"
# Default limit on search results
default_limit = 20
# Maximum characters returned per note body (token savings)
max_content_length = 10000
# Automatically fetch backlinks in read_note
auto_backlinks = true
# Offer the write tools; false makes the server read-only (--read-only, ZK_ALLOW_WRITES)
allow_writes = true
# Offer the destructive write tools (update/delete/update_frontmatter/move);
# when unset it follows allow_writes (--disable-destructive, ZK_ALLOW_DESTRUCTIVE)
# allow_destructive = true

[tags]
# Normalization rules
normalize_lowercase = true
normalize_hyphen_separator = true
normalize_collapse_hyphens = true
normalize_trim_delimiters = true
normalize_hierarchy = true
# Validation
similarity_threshold = 0.85
warn_on_new_tag = true

[tags.aliases]
typescript = "ts"
javascript = "js"
csharp = "c-sharp"
golang = "go"
neovim = "nvim"
bitwig-studio = "bitwig"

[health]
# Minimum word count for stub detection
stub_threshold_words = 50
# Maximum number of notes scanned by health/tag statistics
max_notes_scan = 5000
```

---

## Claude Desktop configuration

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

## Claude Code integration

### CLAUDE.md template

Generate the following with the `zk-mcp init-claude` command:

```markdown
## Knowledge base (zk)

Access the knowledge base through zk-mcp.

### Usage
- Search past design decisions and technical memos → search_notes
- Record new knowledge → create_note (with automatic tag normalization)
- Check today's work log → get_recent_notes
- Load project-related knowledge → find_related_context
- Save conversation content as a note → note_from_conversation prompt

### Note structure
- Path: journal/YYYY/MM/DD/HHMM.md
- Format: follows the notebook's zk template (frontmatter only where the template defines one)
- Tags: lowercase, hyphen-separated, slash hierarchy (dev/rust)

### Notes
- If create_note's result has needs_review, confirm with the user
- When creating new tags, check for duplicates against existing tags
```

### .mcp.json (Claude Code project settings)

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

## zk list output format

zk list output is requested as JSONL (`--format jsonl --quiet --no-pager`),
one JSON object per line, and parsed line by line on the Rust side into
structs. The same fields back search, listing, backlinks, and health scans.

---

## Crate structure

```
zk-mcp/
├── Cargo.toml
├── src/
│   ├── main.rs              # entry point, CLI arguments, server startup
│   ├── server.rs            # MCP ServerHandler, all tools/resources/prompts
│   ├── access.rs            # read-only / destructive tool scoping
│   ├── error.rs             # error types
│   ├── zk_runner.rs         # zk CLI wrapper
│   ├── config.rs            # Configuration file parsing
│   ├── frontmatter.rs       # YAML frontmatter parser/renderer
│   └── tags/
│       ├── mod.rs           # TagPipeline (integration)
│       ├── normalizer.rs    # normalization rules
│       ├── alias.rs         # alias map
│       └── validator.rs     # validation + fuzzy matching
└── README.md
```

---

## Access modes

Every tool carries MCP annotations, and two flags scope which tools a
launch offers (config equivalents `allow_writes` / `allow_destructive`
under `[general]`, environment forms `ZK_ALLOW_WRITES` /
`ZK_ALLOW_DESTRUCTIVE`):

| Flag | Effect |
|---|---|
| `--read-only` | No write tools are offered (`create_note`, `append_note`, `update_note`, `delete_note`, `update_frontmatter`, `move_note`, `smart_create_note` are removed). |
| `--disable-destructive` | Keeps the additive writers (`create_note`, `append_note`, `smart_create_note`) but removes the ones that overwrite or remove existing notes (`update_note`, `delete_note`, `update_frontmatter`, `move_note`). |

The classification lives in one place (`WRITE_TOOLS` / `DESTRUCTIVE_TOOLS`
in `src/access.rs`); a tool that is not offered cannot be called.

---

## Implementation phases

### Phase 1: MVP — search + reading + tag foundation (2-3 days)

**Goal**: let Claude Desktop answer "find a note" and "list tags"

- [ ] Project scaffold (rmcp + tokio)
- [ ] `ZkRunner` struct: zk CLI execution wrapper + output parser
- [ ] `config.rs`: TOML configuration file loading
- [ ] `frontmatter.rs`: YAML frontmatter parser
- [ ] **Tools**:
  - [ ] `search_notes` (FTS search)
  - [ ] `read_note` (body retrieval, no backlinks)
  - [ ] `list_tags` (tag list)
- [ ] **Tags**:
  - [ ] `normalizer.rs` (5 normalization rules)
  - [ ] `validator.rs` (fuzzy matching, Jaro-Winkler)
- [ ] stdio transport + Claude Desktop connection test

### Phase 2: Writing + backlinks (2-3 days)

**Goal**: create notes with tag normalization, see the link structure

- [ ] **Tags**:
  - [ ] `alias.rs` (alias map, config.toml integration)
  - [ ] `TagPipeline` integration (normalizer → alias → validator)
- [ ] **Tools**:
  - [ ] `create_note` (TagPipeline integration)
  - [ ] `append_note`
  - [ ] `update_note` (with frontmatter/title-heading-preserving option)
  - [ ] `delete_note` (backlink warning + mandatory confirm)
  - [ ] `list_notes` (filtered list)
  - [ ] `get_recent_notes`
  - [ ] Add backlinks to `read_note`
  - [ ] `get_backlinks` (independent tool)

### Phase 3: Analysis + health checks (2-3 days)

**Goal**: knowledge-structure analysis and maintenance

- [ ] **Tools**:
  - [ ] `notebook_health` (stubs, orphans, tagless, broken_links)
  - [ ] `tag_stats` (statistics, co-occurrence analysis)
  - [ ] `find_related_context` (keyword-based related note search)
- [ ] **Resources**:
  - [ ] `zk://tags`, `zk://tags/{name}`
  - [ ] `zk://recent`, `zk://recent/today`
  - [ ] `zk://note/{path}`
  - [ ] `zk://health`, `zk://stats`

### Phase 4: Prompts + Claude Code integration (1-2 days)

**Goal**: launch standard workflows with a single phrase, automatic context injection during development

- [ ] **Prompts**:
  - [ ] `daily_review`
  - [ ] `knowledge_lookup`
  - [ ] `note_from_conversation`
  - [ ] `weekly_retrospective`
  - [ ] `project_context`
- [ ] **Claude Code integration**:
  - [ ] `zk-mcp init-claude` command (CLAUDE.md + .mcp.json generation)
  - [ ] Project metadata automatic keyword extraction

### Phase 5: Polish (ongoing)

- [ ] Health check result caching
- [ ] tag_stats co-occurrence analysis optimization
- [ ] Error message improvements
- [ ] Log output (tracing crate)
- [ ] README + documentation maintenance
- [ ] Homebrew / cargo install support
