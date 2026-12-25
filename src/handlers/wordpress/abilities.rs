//! WordPressのAbilities API（`wp-abilities/v1`。#885）
//!
//! WordPress 6.9からの仕組みで、本体とプラグインが「できること（ability）」を、
//! 名前・説明・入力と出力のJSON Schema・振る舞いの注釈とともに登録する。
//! mcp-rsは、一覧を見る（`get_abilities`）、読むだけのabilityを実行する
//! （`get_ability_result`）、ほかのabilityを実行する（`run_ability`）の3つの
//! ツールで使う。読むだけでないabilityは、設定の`abilities`で許したものだけを
//! 実行する（AIに何を書き換えさせるかは、`post_types`と同じく設定で決める）

use super::*;

/// 実行の結果として返す文字数の上限
const MAX_RESULT_CHARS: usize = 100_000;
/// 一覧で、説明を切り詰める文字数
const LIST_DESCRIPTION_CHARS: usize = 300;

/// abilityの名前か（`名前空間/名前`。英小文字・数字・`-`。WordPressの決まり）
pub(super) fn is_ability_name(name: &str) -> bool {
    let part = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    };
    matches!(name.split_once('/'), Some((namespace, rest)) if part(namespace) && part(rest))
}

/// 設定の`abilities`の1つの値を確かめる。abilityの名前か、末尾の`*`で
/// 始まりの一致（`yoast-seo/*`・`yoast-seo/update-*`）
pub(super) fn check_ability_pattern(pattern: &str) -> Result<(), String> {
    let valid = match pattern.strip_suffix('*') {
        Some(prefix) => match prefix.split_once('/') {
            Some((namespace, rest)) => {
                is_ability_name(&format!("{namespace}/x"))
                    && rest
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            }
            None => false,
        },
        None => is_ability_name(pattern),
    };
    if valid {
        Ok(())
    } else {
        Err(format!(
            "abilities: '{pattern}' is not an ability name ('namespace/name', lowercase letters, digits and '-') or a prefix ending with '*' after the namespace (e.g. 'yoast-seo/*')"
        ))
    }
}

/// 設定の`abilities`で許したか
fn ability_allowed(patterns: &[String], name: &str) -> bool {
    patterns
        .iter()
        .any(|pattern| match pattern.strip_suffix('*') {
            Some(prefix) => name.starts_with(prefix),
            None => pattern == name,
        })
}

/// abilityの振る舞いの注釈（`meta.annotations`）
#[derive(Debug, Default, Clone, Deserialize)]
struct Annotations {
    readonly: Option<bool>,
    destructive: Option<bool>,
    idempotent: Option<bool>,
}

#[derive(Debug, Default, Clone, Deserialize)]
struct AbilityMeta {
    annotations: Option<Annotations>,
}

/// 1つのability（`GET /wp-abilities/v1/abilities`の項目）
#[derive(Debug, Clone, Deserialize)]
struct Ability {
    name: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    category: String,
    input_schema: Option<serde_json::Value>,
    output_schema: Option<serde_json::Value>,
    #[serde(default)]
    meta: AbilityMeta,
}

/// abilityの種類。WordPressは、これで実行のメソッドを決める
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AbilityKind {
    /// 読むだけ（`GET`）
    ReadOnly,
    /// 変える（`POST`）
    Write,
    /// 壊す（`destructive`。何度でも同じ結果なら`DELETE`、ほかは`POST`）
    Destructive { idempotent: bool },
}

impl Ability {
    fn kind(&self) -> AbilityKind {
        let annotations = self.meta.annotations.clone().unwrap_or_default();
        // 読むだけと明かしたものだけを、読むだけと見る（#885の調べ。注釈の
        // 付け方はプラグインによって違い、Yoast SEOの書き込みは
        // `destructive`が未設定）
        if annotations.readonly == Some(true) {
            AbilityKind::ReadOnly
        } else if annotations.destructive == Some(true) {
            AbilityKind::Destructive {
                idempotent: annotations.idempotent == Some(true),
            }
        } else {
            AbilityKind::Write
        }
    }
}

