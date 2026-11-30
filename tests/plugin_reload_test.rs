//! 動いている間の`[[plugins]]`の反映（#849）を、本物のプラグイン（このmcp-rs）で
//! 確かめる

use std::sync::Arc;

use mcp_rs::mcp::HandlerRegistry;
use mcp_rs::plugin_reload::PluginReloader;
use mcp_rs::security::AuditLogger;

const BASE: &str =
    "[server]\ncheck_updates = false\n\n[transport]\ntype = \"stdio\"\n\n[handlers]\n";

/// 起動できなかったプラグインは、同じ中身で保存し直すと起動し直し、起動できたら
/// 失敗の知らせが消える（PR #854のレビュー）
#[tokio::test]
async fn test_failed_plugin_starts_after_saving_again() {
    let folder = tempfile::tempdir().unwrap();
    let inner = folder.path().join("inner.toml");
    std::fs::write(&inner, BASE).unwrap();
    // まだ無いコマンド（後で、このmcp-rsを写す）
    let command = folder
        .path()
        .join(format!("inner-mcp-rs{}", std::env::consts::EXE_SUFFIX));
    let outer = folder.path().join("config.toml");
    let content = format!(
        "{BASE}\n[[plugins]]\nname = \"inner\"\ncommand = {}\nargs = [\"--config\", {}]\n",
        toml::Value::from(command.to_string_lossy().into_owned()),
        toml::Value::from(inner.to_string_lossy().into_owned()),
    );
    std::fs::write(&outer, &content).unwrap();

    let registry = HandlerRegistry::default();
    let mut reloader = PluginReloader::new(
        registry.clone(),
        outer.clone(),
        Arc::new(AuditLogger::with_defaults()),
        &[],
        Vec::new(),
        Vec::new(),
        false,
    );
    // 足したが、コマンドが無いので起動できない
    reloader.check(std::future::pending()).await;
    let failed = |registry: &HandlerRegistry| {
        registry
            .status()
            .plugin_failures
            .iter()
            .any(|(name, _)| name == "inner")
    };
    assert!(failed(&registry));
    assert!(registry.names().is_empty());

    // コマンドを用意し、同じ中身で保存し直す（更新日時だけが変わる）
    std::fs::copy(env!("CARGO_BIN_EXE_mcp-rs"), &command).unwrap();
    std::fs::write(&outer, &content).unwrap();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    std::fs::File::options()
        .write(true)
        .open(&outer)
        .unwrap()
        .set_modified(later)
        .unwrap();
    reloader.check(std::future::pending()).await;
    assert_eq!(registry.names(), vec!["plugin:inner".to_string()]);
    assert!(!failed(&registry), "the failure was not cleared");

    // 片付ける
    for (_, handler) in registry.snapshot().iter() {
        handler.shutdown().await;
    }
}
