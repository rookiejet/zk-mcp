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
    /// Time period: "today", "last 3 days", "this week", "this month", or a date string.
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
    /// Title for the new note.
    pub title: String,
    /// Markdown content for the note body (after frontmatter).
    pub content: Option<String>,
    /// Tags to apply (will be processed through the tag pipeline for normalization and validation).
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
    /// New markdown content for the note body.
    pub content: String,
    /// If true (default), keep the existing YAML frontmatter and only replace the body.
    /// If false, overwrite the entire file with content.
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
    /// Key-value pairs to set/overwrite in frontmatter (e.g., {"status": "done"}).
    pub set: Option<std::collections::HashMap<String, serde_json::Value>>,
    /// Keys to remove from frontmatter (e.g., ["draft", "status"]).
    pub delete: Option<Vec<String>>,
    /// Tags to add (processed through the tag pipeline for normalization).
    pub add_tags: Option<Vec<String>>,
    /// Tags to remove.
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
pub struct NotebookHealthParams {
    /// Which checks to run. Options: "stubs", "orphans", "tagless". Default: all.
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

impl ZkMcpServer {
    pub fn new(config: Config) -> Self {
        let config = Arc::new(config);
        let zk_runner = Arc::new(ZkRunner::new(&config));
        Self {
            config,
            zk_runner,
            tool_router: Self::tool_router(),
            prompt_router: Self::prompt_router(),
        }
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
        response.insert("path".to_string(), serde_json::Value::String(path.to_string()));

        if let Some(fm) = &parsed.frontmatter {
            let mut fm_obj = serde_json::Map::new();
            if let Some(title) = &fm.title {
                fm_obj.insert("title".to_string(), serde_json::Value::String(title.clone()));
            }
            if let Some(created) = &fm.created {
                fm_obj.insert("created".to_string(), serde_json::Value::String(created.clone()));
            }
            if let Some(tags) = &fm.tags {
                fm_obj.insert(
                    "tags".to_string(),
                    serde_json::Value::Array(
                        tags.iter().map(|t| serde_json::Value::String(t.clone())).collect(),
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

        if include_backlinks
            && let Ok(incoming) = self.zk_runner.get_links_to(path, Some(10)).await
        {
            response.insert(
                "backlinks".to_string(),
                serde_json::to_value(&incoming).unwrap_or_default(),
            );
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

        let response = serde_json::json!({
            "stubs": stubs,
            "orphans": orphans,
            "tagless": tagless,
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
}

#[tool_router]
impl ZkMcpServer {
    #[tool(
        name = "search_notes",
        description = "Search notes using full-text search. Supports FTS syntax (OR, NOT). Returns matching notes with title, path, date, and snippet."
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
        description = "Read a note's content including parsed frontmatter (title, tags, metadata) and markdown body. Path is relative to notebook root."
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
        description = "List notes with optional filters: path, tag, date range, orphan status. Returns title, path, date, and word count."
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
        description = "Create a new note with optional content and tags. Tags are processed through the normalization pipeline (lowercase, hyphen-separated) and validated against existing tags."
    )]
    pub async fn create_note(
        &self,
        params: Parameters<CreateNoteParams>,
    ) -> Result<String, String> {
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

        // Write content and tags to the created file
        let abs_path = self.zk_runner.notebook_dir().join(&created_path);
        if params.content.is_some() || tag_result.is_some() {
            let raw = tokio::fs::read_to_string(&abs_path)
                .await
                .map_err(|e| format!("Failed to read created note: {}", e))?;

            let parsed = frontmatter::parse_note(&raw);
            let mut fm = parsed.frontmatter.unwrap_or_default();

            // Merge tags into frontmatter
            if let Some(ref result) = tag_result {
                let mut tags = fm.tags.unwrap_or_default();
                tags.extend(result.accepted.clone());
                tags.extend(result.new_tags.clone());
                tags.dedup();
                fm.tags = Some(tags);
            }

            // Rebuild frontmatter using serde_yaml to preserve extra fields and handle escaping
            let mut fm_map = serde_yaml::Mapping::new();
            if let Some(title) = &fm.title {
                fm_map.insert(
                    serde_yaml::Value::String("title".to_string()),
                    serde_yaml::Value::String(title.clone()),
                );
            }
            if let Some(created) = &fm.created {
                fm_map.insert(
                    serde_yaml::Value::String("created".to_string()),
                    serde_yaml::Value::String(created.clone()),
                );
            }
            if let Some(tags) = &fm.tags
                && !tags.is_empty()
            {
                let tag_seq: Vec<serde_yaml::Value> = tags
                    .iter()
                    .map(|t| serde_yaml::Value::String(t.clone()))
                    .collect();
                fm_map.insert(
                    serde_yaml::Value::String("tags".to_string()),
                    serde_yaml::Value::Sequence(tag_seq),
                );
            }
            // Preserve extra fields from the original frontmatter
            for (key, value) in &fm.extra {
                fm_map.insert(serde_yaml::Value::String(key.clone()), value.clone());
            }

            let yaml_str = serde_yaml::to_string(&fm_map)
                .map_err(|e| format!("Failed to serialize frontmatter: {}", e))?;
            let mut output = format!("---\n{}---\n", yaml_str);
            if let Some(content) = &params.content {
                output.push('\n');
                output.push_str(content);
                if !content.ends_with('\n') {
                    output.push('\n');
                }
            } else if !parsed.content.is_empty() {
                output.push('\n');
                output.push_str(&parsed.content);
            }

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
        description = "Append content to an existing note. Content is added after the current note body with a preceding newline."
    )]
    pub async fn append_note(
        &self,
        params: Parameters<AppendNoteParams>,
    ) -> Result<String, String> {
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
        description = "Get the link graph for a note: incoming backlinks (notes that link to it) and outgoing links (notes it links to)."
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
        description = "Get recently created notes. Supports period shortcuts: 'today', 'last 3 days', 'this week', 'this month'. Returns notes sorted by creation date (newest first)."
    )]
    pub async fn get_recent_notes(
        &self,
        params: Parameters<GetRecentNotesParams>,
    ) -> Result<String, String> {
        let params = params.0;
        let created_after = match params.period.as_deref() {
            Some("today") | None => "today".to_string(),
            Some("last 3 days") => "3 days ago".to_string(),
            Some("this week") => "7 days ago".to_string(),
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
        description = "List all tags in the knowledge base with their usage counts. Useful for discovering topics and browsing by category."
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
        description = "Get tag statistics: total counts, top tags by usage, and tag co-occurrence analysis (tags that frequently appear together)."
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
        co_pairs.sort_by(|a, b| b.1.cmp(&a.1));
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
        description = "Find notes related to given keywords (project names, technologies, etc.). Returns notes ranked by relevance score based on keyword matches."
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

        scored.sort_by(|a, b| b.1.cmp(&a.1));
        let results: Vec<serde_json::Value> =
            scored.into_iter().take(limit).map(|(v, _)| v).collect();

        serde_json::to_string_pretty(&results).map_err(|e| e.to_string())
    }

    #[tool(
        name = "notebook_health",
        description = "Run health checks on the notebook. Available checks: 'stubs' (short notes < threshold words), 'orphans' (no links), 'tagless' (no tags). Returns issues grouped by check type."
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
            ]
        });

        let mut response = serde_json::Map::new();

        let run_stubs = checks.iter().any(|c| c == "stubs");
        let run_orphans = checks.iter().any(|c| c == "orphans");
        let run_tagless = checks.iter().any(|c| c == "tagless");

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

        serde_json::to_string_pretty(&response).map_err(|e| e.to_string())
    }

    #[tool(
        name = "update_note",
        description = "Update an existing note's content. By default, preserves the YAML frontmatter and replaces only the body. Set preserve_frontmatter to false to overwrite the entire file."
    )]
    pub async fn update_note(
        &self,
        params: Parameters<UpdateNoteParams>,
    ) -> Result<String, String> {
        let params = params.0;
        let canonical = self.validate_note_path(&params.path)?;
        let preserve = params.preserve_frontmatter.unwrap_or(true);

        let output = if preserve {
            let raw = tokio::fs::read_to_string(&canonical)
                .await
                .map_err(|e| format!("Failed to read note: {}", e))?;
            let parsed = frontmatter::parse_note(&raw);

            if let Some(fm) = &parsed.frontmatter {
                // Rebuild frontmatter YAML
                let mut fm_map = serde_yaml::Mapping::new();
                if let Some(title) = &fm.title {
                    fm_map.insert(
                        serde_yaml::Value::String("title".to_string()),
                        serde_yaml::Value::String(title.clone()),
                    );
                }
                if let Some(created) = &fm.created {
                    fm_map.insert(
                        serde_yaml::Value::String("created".to_string()),
                        serde_yaml::Value::String(created.clone()),
                    );
                }
                if let Some(tags) = &fm.tags
                    && !tags.is_empty()
                {
                    let tag_seq: Vec<serde_yaml::Value> = tags
                        .iter()
                        .map(|t| serde_yaml::Value::String(t.clone()))
                        .collect();
                    fm_map.insert(
                        serde_yaml::Value::String("tags".to_string()),
                        serde_yaml::Value::Sequence(tag_seq),
                    );
                }
                for (key, value) in &fm.extra {
                    fm_map.insert(serde_yaml::Value::String(key.clone()), value.clone());
                }

                let yaml_str = serde_yaml::to_string(&fm_map)
                    .map_err(|e| format!("Failed to serialize frontmatter: {}", e))?;
                let mut out = format!("---\n{}---\n", yaml_str);
                if !params.content.is_empty() {
                    out.push('\n');
                    out.push_str(&params.content);
                    if !params.content.ends_with('\n') {
                        out.push('\n');
                    }
                }
                out
            } else {
                // No frontmatter in original — just write the new content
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
        description = "Delete a note from the notebook. Requires confirm=true as a safety mechanism. Returns backlink information so the caller can update referencing notes."
    )]
    pub async fn delete_note(
        &self,
        params: Parameters<DeleteNoteParams>,
    ) -> Result<String, String> {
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
        description = "Atomically update a note's YAML frontmatter. Supports setting/deleting fields and adding/removing tags. Tags are processed through the normalization pipeline. The note body is preserved."
    )]
    pub async fn update_frontmatter(
        &self,
        params: Parameters<UpdateFrontmatterParams>,
    ) -> Result<String, String> {
        let params = params.0;
        let canonical = self.validate_note_path(&params.path)?;

        let raw = tokio::fs::read_to_string(&canonical)
            .await
            .map_err(|e| format!("Failed to read note: {}", e))?;
        let parsed = frontmatter::parse_note(&raw);
        let mut fm = parsed.frontmatter.unwrap_or_default();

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

        // Rebuild frontmatter
        let mut fm_map = serde_yaml::Mapping::new();
        if let Some(title) = &fm.title {
            fm_map.insert(
                serde_yaml::Value::String("title".to_string()),
                serde_yaml::Value::String(title.clone()),
            );
        }
        if let Some(created) = &fm.created {
            fm_map.insert(
                serde_yaml::Value::String("created".to_string()),
                serde_yaml::Value::String(created.clone()),
            );
        }
        if let Some(tags) = &fm.tags
            && !tags.is_empty()
        {
            let tag_seq: Vec<serde_yaml::Value> = tags
                .iter()
                .map(|t| serde_yaml::Value::String(t.clone()))
                .collect();
            fm_map.insert(
                serde_yaml::Value::String("tags".to_string()),
                serde_yaml::Value::Sequence(tag_seq),
            );
        }
        for (key, value) in &fm.extra {
            fm_map.insert(serde_yaml::Value::String(key.clone()), value.clone());
        }

        let yaml_str = serde_yaml::to_string(&fm_map)
            .map_err(|e| format!("Failed to serialize frontmatter: {}", e))?;
        let mut output = format!("---\n{}---\n", yaml_str);
        if !parsed.content.is_empty() {
            output.push('\n');
            output.push_str(&parsed.content);
            if !parsed.content.ends_with('\n') {
                output.push('\n');
            }
        }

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
        description = "Move or rename a note within the notebook. Returns backlink information for notes that may need their links updated."
    )]
    pub async fn move_note(
        &self,
        params: Parameters<MoveNoteParams>,
    ) -> Result<String, String> {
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
            return Err(format!(
                "Destination already exists: {}",
                params.new_path
            ));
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
        description = "Read multiple notes at once. Returns an array of note contents with parsed frontmatter. More efficient than calling read_note multiple times."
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
        description = "List the directory structure of the notebook. Useful for understanding how notes are organized (e.g., journal/, notes/, projects/)."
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
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<serde_json::Value>, String>> + Send + 'a>> {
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
        description = "Structure the current conversation into a zk note"
    )]
    pub async fn note_from_conversation(&self) -> Result<GetPromptResult, rmcp::ErrorData> {
        Ok(GetPromptResult::new(vec![PromptMessage::new_text(
            PromptMessageRole::User,
            "Please structure the key insights from our conversation into a zk note.\n\n\
             Steps:\n\
             1. Extract from the conversation:\n\
                - **Decisions** made\n\
                - **Learnings** (new knowledge, solutions found)\n\
                - **Open Questions** remaining\n\
                - **References** (URLs, library names, etc.)\n\
             2. Determine appropriate tags based on the topics discussed\n\
             3. Use `create_note` with:\n\
                - A descriptive title summarizing the main topic\n\
                - Structured markdown content with the sections above\n\
                - Tags (the tag pipeline will normalize them)\n\
             4. After creation, use `search_notes` to find related existing notes\n\
             5. Suggest links to related notes that could be added\n\n\
             Note: If create_note returns `needs_review` tags, ask me to confirm before proceeding.",
        )])
        .with_description("Convert conversation insights into a knowledge note"))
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
        let keywords_json = serde_json::to_string(&keywords)
            .unwrap_or_else(|_| format!("{:?}", keywords));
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
                description: Some("Health check: stubs, orphans, tagless notes".into()),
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
