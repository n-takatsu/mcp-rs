//! カテゴリー・タグ・独自の分類のツールと、分類の項目の確かめ

use super::*;

/// RESTの名前空間（`wp/v2`・`wc/v3`等）の形か（#785）。WordPressが返した
/// 値をURLに入れるので、`is_slug`の形の部分を`/`でつないだもの（3つまで）
/// だけを受ける
pub(super) fn is_rest_namespace(namespace: &str) -> bool {
    let parts: Vec<&str> = namespace.split('/').collect();
    parts.len() <= 3 && parts.iter().all(|part| is_slug(part))
}

/// WordPressの投稿タイプ・タクソノミーの名前の形か（#642）。URLに入れるので、
/// 英小文字・数字・`_`・`-`だけを受ける
pub(super) fn is_slug(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// カテゴリ/タグのIDリストを、id→name対応表を使って名前のリストに
/// 解決する。対応表に無いIDは数値文字列のままフォールバックする
/// （カテゴリ/タグ一覧の取得に失敗した場合など）。
pub(super) fn resolve_term_names(ids: &[u64], id_to_name: &HashMap<u64, String>) -> Vec<String> {
    ids.iter()
        .map(|id| {
            id_to_name
                .get(id)
                .cloned()
                .unwrap_or_else(|| id.to_string())
        })
        .collect()
}

/// 投稿の項目として送れない名前（#642）。`terms`で、ほかの項目を上書きしない
pub(super) const RESERVED_POST_FIELDS: &[&str] = &[
    "id",
    "date",
    "date_gmt",
    "slug",
    "status",
    "type",
    "password",
    "title",
    "content",
    "excerpt",
    "author",
    "featured_media",
    "comment_status",
    "ping_status",
    "format",
    "meta",
    "sticky",
    "template",
    "parent",
    "menu_order",
];

/// 引数`terms`（#642）。`{"<タクソノミーのrest_base>": [項目のID, ...]}`
pub(super) fn terms_arg(
    args: &HashMap<String, serde_json::Value>,
) -> Result<Option<std::collections::BTreeMap<String, Vec<u64>>>, McpError> {
    let invalid = |message: String| McpError::InvalidParams(message);
    let Some(value) = args.get("terms").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let object = value.as_object().ok_or_else(|| {
        invalid("terms must be an object such as {\"product_cat\": [12, 15]}".to_string())
    })?;
    let mut terms = std::collections::BTreeMap::new();
    for (taxonomy, ids) in object {
        if !is_slug(taxonomy) || RESERVED_POST_FIELDS.contains(&taxonomy.as_str()) {
            return Err(invalid(format!(
                "terms: '{}' is not a taxonomy (use the rest_base from get_taxonomies)",
                truncate_chars_with_ellipsis(taxonomy, MAX_ECHOED_INPUT_CHARS)
            )));
        }
        let ids = ids
            .as_array()
            .and_then(|items| {
                items
                    .iter()
                    .map(positive_integer_id)
                    .collect::<Option<Vec<u64>>>()
            })
            .ok_or_else(|| invalid(format!("terms.{taxonomy} must be a list of term IDs")))?;
        terms.insert(taxonomy.clone(), ids);
    }
    Ok(Some(terms))
}

/// 項目・投稿等のIDとして、正の整数を読む。JSONの`7`と`7.0`を同じIDと
/// する（スキーマの`integer`は`7.0`も整数とみなすため。PR #757のレビュー）。
/// 端数のある値・0以下・浮動小数点で正確に表せない大きさ（2^53超）は
/// 丸めずに`None`
pub(super) fn positive_integer_id(value: &serde_json::Value) -> Option<u64> {
    const MAX_EXACT_F64_INTEGER: f64 = 9_007_199_254_740_992.0; // 2^53
    if let Some(n) = value.as_u64() {
        return (n > 0).then_some(n);
    }
    let f = value.as_f64()?;
    (f.fract() == 0.0 && f > 0.0 && f <= MAX_EXACT_F64_INTEGER).then_some(f as u64)
}

/// `categories`・`tags`と、`terms`の`categories`・`tags`を一緒に渡したら
/// 断る（PR #757のレビュー）。同じ分類に2つの値があると、どちらを送るかが
/// 作成と更新でずれ、片方を黙って捨てていた
pub(super) fn check_terms_conflict(
    terms: Option<&std::collections::BTreeMap<String, Vec<u64>>>,
    categories: bool,
    tags: bool,
) -> Result<(), McpError> {
    for (key, given) in [("categories", categories), ("tags", tags)] {
        if given && terms.is_some_and(|terms| terms.contains_key(key)) {
            return Err(McpError::InvalidParams(format!(
                "{key} is given both as {key} and as terms.{key}. Give it only once (as {key})"
            )));
        }
    }
    Ok(())
}

/// 引数`categories`・`tags`（#755）。項目のIDの配列。正の整数でない要素が
/// 1つでもあれば断る（`[7, 7.5]`を`[7]`として送ると、置き換えで今の項目が
/// 外れる）。`[]`は今までどおり受け付ける（すべて外す）
pub(super) fn term_ids_arg(
    args: &HashMap<String, serde_json::Value>,
    key: &str,
) -> Result<Option<Vec<u64>>, McpError> {
    match args.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(value) => value
            .as_array()
            .and_then(|items| {
                items
                    .iter()
                    .map(positive_integer_id)
                    .collect::<Option<Vec<u64>>>()
            })
            .map(Some)
            .ok_or_else(|| {
                McpError::InvalidParams(format!(
                    "{key} must be a list of {} IDs (positive integers), such as [12, 15]",
                    if key == "tags" { "tag" } else { "category" }
                ))
            }),
    }
}

/// WordPressのREST API（`/wp/v2/`）で、タクソノミーの項目でない経路
/// （PR #877のレビュー）。タクソノミーの`rest_base`がこれなら使わない
const NON_TERM_ROUTES: &[&str] = &[
    "posts",
    "pages",
    "media",
    "users",
    "comments",
    "settings",
    "types",
    "statuses",
    "taxonomies",
    "search",
    "blocks",
    "block-types",
    "block-renderer",
    "block-directory",
    "themes",
    "plugins",
    "sidebars",
    "widgets",
    "widget-types",
    "menu-items",
    "menu-locations",
    "navigation",
    "templates",
    "template-parts",
    "global-styles",
    "font-families",
    "font-collections",
    "pattern-directory",
    "block-patterns",
];

impl WordPressHandler {
    /// `terms`のタクソノミーが、投稿タイプに登録されているかを確かめる（#684）。
    /// WordPressは登録されていないタクソノミーの項目を黙って無視するため、
    /// 送る前に`/wp/v2/taxonomies?type=<投稿タイプ>`で調べて、無いものは断る。
    /// `terms`が空なら調べない。
    ///
    /// `categories`・`tags`（空でないIDを渡したか）も同じく確かめる（#755）。
    /// 固定ページ等、その分類の無い投稿タイプに送ると、WordPressは黙って
    /// 無視し、成功と返してしまうため。空の配列は、無視されても結果が同じ
    /// なので断らない（クライアントが空の配列を送ることがある）。投稿
    /// （`post`）はいつも両方を持つので、IDを確かめないときは、タクソノミーの
    /// 一覧は読まない。
    ///
    /// `check_ids`なら、`terms`・`categories`・`tags`の項目IDが、サイトに
    /// あるかも確かめる（#774、#779）。WordPressは無いIDを黙って飛ばし、
    /// ほかの項目を外して成功と返すため。投稿（`post`）でも確かめる。空の
    /// 配列（全部外す）は調べない。一覧の絞り込みでは、無いIDは結果が
    /// 減るだけなので調べない
    pub(super) async fn check_terms_taxonomies(
        &self,
        post_type: &str,
        terms: Option<&std::collections::BTreeMap<String, Vec<u64>>>,
        categories: Option<&[u64]>,
        tags: Option<&[u64]>,
        check_ids: bool,
    ) -> Result<(), McpError> {
        let terms = terms.filter(|terms| !terms.is_empty());
        let builtin: Vec<(&str, &[u64])> = [("categories", categories), ("tags", tags)]
            .into_iter()
            .filter_map(|(name, ids)| ids.filter(|ids| !ids.is_empty()).map(|ids| (name, ids)))
            .collect();
        // 投稿（`post`）の`categories`・`tags`は、`/wp/v2`の標準のタクソノミー。
        // ほかの投稿タイプでは、一覧で名前空間を確かめてから調べる（PR #781の
        // レビュー）
        if post_type == "post" {
            // IDを確かめるときは、投稿でもタクソノミーの一覧を読み、同じ
            // `rest_base`のタクソノミー（プラグインが足したもの）が無いかを
            // 確かめる（PR #797のレビュー）
            if check_ids && (terms.is_some() || !builtin.is_empty()) {
                self.check_taxonomies_of_type(post_type, terms, &builtin, true)
                    .await?;
            } else if terms.is_some() {
                self.check_taxonomies_of_type(post_type, terms, &[], false)
                    .await?;
            }
        } else if terms.is_some() || !builtin.is_empty() {
            self.check_taxonomies_of_type(post_type, terms, &builtin, check_ids)
                .await?;
        }
        Ok(())
    }

