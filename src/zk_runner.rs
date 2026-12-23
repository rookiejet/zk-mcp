use std::path::{Path, PathBuf};

use serde::Deserialize;
use tokio::process::Command;

use crate::config::Config;
use crate::error::ZkMcpError;

/// Wrapper around the zk CLI tool.
#[derive(Debug)]
pub struct ZkRunner {
    zk_bin: PathBuf,
    notebook_dir: PathBuf,
}

/// Raw note as returned by `zk list --format jsonl`.
/// Some fields (filename, path, checksum) are kept for serde deserialization
/// compatibility with zk CLI output even though they are not read directly.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct ZkNoteRaw {
    pub filename: String,
    pub filename_stem: String,
    pub path: String,
    pub abs_path: String,
    pub title: String,
    pub lead: String,
    pub body: String,
    pub word_count: u32,
    pub tags: Vec<String>,
    pub created: String,
    pub modified: String,
    pub checksum: String,
}

/// Simplified note for API responses.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ZkNote {
    pub path: String,
    pub title: String,
    pub created: String,
    pub modified: String,
    pub word_count: u32,
    pub tags: Vec<String>,
    pub snippet: String,
}

/// Tag entry from `zk tag list`.
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ZkTag {
    pub id: u64,
    pub name: String,
    pub note_count: u32,
}

#[derive(Debug, Default)]
pub struct SearchOptions {
    pub tag: Option<String>,
    pub created_after: Option<String>,
    pub created_before: Option<String>,
    pub limit: Option<usize>,
    pub sort: Option<String>,
}

#[derive(Debug, Default)]
pub struct ListOptions {
    pub path: Option<String>,
    pub tag: Option<String>,
    pub created_after: Option<String>,
    pub created_before: Option<String>,
    pub sort: Option<String>,
    pub limit: Option<usize>,
    pub orphan: bool,
    pub broken_links: bool,
}

impl ZkRunner {
    pub fn new(config: &Config) -> Self {
        let zk_bin = config
            .general
            .zk_bin
            .clone()
            .unwrap_or_else(|| PathBuf::from("zk"));
        Self {
            zk_bin,
            notebook_dir: config.general.notebook_dir.clone(),
        }
    }

    pub fn notebook_dir(&self) -> &Path {
        &self.notebook_dir
    }

    /// Search notes using full-text search.
    pub async fn search_notes(
        &self,
        query: &str,
        opts: &SearchOptions,
    ) -> Result<Vec<ZkNote>, ZkMcpError> {
        let mut args = vec![
            "list".to_string(),
            "--format".to_string(),
            "jsonl".to_string(),
            "--quiet".to_string(),
            "--no-pager".to_string(),
            "--match".to_string(),
            query.to_string(),
        ];

        if let Some(tag) = &opts.tag {
            args.push("--tag".to_string());
            args.push(tag.clone());
        }
        if let Some(after) = &opts.created_after {
            args.push("--created-after".to_string());
            args.push(after.clone());
        }
        if let Some(before) = &opts.created_before {
            args.push("--created-before".to_string());
            args.push(before.clone());
        }
        if let Some(limit) = opts.limit {
            args.push("--limit".to_string());
            args.push(limit.to_string());
        }
        if let Some(sort) = &opts.sort {
            args.push("--sort".to_string());
            args.push(sort.clone());
        }

        let raw_notes = self.run_list(&args).await?;
        Ok(raw_notes.into_iter().map(|n| self.to_note(n)).collect())
    }

    /// List notes matching criteria.
    pub async fn list_notes(&self, opts: &ListOptions) -> Result<Vec<ZkNote>, ZkMcpError> {
        let mut args = vec![
            "list".to_string(),
            "--format".to_string(),
            "jsonl".to_string(),
            "--quiet".to_string(),
            "--no-pager".to_string(),
        ];

        if let Some(tag) = &opts.tag {
            args.push("--tag".to_string());
            args.push(tag.clone());
        }
        if let Some(after) = &opts.created_after {
            args.push("--created-after".to_string());
            args.push(after.clone());
        }
        if let Some(before) = &opts.created_before {
            args.push("--created-before".to_string());
            args.push(before.clone());
        }
        if let Some(sort) = &opts.sort {
            args.push("--sort".to_string());
            args.push(sort.clone());
        }
        if let Some(limit) = opts.limit {
            args.push("--limit".to_string());
            args.push(limit.to_string());
        }
        if opts.orphan {
            args.push("--orphan".to_string());
        }
        if opts.broken_links {
            args.push("--broken-links".to_string());
        }
        if let Some(path) = &opts.path {
            args.push(path.clone());
        }

        let raw_notes = self.run_list(&args).await?;
        Ok(raw_notes.into_iter().map(|n| self.to_note(n)).collect())
    }

