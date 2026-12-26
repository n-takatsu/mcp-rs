//! ナビゲーションメニュー（#786の2つ目）
//!
//! クラシックテーマのメニュー（`/wp/v2/menus`・`/wp/v2/menu-items`・
//! `/wp/v2/menu-locations`。WordPress 5.9から）を読み、項目を足す・直す・
//! 並べ替える・消す。メニューそのものの作成・削除と、表示する場所の
//! 割り当ては、サイトの見た目を大きく変えるので、ここではしない。
//!
//! ブロックテーマでは、ナビゲーションはふつう、ナビゲーションのブロックで、
//! リンクは投稿の種類`wp_navigation`の本文（ブロック）にある。`get_menus`は
//! それを一覧にし、`post_types`に`wp_navigation`を足して、ブロックの
//! ツールで直す方法を示す。
//!
//! メニューの項目の順は、メニュー全体で1から数える`menu_order`で決まる
//! （親子の木を、深さ優先でたどった順）。並べ替えでは、木を組み直して
//! 番号を振り直し、変わった項目だけを書き換える

use super::*;

/// メニューの項目の、木での位置を変えた結果。1つの項目の、新しい親と順
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MenuOrderChange {
    pub(super) id: u64,
    pub(super) parent: u64,
    pub(super) menu_order: u64,
}

/// メニューの1つの項目（必要なところだけ）
#[derive(Debug, Clone, PartialEq)]
pub(super) struct MenuItem {
    pub(super) id: u64,
    pub(super) parent: u64,
    pub(super) menu_order: u64,
    pub(super) value: serde_json::Value,
}

impl MenuItem {
    fn from_value(value: serde_json::Value) -> Option<Self> {
        Some(Self {
            id: value.get("id")?.as_u64()?,
            parent: value.get("parent").and_then(|v| v.as_u64()).unwrap_or(0),
            menu_order: value
                .get("menu_order")
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
            value,
        })
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.value.get(key).and_then(|v| v.as_str())
    }

    /// 表示される名前（リンク先の名前を使う項目は、その名前）
    fn title(&self) -> String {
        let title = self.value.get("title");
        let rendered = title
            .and_then(|t| t.get("rendered").or(Some(t)))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        super::post_structure::decode_entities(&html_to_plain_text(rendered))
    }

    fn is_custom(&self) -> bool {
        self.text("type") == Some("custom")
    }
}

/// 親ごとの子の一覧（`menu_order`の順）。親がメニューに無い項目は、
/// WordPressの表示と同じく、いちばん上に置く
fn children_map(items: &[MenuItem]) -> HashMap<u64, Vec<u64>> {
    let ids: std::collections::HashSet<u64> = items.iter().map(|item| item.id).collect();
    let mut sorted: Vec<&MenuItem> = items.iter().collect();
    sorted.sort_by_key(|item| (item.menu_order, item.id));
    let mut children: HashMap<u64, Vec<u64>> = HashMap::new();
    for item in sorted {
        let parent = if item.parent != item.id && ids.contains(&item.parent) {
            item.parent
        } else {
            0
        };
        children.entry(parent).or_default().push(item.id);
    }
    children
}