impl AbilityKind {
    fn label(self) -> &'static str {
        match self {
            AbilityKind::ReadOnly => "read-only",
            AbilityKind::Write => "changes data",
            AbilityKind::Destructive { .. } => "destructive",
        }
    }

    /// 実行のメソッド（WordPressの`validate_request_method`と同じ決まり）
    fn method(self) -> reqwest::Method {
        match self {
            AbilityKind::ReadOnly => reqwest::Method::GET,
            AbilityKind::Destructive { idempotent: true } => reqwest::Method::DELETE,
            _ => reqwest::Method::POST,
        }
    }
}

/// 値を、PHPの形の問い合わせ（`key[a][0]=...`）の組にする。`null`と空の
/// 配列・オブジェクトは問い合わせで表せないので断る（PR #886のレビュー）。
/// 断る理由（監査ログに残る）には、渡された名前を入れない（PR #917の
/// レビュー）
pub(super) fn php_query_pairs(
    key: String,
    value: &serde_json::Value,
    pairs: &mut Vec<(String, String)>,
) -> Result<(), String> {
    match value {
        serde_json::Value::Null => return Err("a value is null".to_string()),
        serde_json::Value::Bool(b) => pairs.push((key, b.to_string())),
        serde_json::Value::Number(n) => pairs.push((key, n.to_string())),
        serde_json::Value::String(s) => pairs.push((key, s.clone())),
        serde_json::Value::Array(items) if items.is_empty() => {
            return Err("a value is an empty array".to_string())
        }
        serde_json::Value::Object(map) if map.is_empty() => {
            return Err("a value is an empty object".to_string())
        }
        serde_json::Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                php_query_pairs(format!("{key}[{i}]"), item, pairs)?;
            }
        }
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                php_query_pairs(format!("{key}[{k}]"), v, pairs)?;
            }
        }
    }
    Ok(())
}

/// `input[名前]`と書いたとき、PHPが名前をそのまま読むか（入れ子も）。PHPは、
/// `]`で名前を切り、空か空白だけの名前を配列の番号に変え、NULから後ろを
/// 捨てる（#910）。`[`と先頭の空白は、`input[...]`の中では変わらない
/// （PR #917のレビュー）
fn php_keeps_names(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Object(map) => map.iter().all(|(name, value)| {
            !name.trim_matches([' ', '\t', '\r', '\n']).is_empty()
                && !name.contains([']', '\0'])
                && php_keeps_names(value)
        }),
        serde_json::Value::Array(items) => items.iter().all(php_keeps_names),
        _ => true,
    }
}

/// `GET`・`DELETE`の入力を、`input[...]`の問い合わせにする（WordPressは
/// PHPの形で読む）。入れ子の`null`と空の配列・オブジェクトは問い合わせで
/// 表せず、黙って落とすと、WordPressが入力を欠けたもの・既定値として読む
/// ので、送らずに断る（PR #886のレビュー）。入力全体が`null`か`{}`なら、
/// 入力なしで送る
fn input_query(input: &serde_json::Value) -> Result<Vec<(String, String)>, String> {
    if !php_keeps_names(input) {
        return Err("a name in input is empty or only spaces, or contains ']' or a NUL character: this ability is run with GET or DELETE, where the input is sent in the URL query, and PHP would change such a name".to_string());
    }
    let mut pairs = Vec::new();
    match input {
        serde_json::Value::Null => {}
        serde_json::Value::Object(map) if map.is_empty() => {}
        _ => php_query_pairs("input".to_string(), input, &mut pairs).map_err(|reason| {
            format!(
                "{reason} in input: this ability is run with GET or DELETE, where the input is sent in the URL query, which cannot carry null or empty arrays and objects. Leave the field out instead"
            )
        })?,
    }
    Ok(pairs)
}

/// 一覧の1行（JSON）
fn ability_summary(ability: &Ability, allowed: &[String]) -> serde_json::Value {
    let kind = ability.kind();
    let how = match kind {
        AbilityKind::ReadOnly => "get_ability_result".to_string(),
        _ if ability_allowed(allowed, &ability.name) => "run_ability".to_string(),
        _ => "not allowed: add it to abilities in the mcp-rs config to use run_ability".to_string(),
    };
    serde_json::json!({
        "name": ability.name,
        "label": ability.label,
        "category": ability.category,
        "kind": kind.label(),
        "run_with": how,
        "description": truncate_chars_with_ellipsis(&ability.description, LIST_DESCRIPTION_CHARS),
    })
}

