//! 許可した名前空間だけを通す、WordPressの汎用のRESTツール（#788）
//!
//! プラグインが足したREST API（`redirection/v1`・`rankmath/v1`等）を、
//! プラグインごとの道具を作らずに使う。読む（`get_rest_data`。`GET`）と、
//! 変える（`run_rest_request`。`POST`・`PUT`・`PATCH`・`DELETE`）の2つの
//! ツールで使う。通すのは、設定の`rest_namespaces`で許した名前空間と
//! メソッドだけ（既定は何も通さない。メソッドを省くと`GET`だけ）。本体の
//! 道具と違い、送る値は確かめないので、何を許すかは利用者が決める

use super::*;
use crate::config::RestNamespaceConfig;

/// 設定で許した、1つの名前空間（小文字にそろえたもの）
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AllowedRestNamespace {
    namespace: String,
    methods: Vec<reqwest::Method>,
}

/// JSONでない応答を返す文字数の上限
const MAX_REST_TEXT_CHARS: usize = 100_000;

/// 設定で許せる、データを変えるメソッド
const WRITE_METHODS: &[&str] = &["POST", "PUT", "PATCH", "DELETE"];

/// 設定に書けない名前空間の、最初の区切り。本体の道具の決まり（`wp/v2`）と、
/// abilityのツールの決まり（`wp-abilities`の`abilities`）を、汎用のツールで
/// 迂回させない。`batch`は、ほかの経路への要求をまとめて送れる
const RESERVED_NAMESPACES: &[&str] = &["wp", "wp-abilities", "batch"];

/// 経路の1つの区切りか。WordPressの経路で使う文字だけ。`.`・`..`、
/// `%`（エンコードで名前空間の外に出る）、`?`・`#`は通さない
fn is_path_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~'))
}

/// 設定の`rest_namespaces`を確かめ、小文字にそろえる
pub(super) fn check_rest_namespaces(
    configs: &[RestNamespaceConfig],
) -> Result<Vec<AllowedRestNamespace>, String> {
    let mut allowed: Vec<AllowedRestNamespace> = Vec::new();
    for config in configs {
        let namespace = config
            .namespace
            .trim()
            .trim_matches('/')
            .to_ascii_lowercase();
        if !namespace.split('/').all(is_path_segment) {
            return Err(format!(
                "rest_namespaces: '{}' is not a REST namespace such as 'redirection/v1' (letters, digits, '-', '_', '.' and '~' between '/')",
                config.namespace
            ));
        }
        let first = namespace.split('/').next().unwrap_or_default();
        if RESERVED_NAMESPACES.contains(&first) {
            return Err(format!(
                "rest_namespaces: '{}' cannot be allowed: use the WordPress tools for wp/v2, get_ability_result and run_ability (with abilities) for wp-abilities, and no batch requests",
                config.namespace
            ));
        }
        if allowed.iter().any(|a| a.namespace == namespace) {
            return Err(format!(
                "rest_namespaces: '{}' is listed twice",
                config.namespace
            ));
        }
        let methods = match &config.methods {
            None => vec![reqwest::Method::GET],
            Some(methods) if methods.is_empty() => {
                return Err(format!(
                    "rest_namespaces: methods of '{}' is empty: list at least one, or leave methods out for GET only",
                    config.namespace
                ))
            }
            Some(methods) => {
                let mut list = Vec::new();
                for method in methods {
                    let upper = method.trim().to_ascii_uppercase();
                    if upper != "GET" && !WRITE_METHODS.contains(&upper.as_str()) {
                        return Err(format!(
                            "rest_namespaces: method '{method}' of '{}' is not GET, POST, PUT, PATCH or DELETE",
                            config.namespace
                        ));
                    }
                    let method = reqwest::Method::from_bytes(upper.as_bytes())
                        .map_err(|e| format!("rest_namespaces: {e}"))?;
                    if !list.contains(&method) {
                        list.push(method);
                    }
                }
                list
            }
        };
        allowed.push(AllowedRestNamespace { namespace, methods });
    }
    Ok(allowed)
}

