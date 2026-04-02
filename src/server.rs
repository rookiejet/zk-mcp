use std::sync::Arc;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_handler, tool_router, ServerHandler};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::config::Config;
use crate::frontmatter;
use crate::zk_runner::{SearchOptions, ZkRunner};

#[derive(Debug, Clone)]
pub struct ZkMcpServer {
    config: Arc<Config>,
    zk_runner: Arc<ZkRunner>,
    tool_router: ToolRouter<Self>,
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
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListTagsParams {
    /// Sort by "name" or "count" (default: "name").
    pub sort: Option<String>,
}

impl ZkMcpServer {
    pub fn new(config: Config) -> Self {
        let config = Arc::new(config);
        let zk_runner = Arc::new(ZkRunner::new(&config));
        Self {
            config,
            zk_runner,
            tool_router: Self::tool_router(),
        }
    }
}

#[tool_router]
impl ZkMcpServer {
    #[tool(
        name = "search_notes",
        description = "Search notes using full-text search. Supports FTS syntax (OR, NOT). Returns matching notes with title, path, date, and snippet."
    )]
    pub async fn search_notes(
        &self,
        params: Parameters<SearchParams>,
    ) -> Result<String, String> {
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
    pub async fn read_note(
        &self,
        params: Parameters<ReadNoteParams>,
    ) -> Result<String, String> {
        let params = params.0;
        let abs_path = self.zk_runner.notebook_dir().join(&params.path);

        // Prevent path traversal outside notebook directory
        let canonical = abs_path.canonicalize().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                format!("Note not found: {}", params.path)
            } else {
                format!("Failed to resolve path: {}", e)
            }
        })?;
        if !canonical.starts_with(self.zk_runner.notebook_dir()) {
            return Err(format!(
                "Path traversal not allowed: {}",
                params.path
            ));
        }

        let raw = tokio::fs::read_to_string(&canonical)
            .await
            .map_err(|e| format!("Failed to read note: {}", e))?;

        let parsed = frontmatter::parse_note(&raw);

        let mut response = serde_json::Map::new();
        response.insert("path".to_string(), serde_json::Value::String(params.path));

        if let Some(fm) = &parsed.frontmatter {
            let mut fm_obj = serde_json::Map::new();
            if let Some(title) = &fm.title {
                fm_obj.insert("title".to_string(), serde_json::Value::String(title.clone()));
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
            response.insert(
                "frontmatter".to_string(),
                serde_json::Value::Object(fm_obj),
            );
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
            format!(
                "{}\n\n[... truncated at {} chars]",
                truncated, truncate_at
            )
        } else {
            parsed.content
        };
        response.insert("content".to_string(), serde_json::Value::String(content));

        serde_json::to_string_pretty(&response).map_err(|e| e.to_string())
    }

    #[tool(
        name = "list_tags",
        description = "List all tags in the knowledge base with their usage counts. Useful for discovering topics and browsing by category."
    )]
    pub async fn list_tags(
        &self,
        params: Parameters<ListTagsParams>,
    ) -> Result<String, String> {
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
}

#[tool_handler]
impl ServerHandler for ZkMcpServer {}