/// 実行の結果の文。長ければ切り詰める
pub(super) fn result_text(name: &str, value: &serde_json::Value) -> String {
    let json = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
    let total = json.chars().count();
    if total > MAX_RESULT_CHARS {
        format!(
            "Result of {name} (cut at {MAX_RESULT_CHARS} of {total} characters; narrow the request to get less):\n{}",
            truncate_chars_with_ellipsis(&json, MAX_RESULT_CHARS)
        )
    } else {
        format!("Result of {name}:\n{json}")
    }
}

/// Abilities APIの無いサイト（WordPress 6.8まで）の404を、分かる言葉にする
fn explain_missing_api(error: McpError) -> McpError {
    match error {
        McpError::ExternalApi(message) if message.contains("rest_no_route") => {
            McpError::ExternalApi(format!(
                "This site has no Abilities API (wp-abilities/v1), which WordPress 6.9 and later have: {message}"
            ))
        }
        other => other,
    }
}

/// ツールの`name`の引数
pub(super) fn ability_name_arg(
    args: &HashMap<String, serde_json::Value>,
) -> Result<String, McpError> {
    let name = args
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .ok_or_else(|| McpError::InvalidParams("Missing name".to_string()))?;
    if !is_ability_name(name) {
        // 確かめていない値は、エラー（監査ログに残る）に入れない（#910）
        return Err(McpError::InvalidParams(
            "name is not an ability name ('namespace/name', lowercase letters, digits and '-'); get_abilities lists them".to_string(),
        ));
    }
    Ok(name.to_string())
}

impl WordPressHandler {
    fn abilities_url(&self, path: &str) -> String {
        format!("{}/wp-json/wp-abilities/v1/{}", self.base_url, path)
    }

    pub(super) fn authed(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match (&self.username, &self.password) {
            (Some(username), Some(password)) => request.basic_auth(username, Some(password)),
            _ => request,
        }
    }

    /// 1つのability
    async fn get_ability(&self, name: &str) -> Result<Ability, McpError> {
        let url = self.abilities_url(&format!("abilities/{name}"));
        self.execute_request_with_retry(self.authed(self.client.get(&url)))
            .await
            .map_err(explain_missing_api)
    }

    /// `get_abilities`（#885）。`name`があれば、そのabilityの入力・出力の
    /// Schemaまで返す。無ければ、一覧（`category`・`namespace`で絞る）
    pub(super) async fn get_abilities_text(
        &self,
        name: Option<&str>,
        category: Option<&str>,
        namespace: Option<&str>,
    ) -> Result<String, McpError> {
        if let Some(name) = name {
            let ability = self.get_ability(name).await?;
            let mut detail = ability_summary(&ability, &self.allowed_abilities);
            detail["description"] = serde_json::json!(ability.description);
            detail["input_schema"] = ability.input_schema.clone().unwrap_or_default();
            detail["output_schema"] = ability.output_schema.clone().unwrap_or_default();
            return Ok(format!(
                "Ability {}:\n{}",
                ability.name,
                serde_json::to_string_pretty(&detail).unwrap_or_default()
            ));
        }
        // `Serializer`は`Send`でないので、`await`の前に作り終える
        let filter = {
            let mut filter = url::form_urlencoded::Serializer::new(String::new());
            if let Some(category) = category {
                filter.append_pair("category", category);
            }
            if let Some(namespace) = namespace {
                filter.append_pair("namespace", namespace);
            }
            filter.finish()
        };
        let (abilities, _) = self
            .fetch_all_pages::<Ability>(|page| {
                let mut url = self.abilities_url(&format!("abilities?per_page=100&page={page}"));
                if !filter.is_empty() {
                    url.push('&');
                    url.push_str(&filter);
                }
                url
            })
            .await
            .map_err(explain_missing_api)?;
        // WordPressの版によっては`namespace`で絞らないので、ここでも絞る
        // （PR #886のレビュー）
        let prefix = namespace.map(|namespace| format!("{namespace}/"));
        let abilities: Vec<&Ability> = abilities
            .iter()
            .filter(|ability| {
                prefix
                    .as_deref()
                    .is_none_or(|prefix| ability.name.starts_with(prefix))
            })
            .collect();
        let summary: Vec<serde_json::Value> = abilities
            .iter()
            .map(|ability| ability_summary(ability, &self.allowed_abilities))
            .collect();
        Ok(format!(
            "Found {} abilities. Use get_abilities with name for one ability's input and output schema, get_ability_result to run a read-only one, and run_ability for the others allowed in the config:\n{}",
            abilities.len(),
            serde_json::to_string_pretty(&summary).unwrap_or_default()
        ))
    }