    /// `check_terms_taxonomies`のうち、`/wp/v2/taxonomies?type=<投稿タイプ>`を
    /// 読んで確かめる部分。`builtin`は、確かめる`categories`・`tags`の名前と
    /// ID
    pub(super) async fn check_taxonomies_of_type(
        &self,
        post_type: &str,
        terms: Option<&std::collections::BTreeMap<String, Vec<u64>>>,
        builtin: &[(&str, &[u64])],
        check_ids: bool,
    ) -> Result<(), McpError> {
        let url = format!(
            "{}/wp-json/wp/v2/taxonomies?type={}",
            self.base_url, post_type
        );
        let taxonomies: serde_json::Map<String, serde_json::Value> =
            self.fetch_json(&url, None).await.map_err(|e| {
                McpError::ExternalApi(format!(
                    "could not check the taxonomies of post type '{post_type}' for {}: {e}",
                    if terms.is_some() {
                        "terms".to_string()
                    } else {
                        builtin
                            .iter()
                            .map(|(name, _)| *name)
                            .collect::<Vec<_>>()
                            .join(" and ")
                    }
                ))
            })?;
        let valid: Vec<&str> = taxonomies
            .values()
            .filter_map(|info| info.get("rest_base").and_then(|b| b.as_str()))
            .collect();
        let valid_label = if valid.is_empty() {
            "none".to_string()
        } else {
            valid.join(", ")
        };
        if let Some((missing, _)) = builtin.iter().find(|(name, _)| !valid.contains(name)) {
            return Err(McpError::InvalidParams(format!(
                "{missing}: post type '{post_type}' has no {missing} taxonomy, so WordPress would ignore them. Remove {missing}. Taxonomies of '{post_type}': {valid_label}"
            )));
        }
        if let Some(unknown) = terms
            .into_iter()
            .flat_map(|terms| terms.keys())
            .find(|key| !valid.contains(&key.as_str()))
        {
            return Err(McpError::InvalidParams(format!(
                "terms: '{unknown}' is not a taxonomy of post type '{post_type}'. Valid: {valid_label}"
            )));
        }
        if !check_ids {
            return Ok(());
        }
        // 項目のIDが、そのタクソノミーにあるかを確かめる（#774）。WordPressは
        // 無いIDを黙って飛ばし、ほかの項目を外して成功と返すため。空の配列
        // （全部外す）は調べない。`/wp/v2`の外のタクソノミー（`shop/v1`等）も、
        // その名前空間の一覧で確かめる（#785）。同じ`rest_base`のタクソノミーが
        // 2つ以上あると、WordPressはどれにも同じIDを付けるが、確かめられるのは
        // 1つの一覧だけなので断る（PR #797のレビュー）
        let namespace_of = |field: &str, rest_base: &str| {
            let namespaces: Vec<&str> = taxonomies
                .values()
                .filter(|info| info.get("rest_base").and_then(|b| b.as_str()) == Some(rest_base))
                .map(|info| {
                    info.get("rest_namespace")
                        .and_then(|n| n.as_str())
                        .unwrap_or("wp/v2")
                })
                .collect();
            match namespaces.as_slice() {
                [namespace] => Ok(*namespace),
                [] => Ok("wp/v2"),
                _ => Err(McpError::InvalidParams(format!(
                    "{field}: {} taxonomies of post type '{post_type}' share the REST base '{rest_base}', so mcp-rs cannot check the IDs for each of them and does not send them. Pass [] to remove all of them",
                    namespaces.len()
                ))),
            }
        };
        for (rest_base, ids) in terms.into_iter().flatten() {
            if !ids.is_empty() {
                let field = format!("terms.{rest_base}");
                let namespace = namespace_of(&field, rest_base)?;
                self.check_term_ids(&field, namespace, rest_base, ids)
                    .await?;
            }
        }
        for (name, ids) in builtin {
            let namespace = namespace_of(name, name)?;
            self.check_term_ids(name, namespace, name, ids).await?;
        }
        Ok(())
    }

    /// 1つのタクソノミーの項目IDが、サイトにあるかを確かめる（#774）。
    /// `/<namespace>/<rest_base>?include=<ID>`で読み、返らなかったIDは断る。
    /// 1回に読めるのは100件なので、100件ずつ読む。`field`は、エラーに出す
    /// 引数の名前（`terms.<rest_base>`・`categories`・`tags`。#779）
    ///
    /// `namespace`は、タクソノミーの`rest_namespace`（`wp/v2`・`shop/v1`等）。
    /// `/wp/v2`の外のタクソノミーは、その名前空間の一覧で確かめる（#785）。
    /// 名前空間やその一覧の形が読めなければ、確かめられないので断る（空の
    /// 配列での全部外しは、ここまで来ない）。`include`に対応しない一覧は、
    /// 渡したIDが返らないので断る側に倒れる
    pub(super) async fn check_term_ids(
        &self,
        field: &str,
        namespace: &str,
        rest_base: &str,
        ids: &[u64],
    ) -> Result<(), McpError> {
        let outside_wp_v2 = namespace != "wp/v2";
        if !is_rest_namespace(namespace) || !is_slug(rest_base) {
            return Err(McpError::InvalidParams(format!(
                "{field}: mcp-rs cannot check the IDs in '{}' (REST namespace '{}'), so it does not send them: WordPress would skip a missing ID and still remove the other terms. Pass [] to remove all of them",
                truncate_chars_with_ellipsis(rest_base, MAX_ECHOED_INPUT_CHARS),
                truncate_chars_with_ellipsis(namespace, MAX_ECHOED_INPUT_CHARS)
            )));
        }
        let ids: Vec<u64> = ids
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<u64>>()
            .into_iter()
            .collect();
        let mut missing = Vec::new();
        for chunk in ids.chunks(100) {
            let include = chunk
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let url = format!(
                "{}/wp-json/{}/{}?include={}&per_page=100&_fields=id",
                self.base_url, namespace, rest_base, include
            );
            let found: Vec<serde_json::Value> = self.fetch_json(&url, None).await.map_err(|e| {
                if outside_wp_v2 {
                    McpError::ExternalApi(format!(
                        "could not check the IDs in {field} under /{namespace}/{rest_base}, so mcp-rs does not send them: WordPress would skip a missing ID and still remove the other terms. Pass [] to remove all of them: {e}"
                    ))
                } else {
                    McpError::ExternalApi(format!("could not check the IDs in {field}: {e}"))
                }
            })?;
            let found: std::collections::HashSet<u64> = found
                .iter()
                .filter_map(|term| term.get("id").and_then(|id| id.as_u64()))
                .collect();
            missing.extend(chunk.iter().filter(|id| !found.contains(id)));
        }
        if missing.is_empty() {
            return Ok(());
        }
        // `get_terms`は`/wp/v2`の一覧だけを読む。古い`get_categories`等では
        // なく、`get_terms`と`taxonomy`を案内する（#909）
        let see = if outside_wp_v2 {
            format!("The terms are listed at /wp-json/{namespace}/{rest_base}")
        } else {
            let taxonomy = match field {
                "categories" => "category",
                "tags" => "post_tag",
                _ => rest_base,
            };
            format!("See get_terms with taxonomy \"{taxonomy}\"")
        };
        Err(McpError::InvalidParams(format!(
            "{field}: no term with ID {} in '{rest_base}'. WordPress would skip it and still remove the other terms. {see}",
            missing
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )))
    }

    /// 投稿の、独自のタクソノミーの項目（#642）。例: `product_cat: 12, 15`。
    /// タクソノミーが読めなければ`None`
    pub(super) async fn custom_terms_label(
        &self,
        post_type: &str,
        post: &WordPressPost,
    ) -> Option<String> {
        let url = format!(
            "{}/wp-json/wp/v2/taxonomies?type={}",
            self.base_url, post_type
        );
        let taxonomies: serde_json::Map<String, serde_json::Value> =
            self.fetch_json(&url, None).await.ok()?;
        let parts: Vec<String> = taxonomies
            .values()
            .filter_map(|info| info.get("rest_base").and_then(|b| b.as_str()))
            .filter_map(|base| {
                let ids = post.extra.get(base)?.as_array()?;
                let ids: Vec<String> = ids
                    .iter()
                    .filter_map(|id| id.as_u64())
                    .map(|id| id.to_string())
                    .collect();
                Some(format!(
                    "{base}: {}",
                    if ids.is_empty() {
                        "none".to_string()
                    } else {
                        ids.join(", ")
                    }
                ))
            })
            .collect();
        (!parts.is_empty()).then(|| parts.join("; "))
    }

