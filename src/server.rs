use std::sync::Arc;

use rmcp::handler::server::router::prompt::PromptRouter;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    AnnotateAble, GetPromptRequestParams, GetPromptResult, ListPromptsResult,
    ListResourceTemplatesResult, ListResourcesResult, PaginatedRequestParams, PromptMessage,
    PromptMessageRole, RawResource, RawResourceTemplate, ReadResourceRequestParams,
    ReadResourceResult, ResourceContents, ServerCapabilities, ServerInfo,
};
use rmcp::service::RequestContext;
use rmcp::{
    RoleServer, ServerHandler, prompt, prompt_handler, prompt_router, tool, tool_handler,
    tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;

use tokio::io::AsyncWriteExt;

use crate::config::Config;
use crate::frontmatter;
use crate::tags::TagPipeline;
use crate::zk_runner::{ListOptions, SearchOptions, ZkRunner};

#[derive(Debug, Clone)]
pub struct ZkMcpServer {
    config: Arc<Config>,
    zk_runner: Arc<ZkRunner>,
    tool_router: ToolRouter<Self>,
    prompt_router: PromptRouter<Self>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SearchParams {
    /// Full-text search query. Supports FTS syntax (e.g., "rust OR typescript").
    pub query: String,
    /// Filter by tag (e.g., "dev", "playcanvas").
    pub tag: Option<String>,
    /// Filter notes created after this date (e.g., "2026-01-01", "last week").
    pub created_after: Option<String>,
    /// Filter notes created before this date.
    pub created_before: Option<String>,
    /// Maximum number of results (default: 20).
    pub limit: Option<usize>,
    /// Sort order: "created", "created-", "modified", "modified-", "title", "random".
    pub sort: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReadNoteParams {
    /// Path to the note relative to notebook root (e.g., "journal/2026/04/03/1200.md").
    pub path: String,
    /// Whether to include backlinks (default: follows server config auto_backlinks setting).
    pub include_backlinks: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListTagsParams {
    /// Sort by "name" or "count" (default: "name").
    pub sort: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListNotesParams {
    /// Path filter relative to notebook root (e.g., "journal/2026").
    pub path: Option<String>,
    /// Filter by tag (e.g., "dev", "rust").
    pub tag: Option<String>,
    /// Filter notes created after this date (e.g., "2026-01-01", "last week").
    pub created_after: Option<String>,
    /// Filter notes created before this date.
    pub created_before: Option<String>,
    /// Sort order: "created", "created-", "modified", "modified-", "title", "random".
    pub sort: Option<String>,
    /// Maximum number of results (default: 20).
    pub limit: Option<usize>,
    /// If true, only return orphan notes (no incoming/outgoing links).
    pub orphan: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetRecentNotesParams {
    /// Time period: "today", "last 3 days", "this week", "this month", or a date string (default: "this week").
    pub period: Option<String>,
    /// Maximum number of results (default: 10).
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetBacklinksParams {
    /// Path to the note relative to notebook root.
    pub path: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateNoteParams {
    /// Title for the new note. Rendered into the notebook's zk template
    /// (where `{{title}}` appears) and used for the filename slug. Where
    /// the template carries frontmatter, the title is recorded there too;
    /// where it does not, the title lives only in the template's heading.
    pub title: String,
    /// Markdown content for the note body, without the frontmatter. The
    /// notebook's zk template supplies the scaffold (frontmatter block,
    /// heading, and any fixed sections); this content is spliced into the
    /// body region the template leaves after its heading, so do not repeat
    /// the title heading here. Omit to create the note from the template
    /// alone.
    pub content: Option<String>,
    /// Tags to apply (processed through the tag pipeline). Stored in the
    /// note's frontmatter when the template has one; otherwise appended
    /// as a `#tag` line at the foot of the note, the placement this
    /// notebook's hashtags convention uses.
    pub tags: Option<Vec<String>>,
    /// Note group (e.g., "journal", "knowledge"). Determines template and path.
    pub group: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AppendNoteParams {
    /// Path to the note relative to notebook root.
    pub path: String,
    /// Content to append (markdown). A newline is prepended automatically.
    pub content: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateNoteParams {
    /// Path to the note relative to notebook root.
    pub path: String,
    /// New markdown content for the note body (without the frontmatter;
    /// any frontmatter the note already has is kept unchanged, and a
    /// frontmatter-free note keeps its opening title heading — do not
    /// repeat it).
    pub content: String,
    /// If true (default), keep the existing YAML frontmatter and only replace the body.
    /// If false, overwrite the entire file with content as given.
    pub preserve_frontmatter: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DeleteNoteParams {
    /// Path to the note relative to notebook root.
    pub path: String,
    /// Must be set to true to confirm deletion. This is a safety mechanism.
    pub confirm: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateFrontmatterParams {
    /// Path to the note relative to notebook root.
    pub path: String,
    /// Key-value pairs to set/overwrite in the note's YAML frontmatter
    /// (e.g., {"status": "done"}). Applies only to notes that already
    /// carry a frontmatter block; on a frontmatter-free note these fields
    /// are recorded nowhere and the fields are ignored.
    pub set: Option<std::collections::HashMap<String, serde_json::Value>>,
    /// Keys to remove from frontmatter (e.g., ["draft", "status"]).
    pub delete: Option<Vec<String>>,
    /// Tags to add (processed through the tag pipeline). Merged into the
    /// frontmatter tag list where the note has frontmatter; otherwise
    /// appended as `#hashtag`s at the foot of the note, and never causes
    /// a frontmatter block to be created.
    pub add_tags: Option<Vec<String>>,
    /// Tags to remove (from frontmatter, or as `#tag` text where the note
    /// has none).
    pub remove_tags: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MoveNoteParams {
    /// Current path to the note relative to notebook root.
    pub path: String,
    /// New path relative to notebook root.
    pub new_path: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct BatchReadNotesParams {
    /// Paths to notes relative to notebook root.
    pub paths: Vec<String>,
    /// Whether to include backlinks for each note (default: false).
    pub include_backlinks: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListDirectoriesParams {
    /// Path relative to notebook root (default: root).
    pub path: Option<String>,
    /// Maximum directory depth to traverse (default: 1).
    pub depth: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct NoteTemplatesParams {
    /// Template type: "journal", "decision-record", "til", "meeting", "bug-report".
    pub template_type: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ExtractTodosParams {
    /// Path filter relative to notebook root (default: scan all notes).
    pub path: Option<String>,
    /// Include completed items (- [x]) in results (default: false).
    pub include_done: Option<bool>,
    /// Maximum number of TODO items to return (default: 50).
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SuggestLinksParams {
    /// Path to the note to suggest links for.
    pub path: String,
    /// Maximum number of link suggestions (default: 5).
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FindDuplicatesParams {
    /// Path to check for duplicates. If omitted, scans all notes for duplicate pairs.
    pub path: Option<String>,
    /// Similarity threshold (0.0-1.0, default: 0.7).
    pub threshold: Option<f64>,
    /// Maximum number of duplicate pairs to return (default: 10).
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct NotebookTimelineParams {
    /// Time period: "this week", "this month", or a date string (default: "this week").
    pub period: Option<String>,
    /// Group by "day" or "tag" (default: "day").
    pub group_by: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SmartCreateNoteParams {
    /// Title for the new note (see create_note: rendered into the
    /// notebook's zk template).
    pub title: String,
    /// Markdown content for the note body, without the frontmatter and
    /// without the title heading — the template supplies both.
    pub content: String,
    /// Note group (e.g., "journal").
    pub group: Option<String>,
    /// Tags to apply (processed through the tag pipeline).
    pub tags: Option<Vec<String>>,
    /// Auto-suggest tags based on content (default: true).
    pub auto_tag: Option<bool>,
    /// Find related notes after creation (default: true).
    pub find_related: Option<bool>,
    /// Check for duplicate notes before creation (default: true).
    pub check_duplicates: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct NotebookHealthParams {
    /// Which checks to run. Options: "stubs", "orphans", "tagless", "broken_links". Default: all.
    pub checks: Option<Vec<String>>,
    /// Maximum results per check category (default: 20).
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TagStatsParams {
    /// Number of top tags to return (default: 20).
    pub top_n: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FindRelatedContextParams {
    /// Keywords to search for (project names, technologies, etc.).
    pub keywords: Vec<String>,
    /// Maximum number of results (default: 10).
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct KnowledgeLookupParams {
    /// Topic to search for across the knowledge base.
    pub topic: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectContextParams {
    /// Comma-separated project keywords (e.g. "rust, mcp, zk").
    pub project_keywords: String,
}

const INSTRUCTIONS: &str = "A zk notebook: search and read notes, and (unless this launch is read-only) create and edit them. Paths are relative to the notebook root. Note structure follows the notebook's own zk template: create_note renders that template (its frontmatter block and heading, where it has them) and splices the given content into the body, so do not include frontmatter delimiters or the title heading in content. Links use [[path]]. Run list_directories to see how the notebook is organized, and list_tags before creating tags.";

/// Where the caller's content belongs in a freshly rendered note.
///
/// `zk new` returns the notebook template with `{{title}}` (and any
/// `{{extra.*}}`) substituted and the body region left empty. Content is
/// spliced after the scaffold the template leaves behind:
///
/// - a template that opens with a frontmatter block keeps it, and the
///   body follows the block;
/// - a template that opens with a heading (this notebook's `# {{title}}`)
///   keeps exactly that heading, and the body follows it — a leading H1
///   in the caller's content is dropped so the title is never printed
///   twice, once from the template and once from the payload;
/// - a template with neither scaffold takes the content as the whole note.
///
/// In every case a note whose template has no frontmatter never gains one.
fn splice_content(rendered: &str, content: &str) -> String {
    if content.trim().is_empty() {
        return rendered.to_string();
    }
    let parsed = frontmatter::parse_note(rendered);
    match &parsed.frontmatter {
        Some(fm) => {
            // Rendered template carries frontmatter: keep it and place the
            // caller's content after the block.
            let block = frontmatter::render(fm);
            frontmatter::assemble(&block, content)
        }
        None => {
            let rest = rendered.trim_start_matches('\n');
            // A template whose only structure is a leading heading keeps
            // that heading; drop a duplicate H1 from the content so the
            // title is not printed twice.
            let (head, scaffold_rest) = match rest.find('\n') {
                Some(idx) => (&rest[..idx], &rest[idx + 1..]),
                None => (rest, ""),
            };
            let is_heading = head.trim_start().starts_with("# ");
            let content = if is_heading {
                strip_leading_h1(content)
            } else {
                content
            };
            let mut out = String::new();
            if is_heading {
                out.push_str(head);
                out.push('\n');
            }
            // Any further template scaffold lines (sections the template
            // pre-fills below its heading) precede the caller's content.
            if !scaffold_rest.trim().is_empty() {
                if !out.is_empty() && !out.ends_with("\n\n") {
                    out.push('\n');
                }
                out.push_str(scaffold_rest.trim_start_matches('\n'));
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push('\n');
            } else if is_heading && !content.trim().is_empty() {
                out.push('\n');
            }
            out.push_str(content);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out
        }
    }
}

/// Remove a first-line level-1 heading from `content` (used when the
/// notebook template already supplies the title heading).
fn strip_leading_h1(content: &str) -> &str {
    let trimmed = content.trim_start_matches('\n');
    match trimmed.find('\n') {
        Some(idx) if trimmed[..idx].trim_start().starts_with("# ") => {
            trimmed[idx + 1..].trim_start_matches('\n')
        }
        _ => content,
    }
}

/// Merge tag names into a note body as `#hashtag`s, the placement
/// hashtags-enabled notebooks use (see `hashtags = true` in the notebook
/// config): existing hashtags are kept, missing ones are appended on a
/// foot line. Tags already present as hashtags are not repeated.
fn append_hashtags(body: &str, tags: &[String]) -> String {
    if tags.is_empty() {
        return body.to_string();
    }
    let mut missing: Vec<String> = Vec::new();
    for tag in tags {
        let needle = format!("#{}", tag);
        if !body.contains(&needle) {
            missing.push(needle);
        }
    }
    if missing.is_empty() {
        return body.to_string();
    }
    let mut out = body.trim_end_matches('\n').to_string();
    out.push_str("\n\n");
    out.push_str(&missing.join(" "));
    out.push('\n');
    out
}

/// Remove every `#tag` occurrence from a note body (used for the
/// frontmatter-free tag-removal path, where tags live as hashtags).
fn remove_hashtag(body: &str, tag: &str) -> String {
    let needle = format!("#{}", tag);
    let mut out = body.replace(&needle, "");
    // Collapse the double spaces a mid-line removal can leave behind.
    while out.contains("  ") {
        out = out.replace("  ", " ");
    }
    out
}

impl ZkMcpServer {
    pub fn new(config: Config) -> Self {
        let access = config.access();
        let config = Arc::new(config);
        let zk_runner = Arc::new(ZkRunner::new(&config));
        let mut tool_router = Self::tool_router();
        // The mode decides which tools exist. A tool that is not offered
        // cannot be called, so no call-time guard is needed here; the
        // remaining guards sit in front of the side effects below.
        for tool in crate::access::WRITE_TOOLS {
            if !access.allows(tool) {
                tool_router.remove_route(tool);
            }
        }
        Self {
            config,
            zk_runner,
            tool_router,
            prompt_router: Self::prompt_router(),
        }
    }

    /// The server's access mode, from its flags, environment, and config.
    fn access(&self) -> crate::access::Access {
        self.config.access()
    }

    /// Refuse a write or destructive tool the mode does not offer. Checked
    /// ahead of every side effect it protects, in case a route is ever
    /// re-added without the mode's removal.
    fn ensure_allowed(&self, tool: &str) -> Result<(), String> {
        self.access().mode_conflict(tool).map_or(Ok(()), Err)
    }

    /// Validate a note path and return the canonical absolute path.
    /// Prevents path traversal outside the notebook directory.
    fn validate_note_path(&self, relative_path: &str) -> Result<std::path::PathBuf, String> {
        let abs_path = self.zk_runner.notebook_dir().join(relative_path);
        let canonical = abs_path.canonicalize().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                format!("Note not found: {}", relative_path)
            } else {
                format!("Failed to resolve path: {}", e)
            }
        })?;
        let notebook_canonical = self
            .zk_runner
            .notebook_dir()
            .canonicalize()
            .map_err(|e| format!("Failed to resolve notebook dir: {}", e))?;
        if !canonical.starts_with(&notebook_canonical) {
            return Err(format!("Path traversal not allowed: {}", relative_path));
        }
        Ok(canonical)
    }

    /// Read a single note and return it as a JSON value (used by batch_read_notes).
    async fn read_single_note(
        &self,
        path: &str,
        include_backlinks: bool,
    ) -> Result<serde_json::Value, String> {
        let canonical = self.validate_note_path(path)?;
        let raw = tokio::fs::read_to_string(&canonical)
            .await
            .map_err(|e| format!("Failed to read note: {}", e))?;
        let parsed = frontmatter::parse_note(&raw);

        let mut response = serde_json::Map::new();
        response.insert(
            "path".to_string(),
            serde_json::Value::String(path.to_string()),
        );

        if let Some(fm) = &parsed.frontmatter {
            let mut fm_obj = serde_json::Map::new();
            if let Some(title) = &fm.title {
                fm_obj.insert(
                    "title".to_string(),
                    serde_json::Value::String(title.clone()),
                );
            }
            if let Some(created) = &fm.created {
                fm_obj.insert(
                    "created".to_string(),
                    serde_json::Value::String(created.clone()),
                );
            }
            if let Some(tags) = &fm.tags {
                fm_obj.insert(
                    "tags".to_string(),
                    serde_json::Value::Array(
                        tags.iter()
                            .map(|t| serde_json::Value::String(t.clone()))
                            .collect(),
                    ),
                );
            }
            response.insert("frontmatter".to_string(), serde_json::Value::Object(fm_obj));
        }

        let content = if parsed.content.len() > self.config.general.max_content_length {
            let truncate_at = parsed
                .content
                .char_indices()
                .map(|(i, _)| i)
                .take_while(|&i| i <= self.config.general.max_content_length)
                .last()
                .unwrap_or(0);
            let truncated = &parsed.content[..truncate_at];
            format!("{}\n\n[... truncated at {} chars]", truncated, truncate_at)
        } else {
            parsed.content
        };
        response.insert("content".to_string(), serde_json::Value::String(content));

        if include_backlinks {
            // Always emit the key when requested: an empty array when the
            // note has no linkers, an error object when the lookup fails.
            match self.zk_runner.get_links_to(path, Some(10)).await {
                Ok(incoming) => {
                    response.insert(
                        "backlinks".to_string(),
                        serde_json::to_value(&incoming).unwrap_or_default(),
                    );
                }
                Err(e) => {
                    response.insert(
                        "backlinks".to_string(),
                        serde_json::json!({ "error": e.to_string() }),
                    );
                }
            }
        }

        Ok(serde_json::Value::Object(response))
    }

    async fn read_resource_tags(&self) -> Result<String, rmcp::ErrorData> {
        let tags = self
            .zk_runner
            .list_tags(Some("note-count"))
            .await
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?;
        let simplified: Vec<serde_json::Value> = tags
            .iter()
            .map(|t| serde_json::json!({"name": t.name, "note_count": t.note_count}))
            .collect();
        serde_json::to_string_pretty(&simplified)
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))
    }

    async fn read_resource_recent(&self, created_after: &str) -> Result<String, rmcp::ErrorData> {
        let opts = ListOptions {
            created_after: Some(created_after.to_string()),
            sort: Some("created-".to_string()),
            limit: Some(self.config.general.default_limit),
            ..Default::default()
        };
        let notes = self
            .zk_runner
            .list_notes(&opts)
            .await
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?;
        serde_json::to_string_pretty(&notes)
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))
    }

    async fn read_resource_health(&self) -> Result<String, rmcp::ErrorData> {
        let opts = ListOptions {
            limit: Some(self.config.health.max_notes_scan),
            ..Default::default()
        };
        let all_notes = self
            .zk_runner
            .list_notes(&opts)
            .await
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?;

        let stubs: Vec<&_> = all_notes
            .iter()
            .filter(|n| n.word_count < self.config.health.stub_threshold_words)
            .take(20)
            .collect();
        let orphans = self
            .zk_runner
            .list_notes(&ListOptions {
                orphan: true,
                limit: Some(20),
                ..Default::default()
            })
            .await
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?;
        let tagless: Vec<&_> = all_notes
            .iter()
            .filter(|n| n.tags.is_empty())
            .take(20)
            .collect();
        let broken_links = self
            .zk_runner
            .list_notes(&ListOptions {
                broken_links: true,
                limit: Some(20),
                ..Default::default()
            })
            .await
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?;

        let response = serde_json::json!({
            "stubs": stubs,
            "orphans": orphans,
            "tagless": tagless,
            "broken_links": broken_links,
        });
        serde_json::to_string_pretty(&response)
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))
    }

    async fn read_resource_stats(&self) -> Result<String, rmcp::ErrorData> {
        let tags = self
            .zk_runner
            .list_tags(Some("note-count"))
            .await
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?;
        let top_tags: Vec<serde_json::Value> = tags
            .iter()
            .take(20)
            .map(|t| serde_json::json!({"tag": t.name, "count": t.note_count}))
            .collect();
        let response = serde_json::json!({
            "total_tags": tags.len(),
            "top_tags": top_tags,
        });
        serde_json::to_string_pretty(&response)
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))
    }

    async fn read_resource_tag_notes(&self, tag_name: &str) -> Result<String, rmcp::ErrorData> {
        let opts = ListOptions {
            tag: Some(tag_name.to_string()),
            sort: Some("created-".to_string()),
            limit: Some(self.config.general.default_limit),
            ..Default::default()
        };
        let notes = self
            .zk_runner
            .list_notes(&opts)
            .await
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?;
        serde_json::to_string_pretty(&notes)
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))
    }

    async fn read_resource_note(&self, path: &str) -> Result<String, rmcp::ErrorData> {
        let canonical = self
            .validate_note_path(path)
            .map_err(|e| rmcp::ErrorData::resource_not_found(e, None))?;
        let raw = tokio::fs::read_to_string(&canonical).await.map_err(|e| {
            rmcp::ErrorData::resource_not_found(format!("Failed to read note: {}", e), None)
        })?;
        let parsed = frontmatter::parse_note(&raw);

        let mut response = serde_json::Map::new();
        response.insert(
            "path".to_string(),
            serde_json::Value::String(path.to_string()),
        );
        if let Some(fm) = &parsed.frontmatter {
            let mut fm_obj = serde_json::Map::new();
            if let Some(title) = &fm.title {
                fm_obj.insert(
                    "title".to_string(),
                    serde_json::Value::String(title.clone()),
                );
            }
            if let Some(created) = &fm.created {
                fm_obj.insert(
                    "created".to_string(),
                    serde_json::Value::String(created.clone()),
                );
            }
            if let Some(tags) = &fm.tags {
                fm_obj.insert(
                    "tags".to_string(),
                    serde_json::Value::Array(
                        tags.iter()
                            .map(|t| serde_json::Value::String(t.clone()))
                            .collect(),
                    ),
                );
            }
            response.insert("frontmatter".to_string(), serde_json::Value::Object(fm_obj));
        }
        response.insert(
            "content".to_string(),
            serde_json::Value::String(parsed.content),
        );
        serde_json::to_string_pretty(&serde_json::Value::Object(response))
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))
    }

    async fn read_resource_todos(&self) -> Result<String, rmcp::ErrorData> {
        let opts = ListOptions {
            limit: Some(self.config.health.max_notes_scan),
            sort: Some("created-".to_string()),
            ..Default::default()
        };
        let notes = self
            .zk_runner
            .list_notes(&opts)
            .await
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?;

        let mut items = Vec::new();
        for note in &notes {
            if items.len() >= 20 {
                break;
            }
            let abs_path = self.zk_runner.notebook_dir().join(&note.path);
            let content = match tokio::fs::read_to_string(&abs_path).await {
                Ok(c) => c,
                Err(_) => continue,
            };
            for (line_num, line) in content.lines().enumerate() {
                if items.len() >= 20 {
                    break;
                }
                let trimmed = line.trim();
                if trimmed.starts_with("- [ ] ")
                    || trimmed.contains("TODO:")
                    || trimmed.contains("FIXME:")
                {
                    items.push(serde_json::json!({
                        "path": note.path,
                        "title": note.title,
                        "line": line_num + 1,
                        "text": trimmed,
                    }));
                }
            }
        }
        let response = serde_json::json!({ "total": items.len(), "items": items });
        serde_json::to_string_pretty(&response)
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))
    }

    async fn read_resource_timeline(&self) -> Result<String, rmcp::ErrorData> {
        let opts = ListOptions {
            created_after: Some("7 days ago".to_string()),
            sort: Some("created-".to_string()),
            limit: Some(self.config.health.max_notes_scan),
            ..Default::default()
        };
        let notes = self
            .zk_runner
            .list_notes(&opts)
            .await
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?;

        let mut day_map: std::collections::BTreeMap<String, Vec<&crate::zk_runner::ZkNote>> =
            std::collections::BTreeMap::new();
        for note in &notes {
            let day = note.created.get(..10).unwrap_or(&note.created).to_string();
            day_map.entry(day).or_default().push(note);
        }

        let groups: Vec<serde_json::Value> = day_map
            .into_iter()
            .rev()
            .map(|(day, day_notes)| {
                let summaries: Vec<serde_json::Value> = day_notes
                    .iter()
                    .take(5)
                    .map(|n| serde_json::json!({"path": n.path, "title": n.title}))
                    .collect();
                serde_json::json!({
                    "key": day,
                    "count": day_notes.len(),
                    "notes": summaries,
                })
            })
            .collect();

        let response = serde_json::json!({
            "period": "this week",
            "total_notes": notes.len(),
            "groups": groups,
        });
        serde_json::to_string_pretty(&response)
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))
    }
}

#[tool_router]
impl ZkMcpServer {
    #[tool(
        name = "search_notes",
        description = "Search notes using full-text search. Supports FTS syntax (OR, NOT). Returns matching notes with title, path, date, and snippet.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    pub async fn search_notes(&self, params: Parameters<SearchParams>) -> Result<String, String> {
        let params = params.0;
        let opts = SearchOptions {
            tag: params.tag,
            created_after: params.created_after,
            created_before: params.created_before,
            limit: Some(params.limit.unwrap_or(self.config.general.default_limit)),
            sort: params.sort,
        };

        let notes = self
            .zk_runner
            .search_notes(&params.query, &opts)
            .await
            .map_err(|e| e.to_string())?;

        serde_json::to_string_pretty(&notes).map_err(|e| e.to_string())
    }

    #[tool(
        name = "read_note",
        description = "Read a note's content including parsed frontmatter (title, tags, metadata) and markdown body. Path is relative to notebook root.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    pub async fn read_note(&self, params: Parameters<ReadNoteParams>) -> Result<String, String> {
        let params = params.0;
        let path = params.path;
        let canonical = self.validate_note_path(&path)?;

        let raw = tokio::fs::read_to_string(&canonical)
            .await
            .map_err(|e| format!("Failed to read note: {}", e))?;

        let parsed = frontmatter::parse_note(&raw);

        let mut response = serde_json::Map::new();
        response.insert("path".to_string(), serde_json::Value::String(path.clone()));

        if let Some(fm) = &parsed.frontmatter {
            let mut fm_obj = serde_json::Map::new();
            if let Some(title) = &fm.title {
                fm_obj.insert(
                    "title".to_string(),
                    serde_json::Value::String(title.clone()),
                );
            }
            if let Some(created) = &fm.created {
                fm_obj.insert(
                    "created".to_string(),
                    serde_json::Value::String(created.clone()),
                );
            }
            if let Some(tags) = &fm.tags {
                fm_obj.insert(
                    "tags".to_string(),
                    serde_json::Value::Array(
                        tags.iter()
                            .map(|t| serde_json::Value::String(t.clone()))
                            .collect(),
                    ),
                );
            }
            response.insert("frontmatter".to_string(), serde_json::Value::Object(fm_obj));
        }

        let content = if parsed.content.len() > self.config.general.max_content_length {
            // Find a valid UTF-8 boundary at or before max_content_length
            let truncate_at = parsed
                .content
                .char_indices()
                .map(|(i, _)| i)
                .take_while(|&i| i <= self.config.general.max_content_length)
                .last()
                .unwrap_or(0);
            let truncated = &parsed.content[..truncate_at];
            format!("{}\n\n[... truncated at {} chars]", truncated, truncate_at)
        } else {
            parsed.content
        };
        response.insert("content".to_string(), serde_json::Value::String(content));

        let include_backlinks = params
            .include_backlinks
            .unwrap_or(self.config.general.auto_backlinks);
        if include_backlinks {
            match self.zk_runner.get_links_to(&path, Some(10)).await {
                Ok(incoming) => {
                    response.insert(
                        "backlinks".to_string(),
                        serde_json::to_value(&incoming).unwrap_or_default(),
                    );
                }
                Err(e) => {
                    tracing::warn!("Failed to fetch backlinks for {}: {}", path, e);
                }
            }
        }

        serde_json::to_string_pretty(&response).map_err(|e| e.to_string())
    }

    #[tool(
        name = "list_notes",
        description = "List notes with optional filters: path, tag, date range, orphan status. Returns title, path, date, and word count.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    pub async fn list_notes(&self, params: Parameters<ListNotesParams>) -> Result<String, String> {
        let params = params.0;
        let opts = ListOptions {
            path: params.path,
            tag: params.tag,
            created_after: params.created_after,
            created_before: params.created_before,
            sort: params.sort,
            limit: Some(params.limit.unwrap_or(self.config.general.default_limit)),
            orphan: params.orphan.unwrap_or(false),
            broken_links: false,
        };

        let notes = self
            .zk_runner
            .list_notes(&opts)
            .await
            .map_err(|e| e.to_string())?;

        serde_json::to_string_pretty(&notes).map_err(|e| e.to_string())
    }

    #[tool(
        name = "create_note",
        description = "Create a new note from the notebook's own zk template, with optional body content and tags. The template supplies the scaffold (frontmatter block where it defines one, the title heading); `content` is the body only, without frontmatter delimiters or a repeated title heading. Tags are processed through the normalization pipeline (lowercase, hyphen-separated) and validated against existing tags, then stored in the frontmatter where the template has one or as `#hashtag`s at the foot of the note where it does not. Adds a new file; it never modifies an existing note.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    pub async fn create_note(
        &self,
        params: Parameters<CreateNoteParams>,
    ) -> Result<String, String> {
        self.ensure_allowed("create_note")?;
        let params = params.0;

        // Process tags through the pipeline
        let tag_result = if let Some(ref input_tags) = params.tags {
            let existing_tags = self
                .zk_runner
                .list_tags(None)
                .await
                .map_err(|e| e.to_string())?;
            let existing: Vec<(String, u32)> = existing_tags
                .into_iter()
                .map(|t| (t.name, t.note_count))
                .collect();
            let pipeline = TagPipeline::new(&self.config.tags, existing);
            Some(pipeline.process(input_tags))
        } else {
            None
        };

        // Create the note via zk CLI
        let created_path = self
            .zk_runner
            .create_note(&params.title, params.group.as_deref())
            .await
            .map_err(|e| e.to_string())?;

        // Write content and tags to the created file. The zk template the
        // file was created from is the authority on structure: a template
        // with a frontmatter block keeps that block (tags merge into it),
        // a template without one never gains one (tags go in as hashtags).
        let abs_path = self.zk_runner.notebook_dir().join(&created_path);
        if params.content.is_some() || tag_result.is_some() {
            let raw = tokio::fs::read_to_string(&abs_path)
                .await
                .map_err(|e| format!("Failed to read created note: {}", e))?;

            let parsed = frontmatter::parse_note(&raw);
            let mut fm = parsed.frontmatter.clone().unwrap_or_default();

            // Only a template that already carries frontmatter records the
            // requested title there; a heading-only template keeps the
            // title in its heading, not in a synthesized block.
            if parsed.frontmatter.is_some() && fm.title.is_none() {
                fm.title = Some(params.title.clone());
            }

            // Merge tags into frontmatter only where the template has one.
            if parsed.frontmatter.is_some()
                && let Some(ref result) = tag_result
            {
                let mut tags = fm.tags.unwrap_or_default();
                tags.extend(result.accepted.clone());
                tags.extend(result.new_tags.clone());
                tags.dedup();
                fm.tags = Some(tags);
            }

            let body_source = match &params.content {
                Some(content) => splice_content(&raw, content),
                None => raw.clone(),
            };

            let output = if parsed.frontmatter.is_some() {
                // Rebuild the block preserving extra fields; the body is
                // already spliced (or the template's own body when no
                // content was given).
                let reparsed = frontmatter::parse_note(&body_source);
                let block = frontmatter::render(&fm);
                frontmatter::assemble(&block, &reparsed.content)
            } else {
                // No frontmatter in the template: keep the file exactly as
                // rendered/spliced, and place tags as hashtags.
                let mut out = body_source;
                if let Some(ref result) = tag_result {
                    let mut merged: Vec<String> = result.accepted.clone();
                    merged.extend(result.new_tags.clone());
                    merged.dedup();
                    out = append_hashtags(&out, &merged);
                }
                out
            };

            tokio::fs::write(&abs_path, &output)
                .await
                .map_err(|e| format!("Failed to write note content: {}", e))?;
        }

        let mut response = serde_json::json!({
            "created_path": created_path,
        });
        if let Some(result) = tag_result {
            response["tags"] = serde_json::to_value(&result).unwrap_or_default();
        }

        serde_json::to_string_pretty(&response).map_err(|e| e.to_string())
    }

    #[tool(
        name = "append_note",
        description = "Append content to an existing note. Content is added after the current note body with a preceding newline. Additive: existing content is kept.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    pub async fn append_note(
        &self,
        params: Parameters<AppendNoteParams>,
    ) -> Result<String, String> {
        self.ensure_allowed("append_note")?;
        let params = params.0;
        let canonical = self.validate_note_path(&params.path)?;

        let mut file = tokio::fs::OpenOptions::new()
            .append(true)
            .open(&canonical)
            .await
            .map_err(|e| format!("Failed to open note for appending: {}", e))?;

        let data = format!("\n{}", params.content);
        file.write_all(data.as_bytes())
            .await
            .map_err(|e| format!("Failed to append to note: {}", e))?;

        let response = serde_json::json!({
            "path": params.path,
            "appended_bytes": data.len(),
        });
        serde_json::to_string_pretty(&response).map_err(|e| e.to_string())
    }

    #[tool(
        name = "get_backlinks",
        description = "Get the link graph for a note: incoming backlinks (notes that link to it) and outgoing links (notes it links to).",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    pub async fn get_backlinks(
        &self,
        params: Parameters<GetBacklinksParams>,
    ) -> Result<String, String> {
        let params = params.0;
        let (incoming, outgoing) = tokio::join!(
            self.zk_runner.get_links_to(&params.path, None),
            self.zk_runner.get_linked_by(&params.path, None),
        );
        let incoming = incoming.map_err(|e| e.to_string())?;
        let outgoing = outgoing.map_err(|e| e.to_string())?;

        let response = serde_json::json!({
            "path": params.path,
            "incoming": incoming,
            "outgoing": outgoing,
            "incoming_count": incoming.len(),
            "outgoing_count": outgoing.len(),
        });

        serde_json::to_string_pretty(&response).map_err(|e| e.to_string())
    }

    #[tool(
        name = "get_recent_notes",
        description = "Get recently created notes. Supports period shortcuts: 'today', 'last 3 days', 'this week', 'this month' (default: 'this week' when period is omitted). Returns notes sorted by creation date (newest first).",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    pub async fn get_recent_notes(
        &self,
        params: Parameters<GetRecentNotesParams>,
    ) -> Result<String, String> {
        let params = params.0;
        let created_after = match params.period.as_deref() {
            Some("today") => "today".to_string(),
            Some("last 3 days") => "3 days ago".to_string(),
            Some("this week") | None => "7 days ago".to_string(),
            Some("this month") => "1 month ago".to_string(),
            Some(other) => other.to_string(),
        };

        let opts = ListOptions {
            created_after: Some(created_after),
            sort: Some("created-".to_string()),
            limit: Some(params.limit.unwrap_or(10)),
            ..Default::default()
        };

        let notes = self
            .zk_runner
            .list_notes(&opts)
            .await
            .map_err(|e| e.to_string())?;

        serde_json::to_string_pretty(&notes).map_err(|e| e.to_string())
    }

    #[tool(
        name = "list_tags",
        description = "List all tags in the knowledge base with their usage counts. Useful for discovering topics and browsing by category.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    pub async fn list_tags(&self, params: Parameters<ListTagsParams>) -> Result<String, String> {
        let params = params.0;
        let tags = self
            .zk_runner
            .list_tags(params.sort.as_deref())
            .await
            .map_err(|e| e.to_string())?;

        let simplified: Vec<serde_json::Value> = tags
            .iter()
            .map(|t| {
                serde_json::json!({
                    "name": t.name,
                    "note_count": t.note_count,
                })
            })
            .collect();

        serde_json::to_string_pretty(&simplified).map_err(|e| e.to_string())
    }

    #[tool(
        name = "tag_stats",
        description = "Get tag statistics: total counts, top tags by usage, and tag co-occurrence analysis (tags that frequently appear together).",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    pub async fn tag_stats(&self, params: Parameters<TagStatsParams>) -> Result<String, String> {
        let params = params.0;
        let top_n = params.top_n.unwrap_or(20);

        let tags = self
            .zk_runner
            .list_tags(Some("note-count"))
            .await
            .map_err(|e| e.to_string())?;

        let top_tags: Vec<serde_json::Value> = tags
            .iter()
            .take(top_n)
            .map(|t| {
                serde_json::json!({
                    "tag": t.name,
                    "count": t.note_count,
                })
            })
            .collect();

        // Co-occurrence analysis: find tag pairs that appear together
        let all_notes = self
            .zk_runner
            .list_notes(&ListOptions {
                limit: Some(self.config.health.max_notes_scan),
                ..Default::default()
            })
            .await
            .map_err(|e| e.to_string())?;

        let total_notes = all_notes.len();
        let mut co_occurrence: std::collections::HashMap<(String, String), u32> =
            std::collections::HashMap::new();

        for note in &all_notes {
            let note_tags = &note.tags;
            for i in 0..note_tags.len() {
                for j in (i + 1)..note_tags.len() {
                    let (a, b) = if note_tags[i] < note_tags[j] {
                        (note_tags[i].clone(), note_tags[j].clone())
                    } else {
                        (note_tags[j].clone(), note_tags[i].clone())
                    };
                    *co_occurrence.entry((a, b)).or_insert(0) += 1;
                }
            }
        }

        let mut co_pairs: Vec<_> = co_occurrence.into_iter().collect();
        co_pairs.sort_by_key(|a| std::cmp::Reverse(a.1));
        let co_pairs: Vec<serde_json::Value> = co_pairs
            .into_iter()
            .take(20)
            .map(|((a, b), count)| {
                serde_json::json!({
                    "tag_a": a,
                    "tag_b": b,
                    "count": count,
                })
            })
            .collect();

        let response = serde_json::json!({
            "total_notes": total_notes,
            "total_tags": tags.len(),
            "top_tags": top_tags,
            "co_occurrence": co_pairs,
        });

        serde_json::to_string_pretty(&response).map_err(|e| e.to_string())
    }

    #[tool(
        name = "find_related_context",
        description = "Find notes related to given keywords (project names, technologies, etc.). Returns notes ranked by relevance score based on keyword matches.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    pub async fn find_related_context(
        &self,
        params: Parameters<FindRelatedContextParams>,
    ) -> Result<String, String> {
        let params = params.0;
        let limit = params.limit.unwrap_or(10);

        if params.keywords.is_empty() {
            return Err("At least one keyword is required".to_string());
        }

        let query = params.keywords.join(" OR ");
        let opts = SearchOptions {
            limit: Some(limit * 2), // fetch extra for scoring
            sort: Some("created-".to_string()),
            ..Default::default()
        };

        let notes = self
            .zk_runner
            .search_notes(&query, &opts)
            .await
            .map_err(|e| e.to_string())?;

        // Score by keyword match count (title, snippet, and tags)
        let keywords_lower: Vec<String> =
            params.keywords.iter().map(|k| k.to_lowercase()).collect();
        let mut scored: Vec<(serde_json::Value, usize)> = notes
            .into_iter()
            .map(|note| {
                let tags_str = note.tags.join(" ");
                let text = format!("{} {} {}", note.title, note.snippet, tags_str).to_lowercase();
                let matching: Vec<&String> = keywords_lower
                    .iter()
                    .filter(|k| text.contains(k.as_str()))
                    .collect();
                let score = matching.len();
                let value = serde_json::json!({
                    "path": note.path,
                    "title": note.title,
                    "created": note.created,
                    "relevance_score": score,
                    "matching_keywords": matching,
                    "snippet": note.snippet,
                });
                (value, score)
            })
            .collect();

        scored.sort_by_key(|a| std::cmp::Reverse(a.1));
        let results: Vec<serde_json::Value> =
            scored.into_iter().take(limit).map(|(v, _)| v).collect();

        serde_json::to_string_pretty(&results).map_err(|e| e.to_string())
    }

    #[tool(
        name = "notebook_health",
        description = "Run health checks on the notebook. Available checks: 'stubs' (short notes < threshold words), 'orphans' (no links), 'tagless' (no tags), 'broken_links' (notes containing links to missing notes). Returns issues grouped by check type.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    pub async fn notebook_health(
        &self,
        params: Parameters<NotebookHealthParams>,
    ) -> Result<String, String> {
        let params = params.0;
        let limit = params.limit.unwrap_or(20);
        let checks: Vec<String> = params.checks.unwrap_or_else(|| {
            vec![
                "stubs".to_string(),
                "orphans".to_string(),
                "tagless".to_string(),
                "broken_links".to_string(),
            ]
        });

        let mut response = serde_json::Map::new();

        let run_stubs = checks.iter().any(|c| c == "stubs");
        let run_orphans = checks.iter().any(|c| c == "orphans");
        let run_tagless = checks.iter().any(|c| c == "tagless");
        let run_broken_links = checks.iter().any(|c| c == "broken_links");

        // Fetch all notes for stubs/tagless checks (shared query)
        let all_notes = if run_stubs || run_tagless {
            let opts = ListOptions {
                sort: Some("word-count".to_string()),
                limit: Some(self.config.health.max_notes_scan),
                ..Default::default()
            };
            self.zk_runner
                .list_notes(&opts)
                .await
                .map_err(|e| e.to_string())?
        } else {
            vec![]
        };

        if run_stubs {
            let threshold = self.config.health.stub_threshold_words;
            let stubs: Vec<&_> = all_notes
                .iter()
                .filter(|n| n.word_count < threshold)
                .take(limit)
                .collect();
            response.insert(
                "stubs".to_string(),
                serde_json::to_value(&stubs).unwrap_or_default(),
            );
        }

        if run_orphans {
            let opts = ListOptions {
                orphan: true,
                limit: Some(limit),
                ..Default::default()
            };
            let orphans = self
                .zk_runner
                .list_notes(&opts)
                .await
                .map_err(|e| e.to_string())?;
            response.insert(
                "orphans".to_string(),
                serde_json::to_value(&orphans).unwrap_or_default(),
            );
        }

        if run_tagless {
            let tagless: Vec<&_> = all_notes
                .iter()
                .filter(|n| n.tags.is_empty())
                .take(limit)
                .collect();
            response.insert(
                "tagless".to_string(),
                serde_json::to_value(&tagless).unwrap_or_default(),
            );
        }

        if run_broken_links {
            let opts = ListOptions {
                broken_links: true,
                limit: Some(limit),
                ..Default::default()
            };
            let broken = self
                .zk_runner
                .list_notes(&opts)
                .await
                .map_err(|e| e.to_string())?;
            response.insert(
                "broken_links".to_string(),
                serde_json::to_value(&broken).unwrap_or_default(),
            );
        }

        serde_json::to_string_pretty(&response).map_err(|e| e.to_string())
    }

    #[tool(
        name = "update_note",
        description = "Update an existing note's body. By default, any YAML frontmatter the note already has is kept unchanged and only the body is replaced; a note without frontmatter stays without one. Set preserve_frontmatter to false to overwrite the entire file with the content as given. Destructive: the previous body or file is replaced, not kept.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn update_note(
        &self,
        params: Parameters<UpdateNoteParams>,
    ) -> Result<String, String> {
        self.ensure_allowed("update_note")?;
        let params = params.0;
        let canonical = self.validate_note_path(&params.path)?;
        let preserve = params.preserve_frontmatter.unwrap_or(true);

        let output = if preserve {
            let raw = tokio::fs::read_to_string(&canonical)
                .await
                .map_err(|e| format!("Failed to read note: {}", e))?;
            let parsed = frontmatter::parse_note(&raw);

            if let Some(fm) = &parsed.frontmatter {
                // Keep the note's own frontmatter block; replace only the body.
                let block = frontmatter::render(fm);
                if params.content.is_empty() {
                    block
                } else {
                    frontmatter::assemble(&block, &params.content)
                }
            } else if let Some(heading) = frontmatter::heading_title(&parsed.content) {
                // Frontmatter-free notes carry the title as the opening
                // heading (the zk template renders it). Keep that heading
                // and replace only what follows it, so an update does not
                // strip the note's title. A duplicate H1 in the new
                // content is dropped.
                let mut out = format!("# {}\n", heading);
                let body = strip_leading_h1(&params.content);
                if !body.trim().is_empty() {
                    out.push('\n');
                    out.push_str(body);
                }
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                out
            } else {
                // No frontmatter and no leading heading — just write the
                // new content.
                let mut out = params.content.clone();
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                out
            }
        } else {
            let mut out = params.content.clone();
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out
        };

        let bytes_written = output.len();
        tokio::fs::write(&canonical, &output)
            .await
            .map_err(|e| format!("Failed to write note: {}", e))?;

        let response = serde_json::json!({
            "path": params.path,
            "bytes_written": bytes_written,
        });
        serde_json::to_string_pretty(&response).map_err(|e| e.to_string())
    }

    #[tool(
        name = "delete_note",
        description = "Delete a note from the notebook. Requires confirm=true as a safety mechanism. Returns backlink information so the caller can update referencing notes. Destructive: the file is removed and cannot be recovered through this server.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn delete_note(
        &self,
        params: Parameters<DeleteNoteParams>,
    ) -> Result<String, String> {
        self.ensure_allowed("delete_note")?;
        let params = params.0;

        if !params.confirm {
            return Err(
                "Deletion requires confirm=true. This is a destructive operation.".to_string(),
            );
        }

        let canonical = self.validate_note_path(&params.path)?;

        // Check for backlinks before deletion
        let backlink_sources: Vec<crate::zk_runner::ZkNote> = self
            .zk_runner
            .get_links_to(&params.path, None)
            .await
            .unwrap_or_default();
        let had_backlinks = !backlink_sources.is_empty();

        tokio::fs::remove_file(&canonical)
            .await
            .map_err(|e| format!("Failed to delete note: {}", e))?;

        let response = serde_json::json!({
            "path": params.path,
            "deleted": true,
            "had_backlinks": had_backlinks,
            "backlink_sources": backlink_sources,
        });
        serde_json::to_string_pretty(&response).map_err(|e| e.to_string())
    }

    #[tool(
        name = "update_frontmatter",
        description = "Atomically update a note's YAML frontmatter (set/delete fields, add/remove tags through the normalization pipeline); the note body is preserved. On a note that has no frontmatter block, no block is ever created: add_tags/remove_tags instead add or remove `#hashtag`s at the foot of the note, and set/delete fields are ignored. Destructive: set and delete replace or remove existing frontmatter fields.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn update_frontmatter(
        &self,
        params: Parameters<UpdateFrontmatterParams>,
    ) -> Result<String, String> {
        self.ensure_allowed("update_frontmatter")?;
        let params = params.0;
        let canonical = self.validate_note_path(&params.path)?;

        let raw = tokio::fs::read_to_string(&canonical)
            .await
            .map_err(|e| format!("Failed to read note: {}", e))?;
        let parsed = frontmatter::parse_note(&raw);
        let mut fm = parsed.frontmatter.clone().unwrap_or_default();

        // Process add_tags through TagPipeline
        let tag_result = if let Some(ref add_tags) = params.add_tags {
            let existing_tags = self
                .zk_runner
                .list_tags(None)
                .await
                .map_err(|e| e.to_string())?;
            let existing: Vec<(String, u32)> = existing_tags
                .into_iter()
                .map(|t| (t.name, t.note_count))
                .collect();
            let pipeline = TagPipeline::new(&self.config.tags, existing);
            Some(pipeline.process(add_tags))
        } else {
            None
        };

        // Apply tag changes
        let mut tags = fm.tags.unwrap_or_default();
        if let Some(ref result) = tag_result {
            tags.extend(result.accepted.clone());
            tags.extend(result.new_tags.clone());
        }
        if let Some(ref remove) = params.remove_tags {
            tags.retain(|t| !remove.contains(t));
        }
        tags.dedup();
        fm.tags = if tags.is_empty() { None } else { Some(tags) };

        // Apply set fields
        if let Some(ref set_fields) = params.set {
            for (key, value) in set_fields {
                // Skip known frontmatter fields that have dedicated handling
                match key.as_str() {
                    "tags" => continue, // use add_tags/remove_tags instead
                    "title" => {
                        if let Some(s) = value.as_str() {
                            fm.title = Some(s.to_string());
                        }
                        continue;
                    }
                    "created" => {
                        if let Some(s) = value.as_str() {
                            fm.created = Some(s.to_string());
                        }
                        continue;
                    }
                    _ => {}
                }
                let yaml_value = json_to_yaml(value);
                fm.extra.insert(key.clone(), yaml_value);
            }
        }

        // Apply delete fields
        if let Some(ref delete_keys) = params.delete {
            for key in delete_keys {
                match key.as_str() {
                    "title" => fm.title = None,
                    "created" => fm.created = None,
                    "tags" => fm.tags = None,
                    _ => {
                        fm.extra.remove(key);
                    }
                }
            }
        }

        // Rebuild: keep the note's own structure. A note with no
        // frontmatter stays without one — only the tag foot-line changes.
        let output = if parsed.frontmatter.is_some() {
            let block = frontmatter::render(&fm);
            frontmatter::assemble(&block, &parsed.content)
        } else {
            let mut out = parsed.content.clone();
            if let Some(ref result) = tag_result {
                let mut merged: Vec<String> = fm.tags.clone().unwrap_or_default();
                merged.extend(result.accepted.clone());
                merged.extend(result.new_tags.clone());
                merged.dedup();
                out = append_hashtags(&out, &merged);
            }
            if let Some(ref remove) = params.remove_tags {
                for tag in remove {
                    out = remove_hashtag(&out, tag);
                }
            }
            if !out.ends_with('\n') && !out.is_empty() {
                out.push('\n');
            }
            out
        };

        tokio::fs::write(&canonical, &output)
            .await
            .map_err(|e| format!("Failed to write note: {}", e))?;

        // Build response with updated frontmatter
        let mut response = serde_json::json!({
            "path": params.path,
            "frontmatter": {
                "title": fm.title,
                "created": fm.created,
                "tags": fm.tags,
            },
        });
        if let Some(result) = tag_result {
            response["tag_pipeline_result"] = serde_json::to_value(&result).unwrap_or_default();
        }

        serde_json::to_string_pretty(&response).map_err(|e| e.to_string())
    }

    #[tool(
        name = "move_note",
        description = "Move or rename a note within the notebook. Returns backlink information for notes that may need their links updated. Destructive: the note leaves its old path, so links to the old path break.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn move_note(&self, params: Parameters<MoveNoteParams>) -> Result<String, String> {
        self.ensure_allowed("move_note")?;
        let params = params.0;
        let canonical_src = self.validate_note_path(&params.path)?;

        // Verify new_path stays within notebook
        let abs_new = self.zk_runner.notebook_dir().join(&params.new_path);
        let notebook_canonical = self
            .zk_runner
            .notebook_dir()
            .canonicalize()
            .map_err(|e| format!("Failed to resolve notebook dir: {}", e))?;

        // Check that the new path would be inside the notebook
        // (we can't canonicalize it yet since it doesn't exist, so check the parent)
        if let Some(parent) = abs_new.parent() {
            if !parent.exists() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|e| format!("Failed to create directory: {}", e))?;
            }
            let parent_canonical = parent
                .canonicalize()
                .map_err(|e| format!("Failed to resolve destination: {}", e))?;
            if !parent_canonical.starts_with(&notebook_canonical) {
                return Err(format!(
                    "Destination path traversal not allowed: {}",
                    params.new_path
                ));
            }
        }

        // Check destination doesn't already exist
        if abs_new.exists() {
            return Err(format!("Destination already exists: {}", params.new_path));
        }

        // Check backlinks before moving
        let backlink_sources: Vec<crate::zk_runner::ZkNote> = self
            .zk_runner
            .get_links_to(&params.path, None)
            .await
            .unwrap_or_default();
        let had_backlinks = !backlink_sources.is_empty();

        tokio::fs::rename(&canonical_src, &abs_new)
            .await
            .map_err(|e| format!("Failed to move note: {}", e))?;

        let response = serde_json::json!({
            "old_path": params.path,
            "new_path": params.new_path,
            "had_backlinks": had_backlinks,
            "backlink_sources": backlink_sources,
        });
        serde_json::to_string_pretty(&response).map_err(|e| e.to_string())
    }

    #[tool(
        name = "batch_read_notes",
        description = "Read multiple notes at once. Returns an array of note contents with parsed frontmatter. More efficient than calling read_note multiple times.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    pub async fn batch_read_notes(
        &self,
        params: Parameters<BatchReadNotesParams>,
    ) -> Result<String, String> {
        let params = params.0;
        let include_backlinks = params.include_backlinks.unwrap_or(false);

        let futures: Vec<_> = params
            .paths
            .iter()
            .map(|path| self.read_single_note(path, include_backlinks))
            .collect();

        let results = futures::future::join_all(futures).await;

        let notes: Vec<serde_json::Value> = params
            .paths
            .iter()
            .zip(results)
            .map(|(path, result)| match result {
                Ok(value) => value,
                Err(e) => serde_json::json!({
                    "path": path,
                    "error": e,
                }),
            })
            .collect();

        serde_json::to_string_pretty(&notes).map_err(|e| e.to_string())
    }

    #[tool(
        name = "list_directories",
        description = "List the directory structure of the notebook. Useful for understanding how notes are organized (e.g., journal/, notes/, projects/).",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    pub async fn list_directories(
        &self,
        params: Parameters<ListDirectoriesParams>,
    ) -> Result<String, String> {
        let params = params.0;
        let depth = params.depth.unwrap_or(1);
        let base = if let Some(ref p) = params.path {
            self.zk_runner.notebook_dir().join(p)
        } else {
            self.zk_runner.notebook_dir().to_path_buf()
        };

        // Validate path is within notebook
        let canonical = base
            .canonicalize()
            .map_err(|e| format!("Failed to resolve path: {}", e))?;
        let notebook_canonical = self
            .zk_runner
            .notebook_dir()
            .canonicalize()
            .map_err(|e| format!("Failed to resolve notebook dir: {}", e))?;
        if !canonical.starts_with(&notebook_canonical) {
            return Err("Path traversal not allowed".to_string());
        }

        let entries = list_dir_recursive(&canonical, &notebook_canonical, depth).await?;
        serde_json::to_string_pretty(&entries).map_err(|e| e.to_string())
    }

    #[tool(
        name = "note_templates",
        description = "Get a structured markdown template for a specific note type. Available types: journal, decision-record, til, meeting, bug-report.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    pub async fn note_templates(
        &self,
        params: Parameters<NoteTemplatesParams>,
    ) -> Result<String, String> {
        let params = params.0;
        let content = match params.template_type.as_str() {
            "journal" => "## 作業内容\n\n- \n\n## 得られた知見\n\n- \n\n## 未完了事項\n\n- ",
            "decision-record" => {
                "## 背景\n\n\n\n## 選択肢\n\n1. \n2. \n\n## 決定\n\n\n\n## 理由\n\n"
            }
            "til" => "## 学んだこと\n\n\n\n## コンテキスト\n\n\n\n## 参考\n\n- ",
            "meeting" => {
                "## 参加者\n\n- \n\n## アジェンダ\n\n1. \n\n## 決定事項\n\n- \n\n## アクションアイテム\n\n- [ ] "
            }
            "bug-report" => "## 症状\n\n\n\n## 再現手順\n\n1. \n\n## 原因\n\n\n\n## 対応\n\n",
            other => {
                return Err(format!(
                    "Unknown template type: {}. Available: journal, decision-record, til, meeting, bug-report",
                    other
                ));
            }
        };

        let response = serde_json::json!({
            "template_type": params.template_type,
            "content": content,
        });
        serde_json::to_string_pretty(&response).map_err(|e| e.to_string())
    }

    #[tool(
        name = "extract_todos",
        description = "Extract TODO items across the notebook. Finds unchecked checkboxes (- [ ]), TODO:, FIXME:, and HACK: markers. Returns items with source note path and line content.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    pub async fn extract_todos(
        &self,
        params: Parameters<ExtractTodosParams>,
    ) -> Result<String, String> {
        let params = params.0;
        let include_done = params.include_done.unwrap_or(false);
        let limit = params.limit.unwrap_or(50);

        let opts = ListOptions {
            path: params.path,
            limit: Some(self.config.health.max_notes_scan),
            sort: Some("created-".to_string()),
            ..Default::default()
        };
        let notes = self
            .zk_runner
            .list_notes(&opts)
            .await
            .map_err(|e| e.to_string())?;

        let mut items = Vec::new();
        for note in &notes {
            if items.len() >= limit {
                break;
            }
            let abs_path = self.zk_runner.notebook_dir().join(&note.path);
            let content = match tokio::fs::read_to_string(&abs_path).await {
                Ok(c) => c,
                Err(_) => continue,
            };

            for (line_num, line) in content.lines().enumerate() {
                if items.len() >= limit {
                    break;
                }
                let trimmed = line.trim();
                let (is_todo, done) = if trimmed.starts_with("- [ ] ") {
                    (true, false)
                } else if trimmed.starts_with("- [x] ") || trimmed.starts_with("- [X] ") {
                    (true, true)
                } else if trimmed.contains("TODO:")
                    || trimmed.contains("FIXME:")
                    || trimmed.contains("HACK:")
                {
                    (true, false)
                } else {
                    (false, false)
                };

                if is_todo && (include_done || !done) {
                    items.push(serde_json::json!({
                        "path": note.path,
                        "title": note.title,
                        "line": line_num + 1,
                        "text": trimmed,
                        "done": done,
                    }));
                }
            }
        }

        let response = serde_json::json!({
            "total": items.len(),
            "items": items,
        });
        serde_json::to_string_pretty(&response).map_err(|e| e.to_string())
    }

    #[tool(
        name = "suggest_links",
        description = "Suggest notes that could be linked from the given note, based on shared keywords and tags. Excludes already-linked notes.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    pub async fn suggest_links(
        &self,
        params: Parameters<SuggestLinksParams>,
    ) -> Result<String, String> {
        let params = params.0;
        let limit = params.limit.unwrap_or(5);
        let canonical = self.validate_note_path(&params.path)?;

        // Read the note content
        let raw = tokio::fs::read_to_string(&canonical)
            .await
            .map_err(|e| format!("Failed to read note: {}", e))?;
        let parsed = frontmatter::parse_note(&raw);

        // Extract keywords from title + tags + content. Frontmatter-free
        // notes carry their title as the opening heading.
        let title = parsed
            .frontmatter
            .as_ref()
            .and_then(|f| f.title.clone())
            .or_else(|| frontmatter::heading_title(&parsed.content).map(String::from))
            .unwrap_or_default();
        let tags = parsed
            .frontmatter
            .as_ref()
            .and_then(|f| f.tags.clone())
            .unwrap_or_default();

        let mut keywords: Vec<String> = Vec::new();
        keywords.extend(extract_keywords_from_text(&title, 5));
        keywords.extend(tags.clone());
        keywords.extend(extract_keywords_from_text(&parsed.content, 5));
        keywords.sort();
        keywords.dedup();

        if keywords.is_empty() {
            let response = serde_json::json!({
                "path": params.path,
                "suggestions": [],
            });
            return serde_json::to_string_pretty(&response).map_err(|e| e.to_string());
        }

        // Search for related notes
        let query = keywords
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join(" OR ");
        let opts = crate::zk_runner::SearchOptions {
            limit: Some(limit * 3),
            sort: Some("created-".to_string()),
            ..Default::default()
        };
        let candidates = self
            .zk_runner
            .search_notes(&query, &opts)
            .await
            .map_err(|e| e.to_string())?;

        // Get existing outgoing links to exclude
        let outgoing: Vec<String> = self
            .zk_runner
            .get_linked_by(&params.path, None)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|n| n.path)
            .collect();

        // Score and filter. Candidates come from an OR search over the
        // full note (title, body, tags), so score against title, tags and
        // snippet alike, and drop anything that matches nothing.
        let keywords_lower: Vec<String> = keywords.iter().map(|k| k.to_lowercase()).collect();
        let mut scored: Vec<serde_json::Value> = candidates
            .into_iter()
            .filter(|n| n.path != params.path && !outgoing.contains(&n.path))
            .filter_map(|note| {
                let text = format!("{} {} {}", note.title, note.tags.join(" "), note.snippet)
                    .to_lowercase();
                let score: usize = keywords_lower
                    .iter()
                    .filter(|k| text.contains(k.as_str()))
                    .count();
                let shared: Vec<String> = tags
                    .iter()
                    .filter(|t| note.tags.contains(t))
                    .cloned()
                    .collect();
                let total = score + shared.len();
                if total == 0 {
                    return None;
                }
                Some(serde_json::json!({
                    "path": note.path,
                    "title": note.title,
                    "relevance_score": total,
                    "shared_tags": shared,
                }))
            })
            .collect();

        scored.sort_by(|a, b| {
            b["relevance_score"]
                .as_u64()
                .cmp(&a["relevance_score"].as_u64())
        });
        scored.truncate(limit);

        let response = serde_json::json!({
            "path": params.path,
            "suggestions": scored,
        });
        serde_json::to_string_pretty(&response).map_err(|e| e.to_string())
    }

    #[tool(
        name = "find_duplicates",
        description = "Find duplicate or similar notes based on title similarity (Jaro-Winkler) and shared tags. Specify a path to find duplicates of a specific note, or omit to scan the entire notebook.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    pub async fn find_duplicates(
        &self,
        params: Parameters<FindDuplicatesParams>,
    ) -> Result<String, String> {
        let params = params.0;
        let threshold = params.threshold.unwrap_or(0.7);
        let limit = params.limit.unwrap_or(10);

        if let Some(ref path) = params.path {
            // Find duplicates for a specific note
            let canonical = self.validate_note_path(path)?;
            let raw = tokio::fs::read_to_string(&canonical)
                .await
                .map_err(|e| format!("Failed to read note: {}", e))?;
            let parsed = frontmatter::parse_note(&raw);
            let title = parsed
                .frontmatter
                .as_ref()
                .and_then(|f| f.title.clone())
                .or_else(|| frontmatter::heading_title(&parsed.content).map(String::from))
                .unwrap_or_default();
            let tags = parsed
                .frontmatter
                .as_ref()
                .and_then(|f| f.tags.clone())
                .unwrap_or_default();

            // Search by title keywords
            let keywords = extract_keywords_from_text(&title, 5);
            if keywords.is_empty() {
                let response = serde_json::json!({ "pairs": [] });
                return serde_json::to_string_pretty(&response).map_err(|e| e.to_string());
            }

            let query = keywords.join(" OR ");
            let opts = crate::zk_runner::SearchOptions {
                limit: Some(limit * 3),
                ..Default::default()
            };
            let candidates = self
                .zk_runner
                .search_notes(&query, &opts)
                .await
                .map_err(|e| e.to_string())?;

            let mut pairs: Vec<serde_json::Value> = candidates
                .into_iter()
                .filter(|n| n.path != *path)
                .filter_map(|note| {
                    let sim =
                        strsim::jaro_winkler(&title.to_lowercase(), &note.title.to_lowercase());
                    if sim >= threshold {
                        let shared: Vec<String> = tags
                            .iter()
                            .filter(|t| note.tags.contains(t))
                            .cloned()
                            .collect();
                        Some(serde_json::json!({
                            "note_a": { "path": path, "title": title },
                            "note_b": { "path": note.path, "title": note.title },
                            "similarity": (sim * 100.0).round() / 100.0,
                            "shared_tags": shared,
                        }))
                    } else {
                        None
                    }
                })
                .collect();
            pairs.sort_by(|a, b| {
                b["similarity"]
                    .as_f64()
                    .partial_cmp(&a["similarity"].as_f64())
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            pairs.truncate(limit);

            let response = serde_json::json!({ "pairs": pairs });
            serde_json::to_string_pretty(&response).map_err(|e| e.to_string())
        } else {
            // Full scan: pairwise title comparison
            let opts = ListOptions {
                limit: Some(self.config.health.max_notes_scan),
                ..Default::default()
            };
            let notes = self
                .zk_runner
                .list_notes(&opts)
                .await
                .map_err(|e| e.to_string())?;

            let mut pairs: Vec<serde_json::Value> = Vec::new();
            for i in 0..notes.len() {
                if pairs.len() >= limit {
                    break;
                }
                for j in (i + 1)..notes.len() {
                    if pairs.len() >= limit {
                        break;
                    }
                    let sim = strsim::jaro_winkler(
                        &notes[i].title.to_lowercase(),
                        &notes[j].title.to_lowercase(),
                    );
                    if sim >= threshold {
                        let shared: Vec<String> = notes[i]
                            .tags
                            .iter()
                            .filter(|t| notes[j].tags.contains(t))
                            .cloned()
                            .collect();
                        pairs.push(serde_json::json!({
                            "note_a": { "path": notes[i].path, "title": notes[i].title },
                            "note_b": { "path": notes[j].path, "title": notes[j].title },
                            "similarity": (sim * 100.0).round() / 100.0,
                            "shared_tags": shared,
                        }));
                    }
                }
            }
            pairs.sort_by(|a, b| {
                b["similarity"]
                    .as_f64()
                    .partial_cmp(&a["similarity"].as_f64())
                    .unwrap_or(std::cmp::Ordering::Equal)
            });

            let response = serde_json::json!({ "pairs": pairs });
            serde_json::to_string_pretty(&response).map_err(|e| e.to_string())
        }
    }

    #[tool(
        name = "notebook_timeline",
        description = "Get a timeline view of notebook activity grouped by day or tag. Shows note counts, top tags, and note summaries per group.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    pub async fn notebook_timeline(
        &self,
        params: Parameters<NotebookTimelineParams>,
    ) -> Result<String, String> {
        let params = params.0;
        let group_by = params.group_by.as_deref().unwrap_or("day");
        let created_after = match params.period.as_deref() {
            Some("today") => "today".to_string(),
            Some("this week") | None => "7 days ago".to_string(),
            Some("this month") => "1 month ago".to_string(),
            Some(other) => other.to_string(),
        };

        let opts = ListOptions {
            created_after: Some(created_after),
            sort: Some("created-".to_string()),
            limit: Some(self.config.health.max_notes_scan),
            ..Default::default()
        };
        let notes = self
            .zk_runner
            .list_notes(&opts)
            .await
            .map_err(|e| e.to_string())?;

        let total_notes = notes.len();
        let groups = if group_by == "tag" {
            // Group by tag
            let mut tag_map: std::collections::HashMap<String, Vec<&crate::zk_runner::ZkNote>> =
                std::collections::HashMap::new();
            for note in &notes {
                if note.tags.is_empty() {
                    tag_map
                        .entry("(untagged)".to_string())
                        .or_default()
                        .push(note);
                } else {
                    for tag in &note.tags {
                        tag_map.entry(tag.clone()).or_default().push(note);
                    }
                }
            }
            let mut groups: Vec<(String, Vec<&crate::zk_runner::ZkNote>)> =
                tag_map.into_iter().collect();
            groups.sort_by_key(|a| std::cmp::Reverse(a.1.len()));

            groups
                .into_iter()
                .map(|(tag, notes)| {
                    let note_summaries: Vec<serde_json::Value> = notes
                        .iter()
                        .take(5)
                        .map(|n| serde_json::json!({"path": n.path, "title": n.title}))
                        .collect();
                    serde_json::json!({
                        "key": tag,
                        "count": notes.len(),
                        "notes": note_summaries,
                    })
                })
                .collect::<Vec<_>>()
        } else {
            // Group by day
            let mut day_map: std::collections::BTreeMap<String, Vec<&crate::zk_runner::ZkNote>> =
                std::collections::BTreeMap::new();
            for note in &notes {
                let day = note.created.get(..10).unwrap_or(&note.created).to_string();
                day_map.entry(day).or_default().push(note);
            }

            day_map
                .into_iter()
                .rev()
                .map(|(day, notes)| {
                    let mut tag_counts: std::collections::HashMap<&str, usize> =
                        std::collections::HashMap::new();
                    for note in &notes {
                        for tag in &note.tags {
                            *tag_counts.entry(tag.as_str()).or_insert(0) += 1;
                        }
                    }
                    let mut top_tags: Vec<(&str, usize)> = tag_counts.into_iter().collect();
                    top_tags.sort_by_key(|a| std::cmp::Reverse(a.1));
                    let top_tags: Vec<&str> = top_tags.iter().take(3).map(|(t, _)| *t).collect();

                    let note_summaries: Vec<serde_json::Value> = notes
                        .iter()
                        .take(5)
                        .map(|n| serde_json::json!({"path": n.path, "title": n.title}))
                        .collect();
                    serde_json::json!({
                        "key": day,
                        "count": notes.len(),
                        "notes": note_summaries,
                        "top_tags": top_tags,
                    })
                })
                .collect::<Vec<_>>()
        };

        let response = serde_json::json!({
            "period": params.period.as_deref().unwrap_or("this week"),
            "total_notes": total_notes,
            "groups": groups,
        });
        serde_json::to_string_pretty(&response).map_err(|e| e.to_string())
    }

    #[tool(
        name = "smart_create_note",
        description = "Create a note with automatic tag suggestions, duplicate detection, and related note discovery. A smarter version of create_note that provides rich feedback. Adds a new file; it never modifies an existing note.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    pub async fn smart_create_note(
        &self,
        params: Parameters<SmartCreateNoteParams>,
    ) -> Result<String, String> {
        self.ensure_allowed("smart_create_note")?;
        let params = params.0;
        let auto_tag = params.auto_tag.unwrap_or(true);
        let find_related = params.find_related.unwrap_or(true);
        let check_duplicates = params.check_duplicates.unwrap_or(true);

        // Step 1: Check for duplicates
        let duplicates = if check_duplicates {
            let keywords = extract_keywords_from_text(&params.title, 5);
            if !keywords.is_empty() {
                let query = keywords.join(" OR ");
                let opts = crate::zk_runner::SearchOptions {
                    limit: Some(10),
                    ..Default::default()
                };
                let candidates = self
                    .zk_runner
                    .search_notes(&query, &opts)
                    .await
                    .unwrap_or_default();
                candidates
                    .into_iter()
                    .filter_map(|note| {
                        let sim = strsim::jaro_winkler(
                            &params.title.to_lowercase(),
                            &note.title.to_lowercase(),
                        );
                        if sim >= 0.7 {
                            Some(serde_json::json!({
                                "path": note.path,
                                "title": note.title,
                                "similarity": (sim * 100.0).round() / 100.0,
                            }))
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>()
            } else {
                vec![]
            }
        } else {
            vec![]
        };

        // Step 2: Auto-tag suggestions
        let suggested_tags = if auto_tag {
            let existing_tags = self.zk_runner.list_tags(None).await.unwrap_or_default();
            let text = format!("{} {}", params.title, params.content).to_lowercase();
            let mut suggestions: Vec<(String, f64)> = existing_tags
                .iter()
                .filter_map(|tag| {
                    let score = score_tag_relevance(&text, &tag.name);
                    if score > 0.0 {
                        Some((tag.name.clone(), score))
                    } else {
                        None
                    }
                })
                .collect();
            suggestions.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            suggestions
                .into_iter()
                .take(5)
                .map(|(name, _)| name)
                .collect::<Vec<_>>()
        } else {
            vec![]
        };

        // Step 3: Process explicit tags through pipeline
        let tag_result = if let Some(ref input_tags) = params.tags {
            let existing_tags = self
                .zk_runner
                .list_tags(None)
                .await
                .map_err(|e| e.to_string())?;
            let existing: Vec<(String, u32)> = existing_tags
                .into_iter()
                .map(|t| (t.name, t.note_count))
                .collect();
            let pipeline = TagPipeline::new(&self.config.tags, existing);
            Some(pipeline.process(input_tags))
        } else {
            None
        };

        // Step 4: Create the note
        let created_path = self
            .zk_runner
            .create_note(&params.title, params.group.as_deref())
            .await
            .map_err(|e| e.to_string())?;

        let abs_path = self.zk_runner.notebook_dir().join(&created_path);
        let raw = tokio::fs::read_to_string(&abs_path)
            .await
            .map_err(|e| format!("Failed to read created note: {}", e))?;
        let parsed_fm = frontmatter::parse_note(&raw);
        let mut fm = parsed_fm.frontmatter.clone().unwrap_or_default();

        // Same template authority as create_note: record the title and
        // merge tags into frontmatter only where the template has one.
        if parsed_fm.frontmatter.is_some() && fm.title.is_none() {
            fm.title = Some(params.title.clone());
        }
        if parsed_fm.frontmatter.is_some()
            && let Some(ref result) = tag_result
        {
            let mut tags = fm.tags.unwrap_or_default();
            tags.extend(result.accepted.clone());
            tags.extend(result.new_tags.clone());
            tags.dedup();
            fm.tags = Some(tags);
        }

        let body_source = splice_content(&raw, &params.content);
        let output = if parsed_fm.frontmatter.is_some() {
            let reparsed = frontmatter::parse_note(&body_source);
            let block = frontmatter::render(&fm);
            frontmatter::assemble(&block, &reparsed.content)
        } else {
            let mut out = body_source;
            if let Some(ref result) = tag_result {
                let mut merged: Vec<String> = result.accepted.clone();
                merged.extend(result.new_tags.clone());
                merged.dedup();
                out = append_hashtags(&out, &merged);
            }
            out
        };

        tokio::fs::write(&abs_path, &output)
            .await
            .map_err(|e| format!("Failed to write note content: {}", e))?;

        // Step 5: Find related notes
        let (related_notes, suggested_links) = if find_related {
            let keywords = extract_keywords_from_text(&params.title, 5);
            let content_kw = extract_keywords_from_text(&params.content, 5);
            let mut all_kw = keywords;
            all_kw.extend(content_kw);
            all_kw.sort();
            all_kw.dedup();

            if !all_kw.is_empty() {
                let query = all_kw
                    .iter()
                    .take(10)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" OR ");
                let opts = crate::zk_runner::SearchOptions {
                    limit: Some(10),
                    sort: Some("created-".to_string()),
                    ..Default::default()
                };
                let notes = self
                    .zk_runner
                    .search_notes(&query, &opts)
                    .await
                    .unwrap_or_default();

                let kw_lower: Vec<String> = all_kw.iter().map(|k| k.to_lowercase()).collect();
                let mut related: Vec<serde_json::Value> = notes
                    .into_iter()
                    .filter(|n| n.path != created_path)
                    .filter_map(|note| {
                        let text =
                            format!("{} {} {}", note.title, note.tags.join(" "), note.snippet)
                                .to_lowercase();
                        let score: usize = kw_lower
                            .iter()
                            .filter(|k| text.contains(k.as_str()))
                            .count();
                        if score == 0 {
                            return None;
                        }
                        Some(serde_json::json!({
                            "path": note.path,
                            "title": note.title,
                            "relevance_score": score,
                        }))
                    })
                    .collect();
                related.sort_by(|a, b| {
                    b["relevance_score"]
                        .as_u64()
                        .cmp(&a["relevance_score"].as_u64())
                });
                let links: Vec<serde_json::Value> = related
                    .iter()
                    .take(5)
                    .map(|n| serde_json::json!({"path": n["path"], "title": n["title"]}))
                    .collect();
                (related.into_iter().take(10).collect::<Vec<_>>(), links)
            } else {
                (vec![], vec![])
            }
        } else {
            (vec![], vec![])
        };

        // Build response
        let mut response = serde_json::json!({
            "created_path": created_path,
            "duplicates": duplicates,
            "related_notes": related_notes,
            "suggested_links": suggested_links,
        });
        if let Some(result) = tag_result {
            response["tags"] = serde_json::to_value(&result).unwrap_or_default();
            response["tags"]["suggested_tags"] =
                serde_json::to_value(&suggested_tags).unwrap_or_default();
        } else {
            response["tags"] = serde_json::json!({
                "suggested_tags": suggested_tags,
            });
        }

        serde_json::to_string_pretty(&response).map_err(|e| e.to_string())
    }
}

/// Extract keywords from text by splitting on whitespace and filtering stop words.
fn extract_keywords_from_text(text: &str, max: usize) -> Vec<String> {
    let stop_words = [
        "the",
        "a",
        "an",
        "is",
        "are",
        "was",
        "were",
        "be",
        "been",
        "being",
        "have",
        "has",
        "had",
        "do",
        "does",
        "did",
        "will",
        "would",
        "could",
        "should",
        "may",
        "might",
        "can",
        "shall",
        "to",
        "of",
        "in",
        "for",
        "on",
        "with",
        "at",
        "by",
        "from",
        "as",
        "into",
        "through",
        "during",
        "before",
        "after",
        "above",
        "below",
        "between",
        "under",
        "and",
        "but",
        "or",
        "nor",
        "not",
        "so",
        "yet",
        "both",
        "either",
        "neither",
        "each",
        "every",
        "all",
        "any",
        "few",
        "more",
        "most",
        "other",
        "some",
        "such",
        "no",
        "only",
        "own",
        "same",
        "than",
        "too",
        "very",
        "just",
        "because",
        "about",
        "it",
        "its",
        "this",
        "that",
        "these",
        "those",
        "my",
        "your",
        "his",
        "her",
        "we",
        "they",
        "them",
        "their",
        "our",
        "us",
        "me",
        "him",
        "i",
        "you",
        "he",
        "she",
        "if",
        "then",
        "else",
        "when",
        "up",
        "out",
        // Japanese particles and common words
        "の",
        "に",
        "は",
        "を",
        "が",
        "で",
        "と",
        "も",
        "や",
        "か",
        "から",
        "まで",
        "より",
        "へ",
        "な",
        "だ",
        "です",
        "ます",
        "ない",
        "する",
        "した",
        "して",
        "される",
        "された",
        "できる",
        "ある",
        "いる",
        "こと",
        "もの",
        "ため",
        "よう",
        "それ",
        "これ",
        "その",
        "この",
    ];

    let mut word_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for word in text.split(|c: char| {
        c.is_whitespace()
            || c == '/'
            || c == '-'
            || c == '_'
            || c == ','
            || c == '.'
            || c == ':'
            || c == ';'
            || c == '('
            || c == ')'
            || c == '['
            || c == ']'
            || c == '#'
    }) {
        let w = word.trim().to_lowercase();
        if w.len() >= 2
            && !stop_words.contains(&w.as_str())
            && !w.chars().all(|c| c.is_ascii_digit())
        {
            *word_counts.entry(w).or_insert(0) += 1;
        }
    }

    let mut sorted: Vec<(String, usize)> = word_counts.into_iter().collect();
    sorted.sort_by_key(|a| std::cmp::Reverse(a.1));
    sorted.into_iter().take(max).map(|(w, _)| w).collect()
}

/// Score how relevant a tag is to the given text (0.0 to 1.0).
fn score_tag_relevance(text: &str, tag: &str) -> f64 {
    let tag_lower = tag.to_lowercase();
    // Direct substring match
    if text.contains(&tag_lower) {
        return 1.0;
    }
    // Check tag parts (e.g., "dev/rust" → check "dev" and "rust")
    for part in tag_lower.split('/') {
        if part.len() >= 3 && text.contains(part) {
            return 0.8;
        }
    }
    // Check hyphenated parts (e.g., "claude-code" → check "claude" and "code")
    for part in tag_lower.split('-') {
        if part.len() >= 4 && text.contains(part) {
            return 0.5;
        }
    }
    0.0
}

/// Convert a serde_json::Value to serde_yaml::Value.
fn json_to_yaml(value: &serde_json::Value) -> serde_yaml::Value {
    match value {
        serde_json::Value::Null => serde_yaml::Value::Null,
        serde_json::Value::Bool(b) => serde_yaml::Value::Bool(*b),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                serde_yaml::Value::Number(serde_yaml::Number::from(i))
            } else if let Some(f) = n.as_f64() {
                serde_yaml::Value::Number(serde_yaml::Number::from(f))
            } else {
                serde_yaml::Value::String(n.to_string())
            }
        }
        serde_json::Value::String(s) => serde_yaml::Value::String(s.clone()),
        serde_json::Value::Array(arr) => {
            serde_yaml::Value::Sequence(arr.iter().map(json_to_yaml).collect())
        }
        serde_json::Value::Object(map) => {
            let mut m = serde_yaml::Mapping::new();
            for (k, v) in map {
                m.insert(serde_yaml::Value::String(k.clone()), json_to_yaml(v));
            }
            serde_yaml::Value::Mapping(m)
        }
    }
}

