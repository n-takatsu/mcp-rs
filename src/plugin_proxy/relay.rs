//! プラグインの要求を、本体が資格情報を付けてサイトへ送る中継の、共通の形
//! （WordPress #787、ほかのサイトのAPI #841）。`connection`は、この形で
//! 中継を扱い、要求の名前で選ぶ

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tracing::warn;

/// 送っている途中の要求の数（止めるときに、監査ログに残すまで待つ。
/// PR #856のレビュー）
#[derive(Clone)]
pub struct InFlight(Arc<tokio::sync::watch::Sender<usize>>);

impl Default for InFlight {
    fn default() -> Self {
        Self(Arc::new(tokio::sync::watch::channel(0).0))
    }
}

impl InFlight {
    /// 要求を数え始める
    pub fn start(&self) -> RelayTicket {
        self.0.send_modify(|n| *n += 1);
        RelayTicket(self.0.clone())
    }

    /// 送っている途中の要求が無くなるまで、`timeout`まで待つ。`target`は、
    /// 送り先の呼び方（ログに使う）
    pub async fn wait_until_idle(&self, timeout: Duration, plugin: &str, target: &str) {
        let mut in_flight = self.0.subscribe();
        if tokio::time::timeout(timeout, in_flight.wait_for(|n| *n == 0))
            .await
            .is_err()
        {
            warn!(
                "Plugin '{plugin}': a request to {target} did not finish within {} seconds while stopping; it may be missing from the audit log",
                timeout.as_secs()
            );
        }
    }
}

/// 送っている途中の要求を数える（`InFlight::start`）。監査ログに残し終えて
/// 落とすと減らす
pub struct RelayTicket(Arc<tokio::sync::watch::Sender<usize>>);

impl Drop for RelayTicket {
    fn drop(&mut self) {
        self.0.send_modify(|n| *n = n.saturating_sub(1));
    }
}

/// サイトへの中継
#[async_trait]
pub(super) trait SiteRelay: Send + Sync {
    /// プラグインが送る要求の名前（`mcp-rs/wordpress/request`等）
    fn request_method(&self) -> &'static str;
    /// `initialize`の`capabilities.experimental`に書く名前と値
    fn capability(&self) -> (&'static str, Value);
    /// 送り先の呼び方（ログ・エラーの文に使う）
    fn target_name(&self) -> &'static str;
    /// 要求を数え始める。送るタスクを動かす前に呼び、`relay`に渡す
    fn start_relay(&self) -> RelayTicket;
    /// プラグインの要求（`params`）を、サイトへ送る。返すのは、JSON-RPCの
    /// `result`か`error`
    async fn relay(
        &self,
        params: &Value,
        ticket: RelayTicket,
        cancel: Option<crate::mcp::CallCancellation>,
    ) -> Result<Value, Value>;
    /// 送っている途中の要求が無くなるまで、`timeout`まで待つ
    async fn wait_until_idle(&self, timeout: Duration);
}