    /// タクソノミーの名前か`rest_base`から、`/wp/v2`での`rest_base`と、
    /// 階層があるかを決める（#642、#876）。カテゴリー（`category`・
    /// `categories`）とタグ（`post_tag`・`tags`）は、サイトに聞かずに決める。
    /// ほかは、サイトの`/wp/v2/taxonomies`で確かめる。名前と`rest_base`が
    /// 別々のタクソノミーに合うときは、`rest_base`の合う方を選ぶ（#774。
    /// `terms`の鍵も`rest_base`で、`rest_base`は重ならないので、どの
    /// タクソノミーも`rest_base`で選べる）。応答の先に出た方を黙って選ばない
    pub(super) async fn resolve_taxonomy(
        &self,
        taxonomy: &str,
    ) -> Result<(String, bool), McpError> {
        match taxonomy {
            "category" | "categories" => return Ok(("categories".to_string(), true)),
            "post_tag" | "tags" => return Ok(("tags".to_string(), false)),
            _ => {}
        }
        if !is_slug(taxonomy) {
            return Err(McpError::InvalidParams(format!(
                "taxonomy '{}' is not a taxonomy name",
                truncate_chars_with_ellipsis(taxonomy, MAX_ECHOED_INPUT_CHARS)
            )));
        }
        let taxonomies: serde_json::Map<String, serde_json::Value> = self
            .fetch_json(&format!("{}/wp-json/wp/v2/taxonomies", self.base_url), None)
            .await?;
        let in_wp_v2: Vec<(&String, &str, bool)> = taxonomies
            .iter()
            .filter_map(|(slug, info)| {
                let base = info.get("rest_base").and_then(|b| b.as_str())?;
                let namespace = info
                    .get("rest_namespace")
                    .and_then(|n| n.as_str())
                    .unwrap_or("wp/v2");
                let hierarchical = info
                    .get("hierarchical")
                    .and_then(|h| h.as_bool())
                    .unwrap_or(false);
                (namespace == "wp/v2" && is_slug(base)).then_some((slug, base, hierarchical))
            })
            .collect();
        let (base, hierarchical) = in_wp_v2
            .iter()
            .find(|(_, base, _)| *base == taxonomy)
            .or_else(|| in_wp_v2.iter().find(|(slug, _, _)| *slug == taxonomy))
            .map(|(_, base, hierarchical)| (*base, *hierarchical))
            .ok_or_else(|| {
                McpError::InvalidParams(format!(
                    "taxonomy '{taxonomy}' was not found under /wp/v2 of the site's REST API (see get_taxonomies)"
                ))
            })?;
        // 項目を作る・変える・消す先の経路は、そのタクソノミーだけのものに
        // 限る。2つのタクソノミーが同じ`rest_base`を名乗るときや、`rest_base`が
        // 投稿タイプ・ユーザー等の経路のときは、どれの項目か決まらないので断る
        // （PR #877のレビュー）
        let sharing = in_wp_v2.iter().filter(|(_, b, _)| *b == base).count();
        // 投稿タイプと同じ経路（`/wp/v2/types`の`rest_base`）も、そのタクソノミー
        // だけのものではない。項目を消すつもりで、投稿を消してしまう
        let types: serde_json::Map<String, serde_json::Value> = self
            .fetch_json(&format!("{}/wp-json/wp/v2/types", self.base_url), None)
            .await?;
        let used_by_post_type = types.values().any(|info| {
            info.get("rest_base").and_then(|b| b.as_str()) == Some(base)
                && info
                    .get("rest_namespace")
                    .and_then(|n| n.as_str())
                    .unwrap_or("wp/v2")
                    == "wp/v2"
        });
        if sharing > 1 || used_by_post_type || NON_TERM_ROUTES.contains(&base) {
            return Err(McpError::InvalidParams(format!(
                "taxonomy '{taxonomy}' uses the REST route /wp/v2/{base}, which is not its own (another taxonomy, a post type or WordPress itself uses it), so mcp-rs does not use it"
            )));
        }
        Ok((base.to_string(), hierarchical))
    }

    /// タクソノミーの項目の一覧（#642）。`taxonomy`は、タクソノミーの名前か
    /// `rest_base`（`resolve_taxonomy`）。返すのは`rest_base`と項目
    pub(super) async fn get_terms(
        &self,
        taxonomy: &str,
    ) -> Result<(String, Vec<serde_json::Value>), McpError> {
        let (rest_base, _) = self.resolve_taxonomy(taxonomy).await?;
        let (items, _total) = self
            .fetch_all_pages(|page| {
                format!(
                    "{}/wp-json/wp/v2/{}?per_page=100&page={}",
                    self.base_url, rest_base, page
                )
            })
            .await?;
        Ok((rest_base, items))
    }

    /// 項目を作る（#876。以前の`create_category`・`create_tag`）。`parent`は、
    /// 階層のあるタクソノミー（カテゴリー等）だけで使える
    pub(super) async fn create_term(
        &self,
        taxonomy: &str,
        fields: TermFields<'_>,
    ) -> Result<(String, serde_json::Value), McpError> {
        let (rest_base, hierarchical) = self.resolve_taxonomy(taxonomy).await?;
        let body = fields.body(&rest_base, hierarchical)?;
        let url = format!("{}/wp-json/wp/v2/{}", self.base_url, rest_base);
        let mut request = self.client.post(&url).json(&body);
        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }
        info!("Creating a term in {}", rest_base);
        let term = self.execute_request_with_retry(request).await?;
        Ok((rest_base, term))
    }

    /// 項目を変える（#876。以前の`update_category`・`update_tag`）。渡した
    /// 項目だけを変える
    pub(super) async fn update_term(
        &self,
        taxonomy: &str,
        term_id: u64,
        fields: TermFields<'_>,
    ) -> Result<(String, serde_json::Value), McpError> {
        let (rest_base, hierarchical) = self.resolve_taxonomy(taxonomy).await?;
        let body = fields.body(&rest_base, hierarchical)?;
        let url = format!("{}/wp-json/wp/v2/{}/{}", self.base_url, rest_base, term_id);
        let mut request = self.client.put(&url).json(&body);
        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }
        info!("Updating term {} in {}", term_id, rest_base);
        let term = self.execute_request_with_retry(request).await?;
        Ok((rest_base, term))
    }

    /// 項目を消す（#876。以前の`delete_category`・`delete_tag`）。項目には
    /// ゴミ箱が無いので、WordPressは`force`が真のときだけ消す
    pub(super) async fn delete_term(
        &self,
        taxonomy: &str,
        term_id: u64,
        force: bool,
    ) -> Result<String, McpError> {
        let (rest_base, _) = self.resolve_taxonomy(taxonomy).await?;
        let url = format!("{}/wp-json/wp/v2/{}/{}", self.base_url, rest_base, term_id);
        let mut request = self.client.delete(&url);
        if force {
            request = request.query(&[("force", "true")]);
        }
        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }
        info!(
            "Deleting term {} in {} (force: {})",
            term_id, rest_base, force
        );
        let _: serde_json::Value = self.execute_request_with_retry(request).await?;
        Ok(rest_base)
    }

    /// Get all categories
    pub async fn get_categories(&self) -> Result<Vec<WordPressCategory>, McpError> {
        let (_, items) = self.get_terms("categories").await?;
        term_items(items)
    }

    /// Create a new category
    pub async fn create_category(
        &self,
        name: &str,
        description: Option<&str>,
        parent: Option<u64>,
        slug: Option<&str>,
    ) -> Result<WordPressCategory, McpError> {
        let fields = TermFields {
            name: Some(name),
            description,
            parent,
            slug,
        };
        term_item(self.create_term("categories", fields).await?.1)
    }

    /// Update an existing category
    pub async fn update_category(
        &self,
        category_id: u64,
        name: Option<&str>,
        description: Option<&str>,
        parent: Option<u64>,
        slug: Option<&str>,
    ) -> Result<WordPressCategory, McpError> {
        let fields = TermFields {
            name,
            description,
            parent,
            slug,
        };
        term_item(self.update_term("categories", category_id, fields).await?.1)
    }

    /// Delete a category
    pub async fn delete_category(&self, category_id: u64, force: bool) -> Result<(), McpError> {
        self.delete_term("categories", category_id, force).await?;
        Ok(())
    }

    /// Get all tags
    pub async fn get_tags(&self) -> Result<Vec<WordPressTag>, McpError> {
        let (_, items) = self.get_terms("tags").await?;
        term_items(items)
    }

    /// Create a new tag
    pub async fn create_tag(
        &self,
        name: &str,
        description: Option<&str>,
        slug: Option<&str>,
    ) -> Result<WordPressTag, McpError> {
        let fields = TermFields {
            name: Some(name),
            description,
            parent: None,
            slug,
        };
        term_item(self.create_term("tags", fields).await?.1)
    }

    /// Update an existing tag
    pub async fn update_tag(
        &self,
        tag_id: u64,
        name: Option<&str>,
        description: Option<&str>,
        slug: Option<&str>,
    ) -> Result<WordPressTag, McpError> {
        let fields = TermFields {
            name,
            description,
            parent: None,
            slug,
        };
        term_item(self.update_term("tags", tag_id, fields).await?.1)
    }

    /// Delete a tag
    pub async fn delete_tag(&self, tag_id: u64, force: bool) -> Result<(), McpError> {
        self.delete_term("tags", tag_id, force).await?;
        Ok(())
    }
}