/// Recursively list directory entries up to a given depth.
fn list_dir_recursive<'a>(
    dir: &'a std::path::Path,
    notebook_root: &'a std::path::Path,
    depth: usize,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<Vec<serde_json::Value>, String>> + Send + 'a>,
> {
    Box::pin(async move {
        let mut entries = Vec::new();
        let mut read_dir = tokio::fs::read_dir(dir)
            .await
            .map_err(|e| format!("Failed to read directory: {}", e))?;

        let mut items = Vec::new();
        while let Some(entry) = read_dir
            .next_entry()
            .await
            .map_err(|e| format!("Failed to read entry: {}", e))?
        {
            let name = entry.file_name().to_string_lossy().to_string();
            // Skip hidden files/dirs and .zk directory
            if name.starts_with('.') {
                continue;
            }
            items.push(entry);
        }

        // Sort entries by name for consistent output
        items.sort_by_key(|a| a.file_name());

        for entry in items {
            let file_type = entry
                .file_type()
                .await
                .map_err(|e| format!("Failed to get file type: {}", e))?;
            let rel_path = entry
                .path()
                .strip_prefix(notebook_root)
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|_| entry.file_name().to_string_lossy().to_string());

            if file_type.is_dir() {
                let mut dir_entry = serde_json::json!({
                    "path": rel_path,
                    "type": "directory",
                    "name": entry.file_name().to_string_lossy(),
                });
                if depth > 1 {
                    let children =
                        list_dir_recursive(&entry.path(), notebook_root, depth - 1).await?;
                    dir_entry["children"] = serde_json::Value::Array(children);
                }
                entries.push(dir_entry);
            } else if file_type.is_file() {
                entries.push(serde_json::json!({
                    "path": rel_path,
                    "type": "file",
                    "name": entry.file_name().to_string_lossy(),
                }));
            }
        }

        Ok(entries)
    })
}