    /// List all tags. The public sort vocabulary is "name" and "count";
    /// zk's CLI calls the count sort "note-count", so "count" is mapped
    /// here (any other value is passed through unchanged).
    pub async fn list_tags(&self, sort: Option<&str>) -> Result<Vec<ZkTag>, ZkMcpError> {
        let mut args = vec![
            "tag".to_string(),
            "list".to_string(),
            "--format".to_string(),
            "json".to_string(),
            "--quiet".to_string(),
            "--no-pager".to_string(),
        ];

        if let Some(sort) = sort {
            args.push("--sort".to_string());
            args.push(tag_sort_term(sort));
        }

        let output = self.run_zk(&args).await?;
        if output.trim().is_empty() {
            return Ok(Vec::new());
        }
        let tags: Vec<ZkTag> = serde_json::from_str(&output)
            .map_err(|e| ZkMcpError::ParseError(format!("failed to parse tag list: {}", e)))?;
        Ok(tags)
    }

    /// Create a new note using `zk new`.
    /// Returns the path of the created note (relative to notebook root).
    pub async fn create_note(
        &self,
        title: &str,
        group: Option<&str>,
    ) -> Result<String, ZkMcpError> {
        let mut args = vec![
            "new".to_string(),
            "--title".to_string(),
            title.to_string(),
            "--print-path".to_string(),
            "--no-input".to_string(),
        ];
        if let Some(group) = group {
            args.push("--group".to_string());
            args.push(group.to_string());
        }

        let output = self.run_zk(&args).await?;
        let abs_path = output.trim().to_string();
        if abs_path.is_empty() {
            return Err(ZkMcpError::ZkCommand(
                "zk new returned empty path".to_string(),
            ));
        }
        Ok(self.relative_path(&abs_path))
    }

    /// Get notes that link TO the given path (incoming backlinks).
    pub async fn get_links_to(
        &self,
        path: &str,
        limit: Option<usize>,
    ) -> Result<Vec<ZkNote>, ZkMcpError> {
        let mut args = vec![
            "list".to_string(),
            "--format".to_string(),
            "jsonl".to_string(),
            "--quiet".to_string(),
            "--no-pager".to_string(),
            "--link-to".to_string(),
            link_ref(path),
        ];
        if let Some(limit) = limit {
            args.push("--limit".to_string());
            args.push(limit.to_string());
        }
        let raw_notes = self.run_list(&args).await?;
        Ok(raw_notes.into_iter().map(|n| self.to_note(n)).collect())
    }

    /// Get notes that the given path links TO (outgoing links).
    pub async fn get_linked_by(
        &self,
        path: &str,
        limit: Option<usize>,
    ) -> Result<Vec<ZkNote>, ZkMcpError> {
        let mut args = vec![
            "list".to_string(),
            "--format".to_string(),
            "jsonl".to_string(),
            "--quiet".to_string(),
            "--no-pager".to_string(),
            "--linked-by".to_string(),
            link_ref(path),
        ];
        if let Some(limit) = limit {
            args.push("--limit".to_string());
            args.push(limit.to_string());
        }
        let raw_notes = self.run_list(&args).await?;
        Ok(raw_notes.into_iter().map(|n| self.to_note(n)).collect())
    }

    /// Run a `zk list` command and parse jsonl output.
    async fn run_list(&self, args: &[String]) -> Result<Vec<ZkNoteRaw>, ZkMcpError> {
        let output = self.run_zk(args).await?;
        parse_jsonl_notes(&output)
    }