/// 項目を作る・変えるときに送る値（#876）
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct TermFields<'a> {
    pub(super) name: Option<&'a str>,
    pub(super) description: Option<&'a str>,
    pub(super) parent: Option<u64>,
    pub(super) slug: Option<&'a str>,
}

impl TermFields<'_> {
    /// 送る本文。階層の無いタクソノミー（タグ等）に`parent`を渡したら断る
    /// （WordPressは黙って無視するので、付けたつもりにさせない）
    fn body(&self, rest_base: &str, hierarchical: bool) -> Result<serde_json::Value, McpError> {
        if self.parent.is_some() && !hierarchical {
            return Err(McpError::InvalidParams(format!(
                "{rest_base} has no hierarchy, so parent cannot be used"
            )));
        }
        let mut body = serde_json::Map::new();
        if let Some(name) = self.name {
            body.insert("name".to_string(), serde_json::json!(name));
        }
        if let Some(description) = self.description {
            body.insert("description".to_string(), serde_json::json!(description));
        }
        if let Some(parent) = self.parent {
            body.insert("parent".to_string(), serde_json::json!(parent));
        }
        if let Some(slug) = self.slug {
            body.insert("slug".to_string(), serde_json::json!(slug));
        }
        Ok(serde_json::Value::Object(body))
    }
}

fn term_item<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> Result<T, McpError> {
    serde_json::from_value(value).map_err(|e| {
        McpError::ExternalApi(format!(
            "WordPress returned a term that cannot be read: {e}"
        ))
    })
}