#[prompt_router]
impl ZkMcpServer {
    #[prompt(
        name = "daily_review",
        description = "Summarize today's notes, extract tasks, decisions, and learnings"
    )]
    pub async fn daily_review(&self) -> Result<GetPromptResult, rmcp::ErrorData> {
        Ok(GetPromptResult::new(vec![PromptMessage::new_text(
            PromptMessageRole::User,
            "Please review today's notes and provide a structured summary.\n\n\
             Steps:\n\
             1. Use `get_recent_notes` with period \"today\" to find today's notes\n\
             2. Use `read_note` to read the content of each note\n\
             3. Structure the output as:\n\
                - **Tasks** (action items, TODOs found in notes)\n\
                - **Decisions** (decisions made or recorded)\n\
                - **Learnings** (new knowledge, insights)\n\
                - **Open Questions** (unresolved items)\n\n\
             If no notes exist for today, say so and suggest creating one.",
        )])
        .with_description("Review today's notes and extract actionable items"))
    }

    #[prompt(
        name = "knowledge_lookup",
        description = "Cross-search past knowledge on a specific topic"
    )]
    pub async fn knowledge_lookup(
        &self,
        Parameters(params): Parameters<KnowledgeLookupParams>,
    ) -> Result<GetPromptResult, rmcp::ErrorData> {
        Ok(GetPromptResult::new(vec![PromptMessage::new_text(
            PromptMessageRole::User,
            format!(
                "Search the knowledge base for information about \"{topic}\" and provide an integrated summary.\n\n\
                 Steps:\n\
                 1. Use `search_notes` with query \"{topic}\" to find relevant notes\n\
                 2. For the top 3-5 results, use `get_backlinks` to discover connected notes\n\
                 3. Use `read_note` on the most relevant notes (including backlinked ones)\n\
                 4. Synthesize the information into a coherent summary covering:\n\
                    - Key facts and decisions about {topic}\n\
                    - Related topics and connections\n\
                    - Timeline of notes (when knowledge was captured)\n\
                    - Any gaps or areas that could use more documentation",
                topic = params.topic,
            ),
        )])
        .with_description(format!("Look up knowledge about: {}", params.topic)))
    }

    #[prompt(
        name = "note_from_conversation",
        description = "Extract reusable knowledge from the conversation into atomic zettelkasten notes (1 concept per note)"
    )]
    pub async fn note_from_conversation(&self) -> Result<GetPromptResult, rmcp::ErrorData> {
        Ok(GetPromptResult::new(vec![PromptMessage::new_text(
            PromptMessageRole::User,
            "Extract reusable knowledge from our conversation into zettelkasten notes.\n\n\
             Principle: **1 concept = 1 note** (atomic notes). Do NOT create journal/work-log entries — \
             those belong in the journal group via the /zk-journal workflow.\n\n\
             Steps:\n\
             1. Identify reusable knowledge from the conversation:\n\
                - **Techniques** or patterns that can be applied elsewhere\n\
                - **Solutions** to problems worth remembering\n\
                - **Concepts** or mental models discovered\n\
                - Skip ephemeral details (task progress, debugging steps, etc.)\n\
             2. For each knowledge item, use `smart_create_note` with:\n\
                - A clear, specific title (e.g., \"Rust recursive async requires Box::pin\")\n\
                - Structured content: Overview → Details → Context → References\n\
                - `auto_tag: true` (let the system suggest tags)\n\
                - `find_related: true` (discover connected notes)\n\
                - `check_duplicates: true` (avoid redundant notes)\n\
             3. Review the results:\n\
                - If `duplicates` are found, consider updating the existing note instead\n\
                - If `suggested_tags` are returned, ask me if any should be added\n\
                - If `suggested_links` are returned, mention them as potential connections\n\n\
             Note: If smart_create_note returns `needs_review` tags, ask me to confirm before proceeding.",
        )])
        .with_description("Extract reusable knowledge into atomic zettelkasten notes"))
    }

    #[prompt(
        name = "weekly_retrospective",
        description = "Weekly activity review with knowledge growth analysis"
    )]
    pub async fn weekly_retrospective(&self) -> Result<GetPromptResult, rmcp::ErrorData> {
        Ok(GetPromptResult::new(vec![PromptMessage::new_text(
            PromptMessageRole::User,
            "Please provide a weekly retrospective of my knowledge base activity.\n\n\
             Steps:\n\
             1. Use `get_recent_notes` with period \"this week\" to get all notes from this week\n\
             2. Use `tag_stats` to see tag distribution and trends\n\
             3. Use `notebook_health` with checks [\"stubs\", \"orphans\"] to identify maintenance needs\n\
             4. Structure the output as:\n\
                - **This Week's Themes** (main topics based on tags and content)\n\
                - **Notes Created** (count and brief list)\n\
                - **Key Insights** (most important learnings/decisions)\n\
                - **Knowledge Graph Health**:\n\
                  - Stub notes that need expanding\n\
                  - Orphan notes that need linking\n\
                - **Suggested Focus Areas** for next week (based on gaps and trends)",
        )])
        .with_description("Review this week's activity and knowledge growth"))
    }

    #[prompt(
        name = "project_context",
        description = "Load project-related knowledge as context"
    )]
    pub async fn project_context(
        &self,
        Parameters(params): Parameters<ProjectContextParams>,
    ) -> Result<GetPromptResult, rmcp::ErrorData> {
        let keywords: Vec<String> = params
            .project_keywords
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        if keywords.is_empty() {
            return Ok(GetPromptResult::new(vec![PromptMessage::new_text(
                PromptMessageRole::User,
                "Load relevant knowledge for the current project context.\n\n\
                 Steps:\n\
                 1. Use `get_recent_notes` to find recent activity\n\
                 2. Use `read_note` on the top 5 most relevant results\n\
                 3. Present the knowledge as project context:\n\
                    - **Previous Decisions** relevant to this project\n\
                    - **Technical Notes** (patterns, gotchas, solutions)\n\
                    - **Related Resources** (links, references)\n\
                    - **Open Questions** from past work\n\n\
                 Focus on actionable knowledge that helps with current development."
                    .to_string(),
            )])
            .with_description("Load general project context".to_string()));
        }

        let keywords_display = keywords.join(", ");
        let keywords_json =
            serde_json::to_string(&keywords).unwrap_or_else(|_| format!("{:?}", keywords));
        Ok(GetPromptResult::new(vec![PromptMessage::new_text(
            PromptMessageRole::User,
            format!(
                "Load relevant knowledge for the project context: [{keywords}]\n\n\
                 Steps:\n\
                 1. Use `find_related_context` with keywords {keywords_json}\n\
                 2. Use `read_note` on the top 5 most relevant results\n\
                 3. Present the knowledge as project context:\n\
                    - **Previous Decisions** relevant to this project\n\
                    - **Technical Notes** (patterns, gotchas, solutions)\n\
                    - **Related Resources** (links, references)\n\
                    - **Open Questions** from past work\n\n\
                 Focus on actionable knowledge that helps with current development.",
                keywords = keywords_display,
                keywords_json = keywords_json,
            ),
        )])
        .with_description(format!("Load context for: {}", keywords_display)))
    }
}

