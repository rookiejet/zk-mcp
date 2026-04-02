use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum ZkMcpError {
    #[error("zk command failed: {0}")]
    ZkCommand(String),

    #[error("zk binary not found at {path}")]
    ZkNotFound { path: PathBuf },

    #[error("note not found: {path}")]
    NoteNotFound { path: String },

    #[error("failed to parse zk output: {0}")]
    ParseError(String),

    #[error("config error: {0}")]
    ConfigError(String),

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    Json(#[from] serde_json::Error),
}