/// 許した名前空間の一覧の文（エラーで、AIに使えるものを示す）
fn allowed_list(allowed: &[AllowedRestNamespace]) -> String {
    allowed
        .iter()
        .map(|a| {
            let methods: Vec<&str> = a.methods.iter().map(reqwest::Method::as_str).collect();
            format!("{} ({})", a.namespace, methods.join(", "))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// 監査ログに書く`path`。経路の形（`checked_rest_path`が受け付ける文字）の
/// ものだけを、そのまま書く。ほかは、URLの資格情報等が入りうるので書かない
/// （PR #887のレビュー）
pub(super) fn loggable_rest_path(value: &serde_json::Value) -> String {
    let path = value.as_str().unwrap_or_default().trim().trim_matches('/');
    if !path.is_empty() && path.split('/').all(is_path_segment) {
        path.to_string()
    } else {
        "(not a REST route)".to_string()
    }
}

/// ツールの説明の、許した名前空間を並べる前の文。複数のサイトでは、
/// サイトごとのものに置き換える
pub(crate) const REST_NAMESPACES_NOTE: &str = "Allowed in rest_namespaces in the mcp-rs config";

/// 汎用のRESTツールの説明に、設定で許した名前空間とメソッドを足す（PR #887
/// のレビュー）。AIが、断られる要求を送る前に、使えるものを知るように
pub(super) fn with_allowed_rest_namespaces(tool: &mut Tool, allowed: &[AllowedRestNamespace]) {
    if tool.name != "get_rest_data" && tool.name != "run_rest_request" {
        return;
    }
    let list = if allowed.is_empty() {
        "none (ask the user to add rest_namespaces to use this tool)".to_string()
    } else {
        allowed_list(allowed)
    };
    tool.description = format!("{} {REST_NAMESPACES_NOTE}: {list}.", tool.description);
}

/// ツールの`path`を確かめ、許した名前空間とメソッドに合うかを見る。返すのは
/// 先頭の`/`を除いた経路
fn checked_rest_path(
    allowed: &[AllowedRestNamespace],
    path: &str,
    method: &reqwest::Method,
) -> Result<String, String> {
    let path = path.trim().trim_matches('/');
    // `/wp-json/redirection/v1/...`と書かれても受け付ける
    let path = path.strip_prefix("wp-json/").unwrap_or(path);
    if !path.split('/').all(is_path_segment) {
        return Err("path is not a REST route such as 'redirection/v1/redirect': use letters, digits, '-', '_', '.' and '~' between '/', with no '..', '%', '?' or '#'. Put query parameters in query".to_string());
    }
    if allowed.is_empty() {
        return Err("no REST namespace is allowed on this site: mcp-rs sends requests only to the namespaces listed in rest_namespaces in the [handlers.wordpress] config, e.g. rest_namespaces = [{ namespace = \"redirection/v1\" }]. Ask the user to add one".to_string());
    }
    // WordPressは経路を、大文字と小文字を区別せずに選ぶ
    let lower = path.to_ascii_lowercase();
    let matched = allowed
        .iter()
        .filter(|a| lower == a.namespace || lower.starts_with(&format!("{}/", a.namespace)))
        .max_by_key(|a| a.namespace.len());
    let Some(matched) = matched else {
        return Err(format!(
            "path '{path}' is not in a namespace allowed in rest_namespaces in the mcp-rs config. Allowed: {}",
            allowed_list(allowed)
        ));
    };
    if !matched.methods.contains(method) {
        return Err(format!(
            "{method} is not allowed for {} in rest_namespaces in the mcp-rs config. Allowed: {}. Ask the user to add it to methods",
            matched.namespace,
            allowed_list(allowed)
        ));
    }
    Ok(path.to_string())
}

/// 問い合わせの名前か。WordPressの振る舞いを変える名前は通さない。
/// `_method`はメソッドを（`GET`でも削除に）、`rest_route`は経路を（許した
/// 名前空間の外へ）変え、`_embed`はほかの名前空間の中身を埋め込む。
/// `_fields`（返す項目を絞る）だけは通す。PHPは名前の`.`・空白を`_`に
/// 変えるので、英数字・`_`・`-`だけにする
fn is_query_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && (!key.starts_with('_') || key == "_fields")
        && !key.eq_ignore_ascii_case("rest_route")
}

/// 入れ子の名前に使えるか（`filter[status]`の`status`）
fn is_nested_query_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// ツールの`query`を、問い合わせの組にする
fn rest_query(query: Option<&serde_json::Value>) -> Result<Vec<(String, String)>, String> {
    // 断った名前だけでなく、その親の名前もエラーに入れない（PR #917の
    // レビュー）
    fn check_nested(value: &serde_json::Value) -> Result<(), String> {
        match value {
            serde_json::Value::Object(map) => {
                for (k, v) in map {
                    if !is_nested_query_key(k) {
                        return Err("a name inside a query parameter is not allowed: use only letters, digits, '_' and '-'".to_string());
                    }
                    check_nested(v)?;
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    check_nested(item)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    let mut pairs = Vec::new();
    let map = match query {
        None | Some(serde_json::Value::Null) => return Ok(pairs),
        Some(serde_json::Value::Object(map)) => map,
        Some(_) => {
            return Err("query must be an object such as {\"per_page\": 10}".to_string());
        }
    };
    for (key, value) in map {
        if !is_query_key(key) {
            // 確かめていない名前は、エラー（監査ログに残る）に入れない（#910）
            return Err("a query parameter name is not allowed: use letters, digits, '_' and '-'; names starting with '_' (except _fields) and rest_route change how WordPress handles the request".to_string());
        }
        check_nested(value)?;
        php_query_pairs(key.clone(), value, &mut pairs).map_err(|reason| {
            format!("{reason} in query: the URL query cannot carry null or empty arrays and objects; leave the parameter out")
        })?;
    }
    Ok(pairs)
}

/// 経路の無い404を、分かる言葉にする
fn explain_no_route(error: McpError, path: &str) -> McpError {
    match error {
        McpError::ExternalApi(message) if message.contains("rest_no_route") => {
            McpError::ExternalApi(format!(
                "No REST route '{path}' with this method on this site (is the plugin active?). get_rest_data with the namespace as path, e.g. 'redirection/v1', lists its routes: {message}"
            ))
        }
        other => other,
    }
}

impl WordPressHandler {
    /// `get_rest_data`（`GET`）・`run_rest_request`（ほか）の本体
    pub(super) async fn rest_request(
        &self,
        method: reqwest::Method,
        path: &str,
        query: Option<&serde_json::Value>,
        body: Option<&serde_json::Value>,
    ) -> Result<String, McpError> {
        let path = checked_rest_path(&self.rest_namespaces, path, &method)
            .map_err(McpError::InvalidParams)?;
        let query = rest_query(query).map_err(McpError::InvalidParams)?;
        let url = format!("{}/wp-json/{}", self.base_url, path);
        info!("WordPress REST request {} {}", method, path);
        let response = self
            .send_with_retry_using(&self.rest_client, || {
                let mut request = self.client.request(method.clone(), &url).query(&query);
                if let Some(body) = body {
                    request = request.json(body);
                }
                Ok(self.authed(request))
            })
            .await
            .map_err(|e| explain_no_route(e, &path))?;
        let label = format!("{method} {path}");
        if response.body.iter().all(u8::is_ascii_whitespace) {
            return Ok(format!("{label} succeeded with no response body"));
        }
        let mut text = match serde_json::from_slice::<serde_json::Value>(&response.body) {
            Ok(value) => result_text(&label, &value),
            Err(_) => {
                let raw = String::from_utf8_lossy(&response.body);
                format!(
                    "Result of {label} (not JSON):\n{}",
                    truncate_chars_with_ellipsis(&raw, MAX_REST_TEXT_CHARS)
                )
            }
        };
        // 一覧の件数とページ数（`per_page`・`page`で次を読む）
        let header = |name: &str| {
            response
                .headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        };
        if let (Some(total), Some(pages)) = (header("x-wp-total"), header("x-wp-totalpages")) {
            text.push_str(&format!(
                "\n(X-WP-Total: {total}, X-WP-TotalPages: {pages}; use page and per_page in query for the other pages)"
            ));
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed() -> Vec<AllowedRestNamespace> {
        check_rest_namespaces(&[
            RestNamespaceConfig {
                namespace: "redirection/v1".to_string(),
                methods: None,
            },
            RestNamespaceConfig {
                namespace: "/RankMath/v1/".to_string(),
                methods: Some(vec!["get".to_string(), "POST".to_string()]),
            },
        ])
        .unwrap()
    }

    #[test]
    fn test_check_rest_namespaces() {
        let allowed = allowed();
        assert_eq!(allowed[0].methods, vec![reqwest::Method::GET]);
        assert_eq!(allowed[1].namespace, "rankmath/v1");
        assert_eq!(
            allowed[1].methods,
            vec![reqwest::Method::GET, reqwest::Method::POST]
        );
        let config = |namespace: &str, methods: Option<Vec<&str>>| RestNamespaceConfig {
            namespace: namespace.to_string(),
            methods: methods.map(|m| m.into_iter().map(str::to_string).collect()),
        };
        for (configs, why) in [
            (vec![config("wp/v2", None)], "cannot be allowed"),
            (vec![config("WP", None)], "cannot be allowed"),
            (vec![config("wp-abilities/v1", None)], "cannot be allowed"),
            (vec![config("batch/v1", None)], "cannot be allowed"),
            (vec![config("a/../wp/v2", None)], "is not a REST namespace"),
            (vec![config("a%2Fb", None)], "is not a REST namespace"),
            (vec![config("", None)], "is not a REST namespace"),
            (vec![config("a/v1", Some(vec![]))], "is empty"),
            (vec![config("a/v1", Some(vec!["HEAD"]))], "is not GET"),
            (
                vec![config("a/v1", None), config("A/v1/", None)],
                "listed twice",
            ),
        ] {
            let error = check_rest_namespaces(&configs).unwrap_err();
            assert!(error.contains(why), "{configs:?}: {error}");
        }
    }

    #[test]
    fn test_checked_rest_path() {
        let allowed = allowed();
        let get = reqwest::Method::GET;
        let post = reqwest::Method::POST;
        assert_eq!(
            checked_rest_path(&allowed, "/redirection/v1/redirect/5", &get).unwrap(),
            "redirection/v1/redirect/5"
        );
        assert_eq!(
            checked_rest_path(&allowed, "/wp-json/redirection/v1", &get).unwrap(),
            "redirection/v1"
        );
        // WordPressは大文字と小文字を区別しない
        assert_eq!(
            checked_rest_path(&allowed, "RankMath/v1/updateMeta", &post).unwrap(),
            "RankMath/v1/updateMeta"
        );
        for (path, method, why) in [
            ("redirection/v1/redirect", &post, "POST is not allowed"),
            ("redirection/v10", &get, "is not in a namespace allowed"),
            ("wp/v2/users", &get, "is not in a namespace allowed"),
            (
                "redirection/v1/../../wp/v2/users",
                &get,
                "is not a REST route",
            ),
            ("redirection/v1/%2e%2e/wp/v2", &get, "is not a REST route"),
            (
                "redirection/v1/x?rest_route=/wp/v2/users",
                &get,
                "is not a REST route",
            ),
            ("redirection/v1//x", &get, "is not a REST route"),
            ("redirection/v1/x#y", &get, "is not a REST route"),
        ] {
            let error = checked_rest_path(&allowed, path, method).unwrap_err();
            assert!(error.contains(why), "{path}: {error}");
        }
        let error = checked_rest_path(&[], "redirection/v1", &get).unwrap_err();
        assert!(error.contains("no REST namespace is allowed"), "{error}");
    }

    #[test]
    fn test_loggable_rest_path() {
        assert_eq!(
            loggable_rest_path(&serde_json::json!("/redirection/v1/redirect/5")),
            "redirection/v1/redirect/5"
        );
        for value in [
            serde_json::json!("https://alice:secret@example.com/wp-json/redirection/v1"),
            serde_json::json!("redirection/v1?token=secret"),
            serde_json::json!(""),
            serde_json::json!(5),
        ] {
            assert_eq!(loggable_rest_path(&value), "(not a REST route)", "{value}");
        }
        // 断るエラーにも、渡された値を出さない
        let error = checked_rest_path(
            &allowed(),
            "https://alice:secret@example.com/wp-json/redirection/v1",
            &reqwest::Method::GET,
        )
        .unwrap_err();
        assert!(!error.contains("secret"), "{error}");
    }

    #[test]
    fn test_with_allowed_rest_namespaces() {
        let tools = tool_definitions();
        let tool = |name: &str| tools.iter().find(|t| t.name == name).unwrap().clone();
        let mut get = tool("get_rest_data");
        with_allowed_rest_namespaces(&mut get, &allowed());
        assert!(
            get.description.ends_with(
                "Allowed in rest_namespaces in the mcp-rs config: redirection/v1 (GET), rankmath/v1 (GET, POST)."
            ),
            "{}",
            get.description
        );
        let mut run = tool("run_rest_request");
        with_allowed_rest_namespaces(&mut run, &[]);
        assert!(
            run.description.contains(": none (ask the user"),
            "{}",
            run.description
        );
        let mut other = tool("get_posts");
        let before = other.description.clone();
        with_allowed_rest_namespaces(&mut other, &allowed());
        assert_eq!(other.description, before);
    }

    #[test]
    fn test_rest_query() {
        let mut pairs = rest_query(Some(&serde_json::json!({
            "per_page": 10,
            "filterBy": {"status": "enabled"},
            "_fields": "id,url"
        })))
        .unwrap();
        pairs.sort();
        assert_eq!(
            pairs,
            vec![
                ("_fields".to_string(), "id,url".to_string()),
                ("filterBy[status]".to_string(), "enabled".to_string()),
                ("per_page".to_string(), "10".to_string()),
            ]
        );
        assert!(rest_query(None).unwrap().is_empty());
        for (query, why) in [
            (serde_json::json!({"_method": "DELETE"}), "is not allowed"),
            (
                serde_json::json!({"rest_route": "/wp/v2/users"}),
                "is not allowed",
            ),
            (
                serde_json::json!({"REST_ROUTE": "/wp/v2/users"}),
                "is not allowed",
            ),
            (serde_json::json!({"_embed": "1"}), "is not allowed"),
            (serde_json::json!({".method": "DELETE"}), "is not allowed"),
            (serde_json::json!({"a b": 1}), "is not allowed"),
            (
                serde_json::json!({"a": {"b]": 1}}),
                "a name inside a query parameter is not allowed",
            ),
            (serde_json::json!({"ids": []}), "empty array"),
            (serde_json::json!(["x"]), "must be an object"),
        ] {
            let error = rest_query(Some(&query)).unwrap_err();
            assert!(error.contains(why), "{query}: {error}");
        }
        // 断った名前は、エラー（監査ログに残る）に入れない（#910）
        for query in [
            serde_json::json!({"https://user:secret@example.com": 1}),
            serde_json::json!({"a": {"https://user:secret@example.com": 1}}),
            serde_json::json!({"a": {"secret": {"b]": 1}}}),
            serde_json::json!({"a": {"secret": null}}),
            serde_json::json!({"a": {"secret": []}}),
        ] {
            let error = rest_query(Some(&query)).unwrap_err();
            assert!(!error.contains("secret"), "{error}");
        }
    }

    #[tokio::test]
    async fn test_rest_tools() {
        let (base_url, requests) = spawn_routing_capturing_server(vec![
            (
                "/wp-json/redirection/v1/redirect",
                serde_json::json!({"items": [{"id": 1, "url": "/old"}], "total": 1}).to_string(),
            ),
            (
                "/wp-json/rankmath/v1/updateMeta",
                serde_json::json!({"slug": true}).to_string(),
            ),
        ])
        .await;
        let mut handler = handler_for_local_server(base_url);
        handler.rest_namespaces = Arc::new(allowed());

        let read = call_tool_with(
            &handler,
            "get_rest_data",
            serde_json::json!({"path": "redirection/v1/redirect", "query": {"per_page": 5}}),
        )
        .await
        .unwrap();
        let text = tool_text(&read);
        assert!(
            text.starts_with("Result of GET redirection/v1/redirect:"),
            "{text}"
        );
        assert!(text.contains("\"url\": \"/old\""), "{text}");

        let written = call_tool_with(
            &handler,
            "run_rest_request",
            serde_json::json!({
                "method": "POST",
                "path": "rankmath/v1/updateMeta",
                "body": {"objectType": "post", "objectID": 530, "meta": {"rank_math_title": "T"}}
            }),
        )
        .await
        .unwrap();
        assert!(tool_text(&written).contains("\"slug\": true"));

        let captured = requests.lock().await.clone();
        assert!(
            captured
                .iter()
                .any(|(line, _)| line == "GET /wp-json/redirection/v1/redirect?per_page=5"),
            "{captured:?}"
        );
        let (_, body) = captured
            .iter()
            .find(|(line, _)| line == "POST /wp-json/rankmath/v1/updateMeta")
            .expect("the write is sent with POST");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(body).unwrap(),
            serde_json::json!({"objectType": "post", "objectID": 530, "meta": {"rank_math_title": "T"}})
        );

        // 許していないもの・メソッドの取り違えは、送らずに断る
        let before = requests.lock().await.len();
        for (tool, args, why) in [
            (
                "get_rest_data",
                serde_json::json!({"path": "wp/v2/users"}),
                "is not in a namespace allowed",
            ),
            (
                "run_rest_request",
                serde_json::json!({"method": "DELETE", "path": "redirection/v1/redirect/1"}),
                "DELETE is not allowed",
            ),
            (
                "run_rest_request",
                serde_json::json!({"method": "GET", "path": "redirection/v1/redirect"}),
                "use get_rest_data",
            ),
            (
                "get_rest_data",
                serde_json::json!({"path": "redirection/v1/redirect", "query": {"_method": "DELETE"}}),
                "is not allowed",
            ),
            (
                "run_rest_request",
                serde_json::json!({"path": "rankmath/v1/updateMeta"}),
                "Missing method",
            ),
            ("get_rest_data", serde_json::json!({}), "Missing path"),
        ] {
            let message = invalid_params_message(call_tool_with(&handler, tool, args).await);
            assert!(message.contains(why), "{tool}: {message}");
        }
        assert_eq!(requests.lock().await.len(), before);
    }

    /// 許した経路からのリダイレクトは追わない（PR #887のレビュー）
    #[tokio::test]
    async fn test_rest_request_does_not_follow_redirects() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(tokio::sync::Mutex::new(Vec::<String>::new()));
        let server_seen = seen.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = vec![0u8; 4096];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                let line = request.lines().next().unwrap_or_default().to_string();
                server_seen.lock().await.push(line);
                let response = "HTTP/1.1 307 Temporary Redirect
Location: /wp-json/wp/v2/users
Content-Length: 0
Connection: close

";
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        let mut handler = handler_for_local_server(format!("http://{addr}"));
        handler.rest_namespaces = Arc::new(allowed());
        let result = call_tool_with(
            &handler,
            "get_rest_data",
            serde_json::json!({"path": "redirection/v1/redirect"}),
        )
        .await;
        assert!(result.is_err(), "{result:?}");
        let seen = seen.lock().await.clone();
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert!(
            seen[0].starts_with("GET /wp-json/redirection/v1/redirect"),
            "{seen:?}"
        );
    }
}
