# Using zk-mcp with meka

```console
$ meka mcp add zk zk-mcp --notebook ~/notebook
```

meka's options go before `zk-mcp`; anything after it is passed to zk-mcp, such as `--read-only`.

## Permissions

meka runs tools marked read-only at `read` and the rest at `unrestricted`. The read-only tools are the sixteen that only look: `search_notes`, `read_note`, `list_notes`, `get_backlinks`, `get_recent_notes`, `list_tags`, `tag_stats`, `find_related_context`, `notebook_health`, `batch_read_notes`, `list_directories`, `note_templates`, `extract_todos`, `suggest_links`, `find_duplicates` and `notebook_timeline`. The seven write tools (`create_note`, `append_note`, `update_note`, `delete_note`, `update_frontmatter`, `move_note`, `smart_create_note`) run at `unrestricted`, so a `read` session can search and read the notebook without approval and writes still ask.

To keep a session from writing at all, run the server read-only and it stops offering the write tools:

```console
$ meka mcp add zk --permission read zk-mcp --read-only
```

Or scope it to additive writes only, keeping the tools that overwrite or remove existing notes behind approval:

```console
$ meka mcp add zk --permission read --tool-permission update_note=unrestricted --tool-permission delete_note=unrestricted --tool-permission update_frontmatter=unrestricted --tool-permission move_note=unrestricted zk-mcp --disable-destructive
```

Or in `config.toml`:

```toml
[[mcp.servers]]
name = "zk"
transport = "stdio"
command = "zk-mcp"
permission = "read"

[mcp.servers.tool_permissions]
update_note = "unrestricted"
delete_note = "unrestricted"
update_frontmatter = "unrestricted"
move_note = "unrestricted"
```

- `--read-only` (or `ZK_ALLOW_WRITES=false`, or `allow_writes = false` in zk-mcp's own `~/.config/zk-mcp/config.toml`) removes the write tools from the server entirely, so no permission setting can bring them back for that launch.
- `--disable-destructive` (or `ZK_ALLOW_DESTRUCTIVE=false`) keeps `create_note`, `append_note` and `smart_create_note` and removes `update_note`, `delete_note`, `update_frontmatter` and `move_note`.
- All the write tools stay inside the notebook directory: paths that resolve outside it are refused, whatever the permission level.
- `workspace` would confine writes to the session's workspace; the notebook usually lives elsewhere, so per-tool permissions (above) are the way to scope this server.
