mod access;
mod config;
mod error;
mod frontmatter;
mod server;
mod tags;
mod zk_runner;

use std::io::Write;

use rmcp::ServiceExt;
use rmcp::transport::io;

use crate::config::Config;
use crate::server::ZkMcpServer;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();

    if args.len() > 1 && args[1] == "init-claude" {
        return init_claude();
    }

    // Logging must go to stderr; stdout is the MCP stdio transport
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();

    let config = Config::load().map_err(|e| anyhow::anyhow!("{}", e))?;
    tracing::info!(
        notebook_dir = %config.general.notebook_dir.display(),
        "starting zk-mcp server"
    );

    let access = config.access();
    tracing::info!(
        writes = access.writes,
        destructive = access.destructive,
        "access mode"
    );

    let server = ZkMcpServer::new(config);
    let service = server.serve(io::stdio()).await?;
    service.waiting().await?;

    Ok(())
}

fn init_claude() -> anyhow::Result<()> {
    let config = Config::load().map_err(|e| anyhow::anyhow!("{}", e))?;
    let bin_path = std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("zk-mcp"));
    let notebook_dir = config.general.notebook_dir.display().to_string();

    if bin_path.components().any(|c| c.as_os_str() == "target") {
        eprintln!(
            "Warning: current binary is in a build directory ({}).",
            bin_path.display()
        );
        eprintln!("  Run `cargo install --path .` first for a stable path in .mcp.json.");
    }

    // Generate .mcp.json
    let mcp_json = serde_json::json!({
        "mcpServers": {
            "zk": {
                "command": bin_path.to_string_lossy(),
                "args": ["--notebook", &notebook_dir]
            }
        }
    });
    let mcp_path = std::path::Path::new(".mcp.json");
    if mcp_path.exists() {
        let existing: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(mcp_path)?)?;
        if existing
            .get("mcpServers")
            .and_then(|s| s.get("zk"))
            .is_some()
        {
            eprintln!(".mcp.json already contains \"zk\" server entry, skipping");
        } else {
            // Merge "zk" entry into existing mcpServers
            let mut merged = existing.clone();
            if let Some(servers) = merged.get_mut("mcpServers").and_then(|s| s.as_object_mut()) {
                servers.insert("zk".to_string(), mcp_json["mcpServers"]["zk"].clone());
            } else {
                merged["mcpServers"] = mcp_json["mcpServers"].clone();
            }
            std::fs::write(mcp_path, serde_json::to_string_pretty(&merged)?)?;
            eprintln!("Added \"zk\" server entry to existing .mcp.json");
        }
    } else {
        std::fs::write(mcp_path, serde_json::to_string_pretty(&mcp_json)?)?;
        eprintln!("Created .mcp.json");
    }

    // Generate CLAUDE.md section
    let zk_section = "\
## ナレッジベース (zk)

zk-mcp を通じてナレッジベースにアクセスできます。

### 使い方
- 過去の設計判断や技術メモを探す → search_notes
- 新しい知見を記録する → create_note (タグ自動正規化あり)
- 今日の作業ログを確認 → get_recent_notes
- プロジェクト関連のナレッジをロード → find_related_context
- 会話の内容をノートに保存 → note_from_conversation prompt

### プロンプト
- `daily_review` — 今日のノート要約・タスク抽出
- `knowledge_lookup` — トピック横断検索
- `note_from_conversation` — 会話内容をノートに構造化
- `weekly_retrospective` — 週間振り返り
- `project_context` — プロジェクト関連ナレッジロード

### ノート構造
- パス: journal/YYYY/MM/DD/HHMM.md
- フォーマット: ノートブックの zk テンプレートに従う（frontmatter はテンプレートが定義する場合のみ）
- タグ: 小文字、ハイフン区切り、スラッシュ階層 (dev/rust)

### 注意
- create_note の戻り値に needs_review があればユーザーに確認を取る
- 新規タグ作成時は既存タグとの重複を確認する
";

    let claude_path = std::path::Path::new("CLAUDE.md");
    if claude_path.exists() {
        let existing = std::fs::read_to_string(claude_path)?;
        if existing.contains("## ナレッジベース (zk)") {
            eprintln!("CLAUDE.md already contains zk-mcp section, skipping");
        } else {
            let mut file = std::fs::OpenOptions::new().append(true).open(claude_path)?;
            write!(file, "\n{}", zk_section)?;
            eprintln!("Appended zk-mcp section to CLAUDE.md");
        }
    } else {
        std::fs::write(claude_path, format!("# CLAUDE.md\n\n{}", zk_section))?;
        eprintln!("Created CLAUDE.md");
    }

    Ok(())
}
