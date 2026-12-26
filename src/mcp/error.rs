use crate::mcp::JsonRpcError;
use thiserror::Error;

#[derive(Error, Debug)]
#[allow(dead_code)]
pub enum McpError {
    #[error("JSON-RPC error: {0}")]
    JsonRpc(String),

    #[error("Invalid request: {0}")]
    InvalidRequest(String),

    #[error("Invalid method: {0}")]
    InvalidMethod(String),

    #[error("Invalid parameters: {0}")]
    InvalidParams(String),

    #[error("Tool not found: {0}")]
    ToolNotFound(String),

    #[error("Resource not found: {0}")]
    ResourceNotFound(String),

    #[error("Method not found: {0}")]
    MethodNotFound(String),

    #[error("Internal error: {0}")]
    Internal(String),

    #[error("External API error: {0}")]
    ExternalApi(String),

    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Other error: {0}")]
    Other(String),
}

/// 外部のサービスの応答の本文を、そのままエラーの文に入れるときの前置き。
/// 監査ログには、ここから後ろを残さない（`McpError::audit_text`、#910）
pub(crate) const RAW_BODY_NOTE: &str = "; the response body starts with: ";

/// 外部のサービスの応答を解析できなかったときの、解析のエラーの前置き。
/// 解析のエラーの文は、応答の値（`invalid type: string "..."`）を含みうるので、
/// 監査ログには、ここから後ろを残さない（PR #944のレビュー）
pub(crate) const PARSE_ERROR_NOTE: &str = "; the parser said: ";

impl McpError {
    /// 監査ログに残すエラーの文。外部のサービスの応答の本文は、要求の中身を
    /// 含みうるので残さない（#910）
    pub(crate) fn audit_text(&self) -> String {
        // JSONの値を型にできなかったエラーの文は、その値を含みうる（PR #946の
        // レビュー）
        if let McpError::Serialization(e) = self {
            return format!(
                "Serialization error: {:?} (details not recorded)",
                e.classify()
            );
        }
        let text = self.to_string();
        match response_note_at(&text) {
            Some(at) => format!("{} (response body not recorded)", &text[..at]),
            None => text,
        }
    }
}

/// エラーの文の中で、外部のサービスの応答の値が始まる位置。監査ログに残す
/// 文を足すときは、ここより前に入れる（PR #946のレビュー）
pub(crate) fn response_note_at(text: &str) -> Option<usize> {
    [RAW_BODY_NOTE, PARSE_ERROR_NOTE]
        .iter()
        .filter_map(|note| text.find(note))
        .min()
}

impl From<McpError> for crate::mcp::JsonRpcError {
    fn from(err: McpError) -> Self {
        match err {
            McpError::JsonRpc(msg) => JsonRpcError {
                code: -32603,
                message: msg,
                data: None,
            },
            McpError::InvalidMethod(msg) => JsonRpcError {
                code: -32601,
                message: format!("Method not found: {}", msg),
                data: None,
            },
            McpError::InvalidParams(msg) => JsonRpcError {
                code: -32602,
                message: format!("Invalid params: {}", msg),
                data: None,
            },
            _ => JsonRpcError {
                code: -32603,
                message: err.to_string(),
                data: None,
            },
        }
    }
}
