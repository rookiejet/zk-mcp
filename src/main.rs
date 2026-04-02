mod config;
mod error;
mod frontmatter;
mod server;
mod tags;
mod zk_runner;

use rmcp::ServiceExt;
use rmcp::transport::io;

use crate::config::Config;
use crate::server::ZkMcpServer;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Logging must go to stderr; stdout is the MCP stdio transport
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();

    let config = Config::load().map_err(|e| anyhow::anyhow!("{}", e))?;
    tracing::info!(
        notebook_dir = %config.general.notebook_dir.display(),
        "starting zk-mcp server"
    );

    let server = ZkMcpServer::new(config);
    let service = server.serve(io::stdio()).await?;
    service.waiting().await?;

    Ok(())
}
