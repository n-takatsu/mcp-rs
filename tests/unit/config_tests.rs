//! Configuration Tests
//!
//! 設定システムの単体テスト

use mcp_rs::config::{McpConfig, TransportConfig};

#[tokio::test]
async fn test_config_creation() {
    let config = McpConfig::default();
    assert_eq!(config.server.log_level.as_deref(), Some("info"));
}

#[tokio::test]
async fn test_transport_config() {
    let transport = TransportConfig {
        transport_type: Some("stdio".to_string()),
        http: None,
    };

    assert_eq!(transport.transport_type, Some("stdio".to_string()));
    // TODO: 実際のフィールド構造に合わせて修正
}
