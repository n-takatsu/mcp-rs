//! プラグインの信頼度（#844）
//!
//! プラグインを、公式（mcp-rsが作り、署名したもの）・コミュニティ（審査を
//! 通り、mcp-rsが署名した一覧に載ったもの）・未検証（それ以外）に分ける。
//! 信頼度は設定ファイルの自己申告では決めず、mcp-rsが確かめられる証拠
//! （イメージの署名・審査の一覧）から決める。他人が書いた設定ファイルが、
//! 未検証のプラグインを公式と名乗らせられないように。
//!
//! 署名と一覧を確かめる仕組みはまだ無いので、今はすべてのプラグインを未検証
//! として扱う。表示（`plugin list`・`plugin ui`・`mcp-rs check`・ログ・
//! `mcp_rs_status`）と、未検証の既定の守り（`plugin add`・`plugin keyring set`
//! での確認、子プロセスで動かすときの警告）は、ここで決めた信頼度を使う。

use crate::config::PluginConfig;

/// プラグインの信頼度
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PluginTrust {
    /// mcp-rsが作ったプラグイン。署名を確かめる仕組みを足すまでは使わない
    #[allow(dead_code)]
    Official,
    /// 審査を通ったプラグイン。審査の一覧を確かめる仕組みを足すまでは使わない
    #[allow(dead_code)]
    Community,
    /// 上のどちらでもないプラグイン
    Unverified,
}

impl PluginTrust {
    /// プラグインの信頼度。`image`はコンテナ・Kubernetesで動かすプラグインの
    /// イメージ（子プロセスで動かすものは`None`）。公式・コミュニティは、
    /// イメージのダイジェストの署名と審査の一覧で決める予定で、それまでは
    /// すべて未検証
    pub(crate) fn of(_image: Option<&str>) -> Self {
        PluginTrust::Unverified
    }

    /// 設定の`[[plugins]]`の信頼度（`of`に、コンテナ・Kubernetesのイメージを渡す）
    pub(crate) fn of_config(config: &PluginConfig) -> Self {
        let image = config
            .container
            .as_ref()
            .map(|container| container.image.as_str())
            .or_else(|| {
                config
                    .kubernetes
                    .as_ref()
                    .map(|kubernetes| kubernetes.image.as_str())
            });
        Self::of(image)
    }

    /// 表示に使う名前
    pub(crate) fn label(self) -> &'static str {
        match self {
            PluginTrust::Official => "official",
            PluginTrust::Community => "community",
            PluginTrust::Unverified => "unverified",
        }
    }

    /// 未検証なら`true`
    pub(crate) fn is_unverified(self) -> bool {
        self == PluginTrust::Unverified
    }
}

/// 未検証のプラグインで起きうることの説明（`plugin add`・`plugin keyring set`）
pub(crate) const UNVERIFIED_NOTICE: &str = "mcp-rs has not checked who made this plugin or what it does. It can return wrong or harmful results to the AI, and it can use whatever you give it (environment variables, API keys, the hosts it may reach) as it likes";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_every_plugin_is_unverified_for_now() {
        assert_eq!(PluginTrust::of(None), PluginTrust::Unverified);
        assert_eq!(
            PluginTrust::of(Some("ghcr.io/n-takatsu/example@sha256:0123")),
            PluginTrust::Unverified
        );
        assert!(PluginTrust::of(None).is_unverified());
        assert_eq!(PluginTrust::Unverified.label(), "unverified");
        assert_eq!(PluginTrust::Official.label(), "official");
        assert_eq!(PluginTrust::Community.label(), "community");
    }
}
