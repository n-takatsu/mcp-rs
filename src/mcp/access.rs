//! 呼び出し元ごとに使えるツール（#52）
//!
//! HTTPモードで、APIキー・アクセストークンごとに、呼び出せるツールを
//! 制限する。STDIOモードは制限しない（ローカルのパイプで、使う人は1人）。

use std::sync::Arc;

use crate::mcp::Tool;

/// 読み取り専用のツール（annotationsの`readOnlyHint: true`）を表す指定
pub const READ_ONLY_PRESET: &str = "@read_only";

/// ツールの指定（`tools = [...]`の1項目）
#[derive(Debug, Clone, PartialEq, Eq)]
enum ToolPattern {
    /// `@read_only`
    ReadOnly,
    /// ツール名。`*`は任意の文字列（空も含む）に合う
    Name(String),
}

impl ToolPattern {
    fn parse(item: &str) -> Result<Self, String> {
        let item = item.trim();
        if item.is_empty() {
            return Err("tool patterns must not be empty".to_string());
        }
        if let Some(preset) = item.strip_prefix('@') {
            return match item {
                READ_ONLY_PRESET => Ok(Self::ReadOnly),
                _ => Err(format!(
                    "unknown tool preset '@{}' (available: {})",
                    preset, READ_ONLY_PRESET
                )),
            };
        }
        Ok(Self::Name(item.to_string()))
    }

    fn matches(&self, tool: &Tool) -> bool {
        match self {
            Self::ReadOnly => tool
                .annotations
                .as_ref()
                .and_then(|a| a.read_only_hint)
                .unwrap_or(false),
            Self::Name(pattern) => glob_match(pattern, &tool.name),
        }
    }
}

/// `*`だけを特別に扱う、単純なワイルドカードの照合
pub(crate) fn glob_match(pattern: &str, name: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == name;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    // 先に前と後ろを確かめる（下で切り出す位置が、文字の境目になるように）
    if name.len() < first.len() + last.len() || !name.starts_with(first) || !name.ends_with(last) {
        return false;
    }
    let mut rest = &name[first.len()..name.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(i) => rest = &rest[i + part.len()..],
            None => return false,
        }
    }
    true
}

/// 呼び出し元が使えるツール
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ToolAccess {
    /// すべてのツール（STDIO・制限を設定していないAPIキー等）
    #[default]
    All,
    /// 指定に合うツールだけ（指定が空なら、どのツールも使えない）
    Only(Arc<Vec<ToolPatternSet>>),
}

/// 1つの設定項目（`tools = [...]`）から作った指定の集まり
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolPatternSet(Vec<ToolPattern>);

impl ToolPatternSet {
    /// `tools = [...]`を読む。知らないプリセット・空の項目はエラー
    pub fn parse(items: &[String]) -> Result<Self, String> {
        items
            .iter()
            .map(|item| ToolPattern::parse(item))
            .collect::<Result<Vec<_>, _>>()
            .map(Self)
    }

    fn matches(&self, tool: &Tool) -> bool {
        self.0.iter().any(|p| p.matches(tool))
    }
}

impl ToolAccess {
    /// `tools`の指定から作る。`None`（省略）はすべてのツール
    pub fn from_patterns(items: Option<&[String]>) -> Result<Self, String> {
        match items {
            None => Ok(Self::All),
            Some(items) => Ok(Self::Only(Arc::new(vec![ToolPatternSet::parse(items)?]))),
        }
    }

    /// いくつかの指定のどれかに合うツール（トークンの複数のスコープ等）
    pub fn any_of(sets: Vec<ToolPatternSet>) -> Self {
        Self::Only(Arc::new(sets))
    }

    pub fn allows(&self, tool: &Tool) -> bool {
        match self {
            Self::All => true,
            Self::Only(sets) => sets.iter().any(|set| set.matches(tool)),
        }
    }

    /// `name`という名前を許しているか（#914）。なくしたツール等、定義の無い
    /// 名前に使う。印が分からないので、`@read_only`では許さない
    pub(crate) fn allows_name(&self, name: &str) -> bool {
        match self {
            Self::All => true,
            Self::Only(sets) => sets.iter().flat_map(|set| &set.0).any(
                |pattern| matches!(pattern, ToolPattern::Name(item) if glob_match(item, name)),
            ),
        }
    }
}