    /// Execute the zk command and return stdout.
    async fn run_zk(&self, args: &[String]) -> Result<String, ZkMcpError> {
        let output = Command::new(&self.zk_bin)
            .args(args)
            .arg("--notebook-dir")
            .arg(&self.notebook_dir)
            .current_dir(&self.notebook_dir)
            .output()
            .await
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    ZkMcpError::ZkNotFound {
                        path: self.zk_bin.clone(),
                    }
                } else {
                    ZkMcpError::Io(e)
                }
            })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            // zk returns exit code 1 when no results found, which is not an error
            if stderr.contains("no match found") || stderr.trim().is_empty() {
                return Ok(String::new());
            }
            return Err(ZkMcpError::ZkCommand(format!(
                "zk exited with {}: {}",
                output.status, stderr
            )));
        }

        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }

    /// Convert raw zk note to simplified note, extracting title from frontmatter.
    fn to_note(&self, raw: ZkNoteRaw) -> ZkNote {
        // Title is often empty in jsonl; extract from lead/body frontmatter
        let title = if raw.title.is_empty() {
            extract_title_from_lead(&raw.lead).unwrap_or_else(|| raw.filename_stem.clone())
        } else {
            raw.title
        };

        // Build notebook-relative path from absPath
        let path = self.relative_path(&raw.abs_path);

        // Extract first meaningful line as snippet (skip frontmatter)
        let snippet = extract_snippet(&raw.body);

        ZkNote {
            path,
            title,
            created: raw.created,
            modified: raw.modified,
            word_count: raw.word_count,
            tags: raw.tags,
            snippet,
        }
    }

    /// Convert absolute path to notebook-relative path.
    fn relative_path(&self, abs_path: &str) -> String {
        let abs = Path::new(abs_path);
        abs.strip_prefix(&self.notebook_dir)
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| abs_path.to_string())
    }
}

/// Map the public tag sort vocabulary onto zk CLI terms.
fn tag_sort_term(sort: &str) -> String {
    match sort {
        "count" => "note-count".to_string(),
        other => other.to_string(),
    }
}

/// Normalize a notebook-relative note path into the reference form the zk
/// CLI accepts for `--link-to` / `--linked-by`.
///
/// zk resolves these arguments as wikilink-style references against its
/// index, and on Windows it rejects any form carrying the `.md` extension
/// or backslash separators ("could not find notes at: ..."). The accepted
/// form is the extensionless path with forward slashes, e.g.
/// `unix/z7iv` for `unix/z7iv.md`. Root-level names also work with the
/// extension, but stripping it uniformly is harmless.
fn link_ref(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    normalized
        .strip_suffix(".md")
        .unwrap_or(&normalized)
        .to_string()
}

/// Parse jsonl output (one JSON object per line).
pub fn parse_jsonl_notes(output: &str) -> Result<Vec<ZkNoteRaw>, ZkMcpError> {
    let mut notes = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let note: ZkNoteRaw = serde_json::from_str(line)
            .map_err(|e| ZkMcpError::ParseError(format!("failed to parse jsonl line: {}", e)))?;
        notes.push(note);
    }
    Ok(notes)
}

/// Extract title from the lead field which contains frontmatter.
fn extract_title_from_lead(lead: &str) -> Option<String> {
    for line in lead.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("title:") {
            let title = rest.trim().trim_matches('"');
            if !title.is_empty() {
                return Some(title.to_string());
            }
        }
    }
    None
}