fn term_items<T: serde::de::DeserializeOwned>(
    values: Vec<serde_json::Value>,
) -> Result<Vec<T>, McpError> {
    values.into_iter().map(term_item).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::RateLimitConfig;

    #[test]
    fn test_resolve_term_names_maps_known_ids_and_falls_back_for_unknown() {
        let mut id_to_name = HashMap::new();
        id_to_name.insert(7, "🧬 Trait設計".to_string());
        id_to_name.insert(6, "kernel-design".to_string());

        let resolved = resolve_term_names(&[7, 6, 999], &id_to_name);
        assert_eq!(
            resolved,
            vec![
                "🧬 Trait設計".to_string(),
                "kernel-design".to_string(),
                "999".to_string(), // 未知のIDは数値文字列にフォールバック
            ]
        );
    }

    /// `terms`の項目IDがタクソノミーに無ければ、送らずに断る（#774）。
    /// WordPressは無いIDを黙って飛ばし、ほかの項目を外して成功と返すため。
    /// 空の配列は調べない
    #[tokio::test]
    async fn test_terms_with_unknown_ids_are_refused() {
        let (base_url, captured) = spawn_routing_capturing_server(product_routes()).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "update_post",
            serde_json::json!({
                "post_id": 21,
                "post_type": "product",
                "terms": {"product_cat": [15, 99, 12, 99], "product_tag": []}
            }),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::InvalidParams(ref msg))
                if msg.contains("terms.product_cat: no term with ID 99 in 'product_cat'")
                    && msg.contains("See get_terms with taxonomy \"product_cat\"")),
            "{:?}",
            result
        );
        let requests = captured.lock().await;
        assert!(
            requests
                .iter()
                .all(|(request, _)| request.starts_with("GET ")),
            "{requests:?}"
        );
        assert!(
            requests.iter().any(|(request, _)| request
                == "GET /wp-json/wp/v2/product_cat?include=12,15,99&per_page=100&_fields=id"),
            "{requests:?}"
        );
        assert!(
            !requests
                .iter()
                .any(|(request, _)| request.contains("/product_tag")),
            "{requests:?}"
        );
    }

    /// `categories`・`tags`の項目IDも、無ければ送らずに断る（#779）。投稿
    /// （`post`）でも確かめる。空の配列（全部外す）は調べない
    #[tokio::test]
    async fn test_categories_and_tags_with_unknown_ids_are_refused() {
        let routes = || {
            vec![
                (
                    "/wp-json/wp/v2/taxonomies?type=post",
                    POST_TAXONOMIES_JSON.to_string(),
                ),
                (
                    "/wp-json/wp/v2/categories?include=",
                    r#"[{"id":3}]"#.to_string(),
                ),
                ("/wp-json/wp/v2/tags?include=", r#"[{"id":5}]"#.to_string()),
                ("/wp-json/wp/v2/posts", post_response_json("x")),
            ]
        };
        let (base_url, captured) = spawn_routing_capturing_server(routes()).await;
        let handler = handler_for_local_server(base_url);
        for (tool, args, message) in [
            (
                "update_post",
                serde_json::json!({"post_id": 7, "tags": [5, 99]}),
                "tags: no term with ID 99 in 'tags'. WordPress would skip it and still remove the other terms. See get_terms with taxonomy \"post_tag\"",
            ),
            (
                "update_post",
                serde_json::json!({"post_id": 7, "categories": [99, 3], "tags": []}),
                "categories: no term with ID 99 in 'categories'. WordPress would skip it and still remove the other terms. See get_terms with taxonomy \"category\"",
            ),
            (
                "create_post",
                serde_json::json!({"title": "題", "content": "本文", "tags": [99]}),
                "tags: no term with ID 99 in 'tags'",
            ),
        ] {
            let result = call_tool_with(&handler, tool, args).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.starts_with(message)),
                "{:?}",
                result
            );
        }
        {
            let requests = captured.lock().await;
            assert!(
                requests
                    .iter()
                    .all(|(request, _)| request.starts_with("GET ")),
                "{requests:?}"
            );
            assert!(
                requests.iter().any(|(request, _)| request
                    == "GET /wp-json/wp/v2/tags?include=5,99&per_page=100&_fields=id"),
                "{requests:?}"
            );
            // 投稿（`post`）でも、同じ`rest_base`のタクソノミーが無いかを、
            // タクソノミーの一覧で確かめる（PR #797のレビュー）
            assert!(
                requests
                    .iter()
                    .any(|(request, _)| request == "GET /wp-json/wp/v2/taxonomies?type=post"),
                "{requests:?}"
            );
        }

        // 空の配列は調べずに送る
        let (base_url, captured) = spawn_routing_capturing_server(routes()).await;
        let handler = handler_for_local_server(base_url);
        call_tool_with(
            &handler,
            "update_post",
            serde_json::json!({"post_id": 7, "tags": []}),
        )
        .await
        .unwrap();
        let requests = captured.lock().await;
        assert_eq!(requests.len(), 1, "{requests:?}");
        let (request, body) = &requests[0];
        assert_eq!(request, "PUT /wp-json/wp/v2/posts/7");
        let sent: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(sent, serde_json::json!({"tags": []}));
    }

    /// カスタム投稿タイプの`categories`・`tags`・`terms`が`/wp/v2`の外の
    /// タクソノミーなら、その名前空間の一覧でIDを確かめる（#785）。無い
    /// IDと、確かめられないときは送らずに断る。空の配列は調べずに送る
    #[tokio::test]
    async fn test_ids_outside_wp_v2_are_checked_in_their_namespace() {
        // あるIDは、`/shop/v1/categories`で確かめて送る
        let (base_url, captured) =
            spawn_routing_capturing_server(outside_wp_v2_routes(Some(r#"[{"id":99}]"#))).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "update_post",
            serde_json::json!({"post_id": 21, "post_type": "product", "categories": [99]}),
        )
        .await
        .unwrap();
        assert_ne!(result["isError"], true, "{}", tool_text(&result));
        let requests = captured.lock().await;
        assert!(
            requests.iter().any(|(request, _)| request
                == "GET /wp-json/shop/v1/categories?include=99&per_page=100&_fields=id"),
            "{requests:?}"
        );
        assert!(
            !requests
                .iter()
                .any(|(request, _)| request.contains("/wp/v2/categories")),
            "{requests:?}"
        );
        assert!(
            requests
                .iter()
                .any(|(request, _)| request == "PUT /wp-json/wp/v2/products/21"),
            "{requests:?}"
        );
        drop(requests);

        // 無いIDと、一覧が読めないとき（404）は、送らずに断る
        for ids in [Some(r#"[{"id":99}]"#), None] {
            let (base_url, captured) =
                spawn_routing_capturing_server(outside_wp_v2_routes(ids)).await;
            let handler = handler_for_local_server(base_url);
            let text = refused_text(
                call_tool_with(
                    &handler,
                    "update_post",
                    serde_json::json!({
                        "post_id": 21,
                        "post_type": "product",
                        "categories": [99, 100]
                    }),
                )
                .await,
            );
            assert!(text.contains("categories"), "{text}");
            if ids.is_some() {
                assert!(text.contains("100"), "{text}");
                assert!(text.contains("/wp-json/shop/v1/categories"), "{text}");
            } else {
                assert!(text.contains("Pass []"), "{text}");
            }
            let requests = captured.lock().await;
            assert!(
                !requests
                    .iter()
                    .any(|(request, _)| request.starts_with("PUT ")),
                "{ids:?}: {requests:?}"
            );
        }

        // `terms`も同じ名前空間で確かめる
        let (base_url, captured) = spawn_routing_capturing_server(outside_wp_v2_routes(None)).await;
        let handler = handler_for_local_server(base_url);
        let text = refused_text(
            call_tool_with(
                &handler,
                "update_post",
                serde_json::json!({
                    "post_id": 21,
                    "post_type": "product",
                    "terms": {"categories": [5]}
                }),
            )
            .await,
        );
        assert!(text.contains("terms.categories"), "{text}");
        assert!(!captured
            .lock()
            .await
            .iter()
            .any(|(request, _)| request.starts_with("PUT ")),);

        // 空の配列（全部外す）は、調べずに送る
        let (base_url, captured) = spawn_routing_capturing_server(outside_wp_v2_routes(None)).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "update_post",
            serde_json::json!({
                "post_id": 21,
                "post_type": "product",
                "terms": {"categories": []}
            }),
        )
        .await
        .unwrap();
        assert_ne!(result["isError"], true, "{}", tool_text(&result));
        let requests = captured.lock().await;
        assert!(
            !requests
                .iter()
                .any(|(request, _)| request.contains("/shop/v1/")),
            "{requests:?}"
        );
        assert!(
            requests
                .iter()
                .any(|(request, _)| request == "PUT /wp-json/wp/v2/products/21"),
            "{requests:?}"
        );
    }

    /// 同じ`rest_base`のタクソノミーが2つあれば、空でない配列は送らずに断る。
    /// 空の配列（全部外す）は送る（PR #797のレビュー）
    #[tokio::test]
    async fn test_ids_for_a_shared_rest_base_are_refused() {
        let routes = || {
            let mut routes = outside_wp_v2_routes(Some(r#"[{"id":99}]"#));
            let taxonomies = routes
                .iter_mut()
                .find(|(path, _)| path.starts_with("/wp-json/wp/v2/taxonomies"))
                .unwrap();
            taxonomies.1 = r#"{"genre":{"rest_base":"categories","rest_namespace":"shop/v1"},"style":{"rest_base":"categories","rest_namespace":"wp/v2"}}"#.to_string();
            routes
        };
        let (base_url, captured) = spawn_routing_capturing_server(routes()).await;
        let handler = handler_for_local_server(base_url);
        let text = refused_text(
            call_tool_with(
                &handler,
                "update_post",
                serde_json::json!({"post_id": 21, "post_type": "product", "categories": [99]}),
            )
            .await,
        );
        assert!(text.contains("share the REST base 'categories'"), "{text}");
        assert!(!captured
            .lock()
            .await
            .iter()
            .any(|(request, _)| request.starts_with("PUT ")),);

        // 投稿（`post`）でも、プラグインが同じ`rest_base`のタクソノミーを足して
        // いれば断る
        let (base_url, captured) = spawn_routing_capturing_server(vec![
            (
                "/wp-json/wp/v2/taxonomies?type=post",
                r#"{"category":{"rest_base":"categories","rest_namespace":"wp/v2"},"post_tag":{"rest_base":"tags","rest_namespace":"wp/v2"},"genre":{"rest_base":"tags","rest_namespace":"shop/v1"}}"#.to_string(),
            ),
            ("/wp-json/wp/v2/tags?include=", r#"[{"id":5}]"#.to_string()),
            ("/wp-json/wp/v2/posts", post_response_json("x")),
        ])
        .await;
        let handler = handler_for_local_server(base_url);
        let text = refused_text(
            call_tool_with(
                &handler,
                "update_post",
                serde_json::json!({"post_id": 7, "tags": [5]}),
            )
            .await,
        );
        assert!(text.contains("share the REST base 'tags'"), "{text}");
        assert!(!captured
            .lock()
            .await
            .iter()
            .any(|(request, _)| request.starts_with("PUT ")),);

        let (base_url, captured) = spawn_routing_capturing_server(routes()).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "update_post",
            serde_json::json!({"post_id": 21, "post_type": "product", "categories": []}),
        )
        .await
        .unwrap();
        assert_ne!(result["isError"], true, "{}", tool_text(&result));
        assert!(captured
            .lock()
            .await
            .iter()
            .any(|(request, _)| request == "PUT /wp-json/wp/v2/products/21"),);
    }

    /// WordPressが返した名前空間が、URLに入れてよい形かを確かめる（#785）
    #[test]
    fn test_is_rest_namespace() {
        assert!(is_rest_namespace("wp/v2"));
        assert!(is_rest_namespace("shop/v1"));
        assert!(is_rest_namespace("wc/store/v1"));
        assert!(!is_rest_namespace(""));
        assert!(!is_rest_namespace("wp//v2"));
        assert!(!is_rest_namespace("../wp/v2"));
        assert!(!is_rest_namespace("a/b/c/d"));
        assert!(!is_rest_namespace("shop/v1?x=1"));
        assert!(!is_rest_namespace("Shop/v1"));
    }

    /// 投稿タイプに登録されていないタクソノミーの`terms`は、送らずに断る
    /// （WordPressは黙って無視するため。#684）
    #[tokio::test]
    async fn test_terms_of_unregistered_taxonomy_are_refused() {
        let (base_url, captured) = spawn_routing_capturing_server(product_routes()).await;
        let handler = handler_for_local_server(base_url);
        for (tool, args) in [
            (
                "update_post",
                serde_json::json!({
                    "post_id": 21,
                    "post_type": "product",
                    "terms": {"product_cat": [12], "genre": [3]}
                }),
            ),
            (
                "create_post",
                serde_json::json!({
                    "title": "マグカップ",
                    "content": "説明",
                    "post_type": "product",
                    "terms": {"genre": [3]}
                }),
            ),
        ] {
            let result = call_tool_with(&handler, tool, args).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg))
                    if msg.contains("'genre' is not a taxonomy of post type 'product'")
                        && msg.contains("Valid: product_cat, product_tag")),
                "{tool}: {:?}",
                result
            );
        }
        // 投稿は書き換えていない
        let requests = captured.lock().await;
        assert!(
            requests
                .iter()
                .all(|(request, _)| request.starts_with("GET ")),
            "{requests:?}"
        );
    }

    /// `terms`が無ければ、タクソノミーを調べない（#684）
    #[tokio::test]
    async fn test_update_post_without_terms_skips_taxonomy_lookup() {
        let (base_url, captured) = spawn_routing_capturing_server(product_routes()).await;
        let handler = handler_for_local_server(base_url);
        call_tool_with(
            &handler,
            "update_post",
            serde_json::json!({"post_id": 21, "post_type": "product", "title": "x"}),
        )
        .await
        .unwrap();
        let requests = captured.lock().await;
        assert!(
            !requests
                .iter()
                .any(|(request, _)| request.contains("/taxonomies")),
            "{requests:?}"
        );
    }

    #[test]
    fn test_terms_arg_rejects_other_fields_and_bad_ids() {
        let args = |value: serde_json::Value| -> HashMap<String, serde_json::Value> {
            serde_json::from_value(serde_json::json!({ "terms": value })).unwrap()
        };
        assert_eq!(terms_arg(&HashMap::new()).unwrap(), None);
        for (value, message) in [
            (serde_json::json!([1]), "terms must be an object"),
            (
                serde_json::json!({"status": [1]}),
                "'status' is not a taxonomy",
            ),
            (serde_json::json!({"Product Cat": [1]}), "is not a taxonomy"),
            (
                serde_json::json!({"product_cat": 1}),
                "terms.product_cat must be a list of term IDs",
            ),
            (
                serde_json::json!({"product_cat": [0]}),
                "terms.product_cat must be a list of term IDs",
            ),
        ] {
            let err = terms_arg(&args(value.clone())).unwrap_err();
            assert!(err.to_string().contains(message), "{value}: {err}");
        }
    }

    /// 型の一覧は、使えるか（設定で許したか）も出す
    #[tokio::test]
    async fn test_get_post_types_shows_whether_usable() {
        let base = spawn_routing_server(vec![(
            "/wp-json/wp/v2/types",
            "200 OK",
            r#"{"post":{"name":"Posts","taxonomies":["category","post_tag"]},"product":{"name":"Products","taxonomies":["product_cat"]},"event":{"name":"Events","taxonomies":[]}}"#.to_string(),
        )])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(&handler, "get_post_types", serde_json::json!({}))
            .await
            .unwrap();
        let text = tool_text(&result);
        assert!(
            text.contains("post (Posts): usable; taxonomies: category, post_tag"),
            "{text}"
        );
        assert!(
            text.contains("product (Products): usable; taxonomies: product_cat"),
            "{text}"
        );
        assert!(
            text.contains("event (Events): not allowed (add it to post_types"),
            "{text}"
        );
    }

    /// 項目の一覧は、タクソノミーの名前から`rest_base`を決めて読む
    #[tokio::test]
    async fn test_get_terms_resolves_rest_base() {
        let base = spawn_routing_server(vec![
            (
                "/wp-json/wp/v2/taxonomies",
                "200 OK",
                r#"{"product_cat":{"name":"Product categories","rest_base":"product_cat","rest_namespace":"wp/v2"}}"#.to_string(),
            ),
            (
                "/wp-json/wp/v2/types",
                "200 OK",
                r#"{"post":{"rest_base":"posts","rest_namespace":"wp/v2"}}"#.to_string(),
            ),
            (
                "/wp-json/wp/v2/product_cat?per_page=100&page=1",
                "200 OK\r\nX-WP-Total: 1\r\nX-WP-TotalPages: 1",
                r#"[{"id":12,"name":"食器","slug":"dishes","parent":0,"count":3}]"#.to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "get_terms",
            serde_json::json!({"taxonomy": "product_cat"}),
        )
        .await
        .unwrap();
        assert_eq!(
            tool_text(&result),
            "Found 1 terms in product_cat:\nID 12: 食器 (slug: dishes, parent: 0, posts: 3)"
        );
        let missing = call_tool_with(
            &handler,
            "get_terms",
            serde_json::json!({"taxonomy": "genre"}),
        )
        .await;
        assert!(
            matches!(missing, Err(McpError::InvalidParams(ref msg)) if msg.contains("taxonomy 'genre' was not found")),
            "{:?}",
            missing
        );
    }

    /// 名前と`rest_base`が別々のタクソノミーに合うときは、`rest_base`の合う方を
    /// 読む。応答の順で選ばない（#774）
    #[tokio::test]
    async fn test_get_terms_prefers_rest_base_over_name() {
        let base = spawn_routing_server(vec![
            (
                "/wp-json/wp/v2/taxonomies",
                "200 OK",
                r#"{"topics":{"name":"Book topics","rest_base":"book-topics"},"genre":{"name":"Genres","rest_base":"topics"}}"#.to_string(),
            ),
            (
                "/wp-json/wp/v2/types",
                "200 OK",
                r#"{"post":{"rest_base":"posts","rest_namespace":"wp/v2"}}"#.to_string(),
            ),
            (
                "/wp-json/wp/v2/topics?per_page=100&page=1",
                "200 OK\r\nX-WP-Total: 1\r\nX-WP-TotalPages: 1",
                r#"[{"id":3,"name":"小説","slug":"novel","parent":0,"count":1}]"#.to_string(),
            ),
            (
                "/wp-json/wp/v2/book-topics?per_page=100&page=1",
                "200 OK\r\nX-WP-Total: 1\r\nX-WP-TotalPages: 1",
                r#"[{"id":8,"name":"歴史","slug":"history","parent":0,"count":2}]"#.to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "get_terms",
            serde_json::json!({"taxonomy": "topics"}),
        )
        .await
        .unwrap();
        assert!(tool_text(&result).contains("ID 3: 小説"), "{result}");
        let result = call_tool_with(
            &handler,
            "get_terms",
            serde_json::json!({"taxonomy": "book-topics"}),
        )
        .await
        .unwrap();
        assert!(tool_text(&result).contains("ID 8: 歴史"), "{result}");
    }

    /// カスタム投稿タイプの`get_post`は、独自のタクソノミーの項目も出す
    #[tokio::test]
    async fn test_get_post_shows_custom_terms() {
        let base = spawn_routing_server(vec![
            (
                "/wp-json/wp/v2/types/product",
                "200 OK",
                product_type_json(),
            ),
            (
                "/wp-json/wp/v2/products/21",
                "200 OK",
                product_json().to_string(),
            ),
            (
                "/wp-json/wp/v2/taxonomies?type=product",
                "200 OK",
                r#"{"product_cat":{"rest_base":"product_cat"}}"#.to_string(),
            ),
            (
                "/wp-json/wp/v2/categories",
                "200 OK\r\nX-WP-TotalPages: 1",
                "[]".to_string(),
            ),
            (
                "/wp-json/wp/v2/tags",
                "200 OK\r\nX-WP-TotalPages: 1",
                "[]".to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "get_post",
            serde_json::json!({"post_id": 21, "post_type": "product"}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(text.contains("Terms: product_cat: 12, 15\n"), "{text}");
    }

    /// `categories`・`tags`は、正の整数のIDの配列だけを受ける（#755）
    #[test]
    fn test_term_ids_arg_is_strict() {
        let args = |value: serde_json::Value| -> HashMap<String, serde_json::Value> {
            serde_json::from_value(value).unwrap()
        };
        assert_eq!(
            term_ids_arg(&args(serde_json::json!({"tags": [7, 8]})), "tags").unwrap(),
            Some(vec![7, 8])
        );
        // []は、すべて外す
        assert_eq!(
            term_ids_arg(&args(serde_json::json!({"tags": []})), "tags").unwrap(),
            Some(vec![])
        );
        // `7.0`は、スキーマの`integer`に合うので`7`と同じ（PR #757のレビュー）。
        // 生のJSONから読む
        let raw: HashMap<String, serde_json::Value> =
            serde_json::from_str(r#"{"tags": [7.0, 8], "terms": {"product_cat": [12.0]}}"#)
                .unwrap();
        assert_eq!(term_ids_arg(&raw, "tags").unwrap(), Some(vec![7, 8]));
        assert_eq!(terms_arg(&raw).unwrap().unwrap()["product_cat"], vec![12]);
        assert_eq!(
            term_ids_arg(&args(serde_json::json!({})), "tags").unwrap(),
            None
        );
        assert_eq!(
            term_ids_arg(&args(serde_json::json!({"tags": null})), "tags").unwrap(),
            None
        );
        for bad in [
            serde_json::json!([7, 7.5]),
            serde_json::json!([7, 0]),
            serde_json::json!([0.0]),
            serde_json::json!([1e300]),
            serde_json::json!([9007199254740994.0]),
            serde_json::json!([-1]),
            serde_json::json!(["7"]),
            serde_json::json!([7, null]),
            serde_json::json!("7"),
            serde_json::json!(7),
        ] {
            let err = term_ids_arg(
                &args(serde_json::json!({ "categories": bad })),
                "categories",
            )
            .unwrap_err();
            assert!(
                matches!(err, McpError::InvalidParams(ref msg)
                    if msg.contains("categories must be a list of category IDs")),
                "{bad}: {err:?}"
            );
        }
    }

    /// 小数等のIDがあれば、どのツールも送らずに断る。落として送ると、
    /// 置き換えで今の項目が外れる（#755）
    #[tokio::test]
    async fn test_non_integer_term_ids_are_refused_before_sending() {
        let (base_url, captured) =
            spawn_routing_capturing_server(vec![("/wp-json/wp/v2/posts", post_response_json("x"))])
                .await;
        let handler = handler_for_local_server(base_url);
        for (tool, args) in [
            (
                "update_post",
                serde_json::json!({"post_id": 5, "tags": [7, 7.5]}),
            ),
            (
                "update_post",
                serde_json::json!({"post_id": 5, "categories": [3, 0]}),
            ),
            (
                "create_post",
                serde_json::json!({"title": "t", "content": "c", "tags": [7, 7.5]}),
            ),
            (
                "create_post",
                serde_json::json!({"title": "t", "content": "c", "categories": ["3"]}),
            ),
            (
                "create_post_with_embeds",
                serde_json::json!({"title": "t", "content": "c", "tags": 7}),
            ),
        ] {
            let result = call_tool_with(&handler, tool, args.clone()).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg))
                    if msg.contains("must be a list of")),
                "{tool} {args}: {result:?}"
            );
        }
        assert!(captured.lock().await.is_empty());
    }

    /// ツールのスキーマも、IDの配列の要素を正の整数とする（#755）
    #[tokio::test]
    async fn test_term_id_schemas_are_positive_integers() {
        let handler = rate_limited_handler(RateLimitConfig::default());
        let mut checked = 0;
        for tool in handler.list_tools().await.unwrap() {
            for key in ["categories", "tags"] {
                if let Some(schema) = tool.input_schema["properties"].get(key) {
                    assert_eq!(
                        schema["items"],
                        serde_json::json!({"type": "integer", "minimum": 1}),
                        "{}.{key}",
                        tool.name
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked >= 6, "{checked}");
    }

    /// `categories`と`terms.categories`のように、同じ分類を2つの引数で
    /// 渡したら断る（PR #757のレビュー）。作成と更新で、どちらを送るかが
    /// ずれていた
    #[tokio::test]
    async fn test_categories_given_twice_are_refused() {
        let terms: std::collections::BTreeMap<String, Vec<u64>> =
            [("categories".to_string(), vec![])].into();
        assert!(check_terms_conflict(Some(&terms), false, true).is_ok());
        assert!(check_terms_conflict(None, true, true).is_ok());
        let err = check_terms_conflict(Some(&terms), true, false).unwrap_err();
        assert!(
            matches!(err, McpError::InvalidParams(ref msg) if msg.contains("terms.categories")),
            "{err:?}"
        );

        // 作成・更新とも、送る前に断る
        let handler = handler_for_local_server("http://127.0.0.1:9".to_string());
        for (tool, args) in [
            (
                "create_post",
                serde_json::json!({"title": "t", "content": "c", "tags": [3], "terms": {"tags": [4]}}),
            ),
            (
                "update_post",
                serde_json::json!({"post_id": 5, "categories": [3], "terms": {"categories": []}}),
            ),
        ] {
            let result = call_tool_with(&handler, tool, args.clone()).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains("given both")),
                "{tool} {args}: {result:?}"
            );
        }
    }

    /// その分類の無い投稿タイプ（固定ページ等）にカテゴリー・タグを
    /// 渡すと、送らずに断る。WordPressは黙って無視し、成功と返すため（#755）
    #[tokio::test]
    async fn test_categories_tags_for_type_without_them_are_refused() {
        let (base_url, captured) = spawn_routing_capturing_server(vec![
            ("/wp-json/wp/v2/taxonomies?type=page", "{}".to_string()),
            ("/wp-json/wp/v2/types/product", product_type_json()),
            (
                "/wp-json/wp/v2/taxonomies?type=product",
                r#"{"product_cat":{"rest_base":"product_cat"},"product_tag":{"rest_base":"product_tag"}}"#
                    .to_string(),
            ),
            ("/wp-json/wp/v2/pages", post_response_json("x")),
            ("/wp-json/wp/v2/products", product_json().to_string()),
        ])
        .await;
        let handler = handler_for_local_server(base_url);
        for (tool, args, message) in [
            (
                "update_post",
                serde_json::json!({"post_id": 5, "post_type": "page", "tags": [3]}),
                "tags: post type 'page' has no tags taxonomy",
            ),
            (
                "update_post",
                serde_json::json!({"post_id": 5, "post_type": "page", "title": "x", "categories": [3]}),
                "categories: post type 'page' has no categories taxonomy",
            ),
            (
                "create_post",
                serde_json::json!({"title": "t", "content": "c", "post_type": "page", "categories": [3]}),
                "categories: post type 'page' has no categories taxonomy",
            ),
            (
                "create_post_with_embeds",
                serde_json::json!({"title": "t", "content": "c", "post_type": "page", "tags": [3]}),
                "tags: post type 'page' has no tags taxonomy",
            ),
        ] {
            let result = call_tool_with(&handler, tool, args.clone()).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains(message)),
                "{tool} {args}: {result:?}"
            );
        }
        // 投稿を書き換えていない
        let requests = captured.lock().await;
        assert!(
            requests
                .iter()
                .all(|(request, _)| request.starts_with("GET ")),
            "{requests:?}"
        );
    }

    /// その分類を持つ投稿タイプには送る。投稿（`post`）は調べずに送る（#755）
    #[tokio::test]
    async fn test_categories_tags_are_sent_when_the_type_has_them() {
        let (base_url, captured) = spawn_routing_capturing_server(vec![
            ("/wp-json/wp/v2/types/product", product_type_json()),
            (
                "/wp-json/wp/v2/taxonomies?type=product",
                r#"{"category":{"rest_base":"categories"},"product_cat":{"rest_base":"product_cat"}}"#
                    .to_string(),
            ),
            (
                "/wp-json/wp/v2/categories?include=",
                r#"[{"id":3}]"#.to_string(),
            ),
            ("/wp-json/wp/v2/products", product_json().to_string()),
            ("/wp-json/wp/v2/posts", post_response_json("x")),
        ])
        .await;
        let handler = handler_for_local_server(base_url);
        call_tool_with(
            &handler,
            "create_post",
            serde_json::json!({
                "title": "マグカップ",
                "content": "説明",
                "post_type": "product",
                "categories": [3]
            }),
        )
        .await
        .unwrap();
        {
            let requests = captured.lock().await;
            let (request, body) = requests.last().unwrap();
            assert_eq!(request, "POST /wp-json/wp/v2/products");
            let sent: serde_json::Value = serde_json::from_str(body).unwrap();
            assert_eq!(sent["categories"], serde_json::json!([3]));
        }

        call_tool_with(
            &handler,
            "update_post",
            serde_json::json!({"post_id": 7, "tags": []}),
        )
        .await
        .unwrap();
        let requests = captured.lock().await;
        let (request, body) = requests.last().unwrap();
        assert_eq!(request, "PUT /wp-json/wp/v2/posts/7");
        let sent: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(sent, serde_json::json!({"tags": []}));
        // 投稿は、タクソノミーを調べない
        assert!(
            !requests
                .iter()
                .any(|(request, _)| request.contains("/taxonomies?type=post")),
            "{requests:?}"
        );
    }

    /// `get_post`は、IDのある分類だけ名前を解決する。カテゴリー・タグの
    /// 無い固定ページでは、サイト全体の一覧を取得しない（#759）
    #[tokio::test]
    async fn test_get_post_skips_term_lists_without_ids() {
        let mut post: serde_json::Value = serde_json::from_str(&post_response_json("x")).unwrap();
        post["categories"] = serde_json::json!([3]);
        post["tags"] = serde_json::json!([]);
        let (base_url, captured) = spawn_routing_capturing_server(vec![
            ("/wp-json/wp/v2/pages/7", post_response_json("about")),
            ("/wp-json/wp/v2/posts/8", post.to_string()),
            (
                "/wp-json/wp/v2/categories",
                r#"[{"id":3,"name":"お知らせ","slug":"news","description":""}]"#.to_string(),
            ),
            ("/wp-json/wp/v2/tags", "[]".to_string()),
        ])
        .await;
        let handler = handler_for_local_server(base_url);
        call_tool_with(
            &handler,
            "get_post",
            serde_json::json!({"post_id": 7, "post_type": "page"}),
        )
        .await
        .unwrap();
        {
            let requests = captured.lock().await;
            assert_eq!(requests.len(), 1, "{requests:?}");
        }

        let result = call_tool_with(&handler, "get_post", serde_json::json!({"post_id": 8}))
            .await
            .unwrap();
        assert!(
            tool_text(&result).contains("Categories: お知らせ"),
            "{}",
            tool_text(&result)
        );
        let requests = captured.lock().await;
        assert!(
            requests
                .iter()
                .any(|(request, _)| request.starts_with("GET /wp-json/wp/v2/categories")),
            "{requests:?}"
        );
        assert!(
            !requests
                .iter()
                .any(|(request, _)| request.starts_with("GET /wp-json/wp/v2/tags")),
            "{requests:?}"
        );
    }

    /// `get_posts`の`categories`・`tags`も、その分類を持たない投稿タイプでは
    /// 送らずに断る（#759。WordPressは絞り込みを無視し、絞り込んでいない
    /// 一覧を返すため）
    #[tokio::test]
    async fn test_get_posts_refuses_terms_the_type_lacks() {
        let (base_url, captured) = spawn_routing_capturing_server(product_routes()).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "get_posts",
            serde_json::json!({"post_type": "product", "categories": [3]}),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::InvalidParams(ref msg))
                if msg.contains("categories: post type 'product' has no categories taxonomy")),
            "{result:?}"
        );
        let requests = captured.lock().await;
        assert!(
            !requests
                .iter()
                .any(|(request, _)| request.starts_with("GET /wp-json/wp/v2/products")),
            "{requests:?}"
        );
    }

    // ---- PR #763のレビュー ----

    // ---- #876: カテゴリー・タグのツールを、項目のツールにまとめる ----

    fn term_json(id: u64, name: &str) -> String {
        serde_json::json!({"id": id, "name": name, "slug": "s", "parent": 0, "count": 2, "description": "説明"})
            .to_string()
    }

    /// `taxonomy`で、カテゴリー・タグ・カスタムのタクソノミーを選ぶ
    #[tokio::test]
    async fn test_term_tools_choose_the_taxonomy() {
        let taxonomies = serde_json::json!({
            "product_cat": {"rest_base": "product_cat", "rest_namespace": "wp/v2", "hierarchical": true},
            "product_tag": {"rest_base": "product_tag", "rest_namespace": "wp/v2", "hierarchical": false},
            "shared_a": {"rest_base": "shared", "rest_namespace": "wp/v2", "hierarchical": false},
            "shared_b": {"rest_base": "shared", "rest_namespace": "wp/v2", "hierarchical": false},
            "people": {"rest_base": "users", "rest_namespace": "wp/v2", "hierarchical": false},
            "genre": {"rest_base": "books", "rest_namespace": "wp/v2", "hierarchical": false},
            "nav_menu": {"rest_base": "menus", "rest_namespace": "wp/v2", "hierarchical": false}
        })
        .to_string();
        let (base, captured) = spawn_routing_capturing_server(vec![
            ("/wp-json/wp/v2/taxonomies", taxonomies),
            (
                "/wp-json/wp/v2/types",
                serde_json::json!({"book": {"rest_base": "books", "rest_namespace": "wp/v2"}})
                    .to_string(),
            ),
            ("/wp-json/wp/v2/menus", term_json(9, "main")),
            ("/wp-json/wp/v2/categories", term_json(5, "ニュース")),
            ("/wp-json/wp/v2/tags", term_json(6, "rust")),
            ("/wp-json/wp/v2/product_cat", term_json(7, "靴")),
        ])
        .await;
        let handler = handler_for_local_server(base);
        for (tool, args, expected_request, expected_text) in [
            (
                "create_term",
                serde_json::json!({"taxonomy": "category", "name": "ニュース", "parent": 3}),
                "POST /wp-json/wp/v2/categories",
                "Created term 'ニュース' in categories with ID: 5",
            ),
            (
                "update_term",
                serde_json::json!({"taxonomy": "post_tag", "term_id": 6, "name": "rust"}),
                "PUT /wp-json/wp/v2/tags/6",
                "Updated term ID 6 in tags to 'rust'",
            ),
            (
                "update_term",
                serde_json::json!({"taxonomy": "nav_menu", "term_id": 9, "name": "main"}),
                "PUT /wp-json/wp/v2/menus/9",
                "Updated term ID 9 in menus to 'main'",
            ),
            (
                "delete_term",
                serde_json::json!({"taxonomy": "product_cat", "term_id": 7, "force": true}),
                "DELETE /wp-json/wp/v2/product_cat/7?force=true",
                "Deleted term ID 7 from product_cat (force: true)",
            ),
        ] {
            captured.lock().await.clear();
            let result = call_tool_with(&handler, tool, args).await.unwrap();
            assert_eq!(tool_text(&result), expected_text, "{tool}");
            let requests = captured.lock().await;
            let request = requests.last().unwrap();
            assert_eq!(request.0, expected_request, "{tool}");
        }
        // 送る本文は、渡した値だけ
        captured.lock().await.clear();
        call_tool_with(
            &handler,
            "create_term",
            serde_json::json!({"taxonomy": "categories", "name": "a", "parent": 3, "slug": "a-1"}),
        )
        .await
        .unwrap();
        let sent: serde_json::Value =
            serde_json::from_str(&captured.lock().await.last().unwrap().1).unwrap();
        assert_eq!(
            sent,
            serde_json::json!({"name": "a", "parent": 3, "slug": "a-1"})
        );

        // 一覧は、説明も返す
        let result = call_tool_with(
            &handler,
            "get_terms",
            serde_json::json!({"taxonomy": "post_tag"}),
        )
        .await;
        // 1件の項目を返すサーバーなので、一覧としては読めない
        assert!(result.is_err());

        // 階層の無いタクソノミーに、親は付けられない
        for (taxonomy, message) in [
            ("post_tag", "tags has no hierarchy"),
            ("product_tag", "product_tag has no hierarchy"),
        ] {
            let result = call_tool_with(
                &handler,
                "create_term",
                serde_json::json!({"taxonomy": taxonomy, "name": "x", "parent": 1}),
            )
            .await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains(message)),
                "{taxonomy}: {result:?}"
            );
        }
        for (tool, args, message) in [
            (
                "create_term",
                serde_json::json!({"name": "x"}),
                "Missing taxonomy",
            ),
            (
                "create_term",
                serde_json::json!({"taxonomy": 1, "name": "x"}),
                "taxonomy must be",
            ),
            (
                "create_term",
                serde_json::json!({"taxonomy": "category"}),
                "Missing name",
            ),
            (
                "update_term",
                serde_json::json!({"taxonomy": "category"}),
                "Missing term_id",
            ),
            (
                "delete_term",
                serde_json::json!({"taxonomy": "category", "term_id": 0}),
                "term_id",
            ),
            (
                "create_term",
                serde_json::json!({"taxonomy": "no_such", "name": "x"}),
                "taxonomy 'no_such' was not found",
            ),
            // 経路がそのタクソノミーだけのものでなければ、書き換えない
            (
                "delete_term",
                serde_json::json!({"taxonomy": "shared_a", "term_id": 1, "force": true}),
                "/wp/v2/shared, which is not its own",
            ),
            (
                "delete_term",
                serde_json::json!({"taxonomy": "people", "term_id": 1, "force": true}),
                "/wp/v2/users, which is not its own",
            ),
            // 投稿タイプと同じ経路では、項目のつもりで投稿を消してしまう
            (
                "delete_term",
                serde_json::json!({"taxonomy": "genre", "term_id": 1, "force": true}),
                "/wp/v2/books, which is not its own",
            ),
        ] {
            let result = call_tool_with(&handler, tool, args.clone()).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains(message)),
                "{tool} {args}: {result:?}"
            );
        }
    }

    #[tokio::test]
    async fn test_get_terms_lists_descriptions() {
        let terms = serde_json::json!([
            {"id": 5, "name": "ニュース", "slug": "%e3%83%8b", "parent": 0, "count": 2, "description": "お知らせ"},
            {"id": 6, "name": "b", "slug": "b", "parent": 5, "count": 0, "description": ""}
        ])
        .to_string();
        let base = spawn_routing_server(vec![("/wp-json/wp/v2/categories", "200 OK", terms)]).await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "get_terms",
            serde_json::json!({"taxonomy": "category"}),
        )
        .await
        .unwrap();
        assert_eq!(
            tool_text(&result),
            "Found 2 terms in categories:\nID 5: ニュース (slug: ニ, parent: 0, posts: 2) - お知らせ\nID 6: b (slug: b, parent: 5, posts: 0)"
        );
    }

    /// 前の版の名前は、決まったタクソノミーで、今のツールとして動く。渡した
    /// `taxonomy`で、ほかのタクソノミーを変えさせない
    #[tokio::test]
    async fn test_previous_term_tool_names_keep_their_taxonomy() {
        let (base, captured) = spawn_routing_capturing_server(vec![
            ("/wp-json/wp/v2/categories", term_json(5, "c")),
            ("/wp-json/wp/v2/tags", term_json(6, "t")),
        ])
        .await;
        let handler = handler_for_local_server(base);
        for (tool, args, expected_request, note) in [
            (
                "create_tag",
                serde_json::json!({"name": "t", "taxonomy": "category", "parent": 3}),
                "POST /wp-json/wp/v2/tags",
                "Use create_term instead, with taxonomy 'post_tag'",
            ),
            (
                "update_category",
                serde_json::json!({"category_id": 5, "name": "c"}),
                "PUT /wp-json/wp/v2/categories/5",
                "Use update_term instead, with taxonomy 'category' and term_id in place of category_id",
            ),
            (
                "delete_tag",
                serde_json::json!({"tag_id": 6, "force": true, "term_id": 99}),
                "DELETE /wp-json/wp/v2/tags/6?force=true",
                "Use delete_term instead, with taxonomy 'post_tag' and term_id in place of tag_id",
            ),
        ] {
            captured.lock().await.clear();
            let result = call_tool_with(&handler, tool, args).await.unwrap();
            let text = tool_text(&result);
            assert!(
                text.ends_with(&format!(
                    "Note: the tool {tool} will be removed in the next version of mcp-rs. {note}"
                )),
                "{text}"
            );
            assert_eq!(captured.lock().await.last().unwrap().0, expected_request);
        }
        // 前の版のcreate_tagは、親を受け付けなかった
        captured.lock().await.clear();
        call_tool_with(
            &handler,
            "create_tag",
            serde_json::json!({"name": "t", "parent": 3}),
        )
        .await
        .unwrap();
        let sent: serde_json::Value =
            serde_json::from_str(&captured.lock().await.last().unwrap().1).unwrap();
        assert_eq!(sent, serde_json::json!({"name": "t"}));
        assert_eq!(current_tool_name("get_categories"), Some("get_terms"));
        assert_eq!(current_tool_name("get_tags"), Some("get_terms"));
    }
}