/// リクエストの呼び出し元
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Caller {
    /// 監査ログ・ログに出す名前（APIキーの名前、トークンの主体等）。
    /// ローカル（STDIO）・認証なしは`None`
    pub name: Option<String>,
    /// 呼び出し元の利用者（APIキーの`user_id`、トークンの`sub`、#55）
    pub subject: Option<String>,
    /// 呼び出し元のIPアドレス（HTTPモード、#55）
    pub ip_address: Option<String>,
    pub access: ToolAccess,
}

tokio::task_local! {
    /// 処理中のツール呼び出しの呼び出し元（#55）。ハンドラーが監査ログに
    /// 書くために、`McpServer`が設定する
    static CURRENT_CALLER: Caller;
}

/// `caller`を呼び出し元として、`future`を実行する（#55）
pub async fn with_caller<F: std::future::Future>(caller: Caller, future: F) -> F::Output {
    CURRENT_CALLER.scope(caller, future).await
}

/// 処理中のツール呼び出しの呼び出し元。`with_caller`の外では`None`
pub fn current_caller() -> Option<Caller> {
    CURRENT_CALLER.try_with(Caller::clone).ok()
}

/// ツール呼び出しの監査ログの項目に、呼び出し元と所要時間を加える（#55）。
/// 呼び出し元が分からない（`with_caller`の外）場合は`local`とする
pub fn audit_tool_call_context(
    mut entry: crate::security::AuditLogEntry,
    started: std::time::Instant,
) -> crate::security::AuditLogEntry {
    let caller = current_caller().unwrap_or_default();
    entry.user_id = Some(caller.display_name().to_string());
    if caller.ip_address.is_some() {
        entry.ip_address = caller.ip_address.clone();
    }
    if let Some(subject) = &caller.subject {
        entry = entry.add_metadata("subject".to_string(), subject.clone());
    }
    entry.add_metadata(
        "duration_ms".to_string(),
        started.elapsed().as_millis().to_string(),
    )
}

impl Caller {
    /// 制限のない呼び出し元（STDIO・認証を設定していないHTTP）
    pub fn unrestricted() -> Self {
        Self::default()
    }

    pub fn new(name: impl Into<String>, access: ToolAccess) -> Self {
        Self {
            name: Some(name.into()),
            subject: None,
            ip_address: None,
            access,
        }
    }

    /// HTTPモードで、認証していない呼び出し元か（#543）。HTTPでは接続元の
    /// IPアドレスを付けるが、STDIO（ローカル）では付けない。ネットワーク越しの
    /// 誰にでも、サーバーの内部情報（ファイルのパス等）を見せないために使う
    pub fn is_unauthenticated_remote(&self) -> bool {
        self.name.is_none() && self.ip_address.is_some()
    }

    /// 呼び出し元のIPアドレスを付ける
    pub fn with_ip_address(mut self, ip_address: Option<String>) -> Self {
        self.ip_address = ip_address;
        self
    }

    /// 呼び出し元の利用者（APIキーの`user_id`、トークンの`sub`）を付ける
    pub fn with_subject(mut self, subject: Option<String>) -> Self {
        self.subject = subject;
        self
    }

    /// ログ・監査ログに出す名前
    pub fn display_name(&self) -> &str {
        self.name.as_deref().unwrap_or("local")
    }