/// Extract a snippet from the body, skipping frontmatter.
fn extract_snippet(body: &str) -> String {
    let mut in_frontmatter = false;
    let mut lines_after = Vec::new();

    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed == "---" || trimmed.ends_with("---") {
            if !in_frontmatter {
                in_frontmatter = true;
                continue;
            } else {
                in_frontmatter = false;
                continue;
            }
        }
        if in_frontmatter {
            continue;
        }
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            lines_after.push(trimmed);
            if lines_after.len() >= 3 {
                break;
            }
        }
    }

    lines_after.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_jsonl_notes() {
        let jsonl = r#"{"filename":"test.md","filenameStem":"test","path":"../../test.md","absPath":"/home/user/notebook/test.md","title":"Test","lead":"lead text","body":"body text","snippets":[],"rawContent":"raw","wordCount":10,"tags":[],"metadata":{},"created":"2026-01-01T00:00:00Z","modified":"2026-01-01T00:00:00Z","checksum":"abc"}
{"filename":"test2.md","filenameStem":"test2","path":"../../test2.md","absPath":"/home/user/notebook/test2.md","title":"Test 2","lead":"lead2","body":"body2","snippets":[],"rawContent":"raw2","wordCount":20,"tags":[],"metadata":{},"created":"2026-01-02T00:00:00Z","modified":"2026-01-02T00:00:00Z","checksum":"def"}"#;

        let notes = parse_jsonl_notes(jsonl).unwrap();
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].title, "Test");
        assert_eq!(notes[1].filename, "test2.md");
    }

    #[test]
    fn test_parse_empty() {
        let notes = parse_jsonl_notes("").unwrap();
        assert!(notes.is_empty());
    }

    #[test]
    fn test_extract_title_from_lead() {
        let lead = "---\ntitle: \"My Title\"\ncreated: 2026-01-01\ntags:\n  - dev---";
        assert_eq!(extract_title_from_lead(lead), Some("My Title".to_string()));
    }

    #[test]
    fn test_extract_title_unquoted() {
        let lead = "---\ntitle: My Title\n---";
        assert_eq!(extract_title_from_lead(lead), Some("My Title".to_string()));
    }

    #[test]
    fn test_extract_snippet() {
        let body =
            "---\ntitle: Test\ntags:\n  - dev---\n\n# Heading\n\nFirst paragraph.\nSecond line.";
        let snippet = extract_snippet(body);
        assert!(snippet.contains("First paragraph."));
    }

    #[test]
    fn test_to_note_with_title() {
        let config = crate::config::Config::default();
        let runner = ZkRunner::new(&config);
        let raw = ZkNoteRaw {
            filename: "test.md".into(),
            filename_stem: "test".into(),
            path: "notes/test.md".into(),
            abs_path: format!("{}/notes/test.md", config.general.notebook_dir.display()),
            title: "Explicit Title".into(),
            lead: String::new(),
            body: "# Heading\n\nBody text.".into(),
            word_count: 5,
            tags: vec!["dev".into(), "rust".into()],
            created: "2026-01-01T00:00:00Z".into(),
            modified: "2026-01-01T00:00:00Z".into(),
            checksum: "abc123".into(),
        };
        let note = runner.to_note(raw);
        assert_eq!(note.title, "Explicit Title");
        assert_eq!(note.tags, vec!["dev", "rust"]);
        assert_eq!(note.word_count, 5);
    }

    #[test]
    fn test_to_note_fallback_title_from_lead() {
        let config = crate::config::Config::default();
        let runner = ZkRunner::new(&config);
        let raw = ZkNoteRaw {
            filename: "test.md".into(),
            filename_stem: "test".into(),
            path: "notes/test.md".into(),
            abs_path: format!("{}/notes/test.md", config.general.notebook_dir.display()),
            title: String::new(),
            lead: "---\ntitle: \"From Lead\"\n---".into(),
            body: String::new(),
            word_count: 0,
            tags: vec![],
            created: "2026-01-01T00:00:00Z".into(),
            modified: "2026-01-01T00:00:00Z".into(),
            checksum: "abc123".into(),
        };
        let note = runner.to_note(raw);
        assert_eq!(note.title, "From Lead");
    }

    #[test]
    fn test_tag_sort_term() {
        assert_eq!(tag_sort_term("count"), "note-count");
        assert_eq!(tag_sort_term("name"), "name");
        assert_eq!(tag_sort_term("note-count"), "note-count");
    }

    #[test]
    fn test_link_ref() {
        assert_eq!(link_ref("unix/z7iv.md"), "unix/z7iv");
        assert_eq!(link_ref("unix\\z7iv.md"), "unix/z7iv");
        assert_eq!(link_ref("grocery.md"), "grocery");
        assert_eq!(link_ref("unix/z7iv"), "unix/z7iv");
        // Only a trailing .md is stripped.
        assert_eq!(link_ref("notes/a.md.b.md"), "notes/a.md.b");
    }

    #[test]
    fn test_to_note_fallback_title_from_filename() {
        let config = crate::config::Config::default();
        let runner = ZkRunner::new(&config);
        let raw = ZkNoteRaw {
            filename: "my-note.md".into(),
            filename_stem: "my-note".into(),
            path: "notes/my-note.md".into(),
            abs_path: format!("{}/notes/my-note.md", config.general.notebook_dir.display()),
            title: String::new(),
            lead: "No frontmatter here".into(),
            body: String::new(),
            word_count: 0,
            tags: vec![],
            created: "2026-01-01T00:00:00Z".into(),
            modified: "2026-01-01T00:00:00Z".into(),
            checksum: "abc123".into(),
        };
        let note = runner.to_note(raw);
        assert_eq!(note.title, "my-note");
    }
}
