use std::sync::Arc;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_handler, tool_router, ServerHandler};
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
    pub async fn list_notes(
        &self,
        params: Parameters<ListNotesParams>,
    ) -> Result<String, String> {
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
                fm_map.insert(
                    serde_yaml::Value::String(key.clone()),
                    value.clone(),
                );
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

    #[tool(
        name = "tag_stats",
        description = "Get tag statistics: total counts, top tags by usage, and tag co-occurrence analysis (tags that frequently appear together)."
    )]
    pub async fn tag_stats(
        &self,
        params: Parameters<TagStatsParams>,
    ) -> Result<String, String> {
        let params = params.0;
        let top_n = params.top_n.unwrap_or(20);

        let tags = self
            .zk_runner
            .list_tags(Some("count"))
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
        let keywords_lower: Vec<String> = params.keywords.iter().map(|k| k.to_lowercase()).collect();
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
        let results: Vec<serde_json::Value> = scored
            .into_iter()
            .take(limit)
            .map(|(v, _)| v)
            .collect();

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
            response.insert("stubs".to_string(), serde_json::to_value(&stubs).unwrap_or_default());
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
}

#[tool_handler]
impl ServerHandler for ZkMcpServer {}