    /// 呼び出し元を区別する値（リプレイ攻撃対策のnonce・IDSの記録、#724）。
    /// 名前（`name`）に、利用者（`subject`）があれば加える。OAuthの名前は
    /// `client_id`なので、同じクライアント（公開クライアント等）を使う別の
    /// 利用者が、名前だけでは同じになり、記録・上限を共有していた。
    /// 名前と利用者の組をJSONの配列で表す（PR #725のレビュー。区切りの文字で
    /// つなぐと、名前・利用者に区切りを含めて、別の呼び出し元と同じ値に
    /// できた）。ローカル・認証なしは`None`
    pub fn identity(&self) -> Option<String> {
        let name = self.name.as_deref()?;
        let subject = self.subject.as_deref().unwrap_or_default();
        Some(serde_json::json!([name, subject]).to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::ToolAnnotations;

    /// 呼び出し元を区別する値は、名前に利用者を加える（#724。同じOAuthの
    /// クライアントを使う別の利用者を、別の呼び出し元にする）
    #[test]
    fn test_caller_identity() {
        let caller = |subject: Option<&str>| {
            Caller::new("oauth:public-app", ToolAccess::All)
                .with_subject(subject.map(str::to_string))
        };
        assert_eq!(
            caller(Some("alice")).identity().as_deref(),
            Some(r#"["oauth:public-app","alice"]"#)
        );
        assert_ne!(
            caller(Some("alice")).identity(),
            caller(Some("bob")).identity()
        );
        assert_eq!(
            caller(None).identity().as_deref(),
            Some(r#"["oauth:public-app",""]"#)
        );
        assert_eq!(caller(Some("")).identity(), caller(None).identity());
        assert_eq!(Caller::unrestricted().identity(), None);
        // 名前・利用者に区切りのような文字を入れても、別の組と同じ値にならない
        // （PR #725のレビュー）
        let pair = |name: &str, subject: &str| {
            Caller::new(name, ToolAccess::All)
                .with_subject(Some(subject.to_string()))
                .identity()
        };
        assert_ne!(
            pair("api_key:worker", "alice) (sub bob"),
            pair("api_key:worker (sub alice)", "bob")
        );
        assert_ne!(pair("a\",\"b", "c"), pair("a", "b\",\"c"));
    }

    fn tool(name: &str, read_only: Option<bool>) -> Tool {
        Tool {
            name: name.to_string(),
            annotations: read_only.map(|r| ToolAnnotations {
                read_only_hint: Some(r),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn test_glob_match() {
        assert!(glob_match("get_posts", "get_posts"));
        assert!(!glob_match("get_posts", "get_post"));
        assert!(glob_match("*", "anything"));
        assert!(glob_match("*", ""));
        assert!(glob_match("fs__*", "fs__read_file"));
        assert!(!glob_match("fs__*", "other__read_file"));
        assert!(glob_match("get_*", "get_"));
        assert!(glob_match("*_post", "delete_post"));
        assert!(glob_match("fs__*_file", "fs__read_text_file"));
        assert!(!glob_match("fs__*_file", "fs__list_directory"));
        assert!(glob_match("a*b*c", "abc"));
        assert!(!glob_match("a*b*c", "acb"));
        // 前と後ろが重なる場合
        assert!(!glob_match("ab*ba", "aba"));
    }

    #[test]
    fn test_tool_access() {
        let read_only = tool("get_posts", Some(true));
        let write = tool("delete_post", Some(false));
        let plain = tool("fs__read_file", None);

        assert!(ToolAccess::All.allows(&write));

        let access = ToolAccess::from_patterns(Some(&["@read_only".to_string()])).unwrap();
        assert!(access.allows(&read_only));
        assert!(!access.allows(&write));
        // annotationsの無いツールは、読み取り専用として扱わない
        assert!(!access.allows(&plain));

        let access =
            ToolAccess::from_patterns(Some(&["fs__*".to_string(), "delete_post".to_string()]))
                .unwrap();
        assert!(access.allows(&plain));
        assert!(access.allows(&write));
        assert!(!access.allows(&read_only));

        let none = ToolAccess::from_patterns(Some(&[])).unwrap();
        assert!(!none.allows(&read_only));

        assert_eq!(ToolAccess::from_patterns(None).unwrap(), ToolAccess::All);
        assert!(ToolAccess::from_patterns(Some(&["@admin".to_string()])).is_err());
        assert!(ToolAccess::from_patterns(Some(&[" ".to_string()])).is_err());

        let union = ToolAccess::any_of(vec![
            ToolPatternSet::parse(&["@read_only".to_string()]).unwrap(),
            ToolPatternSet::parse(&["delete_*".to_string()]).unwrap(),
        ]);
        assert!(union.allows(&read_only));
        assert!(union.allows(&write));
        assert!(!union.allows(&plain));
        assert!(!ToolAccess::any_of(Vec::new()).allows(&read_only));
    }
}