/// 木を深さ優先でたどった順（項目のID、親、深さ）。輪になった親子は、
/// たどれた分だけを返す
fn flatten(children: &HashMap<u64, Vec<u64>>) -> Vec<(u64, u64, usize)> {
    fn walk(
        children: &HashMap<u64, Vec<u64>>,
        parent: u64,
        depth: usize,
        seen: &mut std::collections::HashSet<u64>,
        out: &mut Vec<(u64, u64, usize)>,
    ) {
        for &id in children.get(&parent).map(Vec::as_slice).unwrap_or(&[]) {
            if seen.insert(id) {
                out.push((id, parent, depth));
                walk(children, id, depth + 1, seen, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(
        children,
        0,
        0,
        &mut std::collections::HashSet::new(),
        &mut out,
    );
    out
}

/// `id`の子孫か（`id`自身を含む）。輪になった親子でも止まる（PR #890の
/// レビュー）
fn is_in_subtree(children: &HashMap<u64, Vec<u64>>, id: u64, target: u64) -> bool {
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![id];
    while let Some(current) = stack.pop() {
        if current == target {
            return true;
        }
        if seen.insert(current) {
            stack.extend(children.get(&current).into_iter().flatten().copied());
        }
    }
    false
}

/// いちばん上からたどれない項目（親子が輪になったもの）があれば断る。
/// WordPressはそれを表示せず、動かす先・繰り上げる先が決められない
/// （PR #890のレビュー）
fn check_tree(items: &[MenuItem], children: &HashMap<u64, Vec<u64>>) -> Result<(), McpError> {
    let reachable: std::collections::HashSet<u64> =
        flatten(children).into_iter().map(|(id, _, _)| id).collect();
    let mut loops: Vec<u64> = items
        .iter()
        .map(|item| item.id)
        .filter(|id| !reachable.contains(id))
        .collect();
    if loops.is_empty() {
        return Ok(());
    }
    loops.sort_unstable();
    Err(McpError::InvalidParams(format!(
        "the menu has items whose parents form a loop, which WordPress does not show (IDs {}). Fix them in the WordPress admin (Appearance → Menus) before moving or removing items",
        loops
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    )))
}

/// 親`parent`（0はいちばん上）の下に足す項目の`position`を、送る前に
/// 確かめる（PR #890のレビュー。足してから断ると、やり直しで2つできる）
pub(super) fn check_new_position(
    items: &[MenuItem],
    parent: u64,
    position: u64,
) -> Result<(), McpError> {
    let children = children_map(items);
    check_tree(items, &children)?;
    let max = children.get(&parent).map_or(0, Vec::len) as u64 + 1;
    if position == 0 || position > max {
        return Err(McpError::InvalidParams(format!(
            "position must be 1 to {max} (the number of items under that parent, plus 1)"
        )));
    }
    Ok(())
}

/// 番号を振り直し、親か順が変わった項目を返す
fn changes_after(items: &[MenuItem], children: &HashMap<u64, Vec<u64>>) -> Vec<MenuOrderChange> {
    flatten(children)
        .into_iter()
        .enumerate()
        .filter_map(|(index, (id, parent, _))| {
            let menu_order = index as u64 + 1;
            let item = items.iter().find(|item| item.id == id)?;
            (item.parent != parent || item.menu_order != menu_order).then_some(MenuOrderChange {
                id,
                parent,
                menu_order,
            })
        })
        .collect()
}

/// 項目`id`を、親`new_parent`（0はいちばん上）の子の`position`番目
/// （1から。`None`は、親が同じなら今の位置、違えば最後）に動かしたときの
/// 書き換え。子孫は一緒に動く
pub(super) fn move_menu_item(
    items: &[MenuItem],
    id: u64,
    new_parent: Option<u64>,
    position: Option<u64>,
) -> Result<Vec<MenuOrderChange>, McpError> {
    let mut children = children_map(items);
    check_tree(items, &children)?;
    let current_parent = children
        .iter()
        .find(|(_, kids)| kids.contains(&id))
        .map(|(parent, _)| *parent)
        .ok_or_else(|| McpError::InvalidParams(format!("menu item {id} is not in the menu")))?;
    let new_parent = new_parent.unwrap_or(current_parent);
    if new_parent != 0 {
        if !items.iter().any(|item| item.id == new_parent) {
            return Err(McpError::InvalidParams(format!(
                "parent {new_parent} is not an item of the same menu (see get_menus with menu_id)"
            )));
        }
        if is_in_subtree(&children, id, new_parent) {
            return Err(McpError::InvalidParams(
                "parent must not be the item itself or one of its sub-items".to_string(),
            ));
        }
    }
    let siblings = children.entry(current_parent).or_default();
    let old_index = siblings.iter().position(|&kid| kid == id).unwrap_or(0);
    siblings.retain(|&kid| kid != id);
    let siblings = children.entry(new_parent).or_default();
    let index = match position {
        Some(position) => {
            let max = siblings.len() as u64 + 1;
            if position == 0 || position > max {
                return Err(McpError::InvalidParams(format!(
                    "position must be 1 to {max} (the number of items under that parent, plus 1)"
                )));
            }
            (position - 1) as usize
        }
        None if new_parent == current_parent => old_index.min(siblings.len()),
        None => siblings.len(),
    };
    siblings.insert(index, id);
    Ok(changes_after(items, &children))
}

/// 項目`id`を消すときの、残る項目の書き換え。子は、消す項目の位置に
/// 繰り上げる（WordPressの管理画面と同じ）。
///
/// 番号が木の順と合っていれば（ふつうはそう）、子の親だけを変え、番号は
/// 変えない。最後の子から繰り上げるので、途中で失敗しても、どの時点でも
/// 木の順と番号が合い、やり直すと同じ順になる（PR #890のレビュー）。
///
/// 合っていなければ、先に、合わなくなる項目から後ろの番号を振り直す。消す
/// 項目が残っている間の順でも比べる（#910。以前は消した後の順だけを見て
/// いたので、子が親より小さい番号のとき、途中の失敗の後のやり直しで、子の
/// 順が入れ替わった）。今の一番大きい番号より大きい番号を、後ろの項目から
/// 付けるので、振り直しの途中で失敗しても、順は変わらない
pub(super) fn remove_menu_item(
    items: &[MenuItem],
    id: u64,
) -> Result<Vec<MenuOrderChange>, McpError> {
    let children = children_map(items);
    check_tree(items, &children)?;
    let kids = children.get(&id).cloned().unwrap_or_default();
    // 動かす子が無ければ、番号も変えない
    if kids.is_empty() {
        return Ok(Vec::new());
    }
    let mut orders: HashMap<u64, u64> = items
        .iter()
        .map(|item| (item.id, item.menu_order))
        .collect();
    let order = |orders: &HashMap<u64, u64>, id: u64| orders.get(&id).copied().unwrap_or(0);
    let flat = flatten(&children);
    let mut changes = Vec::new();
    if let Some(index) = flat
        .windows(2)
        .position(|pair| order(&orders, pair[0].0) >= order(&orders, pair[1].0))
    {
        let base = orders.values().copied().max().unwrap_or(0) + 1;
        for (offset, (item, parent, _)) in flat[index + 1..].iter().enumerate().rev() {
            let menu_order = base + offset as u64;
            orders.insert(*item, menu_order);
            changes.push(MenuOrderChange {
                id: *item,
                parent: *parent,
                menu_order,
            });
        }
    }
    let new_parent = flat
        .iter()
        .find(|(item, _, _)| *item == id)
        .map_or(0, |(_, parent, _)| *parent);
    changes.extend(kids.iter().rev().map(|kid| MenuOrderChange {
        id: *kid,
        parent: new_parent,
        menu_order: order(&orders, *kid),
    }));
    Ok(changes)
}

/// 項目のリンク先
#[derive(Debug, PartialEq, Eq)]
pub(super) enum MenuTarget {
    /// 投稿・固定ページ等（投稿の種類、ID）
    Post(String, u64),
    /// カテゴリー・タグ等（タクソノミー、項目のID）
    Term(String, u64),
    /// URL
    Custom(String),
}

impl MenuTarget {
    /// `post_id`（と`post_type`）・`term_id`（と`taxonomy`）・`url`の、
    /// どれか1つ
    pub(super) fn parse(args: &HashMap<String, serde_json::Value>) -> Result<Self, McpError> {
        let id = |key: &str| -> Result<Option<u64>, McpError> {
            match args.get(key) {
                None | Some(serde_json::Value::Null) => Ok(None),
                Some(value) => positive_integer_id(value).map(Some).ok_or_else(|| {
                    McpError::InvalidParams(format!("{key} must be a positive integer"))
                }),
            }
        };
        let name = |key: &str, default: &str| -> Result<String, McpError> {
            let name = optional_text_arg(args, key)?.unwrap_or_else(|| default.to_string());
            if is_slug(&name) {
                Ok(name)
            } else {
                Err(McpError::InvalidParams(format!(
                    "{key} must be a name of lowercase letters, digits, '_' and '-'"
                )))
            }
        };
        let post_id = id("post_id")?;
        let term_id = id("term_id")?;
        let url = optional_text_arg(args, "url")?;
        match (post_id, term_id, url) {
            (Some(post_id), None, None) => Ok(Self::Post(name("post_type", "post")?, post_id)),
            (None, Some(term_id), None) => Ok(Self::Term(name("taxonomy", "category")?, term_id)),
            (None, None, Some(url)) => {
                check_menu_url(&url)?;
                Ok(Self::Custom(url))
            }
            _ => Err(McpError::InvalidParams(
                "Give exactly one of post_id (a post or page), term_id (a category, tag or other term) or url (any link)".to_string(),
            )),
        }
    }

    fn body(&self) -> serde_json::Value {
        match self {
            Self::Post(post_type, id) => serde_json::json!({
                "type": "post_type", "object": post_type, "object_id": id
            }),
            Self::Term(taxonomy, id) => serde_json::json!({
                "type": "taxonomy", "object": taxonomy, "object_id": id
            }),
            Self::Custom(url) => serde_json::json!({
                "type": "custom", "object": "custom", "url": url
            }),
        }
    }
}

/// リンクのURLを確かめる。`http(s)://`・サイトの中のパス（`/`）・ページの
/// 中の場所（`#`）だけ。`javascript:`等は、WordPressが黙って取り除き、
/// 空のリンクになる（#779と同じく、送る前に断る）
pub(super) fn check_menu_url(url: &str) -> Result<(), McpError> {
    let lower = url.to_ascii_lowercase();
    let valid = (lower.starts_with("https://") || lower.starts_with("http://"))
        && url::Url::parse(url).is_ok_and(|u| u.host_str().is_some())
        || (url.starts_with('/') && !url.starts_with("//"))
        || url.starts_with('#');
    if valid && !url.chars().any(char::is_whitespace) {
        Ok(())
    } else {
        Err(McpError::InvalidParams(
            "url must start with https:// or http://, '/' (a page of this site) or '#', with no spaces".to_string(),
        ))
    }
}

/// メニューの権限・APIが無いときに、わけを添える
fn explain_menu_error(error: McpError) -> McpError {
    match &error {
        McpError::ExternalApi(message)
            if message.starts_with("WordPress API error 404")
                && message.contains("(rest_no_route)") =>
        {
            McpError::ExternalApi(format!(
                "{error}. The site's REST API has no menus: it needs WordPress 5.9 or later"
            ))
        }
        _ if is_edit_context_denied(&error) => McpError::ExternalApi(format!(
            "{error}. Menus need the edit_theme_options capability (administrators have it), and the WordPress user in the mcp-rs config may not have it"
        )),
        _ => error,
    }
}

/// 変更・削除が、WordPressに届かなかったか、WordPressが断ったか（項目は
/// 元のまま）。4xxの応答と、接続できなかったときだけ。送った後で応答が失われた
/// ときと、5xx（処理した後のこともある）は、消えたかどうかが分からない
/// （PR #890のレビュー）
fn was_refused(error: &McpError) -> bool {
    match error {
        McpError::ExternalApi(message) => message.starts_with("WordPress API error 4"),
        McpError::Http(error) => error.is_connect(),
        _ => false,
    }
}

/// 名前の引数（`title`）。タグだけの名前は、WordPressが取り除いて空にする
fn has_text(title: &str) -> bool {
    !html_to_plain_text(title).trim().is_empty()
}

impl WordPressHandler {
    fn menu_url(&self, path: &str) -> String {
        format!("{}/wp-json/wp/v2/{path}", self.base_url)
    }

    async fn get_menu_json(&self, path: &str) -> Result<serde_json::Value, McpError> {
        self.execute_request_with_retry(self.authed(self.client.get(self.menu_url(path))))
            .await
            .map_err(explain_menu_error)
    }

    /// 1つのメニュー（名前を返すのと、在るかの確かめ）
    async fn get_menu(&self, menu_id: u64) -> Result<serde_json::Value, McpError> {
        self.get_menu_json(&format!("menus/{menu_id}")).await
    }

    /// メニューのすべての項目
    pub(super) async fn menu_items(&self, menu_id: u64) -> Result<Vec<MenuItem>, McpError> {
        let (items, _) = self
            .fetch_all_pages::<serde_json::Value>(|page| {
                self.menu_url(&format!(
                    "menu-items?menus={menu_id}&context=edit&per_page=100&page={page}"
                ))
            })
            .await
            .map_err(explain_menu_error)?;
        Ok(items.into_iter().filter_map(MenuItem::from_value).collect())
    }

    /// 1つの項目と、そのメニューのID
    async fn menu_item(&self, item_id: u64) -> Result<(MenuItem, u64), McpError> {
        let value = self
            .get_menu_json(&format!("menu-items/{item_id}?context=edit"))
            .await?;
        let menu_id = value.get("menus").and_then(|v| v.as_u64()).ok_or_else(|| {
            McpError::ExternalApi(format!("menu item {item_id} is not in a menu"))
        })?;
        let item = MenuItem::from_value(value).ok_or_else(|| {
            McpError::ExternalApi(format!(
                "WordPress returned menu item {item_id} without an ID"
            ))
        })?;
        Ok((item, menu_id))
    }

    /// 項目の親・順を書き換える。途中で失敗したら、どこまで変えたかを言う。
    /// 要求の期限が近づいたら、残りを始めずに止める（#916）
    async fn apply_menu_order(&self, changes: &[MenuOrderChange]) -> Result<(), McpError> {
        for (done, change) in changes.iter().enumerate() {
            let id = change.id;
            if crate::mcp::deadline_is_near() {
                let state = if done == 0 {
                    "The menu's order was not changed".to_string()
                } else {
                    format!(
                        "The menu's order is now partly changed: {done} of {} changes were confirmed, and the rest were not tried. Check it with get_menus (menu_id)",
                        changes.len()
                    )
                };
                return Err(McpError::ExternalApi(format!(
                    "{STOPPED_BEFORE_LIMIT} {state}"
                )));
            }
            let body = serde_json::json!({
                "parent": change.parent,
                "menu_order": change.menu_order,
            });
            let url = self.menu_url(&format!("menu-items/{id}"));
            let Ok(result) =
                crate::mcp::before_deadline(self.execute_request_with_retry::<serde_json::Value>(
                    self.authed(self.client.post(&url).json(&body)),
                ))
                .await
            else {
                return Err(McpError::ExternalApi(format!(
                    "{STOPPED_BEFORE_LIMIT} {done} of {} changes to the menu's order were confirmed, whether menu item ID {id} was changed is not known ({STOPPED_WAITING}), and the rest were not tried. Check it with get_menus (menu_id)",
                    changes.len()
                )));
            };
            if let Err(error) = result {
                // WordPressが断ったのか、変えたかもしれないのかを分ける（#910）
                let refused = was_refused(&error);
                let state = match (refused, done) {
                    (true, 0) => format!(
                        "WordPress refused the change to menu item ID {id}, so the menu's order was not changed"
                    ),
                    (true, _) => format!(
                        "The menu's order is now partly changed: {done} of {} changes were confirmed, and WordPress refused the one to menu item ID {id}. Check it with get_menus (menu_id)",
                        changes.len()
                    ),
                    (false, _) => format!(
                        "{done} of {} changes to the menu's order were confirmed, and whether menu item ID {id} was changed is not known. Check it with get_menus (menu_id)",
                        changes.len()
                    ),
                };
                return Err(McpError::ExternalApi(format!(
                    "{}. {state}",
                    explain_menu_error(error)
                )));
            }
        }
        Ok(())
    }

    /// `get_menus`（#786）
    pub(super) async fn get_menus_text(&self) -> Result<String, McpError> {
        // 101個目からも読む（#910）
        let (menus, _) = self
            .fetch_all_pages::<serde_json::Value>(|page| {
                self.menu_url(&format!("menus?per_page=100&context=edit&page={page}"))
            })
            .await
            .map_err(explain_menu_error)?;
        let menus: Vec<serde_json::Value> = menus
            .iter()
            .map(|menu| {
                serde_json::json!({
                    "id": menu.get("id"),
                    "name": menu.get("name"),
                    "locations": menu.get("locations"),
                })
            })
            .collect();
        let locations = self.get_menu_json("menu-locations").await?;
        let locations: Vec<serde_json::Value> = locations
            .as_object()
            .map(|locations| {
                locations
                    .values()
                    .map(|location| {
                        serde_json::json!({
                            "location": location.get("name"),
                            "description": location.get("description"),
                            "menu_id": location.get("menu"),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut text = format!(
            "Found {} menus. Use get_menus with a menu's ID as menu_id for its items:\n{}\nThe theme's menu locations (menu_id 0: no menu shown there):\n{}",
            menus.len(),
            serde_json::to_string_pretty(&menus).unwrap_or_default(),
            serde_json::to_string_pretty(&locations).unwrap_or_default()
        );
        // ブロックテーマでは、ナビゲーションのブロックの本文がメニュー
        let active: Result<Vec<serde_json::Value>, McpError> = self
            .execute_request_with_retry(
                self.authed(self.client.get(self.menu_url("themes?status=active"))),
            )
            .await;
        let block_theme = active.ok().is_some_and(|themes| {
            themes
                .first()
                .and_then(|theme| theme.get("is_block_theme"))
                .and_then(|v| v.as_bool())
                == Some(true)
        });
        if block_theme {
            let navigations: Result<Vec<serde_json::Value>, McpError> = self
                .execute_request_with_retry(
                    self.authed(
                        self.client
                            .get(self.menu_url("navigation?per_page=100&context=edit")),
                    ),
                )
                .await;
            let list = match navigations {
                Ok(navigations) => serde_json::to_string_pretty(
                    &navigations
                        .iter()
                        .map(|navigation| {
                            serde_json::json!({
                                "id": navigation.get("id"),
                                "title": navigation
                                    .pointer("/title/raw")
                                    .or_else(|| navigation.pointer("/title/rendered")),
                                "status": navigation.get("status"),
                            })
                        })
                        .collect::<Vec<_>>(),
                )
                .unwrap_or_default(),
                Err(error) => format!("(could not list them: {error})"),
            };
            text.push_str(&format!(
                "\nThe active theme is a block theme: its navigation is usually a Navigation block whose links are blocks in a navigation post (below), not these menus. To change one, add wp_navigation to post_types in the mcp-rs config, then use get_post with format 'blocks' and update_post_block with post_type 'wp_navigation':\n{list}"
            ));
        }
        Ok(text)
    }

    /// `get_menu_items`（#786）。木の順に、深さと、親の中での位置を添える
    pub(super) async fn get_menu_items_text(&self, menu_id: u64) -> Result<String, McpError> {
        let menu = self.get_menu(menu_id).await?;
        let items = self.menu_items(menu_id).await?;
        let children = children_map(&items);
        let lines: Vec<serde_json::Value> = flatten(&children)
            .into_iter()
            .filter_map(|(id, parent, depth)| {
                let item = items.iter().find(|item| item.id == id)?;
                let position = children
                    .get(&parent)
                    .and_then(|kids| kids.iter().position(|&kid| kid == id))
                    .map(|index| index + 1);
                Some(serde_json::json!({
                    "id": id,
                    "title": item.title(),
                    "url": item.value.get("url"),
                    "type": item.value.get("type"),
                    "object": item.value.get("object"),
                    "object_id": item.value.get("object_id"),
                    "parent": parent,
                    "position": position,
                    "depth": depth,
                }))
            })
            .collect();
        let loop_note = match check_tree(&items, &children) {
            Ok(()) => String::new(),
            Err(error) => format!("\nNot listed: {error}"),
        };
        Ok(format!(
            "Menu {} ('{}') has {} items, in the order shown (depth 0 is the top level; position is the place among the items with the same parent):\n{}{}",
            menu_id,
            menu.get("name").and_then(|v| v.as_str()).unwrap_or(""),
            lines.len(),
            serde_json::to_string_pretty(&lines).unwrap_or_default(),
            loop_note
        ))
    }

    /// `create_menu_item`（#786）。最後に足してから、`parent`・`position`の
    /// 場所に動かす
    pub(super) async fn create_menu_item(
        &self,
        menu_id: u64,
        target: &MenuTarget,
        title: Option<&str>,
        parent: Option<u64>,
        position: Option<u64>,
    ) -> Result<String, McpError> {
        if matches!(target, MenuTarget::Custom(_)) && !title.is_some_and(has_text) {
            return Err(McpError::InvalidParams(
                "Missing title: a link to a url needs a title with text".to_string(),
            ));
        }
        if title.is_some_and(|title| !has_text(title)) {
            return Err(McpError::InvalidParams(
                "title has no text (leave it out to use the linked post's or term's name)"
                    .to_string(),
            ));
        }
        // 設定の`post_types`にない投稿タイプへのリンクは作らない（ほかの
        // ツールと同じ。PR #890のレビュー）
        if let MenuTarget::Post(post_type, _) = target {
            if !matches!(post_type.as_str(), "post" | "page")
                && !self.allowed_post_types.iter().any(|t| t == post_type)
            {
                return Err(McpError::InvalidParams(format!(
                    "post_type '{post_type}' is not allowed: mcp-rs uses only post, page{}. To use it, add it to post_types in [handlers.wordpress] (see get_site_info with type 'post_types')",
                    self.allowed_post_types
                        .iter()
                        .map(|t| format!(", {t}"))
                        .collect::<String>()
                )));
            }
        }
        let _lock = self.menu_lock.lock().await;
        let menu = self.get_menu(menu_id).await?;
        let items = self.menu_items(menu_id).await?;
        if let Some(parent) = parent.filter(|parent| *parent != 0) {
            if !items.iter().any(|item| item.id == parent) {
                return Err(McpError::InvalidParams(format!(
                    "parent {parent} is not an item of menu {menu_id} (see get_menus with menu_id)"
                )));
            }
        }
        if let Some(position) = position {
            check_new_position(&items, parent.unwrap_or(0), position)?;
        }
        let mut body = target.body();
        body["menus"] = serde_json::json!(menu_id);
        body["status"] = serde_json::json!("publish");
        body["parent"] = serde_json::json!(parent.unwrap_or(0));
        if let Some(title) = title {
            body["title"] = serde_json::json!(title);
        }
        // `menu_order`を送らないと、WordPressのRESTは1にし、先頭に入る。
        // 末尾に足す（PR #890のレビュー）。`position`があれば後で動かす
        if position.is_none() {
            let last = items.iter().map(|item| item.menu_order).max().unwrap_or(0);
            body["menu_order"] = serde_json::json!(last + 1);
        }
        info!("Creating a menu item in menu {}", menu_id);
        let created: serde_json::Value = self
            .execute_request_with_retry(
                self.authed(self.client.post(self.menu_url("menu-items")).json(&body)),
            )
            .await
            .map_err(explain_menu_error)?;
        let created = MenuItem::from_value(created).ok_or_else(|| {
            McpError::ExternalApi(
                "WordPress created the menu item but did not return its ID".to_string(),
            )
        })?;
        // 足した後で動かせなければ、エラーにする。足した項目は残るので、
        // 作り直さずに動かすよう言う（PR #890のレビュー）
        if position.is_some() {
            let mut all = items;
            all.push(created.clone());
            let moved = match move_menu_item(&all, created.id, parent, position) {
                Ok(changes) => self.apply_menu_order(&changes).await,
                Err(error) => Err(error),
            };
            if let Err(error) = moved {
                return Err(McpError::ExternalApi(format!(
                    "Added menu item ID {} to menu {menu_id}, but could not move it to position {}: {error}. Do not add it again: check the whole menu's order with get_menus (menu_id), then move it with update_menu_item (item_id {})",
                    created.id,
                    position.unwrap_or(0),
                    created.id
                )));
            }
        }
        Ok(format!(
            "Added menu item ID {} ('{}') to menu {} ('{}'). It shows on the site where the menu is assigned (see get_menus)",
            created.id,
            created.title(),
            menu_id,
            menu.get("name").and_then(|v| v.as_str()).unwrap_or("")
        ))
    }

    /// `update_menu_item`（#786）。名前・URLを変え、`parent`・`position`が
    /// あれば動かす
    pub(super) async fn update_menu_item(
        &self,
        item_id: u64,
        title: Option<&str>,
        url: Option<&str>,
        parent: Option<u64>,
        position: Option<u64>,
    ) -> Result<String, McpError> {
        if title.is_none() && url.is_none() && parent.is_none() && position.is_none() {
            return Err(McpError::InvalidParams(
                "Nothing to change: give title, url, parent or position".to_string(),
            ));
        }
        let _lock = self.menu_lock.lock().await;
        let (item, menu_id) = self.menu_item(item_id).await?;
        if url.is_some() && !item.is_custom() {
            return Err(McpError::InvalidParams(
                "url can be changed only on a link to a url: this item links to a post or term; delete it and add a new one instead".to_string(),
            ));
        }
        if let Some(url) = url {
            check_menu_url(url)?;
        }
        // リンク先の名前を使う項目は、空の名前で、リンク先の名前に戻せる
        if title.is_some_and(|title| (item.is_custom() || !title.is_empty()) && !has_text(title)) {
            return Err(McpError::InvalidParams(if item.is_custom() {
                "title has no text: a link to a url needs a title".to_string()
            } else {
                "title has no text (pass \"\" to use the linked post's or term's name)".to_string()
            }));
        }
        // 動かす先を、書き換える前に確かめる
        let changes = if parent.is_some() || position.is_some() {
            let items = self.menu_items(menu_id).await?;
            Some(move_menu_item(&items, item_id, parent, position)?)
        } else {
            None
        };
        let mut done = Vec::new();
        if title.is_some() || url.is_some() {
            let mut body = serde_json::json!({});
            if let Some(title) = title {
                body["title"] = serde_json::json!(title);
            }
            if let Some(url) = url {
                body["url"] = serde_json::json!(url);
            }
            let _: serde_json::Value = self
                .execute_request_with_retry(
                    self.authed(
                        self.client
                            .post(self.menu_url(&format!("menu-items/{item_id}")))
                            .json(&body),
                    ),
                )
                .await
                .map_err(explain_menu_error)?;
            done.push(if url.is_some() {
                "title or url changed"
            } else {
                "title changed"
            });
        }
        if let Some(changes) = changes {
            // 名前・URLを保存した後で動かせなければ、保存したことも言う
            // （PR #890のレビュー）
            if let Err(error) = self.apply_menu_order(&changes).await {
                return Err(if done.is_empty() {
                    error
                } else {
                    McpError::ExternalApi(format!(
                        "Menu item ID {item_id}: {} (saved), but moving it failed: {error}",
                        done.join(", ")
                    ))
                });
            }
            done.push(if changes.is_empty() {
                "already in that place"
            } else {
                "moved"
            });
        }
        // 変えた後の名前は、読めなければ前の名前で言う（変更は済んでいる）
        let title = match self.menu_item(item_id).await {
            Ok((item, _)) => item.title(),
            Err(_) => item.title(),
        };
        Ok(format!(
            "Updated menu item ID {item_id} ('{title}') in menu {menu_id}: {}. Check the order with get_menus (menu_id)",
            done.join(", ")
        ))
    }

    /// `delete_menu_item`（#786）。子は、消す項目の場所に繰り上げてから消す
    pub(super) async fn delete_menu_item(&self, item_id: u64) -> Result<String, McpError> {
        let _lock = self.menu_lock.lock().await;
        let (item, menu_id) = self.menu_item(item_id).await?;
        let items = self.menu_items(menu_id).await?;
        let moved_up = items.iter().filter(|other| other.parent == item_id).count();
        let changes = remove_menu_item(&items, item_id)?;
        self.apply_menu_order(&changes).await?;
        // メニューの項目は、ゴミ箱に入らない。消せなければ、子を繰り上げた
        // ことも言う（PR #890のレビュー）
        let url = self.menu_url(&format!("menu-items/{item_id}?force=true"));
        let deleted: Result<serde_json::Value, McpError> = self
            .execute_request_with_retry(self.authed(self.client.delete(&url)))
            .await;
        if let Err(error) = deleted {
            let refused = was_refused(&error);
            let error = explain_menu_error(error);
            return Err(if !refused {
                // 送った後で応答が失われたら、消えたかどうかは分からない
                // （PR #890のレビュー）
                McpError::ExternalApi(format!(
                    "{error}. Whether menu item ID {item_id} was deleted is not known: check with get_menus (menu_id) before calling delete_item with type 'menu_item' again{}",
                    if changes.is_empty() {
                        String::new()
                    } else {
                        format!(". Its {moved_up} sub-items were already moved up to its place")
                    }
                ))
            } else if changes.is_empty() {
                error
            } else {
                McpError::ExternalApi(format!(
                    "{error}. Menu item ID {item_id} is still in menu {menu_id}, but its {moved_up} sub-items were already moved up to its place: check with get_menus (menu_id), and call delete_item with type 'menu_item' again to remove it"
                ))
            });
        }
        Ok(format!(
            "Deleted menu item ID {item_id} ('{}') from menu {menu_id}{}. The linked post or page is not changed",
            item.title(),
            if moved_up > 0 {
                format!("; its {moved_up} sub-items moved up to its place")
            } else {
                String::new()
            }
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: u64, parent: u64, menu_order: u64) -> MenuItem {
        MenuItem::from_value(serde_json::json!({
            "id": id, "parent": parent, "menu_order": menu_order,
            "title": {"rendered": format!("Item {id}")}, "type": "custom", "url": "/x"
        }))
        .unwrap()
    }

    /// 1 ─ 2
    ///   └ 3
    /// 4
    /// 5
    fn sample() -> Vec<MenuItem> {
        vec![
            item(1, 0, 1),
            item(2, 1, 2),
            item(3, 1, 3),
            item(4, 0, 4),
            item(5, 0, 5),
        ]
    }

    fn change(id: u64, parent: u64, menu_order: u64) -> MenuOrderChange {
        MenuOrderChange {
            id,
            parent,
            menu_order,
        }
    }

    #[test]
    fn test_flatten_follows_the_tree() {
        let items = vec![item(5, 0, 1), item(6, 5, 3), item(7, 0, 2), item(8, 99, 4)];
        let order: Vec<(u64, u64, usize)> = flatten(&children_map(&items));
        // 子は親の後に続き、親がメニューに無い項目は、いちばん上に置く
        assert_eq!(order, vec![(5, 0, 0), (6, 5, 1), (7, 0, 0), (8, 0, 0)]);
    }

    #[test]
    fn test_move_menu_item() {
        let items = sample();
        // 5を、いちばん上の1番目に。ほかは1つずつ下がる
        assert_eq!(
            move_menu_item(&items, 5, None, Some(1)).unwrap(),
            vec![
                change(5, 0, 1),
                change(1, 0, 2),
                change(2, 1, 3),
                change(3, 1, 4),
                change(4, 0, 5)
            ]
        );
        // 1を（子と一緒に）最後に
        assert_eq!(
            move_menu_item(&items, 1, None, Some(3)).unwrap(),
            vec![
                change(4, 0, 1),
                change(5, 0, 2),
                change(1, 0, 3),
                change(2, 1, 4),
                change(3, 1, 5)
            ]
        );
        // 4を1の子の最後に。位置を省くと、新しい親の最後
        assert_eq!(
            move_menu_item(&items, 4, Some(1), None).unwrap(),
            vec![change(4, 1, 4)]
        );
        // 3をいちばん上へ（親を0に）。位置を省くと最後
        assert_eq!(
            move_menu_item(&items, 3, Some(0), None).unwrap(),
            vec![change(4, 0, 3), change(5, 0, 4), change(3, 0, 5)]
        );
        // 動かない
        assert_eq!(move_menu_item(&items, 2, None, Some(1)).unwrap(), vec![]);

        for (id, parent, position, expected) in [
            (1, Some(2), None, "sub-items"),
            (1, Some(1), None, "sub-items"),
            (2, Some(9), None, "not an item"),
            (2, None, Some(3), "1 to 2"),
            (2, None, Some(0), "1 to 2"),
            (9, None, Some(1), "not in the menu"),
        ] {
            let error = move_menu_item(&items, id, parent, position).unwrap_err();
            assert!(error.to_string().contains(expected), "{id}: {error}");
        }
    }

    #[test]
    fn test_remove_menu_item_moves_sub_items_up() {
        let items = sample();
        // 番号が木の順と合っていれば、子の親だけを、最後の子から変える
        assert_eq!(
            remove_menu_item(&items, 1).unwrap(),
            vec![change(3, 0, 3), change(2, 0, 2)]
        );
        assert_eq!(remove_menu_item(&items, 2).unwrap(), vec![]);
        assert_eq!(remove_menu_item(&items, 5).unwrap(), vec![]);

        // 途中で失敗した（12だけ繰り上げた）後のやり直しでも、順は11、12
        // （PR #890のレビュー）
        let partly = vec![item(10, 0, 1), item(11, 10, 2), item(12, 0, 3)];
        assert_eq!(
            remove_menu_item(&partly, 10).unwrap(),
            vec![change(11, 0, 2)]
        );

        // 番号が木の順と合っていなければ、合わない項目から後ろを振り直して
        // から、子を繰り上げる
        let unordered = vec![item(1, 0, 1), item(2, 0, 3), item(3, 1, 4)];
        assert_eq!(
            remove_menu_item(&unordered, 1).unwrap(),
            vec![change(2, 0, 5), change(3, 0, 4)]
        );
    }

    /// 並べ替えの途中の失敗は、確かめた件数と、失敗した項目を分けて言う（#910）
    #[tokio::test]
    async fn test_partial_menu_order_names_the_failed_item() {
        let changes = [change(10, 0, 2), change(11, 0, 1)];
        // 1つ目で断られた: 何も変わっていない
        let (base_url, _) = spawn_routing_capturing_server(Vec::new()).await;
        let error = handler_for_local_server(base_url)
            .apply_menu_order(&changes)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("menu item ID 10"), "{error}");
        assert!(error.contains("order was not changed"), "{error}");
        // 2つ目で断られた / 応答を読めなかった
        for (second, expected) in [
            (None, "refused the one to menu item ID 11"),
            (
                Some("not json"),
                "whether menu item ID 11 was changed is not known",
            ),
        ] {
            let mut routes = vec![(
                "/wp-json/wp/v2/menu-items/10",
                serde_json::json!({"id": 10}).to_string(),
            )];
            if let Some(second) = second {
                routes.push(("/wp-json/wp/v2/menu-items/11", second.to_string()));
            }
            let (base_url, _) = spawn_routing_capturing_server(routes).await;
            let error = handler_for_local_server(base_url)
                .apply_menu_order(&changes)
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains("1 of 2 changes"), "{error}");
            assert!(error.contains(expected), "{error}");
        }
    }

    /// 要求の期限が近ければ、残りの並べ替えを始めずに止める（#916）
    #[tokio::test]
    async fn test_menu_order_stops_before_the_deadline() {
        let changes = [change(10, 0, 2), change(11, 0, 1)];
        let (base_url, captured) = spawn_routing_capturing_server(Vec::new()).await;
        let error = crate::mcp::with_call_deadline(
            Duration::ZERO,
            handler_for_local_server(base_url).apply_menu_order(&changes),
        )
        .await
        .unwrap_err()
        .to_string();
        assert_eq!(
            error,
            format!("External API error: {STOPPED_BEFORE_LIMIT} The menu's order was not changed")
        );
        assert!(captured.lock().await.is_empty());

        // 応答が来ないまま期限が近づいた
        let (base_url, _) = spawn_silent_server().await;
        let error = crate::mcp::with_call_deadline(
            Duration::from_secs(1),
            handler_with_timeout(base_url, Duration::from_secs(30)).apply_menu_order(&changes),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("0 of 2 changes"), "{error}");
        assert!(
            error.contains("whether menu item ID 10 was changed is not known"),
            "{error}"
        );
        assert!(error.contains("the rest were not tried"), "{error}");
    }

    /// 削除の前の並べ替えが、どこで失敗しても、やり直した後の順は同じ（#910）
    #[test]
    fn test_remove_menu_item_can_be_retried_at_any_point() {
        let roots = |items: &[MenuItem]| -> Vec<u64> {
            flatten(&children_map(items))
                .into_iter()
                .map(|(id, _, _)| id)
                .collect()
        };
        let apply = |items: &mut Vec<MenuItem>, changes: &[MenuOrderChange]| {
            for change in changes {
                let target = items.iter_mut().find(|item| item.id == change.id).unwrap();
                target.parent = change.parent;
                target.menu_order = change.menu_order;
            }
        };
        for (items, id, expected) in [
            // 子（11・12）の番号が、親（10）より小さい
            (
                vec![
                    item(10, 0, 3),
                    item(11, 10, 1),
                    item(12, 10, 2),
                    item(13, 0, 4),
                ],
                10,
                vec![11, 12, 13],
            ),
            // 番号がすべて同じ
            (
                vec![
                    item(10, 0, 0),
                    item(11, 0, 0),
                    item(12, 11, 0),
                    item(13, 11, 0),
                    item(14, 12, 0),
                    item(15, 0, 0),
                ],
                11,
                vec![10, 12, 14, 13, 15],
            ),
        ] {
            let plan = remove_menu_item(&items, id).unwrap();
            for stop in 0..=plan.len() {
                let mut now = items.clone();
                apply(&mut now, &plan[..stop]);
                let retry = remove_menu_item(&now, id).unwrap();
                apply(&mut now, &retry);
                now.retain(|item| item.id != id);
                assert_eq!(roots(&now), expected, "stopped after {stop}: {plan:?}");
            }
        }
    }

    /// 親子が輪になったメニューは、止まらずに断る（PR #890のレビュー）
    #[test]
    fn test_menu_with_a_parent_loop_is_refused() {
        let items = vec![item(10, 11, 1), item(11, 10, 2), item(12, 0, 3)];
        let children = children_map(&items);
        assert!(!is_in_subtree(&children, 10, 12));
        for error in [
            move_menu_item(&items, 10, Some(12), None).unwrap_err(),
            move_menu_item(&items, 12, Some(10), None).unwrap_err(),
            remove_menu_item(&items, 12).unwrap_err(),
            check_new_position(&items, 0, 1).unwrap_err(),
        ] {
            assert!(error.to_string().contains("IDs 10, 11"), "{error}");
        }
    }

    #[test]
    fn test_was_refused() {
        let api = |message: &str| McpError::ExternalApi(message.to_string());
        assert!(was_refused(&api(
            "WordPress API error 403 Forbidden: No. (rest_cannot_delete)"
        )));
        for message in [
            "WordPress API error 500 Internal Server Error: x",
            "WordPress accepted the request (200 OK), but receiving its response failed: x",
            "Request failed: timed out",
        ] {
            assert!(!was_refused(&api(message)), "{message}");
        }
    }

    #[test]
    fn test_check_new_position() {
        let items = sample();
        assert!(check_new_position(&items, 0, 4).is_ok());
        assert!(check_new_position(&items, 1, 3).is_ok());
        assert!(check_new_position(&items, 4, 1).is_ok());
        for (parent, position) in [(0, 5), (1, 4), (4, 2), (0, 0)] {
            assert!(
                check_new_position(&items, parent, position).is_err(),
                "{parent} {position}"
            );
        }
    }

    #[test]
    fn test_menu_target_and_url() {
        let args = |value: serde_json::Value| -> HashMap<String, serde_json::Value> {
            serde_json::from_value(value).unwrap()
        };
        assert_eq!(
            MenuTarget::parse(&args(
                serde_json::json!({"post_id": 5, "post_type": "page"})
            ))
            .unwrap(),
            MenuTarget::Post("page".to_string(), 5)
        );
        assert_eq!(
            MenuTarget::parse(&args(serde_json::json!({"term_id": 3}))).unwrap(),
            MenuTarget::Term("category".to_string(), 3)
        );
        assert_eq!(
            MenuTarget::parse(&args(serde_json::json!({"url": "https://example.com/a"}))).unwrap(),
            MenuTarget::Custom("https://example.com/a".to_string())
        );
        for value in [
            serde_json::json!({}),
            serde_json::json!({"post_id": 5, "url": "/a"}),
            serde_json::json!({"post_id": 0}),
            serde_json::json!({"post_id": 5, "post_type": "Page!"}),
        ] {
            assert!(MenuTarget::parse(&args(value.clone())).is_err(), "{value}");
        }
        for url in [
            "https://example.com",
            "http://example.com/a?b=c",
            "/about/",
            "#top",
        ] {
            assert!(check_menu_url(url).is_ok(), "{url}");
        }
        for url in [
            "javascript:alert(1)",
            "//evil.example",
            "example.com",
            "https://",
            "/a b",
            "data:text/html,x",
        ] {
            assert!(check_menu_url(url).is_err(), "{url}");
        }
    }

    fn menu_item_json(id: u64, parent: u64, menu_order: u64) -> serde_json::Value {
        serde_json::json!({
            "id": id, "parent": parent, "menu_order": menu_order, "menus": 2,
            "title": {"raw": "", "rendered": format!("Item &amp; {id}")},
            "type": "post_type", "object": "page", "object_id": 100 + id,
            "url": format!("https://example.com/{id}/")
        })
    }

    #[tokio::test]
    async fn test_menu_tools() {
        let (base_url, requests) = spawn_routing_capturing_server(vec![
            (
                "/wp-json/wp/v2/menus/2",
                serde_json::json!({"id": 2, "name": "Main"}).to_string(),
            ),
            (
                "/wp-json/wp/v2/menus?",
                serde_json::json!([{"id": 2, "name": "Main", "locations": ["primary"]}])
                    .to_string(),
            ),
            (
                "/wp-json/wp/v2/menu-locations",
                serde_json::json!({"primary": {"name": "primary", "description": "Header", "menu": 2}})
                    .to_string(),
            ),
            (
                "/wp-json/wp/v2/themes",
                serde_json::json!([{"stylesheet": "classic", "is_block_theme": false}]).to_string(),
            ),
            (
                "/wp-json/wp/v2/menu-items?",
                serde_json::json!([menu_item_json(10, 0, 1), menu_item_json(11, 10, 2), menu_item_json(12, 0, 3)])
                    .to_string(),
            ),
            (
                "/wp-json/wp/v2/menu-items/11",
                menu_item_json(11, 10, 2).to_string(),
            ),
            (
                "/wp-json/wp/v2/menu-items/10",
                menu_item_json(10, 0, 1).to_string(),
            ),
            (
                "/wp-json/wp/v2/menu-items/12",
                menu_item_json(12, 0, 3).to_string(),
            ),
            (
                "/wp-json/wp/v2/menu-items",
                menu_item_json(13, 0, 4).to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base_url);

        let menus = call_tool_with(&handler, "get_menus", serde_json::json!({}))
            .await
            .unwrap();
        let text = tool_text(&menus);
        assert!(text.starts_with("Found 1 menus"), "{text}");
        assert!(text.contains("\"description\": \"Header\""), "{text}");
        assert!(!text.contains("block theme"), "{text}");

        let items = call_tool_with(&handler, "get_menus", serde_json::json!({"menu_id": 2}))
            .await
            .unwrap();
        let text = tool_text(&items);
        assert!(text.starts_with("Menu 2 ('Main') has 3 items"), "{text}");
        assert!(text.contains("\"title\": \"Item & 11\""), "{text}");
        assert!(text.contains("\"depth\": 1"), "{text}");

        let created = call_tool_with(
            &handler,
            "create_menu_item",
            serde_json::json!({"menu_id": 2, "post_id": 7, "post_type": "page", "position": 1}),
        )
        .await
        .unwrap();
        assert!(
            tool_text(&created).starts_with("Added menu item ID 13"),
            "{}",
            tool_text(&created)
        );
        // 足した項目（13）を1番目に動かし、ほかを1つずつ下げる。削除の前に
        // 確かめる（PR #890のレビュー）
        let order = |body: &str| serde_json::from_str::<serde_json::Value>(body).unwrap();
        let sent = |captured: &[(String, String)], id: u64| -> Vec<serde_json::Value> {
            captured
                .iter()
                .filter(|(line, _)| *line == format!("POST /wp-json/wp/v2/menu-items/{id}"))
                .map(|(_, body)| order(body))
                .collect()
        };
        let captured = requests.lock().await.clone();
        assert_eq!(
            sent(&captured, 13),
            vec![serde_json::json!({"menu_order": 1, "parent": 0})]
        );
        assert_eq!(
            sent(&captured, 12),
            vec![serde_json::json!({"menu_order": 4, "parent": 0})]
        );

        let deleted = call_tool_with(
            &handler,
            "delete_item",
            serde_json::json!({"type": "menu_item", "id": 10}),
        )
        .await
        .unwrap();
        assert!(
            tool_text(&deleted).contains("its 1 sub-items moved up"),
            "{}",
            tool_text(&deleted)
        );

        let before_delete = captured.len();
        let captured = requests.lock().await.clone();
        let (_, body) = captured
            .iter()
            .find(|(line, _)| line == "POST /wp-json/wp/v2/menu-items")
            .expect("the item is created with POST");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(body).unwrap(),
            serde_json::json!({
                "type": "post_type", "object": "page", "object_id": 7,
                "menus": 2, "status": "publish", "parent": 0
            })
        );
        // 消す前に、子（11）を親の場所に繰り上げ（番号は変えない）、消す
        // ときはforce
        assert_eq!(
            sent(&captured[before_delete..], 11),
            vec![serde_json::json!({"menu_order": 2, "parent": 0})]
        );
        // 繰り上げは、消すより先（PR #890のレビュー）
        let index_of = |wanted: &str| {
            captured[before_delete..]
                .iter()
                .position(|(line, _)| line == wanted)
                .unwrap_or_else(|| panic!("{wanted} is sent"))
        };
        assert!(
            index_of("POST /wp-json/wp/v2/menu-items/11")
                < index_of("DELETE /wp-json/wp/v2/menu-items/10?force=true")
        );

        // `position`がなければ、末尾の番号で足す（PR #890のレビュー）
        let before_append = captured.len();
        call_tool_with(
            &handler,
            "create_menu_item",
            serde_json::json!({"menu_id": 2, "url": "/b", "title": "B"}),
        )
        .await
        .unwrap();
        let captured = requests.lock().await.clone();
        let (_, body) = captured[before_append..]
            .iter()
            .find(|(line, _)| line == "POST /wp-json/wp/v2/menu-items")
            .expect("the item is created with POST");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(body).unwrap()["menu_order"],
            4
        );
    }

    #[tokio::test]
    async fn test_menu_tools_refuse_before_sending() {
        let (base_url, requests) = spawn_routing_capturing_server(vec![
            (
                "/wp-json/wp/v2/menu-items/11",
                menu_item_json(11, 10, 2).to_string(),
            ),
            (
                "/wp-json/wp/v2/menu-items?",
                serde_json::json!([menu_item_json(10, 0, 1), menu_item_json(11, 10, 2)])
                    .to_string(),
            ),
            (
                "/wp-json/wp/v2/menus/2",
                serde_json::json!({"id": 2, "name": "Main"}).to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base_url);
        for (tool, args, expected) in [
            (
                "create_menu_item",
                serde_json::json!({"menu_id": 2, "url": "/a"}),
                "Missing title",
            ),
            (
                "create_menu_item",
                serde_json::json!({"menu_id": 2, "url": "javascript:x", "title": "X"}),
                "url must",
            ),
            (
                "create_menu_item",
                serde_json::json!({"menu_id": 2, "post_id": 3, "title": "<b></b>"}),
                "no text",
            ),
            (
                "create_menu_item",
                serde_json::json!({"menu_id": 2, "post_id": 3, "parent": 99}),
                "not an item",
            ),
            (
                "create_menu_item",
                serde_json::json!({"menu_id": 2, "post_id": 3, "post_type": "event"}),
                "post_type 'event' is not allowed",
            ),
            // いちばん上は1つ（10）なので、足す項目の位置は1か2。足す前に断る
            // （PR #890のレビュー）
            (
                "create_menu_item",
                serde_json::json!({"menu_id": 2, "post_id": 3, "position": 3}),
                "1 to 2",
            ),
            (
                "create_menu_item",
                serde_json::json!({"post_id": 3}),
                "menu_id",
            ),
            (
                "update_menu_item",
                serde_json::json!({"item_id": 11}),
                "Nothing to change",
            ),
            (
                "update_menu_item",
                serde_json::json!({"item_id": 11, "url": "/b"}),
                "only on a link to a url",
            ),
            (
                "update_menu_item",
                serde_json::json!({"item_id": 11, "parent": 11}),
                "sub-items",
            ),
            (
                "update_menu_item",
                serde_json::json!({"item_id": 11, "position": 5}),
                "1 to 1",
            ),
            (
                "update_menu_item",
                serde_json::json!({"item_id": 11, "title": "<i></i>"}),
                "no text",
            ),
            (
                "delete_item",
                serde_json::json!({"type": "menu_item"}),
                "Missing id",
            ),
        ] {
            let error = call_tool_with(&handler, tool, args.clone())
                .await
                .unwrap_err();
            assert!(
                error.to_string().contains(expected),
                "{tool} {args}: {error}"
            );
        }
        let captured = requests.lock().await.clone();
        assert!(
            captured.iter().all(|(line, _)| line.starts_with("GET ")),
            "{captured:?}"
        );
    }
}