    /// `get_ability_result`（読むだけのability）・`run_ability`（ほか）の本体。
    /// `read_only`は、どちらのツールから呼ばれたか
    pub(super) async fn execute_ability(
        &self,
        name: &str,
        input: Option<&serde_json::Value>,
        read_only: bool,
    ) -> Result<String, McpError> {
        let ability = self.get_ability(name).await?;
        let kind = ability.kind();
        match (read_only, kind) {
            (true, AbilityKind::ReadOnly) => {}
            (true, _) => {
                return Err(McpError::InvalidParams(format!(
                    "{name} is not read-only ({}): use run_ability",
                    kind.label()
                )))
            }
            (false, AbilityKind::ReadOnly) => {
                return Err(McpError::InvalidParams(format!(
                    "{name} is read-only: use get_ability_result"
                )))
            }
            (false, _) if !ability_allowed(&self.allowed_abilities, name) => {
                return Err(McpError::InvalidParams(format!(
                    "{name} ({}) is not allowed: mcp-rs runs abilities that change data only when they are listed in abilities in the [handlers.wordpress] config, e.g. abilities = [\"{name}\"]. Ask the user to add it",
                    kind.label()
                )))
            }
            (false, _) => {}
        }
        let url = self.abilities_url(&format!("abilities/{name}/run"));
        let method = kind.method();
        let request = if method == reqwest::Method::POST {
            let body = match input {
                Some(input) => serde_json::json!({ "input": input }),
                None => serde_json::json!({}),
            };
            self.client.post(&url).json(&body)
        } else {
            let query = match input {
                Some(input) => input_query(input).map_err(McpError::InvalidParams)?,
                None => Vec::new(),
            };
            self.client.request(method, &url).query(&query)
        };
        info!("Running WordPress ability {} ({})", name, kind.label());
        let value: serde_json::Value = self
            .execute_request_with_retry(self.authed(request))
            .await
            .map_err(explain_missing_api)?;
        Ok(result_text(name, &value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ability_names_and_patterns() {
        assert!(is_ability_name("yoast-seo/get-post-seo-data"));
        assert!(!is_ability_name("yoast-seo"));
        assert!(!is_ability_name("Yoast/get"));
        assert!(!is_ability_name("a/b/c"));
        assert!(!is_ability_name("a/../b"));
        for ok in ["yoast-seo/*", "yoast-seo/update-*", "core/get-site-info"] {
            assert!(check_ability_pattern(ok).is_ok(), "{ok}");
        }
        for bad in ["*", "yoast-seo", "yoast-seo/", "YOAST/*", "a/b*c"] {
            assert!(check_ability_pattern(bad).is_err(), "{bad}");
        }
        let allowed = vec![
            "yoast-seo/update-*".to_string(),
            "otter/update-form".to_string(),
        ];
        assert!(ability_allowed(&allowed, "yoast-seo/update-post-seo-data"));
        assert!(ability_allowed(&allowed, "otter/update-form"));
        assert!(!ability_allowed(&allowed, "yoast-seo/set-llms-txt-status"));
        assert!(!ability_allowed(&[], "otter/update-form"));
    }

    #[test]
    fn test_input_query() {
        // PHPが変える名前は、送る前に断る（#910）
        for input in [
            serde_json::json!({"a]b": "x"}),
            serde_json::json!({"": "x"}),
            serde_json::json!({" \t": "x"}),
            serde_json::json!({"list": [{"a\u{0}b": "x"}]}),
        ] {
            let error = input_query(&input).unwrap_err();
            assert!(error.contains("a name in input"), "{input}: {error}");
        }
        // PHPがそのまま読む名前は通す（PR #917のレビュー）
        for name in [" a", "a[b", "a\tb"] {
            assert_eq!(
                input_query(&serde_json::json!({name: "x"})).unwrap(),
                vec![(format!("input[{name}]"), "x".to_string())]
            );
        }
        let input = serde_json::json!({
            "post_id": 510,
            "flags": [true, false],
            "filter": {"status": "publish"}
        });
        let mut pairs = input_query(&input).unwrap();
        pairs.sort();
        assert_eq!(
            pairs,
            vec![
                ("input[filter][status]".to_string(), "publish".to_string()),
                ("input[flags][0]".to_string(), "true".to_string()),
                ("input[flags][1]".to_string(), "false".to_string()),
                ("input[post_id]".to_string(), "510".to_string()),
            ]
        );
        assert_eq!(
            input_query(&serde_json::json!("x")).unwrap(),
            vec![("input".to_string(), "x".to_string())]
        );
        // 入力なしは、何も送らない
        assert!(input_query(&serde_json::json!(null)).unwrap().is_empty());
        assert!(input_query(&serde_json::json!({})).unwrap().is_empty());
        // 問い合わせで表せないものは、落とさずに断る（PR #886のレビュー）
        for (input, path) in [
            (serde_json::json!({"ids": []}), "a value is an empty array"),
            (serde_json::json!({"a": {}}), "a value is an empty object"),
            (serde_json::json!({"a": {"b": null}}), "a value is null"),
            (serde_json::json!([]), "a value is an empty array"),
        ] {
            let error = input_query(&input).unwrap_err();
            assert!(error.starts_with(path), "{error}");
        }
    }

    #[test]
    fn test_kind_and_method() {
        let ability = |annotations: serde_json::Value| -> Ability {
            serde_json::from_value(serde_json::json!({
                "name": "a/b",
                "meta": {"annotations": annotations}
            }))
            .unwrap()
        };
        let kind = |a: serde_json::Value| ability(a).kind();
        assert_eq!(
            kind(serde_json::json!({"readonly": true})),
            AbilityKind::ReadOnly
        );
        // 注釈が無い・nullなら、変えるものと見る
        assert_eq!(kind(serde_json::json!({})), AbilityKind::Write);
        assert_eq!(
            kind(serde_json::json!({"readonly": null})),
            AbilityKind::Write
        );
        assert_eq!(
            kind(serde_json::json!({"destructive": true, "idempotent": true})).method(),
            reqwest::Method::DELETE
        );
        assert_eq!(
            kind(serde_json::json!({"destructive": true})).method(),
            reqwest::Method::POST
        );
        assert_eq!(
            kind(serde_json::json!({"readonly": true})).method(),
            reqwest::Method::GET
        );
    }

    fn ability_json(name: &str, annotations: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "name": name,
            "label": "Label",
            "description": "Does something.",
            "category": "demo",
            "input_schema": {"type": "object", "properties": {"post_id": {"type": "integer"}}},
            "output_schema": {"type": "object"},
            "meta": {"annotations": annotations, "show_in_rest": true}
        })
    }

    /// ツールを通しで呼ぶ。読むだけのものは`get_ability_result`だけ、変える
    /// ものは設定で許したものを`run_ability`だけで実行する
    #[tokio::test]
    async fn test_ability_tools() {
        let (base_url, requests) = spawn_routing_capturing_server(vec![
            (
                "/wp-json/wp-abilities/v1/abilities/demo/read/run",
                serde_json::json!({"post_id": 510, "title": "T"}).to_string(),
            ),
            (
                "/wp-json/wp-abilities/v1/abilities/demo/read",
                ability_json("demo/read", serde_json::json!({"readonly": true})).to_string(),
            ),
            (
                "/wp-json/wp-abilities/v1/abilities/demo/allowed-write/run",
                serde_json::json!({"updated": true}).to_string(),
            ),
            (
                "/wp-json/wp-abilities/v1/abilities/demo/allowed-write",
                ability_json("demo/allowed-write", serde_json::json!({"readonly": false}))
                    .to_string(),
            ),
            (
                "/wp-json/wp-abilities/v1/abilities/demo/write",
                ability_json("demo/write", serde_json::json!({})).to_string(),
            ),
            (
                "/wp-json/wp-abilities/v1/abilities?",
                serde_json::json!([
                    ability_json("demo/read", serde_json::json!({"readonly": true})),
                    ability_json("demo/allowed-write", serde_json::json!({})),
                    ability_json("demo/write", serde_json::json!({"destructive": true}))
                ])
                .to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base_url);

        let list = call_tool_with(&handler, "get_abilities", serde_json::json!({}))
            .await
            .unwrap();
        let text = tool_text(&list);
        assert!(text.starts_with("Found 3 abilities"), "{text}");
        assert!(
            text.contains("\"run_with\": \"get_ability_result\""),
            "{text}"
        );
        assert!(text.contains("\"run_with\": \"run_ability\""), "{text}");
        assert!(text.contains("not allowed: add it to abilities"), "{text}");
        assert!(text.contains("\"kind\": \"destructive\""), "{text}");

        let one = call_tool_with(
            &handler,
            "get_abilities",
            serde_json::json!({"name": "demo/read"}),
        )
        .await
        .unwrap();
        assert!(
            tool_text(&one).contains("\"input_schema\""),
            "{}",
            tool_text(&one)
        );

        let read = call_tool_with(
            &handler,
            "get_ability_result",
            serde_json::json!({"name": "demo/read", "input": {"post_id": 510}}),
        )
        .await
        .unwrap();
        assert!(tool_text(&read).starts_with("Result of demo/read:"));
        assert!(tool_text(&read).contains("\"post_id\": 510"));

        let written = call_tool_with(
            &handler,
            "run_ability",
            serde_json::json!({"name": "demo/allowed-write", "input": {"post_id": 510}}),
        )
        .await
        .unwrap();
        assert!(tool_text(&written).contains("\"updated\": true"));

        let lines: Vec<String> = requests
            .lock()
            .await
            .iter()
            .map(|(line, _)| line.clone())
            .collect();
        assert!(
            lines.iter().any(|l| l
                == "GET /wp-json/wp-abilities/v1/abilities/demo/read/run?input%5Bpost_id%5D=510"),
            "{lines:?}"
        );
        let post = requests
            .lock()
            .await
            .iter()
            .find(|(line, _)| {
                line == "POST /wp-json/wp-abilities/v1/abilities/demo/allowed-write/run"
            })
            .map(|(_, body)| body.clone())
            .expect("the write is sent with POST");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&post).unwrap(),
            serde_json::json!({"input": {"post_id": 510}})
        );

        // 読むだけのものと、変えるものを取り違えない。許していないものは断る
        for (tool, name, why) in [
            ("run_ability", "demo/read", "use get_ability_result"),
            (
                "get_ability_result",
                "demo/allowed-write",
                "use run_ability",
            ),
            ("run_ability", "demo/write", "is not allowed"),
            ("run_ability", "../x", "not an ability name"),
        ] {
            let message = invalid_params_message(
                call_tool_with(&handler, tool, serde_json::json!({"name": name})).await,
            );
            assert!(message.contains(why), "{tool} {name}: {message}");
        }
        // 許していないものには、要求を送らない
        assert!(!requests
            .lock()
            .await
            .iter()
            .any(|(line, _)| line.contains("demo/write/run")));

        // 問い合わせで表せない入力は、落とさずに断り、送らない
        // （PR #886のレビュー）
        let before = requests.lock().await.len();
        let message = invalid_params_message(
            call_tool_with(
                &handler,
                "get_ability_result",
                serde_json::json!({"name": "demo/read", "input": {"ids": []}}),
            )
            .await,
        );
        assert!(
            message.contains("a value is an empty array in input"),
            "{message}"
        );
        let after: Vec<String> = requests
            .lock()
            .await
            .iter()
            .skip(before)
            .map(|(line, _)| line.clone())
            .collect();
        assert!(!after.iter().any(|l| l.contains("/run")), "{after:?}");

        // `namespace`で絞らないサイトでも、名前の始まりで絞る
        for (namespace, found) in [
            ("demo", "Found 3 abilities"),
            ("other", "Found 0 abilities"),
        ] {
            let list = call_tool_with(
                &handler,
                "get_abilities",
                serde_json::json!({"namespace": namespace}),
            )
            .await
            .unwrap();
            assert!(tool_text(&list).starts_with(found), "{}", tool_text(&list));
        }
    }
}