#[tool_handler]
#[prompt_handler]
impl ServerHandler for ZkMcpServer {
    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_prompts()
                .enable_resources()
                .build(),
        )
        .with_instructions(format!("{} {}", INSTRUCTIONS, self.access().description()))
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, rmcp::ErrorData> {
        let resources = vec![
            RawResource {
                uri: "zk://tags".into(),
                name: "tags".into(),
                title: Some("Tag list".into()),
                description: Some("All tags with usage counts".into()),
                mime_type: Some("application/json".into()),
                size: None,
                icons: None,
                meta: None,
            }
            .no_annotation(),
            RawResource {
                uri: "zk://recent".into(),
                name: "recent".into(),
                title: Some("Recent notes".into()),
                description: Some("Notes from the past week".into()),
                mime_type: Some("application/json".into()),
                size: None,
                icons: None,
                meta: None,
            }
            .no_annotation(),
            RawResource {
                uri: "zk://recent/today".into(),
                name: "recent-today".into(),
                title: Some("Today's notes".into()),
                description: Some("Journal entries created today".into()),
                mime_type: Some("application/json".into()),
                size: None,
                icons: None,
                meta: None,
            }
            .no_annotation(),
            RawResource {
                uri: "zk://health".into(),
                name: "health".into(),
                title: Some("Notebook health".into()),
                description: Some(
                    "Health check: stubs, orphans, tagless and broken-link notes".into(),
                ),
                mime_type: Some("application/json".into()),
                size: None,
                icons: None,
                meta: None,
            }
            .no_annotation(),
            RawResource {
                uri: "zk://stats".into(),
                name: "stats".into(),
                title: Some("Tag statistics".into()),
                description: Some("Tag counts, top tags, and co-occurrence analysis".into()),
                mime_type: Some("application/json".into()),
                size: None,
                icons: None,
                meta: None,
            }
            .no_annotation(),
            RawResource {
                uri: "zk://todos".into(),
                name: "todos".into(),
                title: Some("TODO items".into()),
                description: Some("Uncompleted TODO items across the notebook".into()),
                mime_type: Some("application/json".into()),
                size: None,
                icons: None,
                meta: None,
            }
            .no_annotation(),
            RawResource {
                uri: "zk://timeline".into(),
                name: "timeline".into(),
                title: Some("Weekly timeline".into()),
                description: Some("This week's activity grouped by day".into()),
                mime_type: Some("application/json".into()),
                size: None,
                icons: None,
                meta: None,
            }
            .no_annotation(),
        ];
        Ok(ListResourcesResult {
            resources,
            meta: None,
            next_cursor: None,
        })
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, rmcp::ErrorData> {
        let templates = vec![
            RawResourceTemplate {
                uri_template: "zk://tags/{tag_name}".into(),
                name: "tag-notes".into(),
                title: Some("Notes by tag".into()),
                description: Some("List notes with a specific tag".into()),
                mime_type: Some("application/json".into()),
                icons: None,
            }
            .no_annotation(),
            RawResourceTemplate {
                uri_template: "zk://note/{path}".into(),
                name: "note".into(),
                title: Some("Note content".into()),
                description: Some("Read a specific note with frontmatter and content".into()),
                mime_type: Some("application/json".into()),
                icons: None,
            }
            .no_annotation(),
        ];
        Ok(ListResourceTemplatesResult {
            resource_templates: templates,
            meta: None,
            next_cursor: None,
        })
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResult, rmcp::ErrorData> {
        let uri = &request.uri;
        let text = match uri.as_str() {
            "zk://tags" => self.read_resource_tags().await?,
            "zk://recent" => self.read_resource_recent("7 days ago").await?,
            "zk://recent/today" => self.read_resource_recent("today").await?,
            "zk://health" => self.read_resource_health().await?,
            "zk://stats" => self.read_resource_stats().await?,
            "zk://todos" => self.read_resource_todos().await?,
            "zk://timeline" => self.read_resource_timeline().await?,
            _ if uri.starts_with("zk://tags/") => {
                let tag_name = &uri["zk://tags/".len()..];
                if tag_name.is_empty() {
                    return Err(rmcp::ErrorData::resource_not_found(
                        "Tag name cannot be empty",
                        None,
                    ));
                }
                self.read_resource_tag_notes(tag_name).await?
            }
            _ if uri.starts_with("zk://note/") => {
                let path = &uri["zk://note/".len()..];
                if path.is_empty() {
                    return Err(rmcp::ErrorData::resource_not_found(
                        "Note path cannot be empty",
                        None,
                    ));
                }
                self.read_resource_note(path).await?
            }
            _ => {
                return Err(rmcp::ErrorData::resource_not_found(
                    format!("Unknown resource: {}", uri),
                    None,
                ));
            }
        };
        Ok(ReadResourceResult::new(vec![
            ResourceContents::TextResourceContents {
                uri: uri.clone(),
                mime_type: Some("application/json".into()),
                text,
                meta: None,
            },
        ]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{WRITE_TOOLS, is_destructive_tool, is_write_tool};

    fn server_with(allow_writes: bool, allow_destructive: bool) -> ZkMcpServer {
        let mut config = Config::default();
        config.general.allow_writes = allow_writes;
        config.general.allow_destructive = Some(allow_destructive);
        ZkMcpServer::new(config)
    }

    #[test]
    fn every_tool_carries_annotations_matching_its_classification() {
        let server = server_with(true, true);
        let tools = server.tool_router.list_all();
        assert!(!tools.is_empty(), "no tools advertised");
        for tool in &tools {
            let name = tool.name.as_ref();
            let annotations = tool
                .annotations
                .as_ref()
                .unwrap_or_else(|| panic!("{name} has no annotations"));
            let read_only = is_write_tool(name);
            assert_eq!(
                annotations.read_only_hint,
                Some(!read_only),
                "{name}: read_only_hint {} but is_write_tool is {read_only}",
                annotations.read_only_hint.unwrap_or(false),
            );
            assert_eq!(
                annotations.open_world_hint,
                Some(false),
                "{name}: open_world_hint {} but this server's domain is one closed notebook",
                annotations.open_world_hint.unwrap_or(true),
            );
            if read_only {
                assert_eq!(
                    annotations.destructive_hint,
                    Some(is_destructive_tool(name)),
                    "{name}: destructive_hint disagrees with is_destructive_tool",
                );
            }
        }
    }

    #[test]
    fn classification_names_only_advertised_tools() {
        let server = server_with(true, true);
        let advertised: Vec<String> = server
            .tool_router
            .list_all()
            .iter()
            .map(|tool| tool.name.to_string())
            .collect();
        for tool in WRITE_TOOLS {
            assert!(
                advertised.iter().any(|name| name == tool),
                "{tool} classified as a write tool but not advertised"
            );
        }
    }

    #[test]
    fn read_only_mode_removes_every_write_tool() {
        let server = server_with(false, false);
        let advertised: Vec<String> = server
            .tool_router
            .list_all()
            .iter()
            .map(|tool| tool.name.to_string())
            .collect();
        assert!(
            !advertised.is_empty(),
            "read-only server advertises nothing"
        );
        for tool in &advertised {
            assert!(!is_write_tool(tool), "{tool} is offered in read-only mode");
        }
        // The guard refuses a write tool behind the mode's back, naming the remedy.
        let message = server.ensure_allowed("delete_note").unwrap_err();
        assert!(message.contains("--read-only"), "{message}");
    }

    #[test]
    fn additive_mode_keeps_additive_writes_and_removes_destructive_ones() {
        let server = server_with(true, false);
        assert!(server.tool_router.has_route("create_note"));
        assert!(server.tool_router.has_route("append_note"));
        assert!(server.tool_router.has_route("smart_create_note"));
        for tool in [
            "update_note",
            "delete_note",
            "update_frontmatter",
            "move_note",
        ] {
            assert!(
                !server.tool_router.has_route(tool),
                "{tool} offered additively"
            );
        }
        let message = server.ensure_allowed("delete_note").unwrap_err();
        assert!(message.contains("--disable-destructive"), "{message}");
        // Read-only tools stay offered in every mode.
        assert!(server.tool_router.has_route("search_notes"));
        assert!(server.access().allows("search_notes"));
    }

    #[test]
    fn instructions_state_the_mode() {
        use rmcp::ServerHandler as _;
        let full = server_with(true, true).get_info();
        let full = full.instructions.expect("full mode instructions");
        let read_only = server_with(false, false).get_info();
        let read_only = read_only.instructions.expect("read-only instructions");
        assert_ne!(full, read_only);
        assert!(read_only.contains("--read-only"), "{read_only}");
        assert!(full.contains("destructive"), "{full}");
    }
}
