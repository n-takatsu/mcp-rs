//! WordPressのREST APIとのやりとり（送り直し・応答の大きさの上限・一覧の読み取り）

use super::*;

/// 再送するHTTPステータスか。一時的な失敗（5xx・429）は再送するが、
/// 501 Not Implementedは再送しても結果が変わらないため除く（例: メディアの
/// ゴミ箱移動に対応していないサイトでの`rest_trash_not_supported`）。
pub(super) fn is_retryable_status(status: reqwest::StatusCode) -> bool {
    status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || (status.is_server_error() && status != reqwest::StatusCode::NOT_IMPLEMENTED)
}

/// タイムアウトや5xxのとき、再送しても結果が変わらないメソッドか。
/// POSTは作成が重複し、DELETEは1回目が処理済みなら2回目が404になる
/// ため含めない（#388）。
pub(super) fn is_safe_to_resend(method: &reqwest::Method) -> bool {
    matches!(
        *method,
        reqwest::Method::GET
            | reqwest::Method::HEAD
            | reqwest::Method::OPTIONS
            | reqwest::Method::PUT
    )
}

/// 送れなかった要求のエラーから、URLの問い合わせを除く。`get_ability_result`
/// 等は、abilityの入力（秘密の値もありうる）を問い合わせで送るので、ログや
/// エラー文に出さないように（PR #886のレビュー）
pub(super) fn without_query(mut error: reqwest::Error) -> reqwest::Error {
    if let Some(url) = error.url_mut() {
        url.set_query(None);
    }
    error
}

/// 一時的な失敗のときに、1つの要求を試す回数の上限
const MAX_SEND_ATTEMPTS: u32 = 3;

/// WordPressの1つの応答の大きさの上限（#598）。乗っ取られたサイト等が、
/// 大きな応答でメモリーを使い切らせないように。1ページ100件の投稿（本文
/// 付き）でも、ふつうは数MB
pub(super) const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

/// エラーの応答の本文は、診断に使う分（WordPressの`code`・`message`）だけ読む
pub(super) const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;

/// 一覧の全件取得（`fetch_all_pages`）で読むページ数の上限（#598）。1ページ
/// 100件なので、10,000件。`X-WP-TotalPages`をそのまま信じると、大量の
/// ページを読み続けさせられる
pub(super) const MAX_LIST_PAGES: u32 = 100;

/// 一覧の全件取得で読む、応答の合計の大きさの上限（#598）
pub(super) const MAX_LIST_BYTES: usize = 64 * 1024 * 1024;

/// リビジョンの書いた人の名前を読むのに、全体で待つ長さ（#684）。過ぎたら
/// 読めなかった人は`user {ID}`のまま出す
pub(super) const AUTHOR_NAMES_TIMEOUT: Duration = Duration::from_secs(10);

/// 応答の本文を、`limit`バイトまで読む（#598）。超えたら、読むのをやめて
/// エラーにする（`Content-Length`が上限を超えていれば、読まずに）
pub(super) async fn read_body_limited(
    response: reqwest::Response,
    limit: usize,
) -> Result<String, McpError> {
    let body = read_body_bytes_limited(response, limit).await?;
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// `read_body_limited`と同じだが、受け取ったバイトのまま返す。JSONとして
/// 読むなら、文字列に直さず`serde_json::from_slice`に渡す（PR #763の
/// レビュー。不正なUTF-8を置き換え文字にして読み進めないように）
pub(super) async fn read_body_bytes_limited(
    response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, McpError> {
    read_body_counted(response, limit, &mut 0, || {
        McpError::ExternalApi(format!(
            "the WordPress response is larger than {} MB, the most mcp-rs reads for one request",
            limit / (1024 * 1024)
        ))
    })
    .await
}

/// `read_body_limited`と同じだが、受け取ったバイト数を`received`に足す
/// （途中で失敗しても、それまでに受け取った分を足す）。超えたときのエラーは
/// `too_large`で作る。一覧の全件取得で、合計の上限を読む前に当てるのに使う
/// （#759）
pub(super) async fn read_body_counted(
    mut response: reqwest::Response,
    limit: usize,
    received: &mut usize,
    too_large: impl Fn() -> McpError,
) -> Result<Vec<u8>, McpError> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(too_large());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(McpError::Http)? {
        *received += chunk.len();
        if body.len() + chunk.len() > limit {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// エラーの応答の本文を、`MAX_ERROR_BODY_BYTES`まで読む。読めなければ空。
/// 上限を超えた分は読まない（診断には先頭で足りる）
pub(super) async fn read_error_body(mut response: reqwest::Response) -> String {
    let mut body = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        let room = MAX_ERROR_BODY_BYTES - body.len();
        body.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if body.len() >= MAX_ERROR_BODY_BYTES {
            break;
        }
    }
    String::from_utf8_lossy(&body).into_owned()
}

/// `send_with_retry`が受け取った、成功（2xx）の応答のヘッダーと本文
pub(super) struct ReceivedResponse {
    pub(super) headers: reqwest::header::HeaderMap,
    pub(super) body: Vec<u8>,
}

/// POST・DELETE（本文の受信の失敗ではPUTも）を再送しなかったときに、
/// エラーメッセージに添える注意。MCPクライアントが結果を確かめずに同じ
/// 呼び出しを繰り返さないように。
pub(super) const NOT_RESENT_NOTE: &str = ". Not retried automatically: WordPress may have already processed this request. Check whether it took effect before trying again";

/// WordPressがリクエストを処理したかどうか、分からないエラーか（応答の
/// 受信・解析の失敗、再送しなかった失敗）
pub(super) fn outcome_unknown(error: &McpError) -> bool {
    let message = error.to_string();
    message.contains("may have already processed") || message.contains("processed the request")
}

/// 成功（2xx）応答の本文を解析する。失敗しても再送しない：WordPressは
/// 既にリクエストを処理済みであり、再送すると作成の重複や、削除済みの
/// 対象への2回目の削除（404）を招くため。
/// 本文はバイトのまま読む。不正なUTF-8を置き換え文字にして読み進めない
/// ように（#774）
pub(super) fn parse_success_body<T>(body: &[u8]) -> Result<T, McpError>
where
    T: for<'de> serde::Deserialize<'de>,
{
    serde_json::from_slice::<T>(body).map_err(|e| {
        warn!(
            "JSON parse error on a successful response (not retried): {}",
            e
        );
        McpError::ExternalApi(format!(
            "WordPress processed the request, but its response could not be parsed{}{}",
            crate::mcp::error::PARSE_ERROR_NOTE,
            e
        ))
    })
}

/// WordPress REST APIのエラーレスポンス本文から`code`/`message`
/// （例: `rest_post_invalid_id` / "Invalid post ID."）を拾い、診断に
/// 使える文字列にまとめる。期待した形式でない場合はステータスと
/// 本文の先頭部分をそのまま含める。
pub(super) fn format_wp_error(status: reqwest::StatusCode, body: &str) -> String {
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(body) {
        if let (Some(code), Some(message)) = (
            json.get("code").and_then(|v| v.as_str()),
            json.get("message").and_then(|v| v.as_str()),
        ) {
            return format!("WordPress API error {}: {} ({})", status, message, code);
        }
    }
    format!(
        "WordPress API error {}{}{}",
        status,
        crate::mcp::error::RAW_BODY_NOTE,
        truncate_chars_with_ellipsis(body, 200)
    )
}

/// 一覧のページが範囲の外だという、WordPressの400のエラーか（PR #763の
/// レビュー）。投稿は`rest_post_invalid_page_number`、コメント・ユーザー等は
/// `rest_<種類>_invalid_page_number`
pub(super) fn is_invalid_page_number_error(error: &McpError) -> bool {
    matches!(
        error,
        McpError::ExternalApi(msg)
            if msg.starts_with("WordPress API error 400 ")
                && msg.contains("_invalid_page_number)")
    )
}

/// `context=edit`での取得が拒否された（401/403）エラーかどうか。編集権限が
/// 無い場合WordPressは`rest_forbidden_context`を返すが、セキュリティ
/// プラグインやWAFが別のコードやHTMLの応答で拒否することもあるため、
/// コードではなくステータスで判定する（パスワード誤りでも1回余分に
/// 取得し直すが、表示用コンテキストでも同じく失敗するだけで実害はない）。
/// `execute_request_with_retry`はWordPressの4xx応答を`format_wp_error`で
/// 整形した`ExternalApi`として返すため、その先頭のステータスで判定する。
pub(super) fn is_edit_context_denied(error: &McpError) -> bool {
    matches!(
        error,
        McpError::ExternalApi(msg)
            if msg.starts_with("WordPress API error 401")
                || msg.starts_with("WordPress API error 403")
    )
}

/// 1つの一覧で読んだ量（`fetch_all_pages`の読み直しも含める。PR #757の
/// レビュー）。`bytes`には、受信に失敗して読み直したページの、失敗した
/// 試行で受け取った分も含める（#759）
pub(super) struct ListReadBudget {
    pub(super) pages: u32,
    pub(super) bytes: usize,
    /// 読む合計の上限（ふつうは`MAX_LIST_BYTES`。テストで小さくする）
    pub(super) max_bytes: usize,
}

impl Default for ListReadBudget {
    fn default() -> Self {
        Self {
            pages: 0,
            bytes: 0,
            max_bytes: MAX_LIST_BYTES,
        }
    }
}

impl ListReadBudget {
    /// 合計の上限を超えたときのエラー
    pub(super) fn too_large(&self) -> McpError {
        McpError::ExternalApi(format!(
            "the WordPress list is larger than {} MB in total, the most mcp-rs reads for one list",
            self.max_bytes / (1024 * 1024)
        ))
    }
}

impl WordPressHandler {
    /// リクエストを送り、成功（2xx）の応答の本文まで受け取る。一時的な
    /// 失敗は最大`MAX_RETRIES`回まで再送するが、再送するかどうかは失敗の
    /// 種類とHTTPメソッドで決める（#388）。
    ///
    /// - 接続できなかった・429: リクエストはWordPressで処理されていない
    ///   ため、メソッドを問わず再送する
    /// - タイムアウト・送信後のエラー・5xx: WordPressで処理済みの可能性が
    ///   ある。GET・PUT等の繰り返しても結果が変わらないメソッドだけ再送し、
    ///   POST（作成の重複）・DELETE（2回目が404）は再送しない
    /// - 成功の状態コードの後、本文の受信が途中で失敗した（期限切れ・接続の
    ///   切断）: 再送してよいメソッドなら再送する（#750）。POST・DELETEは
    ///   処理済みなので再送せず、結果を確かめる案内（`NOT_RESENT_NOTE`）を
    ///   付ける。受信しきった本文の解析の失敗は、呼び出し元で扱い、再送しない
    ///
    /// `build_request`は試行ごとに呼ばれる。`multipart::Form`を使う
    /// リクエストは`try_clone()`で複製できない（内部でストリームを保持して
    /// いる）ため、作り直せる形で受け取る。
    pub(super) async fn send_with_retry(
        &self,
        build_request: impl Fn() -> Result<reqwest::RequestBuilder, McpError>,
    ) -> Result<ReceivedResponse, McpError> {
        self.send_with_retry_within(build_request, None).await
    }

    /// `send_with_retry`と同じだが、一覧の全件取得（`fetch_all_pages`）の
    /// 1ページとして、成功の応答の本文を一覧の残りの量（`budget`）までしか
    /// 読まない。受け取った分は、失敗した試行の分も`budget`に足す（#759。
    /// 以前は1ページを読み終えてから合計を確かめ、受信に失敗した分は数えて
    /// いなかった）
    pub(super) async fn send_with_retry_within(
        &self,
        build_request: impl Fn() -> Result<reqwest::RequestBuilder, McpError>,
        budget: Option<&mut ListReadBudget>,
    ) -> Result<ReceivedResponse, McpError> {
        self.send_attempts(&self.client, build_request, budget, MAX_SEND_ATTEMPTS)
            .await
    }

    /// `send_with_retry`と同じだが、`client`で送る。汎用のRESTツールが、
    /// リダイレクトを追わないクライアントで送るのに使う（PR #887のレビュー）
    pub(super) async fn send_with_retry_using(
        &self,
        client: &Client,
        build_request: impl Fn() -> Result<reqwest::RequestBuilder, McpError>,
    ) -> Result<ReceivedResponse, McpError> {
        self.send_attempts(client, build_request, None, MAX_SEND_ATTEMPTS)
            .await
    }

    /// `send_with_retry_within`の本体。`max_attempts`回まで試す（1なら再送
    /// しない）
    async fn send_attempts(
        &self,
        client: &Client,
        build_request: impl Fn() -> Result<reqwest::RequestBuilder, McpError>,
        mut budget: Option<&mut ListReadBudget>,
        max_attempts: u32,
    ) -> Result<ReceivedResponse, McpError> {
        const RETRY_DELAY: Duration = Duration::from_millis(1000);

        for attempt in 1..=max_attempts {
            // 一覧の残りが無ければ、送らない。本文の受信に失敗した試行で
            // 残りを使い切ったときに、同じページを送り直さないように
            // （PR #763のレビュー）
            if let Some(budget) = budget.as_deref() {
                if budget.bytes >= budget.max_bytes {
                    return Err(budget.too_large());
                }
            }
            let request = build_request()?.build().map_err(McpError::Http)?;
            let method = request.method().clone();
            let resend_safe = is_safe_to_resend(&method);
            let body_resend_safe = resend_safe && method != reqwest::Method::PUT;
            let is_last = attempt == max_attempts;

            match client.execute(request).await {
                Ok(response) => {
                    let status = response.status();
                    if status.is_success() {
                        let headers = response.headers().clone();
                        // 一覧の残りが1回の上限より少なければ、残りまでしか読まない
                        let remaining = budget
                            .as_deref()
                            .map(|budget| budget.max_bytes.saturating_sub(budget.bytes));
                        let list_limited =
                            remaining.is_some_and(|remaining| remaining < MAX_RESPONSE_BYTES);
                        let limit = remaining.map_or(MAX_RESPONSE_BYTES, |remaining| {
                            remaining.min(MAX_RESPONSE_BYTES)
                        });
                        let mut received = 0;
                        let read = read_body_counted(response, limit, &mut received, || {
                            match budget.as_deref() {
                                Some(budget) if list_limited => budget.too_large(),
                                _ => McpError::ExternalApi(format!(
                                    "the WordPress response is larger than {} MB, the most mcp-rs reads for one request",
                                    MAX_RESPONSE_BYTES / (1024 * 1024)
                                )),
                            }
                        })
                        .await;
                        if let Some(budget) = budget.as_deref_mut() {
                            budget.bytes += received;
                        }
                        match read {
                            Ok(body) => return Ok(ReceivedResponse { headers, body }),
                            // 本文の受信の途中で失敗した。再送するのは読むだけの
                            // 要求に限る。PUTは成功が分かっていて、送り直しても
                            // 書き込みを繰り返すだけなので、POSTと同じく案内する
                            // （#774）
                            Err(McpError::Http(e)) if body_resend_safe => {
                                let e = without_query(e);
                                warn!(
                                    "Failed to receive the response body on attempt {} ({}): {}",
                                    attempt, method, e
                                );
                                if is_last {
                                    return Err(McpError::Http(e));
                                }
                            }
                            // POST・PUT・DELETEは、WordPressで処理済み（作成・
                            // 変更・削除された）なので、やり直さないよう案内する
                            Err(e) if !body_resend_safe => {
                                let e = match e {
                                    McpError::Http(e) => McpError::Http(without_query(e)),
                                    e => e,
                                };
                                return Err(McpError::ExternalApi(format!(
                                    "WordPress accepted the request ({}), but receiving its response failed: {}{}",
                                    status, e, NOT_RESENT_NOTE
                                )));
                            }
                            // 大きすぎる応答は、再送しても同じ
                            Err(e) => return Err(e),
                        }
                    } else {
                        let transient = is_retryable_status(status);
                        let retry = status == reqwest::StatusCode::TOO_MANY_REQUESTS
                            || (transient && resend_safe);
                        if retry && !is_last {
                            warn!(
                                "HTTP error {} on attempt {} ({}), retrying...",
                                status, attempt, method
                            );
                        } else {
                            // 本文のcode/messageを診断用に含める
                            // （例: rest_post_invalid_id）
                            let body = read_error_body(response).await;
                            let mut message = format_wp_error(status, &body);
                            if attempt > 1 {
                                message.push_str(&format!(" (after {} attempts)", attempt));
                            }
                            if transient && !retry {
                                message.push_str(NOT_RESENT_NOTE);
                            }
                            return Err(McpError::ExternalApi(message));
                        }
                    }
                }
                Err(e) => {
                    let e = without_query(e);
                    // 接続できなかった場合はリクエストが届いていない
                    let retry = e.is_connect() || resend_safe;
                    if e.is_timeout() {
                        warn!("Request timeout on attempt {} ({}): {}", attempt, method, e);
                    } else if e.is_connect() {
                        warn!(
                            "Connection error on attempt {} ({}): {}",
                            attempt, method, e
                        );
                    } else {
                        warn!("Request error on attempt {} ({}): {}", attempt, method, e);
                    }

                    if !retry {
                        return Err(McpError::ExternalApi(format!(
                            "Request failed: {}{}",
                            e, NOT_RESENT_NOTE
                        )));
                    }
                    if is_last {
                        return Err(McpError::Http(e));
                    }
                }
            }

            // リトライ前に少し待機
            tokio::time::sleep(RETRY_DELAY * attempt).await;
        }

        unreachable!()
    }

    /// リトライ機能付きでHTTPリクエストを実行し、応答をJSONとして解析する
    pub(super) async fn execute_request_with_retry<T>(
        &self,
        request_builder: reqwest::RequestBuilder,
    ) -> Result<T, McpError>
    where
        T: for<'de> serde::Deserialize<'de>,
    {
        let response = self
            .send_with_retry(|| {
                request_builder
                    .try_clone()
                    .ok_or_else(|| McpError::Other("Failed to clone request".to_string()))
            })
            .await?;
        // 本文はログに出さない。context=editの応答には投稿の
        // 閲覧パスワードや未公開の下書き等が含まれうるため
        debug!("Response body: {} bytes", response.body.len());
        parse_success_body(&response.body)
    }

    /// リクエストを1回だけ送り、応答をJSONとして解析する。429でも再送
    /// しない。読んだ時点の内容をもとに書き換えるリクエスト（ブロックの
    /// 差し替え）で、再送を待つ間にほかの人が保存した内容を、古い内容で
    /// 上書きしないように使う（PR #874のレビュー）
    pub(super) async fn execute_request_once<T>(
        &self,
        request_builder: reqwest::RequestBuilder,
    ) -> Result<T, McpError>
    where
        T: for<'de> serde::Deserialize<'de>,
    {
        let response = self
            .send_attempts(
                &self.client,
                || {
                    request_builder
                        .try_clone()
                        .ok_or_else(|| McpError::Other("Failed to clone request".to_string()))
                },
                None,
                1,
            )
            .await?;
        debug!("Response body: {} bytes", response.body.len());
        parse_success_body(&response.body)
    }

    /// `execute_request_with_retry`と同じだが、リクエストを`try_clone()`で
    /// 複製するのではなく、`build_request`を呼ぶたびに作り直す。
    /// `multipart::Form`を使うリクエストは`try_clone()`が常に`None`を
    /// 返すため（内部でストリームを保持しており複製不可）、こちらを使う。
    pub(super) async fn execute_request_with_retry_rebuilding<T>(
        &self,
        build_request: impl Fn() -> reqwest::RequestBuilder,
    ) -> Result<T, McpError>
    where
        T: for<'de> serde::Deserialize<'de>,
    {
        let response = self.send_with_retry(|| Ok(build_request())).await?;
        parse_success_body(&response.body)
    }

    /// `execute_request_with_retry`と同じリトライ処理に加え、
    /// WordPress REST APIのページネーションヘッダー（`X-WP-TotalPages`）
    /// を読み取って返す。一覧系エンドポイントの全件取得に使う。`budget`を
    /// 渡せば、本文を一覧の残りの量までしか読まず、読んだ分を足す
    /// （`send_with_retry_within`）
    pub(super) async fn execute_request_with_retry_capturing_total_pages<T>(
        &self,
        request_builder: reqwest::RequestBuilder,
        budget: Option<&mut ListReadBudget>,
    ) -> Result<(T, u32, u64), McpError>
    where
        T: for<'de> serde::Deserialize<'de>,
    {
        let response = self
            .send_with_retry_within(
                || {
                    request_builder
                        .try_clone()
                        .ok_or_else(|| McpError::Other("Failed to clone request".to_string()))
                },
                budget,
            )
            .await?;
        let total_pages = response
            .headers
            .get("x-wp-totalpages")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(1);
        let total_items = response
            .headers
            .get("x-wp-total")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let data = parse_success_body(&response.body)?;
        Ok((data, total_pages, total_items))
    }

    /// 一覧系エンドポイントを`per_page=100`かつ`X-WP-TotalPages`に基づく
    /// 全ページ取得で呼び出す。`url_for_page`は`page`番号を受け取り、
    /// `per_page=100&page=N`を含む完全なURLを返すクロージャ。
    ///
    /// 戻り値の`u64`はWordPressが`X-WP-Total`ヘッダーで報告する総件数。
    /// `items.len()`と一致するはずで、食い違う場合はページネーション
    /// 自体に問題がある可能性を示す（呼び出し側で打ち切りの有無を
    /// 判別する材料として使える）。
    ///
    /// 読んでいる間に一覧が変わると（先頭に1件増え、末尾が1件減る等）、
    /// 前のページの最後が次のページに再び現れ、件数も合うので気付けない
    /// （#755）。ページをまたいで同じIDが現れたら、初めから1度だけ読み直し、
    /// それでも重なればエラーにする。総件数・総ページ数が1ページ目から
    /// 変わったときも同じ（#759。消えた分だけ後ろがずれ、1件欠ける）
    ///
    /// 同じ時点の一覧であることは保証しない（#774）。読んだページで1件消え、
    /// 読んでいないページで1件増えると、件数も変わらず重なりも無いまま1件
    /// 欠ける。既定の並び（日付の新しい順）では新しい項目は1ページ目に入る
    /// ので起きにくい。全件を返すツールの説明にも書く
    pub(super) async fn fetch_all_pages<T>(
        &self,
        url_for_page: impl Fn(u32) -> String,
    ) -> Result<(Vec<T>, u64), McpError>
    where
        T: for<'de> serde::Deserialize<'de>,
    {
        // 読み直しも、1つの一覧で読む量の上限（ページ数・バイト数）に含める
        // （PR #757のレビュー。読み直しで上限の2倍を読まないように）
        let mut budget = ListReadBudget::default();
        let (all_items, total_items) = match self
            .fetch_all_pages_once(&url_for_page, &mut budget)
            .await?
        {
            Some(read) => read,
            None => {
                warn!(
                    "fetch_all_pages: the list changed while it was being read; reading it again"
                );
                self.fetch_all_pages_once(&url_for_page, &mut budget)
                    .await?
                    .ok_or_else(|| {
                        McpError::ExternalApi(
                            "the WordPress list changed while mcp-rs was reading it page by page (the same item appeared on two pages, the total changed, or a page went out of range, even after reading it again), so the list would be inaccurate. Try again later".to_string(),
                        )
                    })?
            }
        };

        if total_items != all_items.len() as u64 {
            warn!(
                "fetch_all_pages: X-WP-Total ({}) does not match fetched item count ({}); pagination may be incomplete",
                total_items,
                all_items.len()
            );
        }

        let all_items = all_items
            .into_iter()
            .map(serde_json::from_value::<T>)
            .collect::<Result<Vec<T>, _>>()
            .map_err(|e| {
                warn!(
                    "JSON parse error on a successful response (not retried): {}",
                    e
                );
                McpError::ExternalApi(format!(
                    "WordPress processed the request, but its response could not be parsed{}{}",
                    crate::mcp::error::PARSE_ERROR_NOTE,
                    e
                ))
            })?;
        Ok((all_items, total_items))
    }

    /// `fetch_all_pages`の1回分の読み込み。項目は、IDを確かめるため、型に
    /// する前の形で返す。ページをまたいで同じIDが現れたら`None`（#755）。
    /// 総件数・総ページ数が1ページ目から変わったときも`None`（#759）
    pub(super) async fn fetch_all_pages_once(
        &self,
        url_for_page: &impl Fn(u32) -> String,
        budget: &mut ListReadBudget,
    ) -> Result<Option<(Vec<serde_json::Value>, u64)>, McpError> {
        let mut all_items: Vec<serde_json::Value> = Vec::new();
        let mut seen_ids = std::collections::HashSet::new();
        // 1ページ目の`X-WP-TotalPages`・`X-WP-Total`
        let mut first_totals: Option<(u32, u64)> = None;
        let mut page: u32 = 1;

        let total_items: u64 = loop {
            // 読み直しで、前の読み込みの分と合わせて上限に達していれば、次の
            // ページを要求しない（PR #757のレビュー。応答の後で確かめるだけ
            // だと、上限を超えて1ページ読む）。最初の読み込みでは、応答の後の
            // 確かめで先に止まるので、ここには来ない
            if budget.pages >= MAX_LIST_PAGES {
                return Err(McpError::ExternalApi(format!(
                    "the WordPress list changed while mcp-rs was reading it, and reading it again would go over the {MAX_LIST_PAGES} pages mcp-rs reads for one list. Try again later"
                )));
            }
            // 合計の上限まで読み終えていれば、次のページを要求しない（#759）
            if budget.bytes >= budget.max_bytes {
                return Err(budget.too_large());
            }
            let url = url_for_page(page);
            let mut request = self.client.get(&url);

            if let (Some(username), Some(password)) = (&self.username, &self.password) {
                request = request.basic_auth(username, Some(password));
            }

            // 本文は一覧の残りの量までしか読まず、読んだ分（受信に失敗した
            // 試行の分も）は`budget.bytes`に足される（#759）
            let (items, total_pages, reported_total): (Vec<serde_json::Value>, u32, u64) =
                match self
                    .execute_request_with_retry_capturing_total_pages(request, Some(&mut *budget))
                    .await
                {
                    Ok(read) => read,
                    // 読んでいる間に一覧が減り、このページが範囲の外になった
                    // （WordPressは400の`rest_post_invalid_page_number`等を
                    // 返す）。一覧が変わったとして、初めから読み直す（PR #763の
                    // レビュー）
                    Err(e) if page > 1 && is_invalid_page_number_error(&e) => {
                        budget.pages += 1;
                        return Ok(None);
                    }
                    Err(e) => return Err(e),
                };

            // 重なりを見つけて捨てるページも、読んだ量に数える
            budget.pages += 1;
            // IDの無い項目は確かめない
            if items
                .iter()
                .filter_map(|item| item.get("id").and_then(|id| id.as_u64()))
                .any(|id| !seen_ids.insert(id))
            {
                return Ok(None);
            }
            // 読んでいる間に、読み終えたページの項目が消える（増える）と、
            // 後ろのページがずれて1件欠ける（重なる）。欠けたときは、件数の
            // 照合も通ってしまうので、1ページ目の総件数・総ページ数から
            // 変わったら読み直す（#759）
            match first_totals {
                None => first_totals = Some((total_pages, reported_total)),
                Some(first) if first != (total_pages, reported_total) => return Ok(None),
                Some(_) => {}
            }
            all_items.extend(items);

            if page >= total_pages.max(1) {
                break reported_total;
            }
            // `X-WP-TotalPages`をそのまま信じない（#598）。途中までの一覧を
            // 全件として返さず、エラーにする（呼び出し元は件数しか出さない
            // ので、欠けていることが伝わらない。#692）
            if budget.pages >= MAX_LIST_PAGES {
                if total_pages <= MAX_LIST_PAGES {
                    // 一覧は上限に収まるが、読み直しの分で上限に達した
                    return Err(McpError::ExternalApi(format!(
                        "the WordPress list changed while mcp-rs was reading it, and reading it again would go over the {MAX_LIST_PAGES} pages mcp-rs reads for one list. Try again later"
                    )));
                }
                return Err(McpError::ExternalApi(format!(
                    "WordPress reports {total_pages} pages ({reported_total} items) for this list, more than the {MAX_LIST_PAGES} pages ({} items) mcp-rs reads for one list, so the list would be incomplete. For posts and pages, read one page at a time with per_page and page, or narrow the list with search or other filters",
                    MAX_LIST_PAGES * 100
                )));
            }
            page += 1;
        };

        Ok(Some((all_items, total_items)))
    }

    /// 投稿者の名前をまとめて読む（#684）。重ならないIDごとに同時に聞き、
    /// 全体で`limit`（ふつうは`AUTHOR_NAMES_TIMEOUT`）までしか待たない。
    /// 読めなかった人は`user {ID}`にする
    pub(super) async fn user_names(
        &self,
        user_ids: impl IntoIterator<Item = u64>,
        limit: Duration,
    ) -> HashMap<u64, String> {
        let mut ids: Vec<u64> = user_ids.into_iter().collect();
        ids.sort_unstable();
        ids.dedup();
        let deadline = tokio::time::Instant::now() + limit;
        let names = futures::future::join_all(
            ids.iter()
                .map(|&id| tokio::time::timeout_at(deadline, self.user_name(id))),
        )
        .await;
        ids.into_iter()
            .zip(names)
            .map(|(id, name)| {
                let name = name.ok().flatten().unwrap_or_else(|| format!("user {id}"));
                (id, name)
            })
            .collect()
    }

    /// 投稿者の名前（#641）。読めなければ`None`
    pub(super) async fn user_name(&self, user_id: u64) -> Option<String> {
        let url = format!("{}/wp-json/wp/v2/users/{}", self.base_url, user_id);
        let user: serde_json::Value = self.fetch_json(&url, None).await.ok()?;
        user.get("name")
            .and_then(|n| n.as_str())
            .map(str::to_string)
    }

    /// GETして、JSONとして読む。`context`があれば付ける
    pub(super) async fn fetch_json<T>(
        &self,
        url: &str,
        context: Option<&str>,
    ) -> Result<T, McpError>
    where
        T: for<'de> serde::Deserialize<'de>,
    {
        let mut request = self.client.get(url);
        if let Some(context) = context {
            request = request.query(&[("context", context)]);
        }
        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }
        self.execute_request_with_retry(request).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_wp_error_extracts_code_and_message() {
        let body =
            r#"{"code":"rest_post_invalid_id","message":"Invalid post ID.","data":{"status":404}}"#;
        let formatted = format_wp_error(reqwest::StatusCode::NOT_FOUND, body);
        assert!(formatted.contains("rest_post_invalid_id"));
        assert!(formatted.contains("Invalid post ID."));
    }

    #[test]
    fn test_format_wp_error_falls_back_for_non_json_body() {
        let formatted = format_wp_error(reqwest::StatusCode::NOT_FOUND, "<html>404</html>");
        assert!(formatted.contains("404"));
        assert!(formatted.contains("<html>404</html>"));
    }

    #[tokio::test]
    async fn test_without_query() {
        // 待ち受けていないポートへ送り、問い合わせ付きのURLのエラーを作る
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        // システムのプロキシを通すと、プロキシが応答して失敗にならない
        let error = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!(
                "http://127.0.0.1:{port}/run?input%5Btoken%5D=secret"
            ))
            .send()
            .await
            .unwrap_err();
        assert!(error.to_string().contains("secret"));
        let error = without_query(error);
        assert!(!error.to_string().contains("secret"), "{error}");
        assert!(error.to_string().contains("/run"), "{error}");
    }

    #[test]
    fn test_is_safe_to_resend() {
        use reqwest::Method;
        assert!(is_safe_to_resend(&Method::GET));
        assert!(is_safe_to_resend(&Method::PUT));
        assert!(!is_safe_to_resend(&Method::POST));
        assert!(!is_safe_to_resend(&Method::DELETE));
        assert!(!is_safe_to_resend(&Method::PATCH));
    }

    #[tokio::test]
    async fn test_post_is_not_resent_on_server_error() {
        // 5xxでもアップロード（POST）は処理済みの可能性があるため再送しない
        let (base_url, count) =
            spawn_fixed_response_server("500 Internal Server Error", "{}".to_string()).await;
        let handler = handler_for_local_server(base_url);

        let result = handler.upload_media(PNG_HEADER, "a.png", "image/png").await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(ref msg)) if msg.contains("Not retried automatically")),
            "got: {:?}",
            result
        );
        assert_eq!(request_count(&count), 1);
    }

    #[tokio::test]
    async fn test_delete_is_not_resent_on_server_error() {
        let (base_url, count) =
            spawn_fixed_response_server("503 Service Unavailable", "{}".to_string()).await;
        let handler = handler_for_local_server(base_url);

        let result = handler.delete_media(1, Some(true)).await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(ref msg)) if msg.contains("Not retried automatically")),
            "got: {:?}",
            result
        );
        assert_eq!(request_count(&count), 1);
    }

    #[tokio::test]
    async fn test_get_is_resent_on_server_error() {
        // GETはこれまでどおり再送する（待機の合計は約3秒）
        let (base_url, count) =
            spawn_fixed_response_server("500 Internal Server Error", "{}".to_string()).await;
        let handler = handler_for_local_server(base_url);

        let result = handler.get_media_item(1).await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(ref msg)) if msg.contains("after 3 attempts") && !msg.contains("Not retried")),
            "got: {:?}",
            result
        );
        assert_eq!(request_count(&count), 3);
    }

    #[tokio::test]
    async fn test_post_is_resent_on_too_many_requests() {
        // 429は処理前に拒否されているため、POSTでも再送する
        let (base_url, count) =
            spawn_fixed_response_server("429 Too Many Requests", "{}".to_string()).await;
        let handler = handler_for_local_server(base_url);

        let result = handler.upload_media(PNG_HEADER, "a.png", "image/png").await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(_))),
            "got: {:?}",
            result
        );
        assert_eq!(request_count(&count), 3);
    }

    /// `execute_request_once`は、429でも再送しない（PR #874のレビュー）
    #[tokio::test]
    async fn test_execute_request_once_does_not_resend_on_too_many_requests() {
        let (base_url, count) =
            spawn_fixed_response_server("429 Too Many Requests", "{}".to_string()).await;
        let handler = handler_for_local_server(base_url.clone());
        let request = handler
            .client
            .post(format!("{base_url}/wp-json/wp/v2/posts/7"));
        let result: Result<serde_json::Value, McpError> =
            handler.execute_request_once(request).await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(ref msg)) if !msg.contains("attempts")),
            "got: {:?}",
            result
        );
        assert_eq!(request_count(&count), 1);
    }

    #[tokio::test]
    async fn test_post_is_not_resent_on_timeout() {
        let (base_url, count) = spawn_silent_server().await;
        let handler = handler_with_timeout(base_url, Duration::from_millis(200));

        let result = handler.upload_media(PNG_HEADER, "a.png", "image/png").await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(ref msg)) if msg.contains("Not retried automatically")),
            "got: {:?}",
            result
        );
        assert_eq!(request_count(&count), 1);
    }

    #[tokio::test]
    async fn test_get_is_resent_on_timeout() {
        let (base_url, count) = spawn_silent_server().await;
        let handler = handler_with_timeout(base_url, Duration::from_millis(200));

        let result = handler.get_media_item(1).await;
        assert!(
            matches!(result, Err(McpError::Http(_))),
            "got: {:?}",
            result
        );
        assert_eq!(request_count(&count), 3);
    }

    #[tokio::test]
    async fn test_post_is_resent_when_connection_fails() {
        // 接続できなかった場合はリクエストが届いていないため、POSTでも
        // 再送する（最後は接続エラーとして返る）
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let handler = handler_for_local_server(format!("http://{}", addr));

        let result = handler.upload_media(PNG_HEADER, "a.png", "image/png").await;
        assert!(
            matches!(result, Err(McpError::Http(ref e)) if e.is_connect()),
            "got: {:?}",
            result
        );
    }

    /// GETは、本文の受信が途中で失敗しても再送する（#750）
    #[tokio::test]
    async fn test_get_is_resent_when_body_is_cut_off() {
        let (base_url, count) =
            spawn_cut_off_body_server("200 OK", sample_media_json(1).to_string(), 1).await;
        let handler = handler_for_local_server(base_url);

        let media = handler.get_media_item(1).await.unwrap();
        assert_eq!(media.id, Some(1));
        assert_eq!(request_count(&count), 2);
    }

    /// 受信しきった不正なJSONは、GETでも再送しない
    #[tokio::test]
    async fn test_get_with_unparseable_body_is_not_resent() {
        let (base_url, count) =
            spawn_fixed_response_server("200 OK", "{not json".to_string()).await;
        let handler = handler_for_local_server(base_url);

        let result = handler.get_media_item(1).await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(ref msg)) if msg.contains("could not be parsed")),
            "got: {:?}",
            result
        );
        assert_eq!(request_count(&count), 1);
    }

    /// POSTで、成功の状態コードの後に本文の受信が失敗したら、再送せず、
    /// 保存済みかもしれないことを伝える（#750）
    #[tokio::test]
    async fn test_post_body_cut_off_after_success_is_not_resent() {
        let (base_url, count) =
            spawn_cut_off_body_server("201 Created", sample_media_json(1).to_string(), 3).await;
        let handler = handler_for_local_server(base_url);

        let result = handler.upload_media(PNG_HEADER, "a.png", "image/png").await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(ref msg))
                if msg.contains("receiving its response failed") && msg.contains("Not retried automatically")),
            "got: {:?}",
            result
        );
        assert_eq!(request_count(&count), 1);

        let result = handler
            .create_advanced_post(PostCreateParams {
                title: "t".to_string(),
                content: "c".to_string(),
                post_type: "post".to_string(),
                status: "draft".to_string(),
                ..Default::default()
            })
            .await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(ref msg))
                if msg.contains("receiving its response failed") && msg.contains("Not retried automatically")),
            "got: {:?}",
            result
        );
        assert_eq!(request_count(&count), 2);
    }

    /// PUTで、成功の状態コードの後に本文の受信が失敗したら、再送せず、
    /// 変更済みかもしれないことを伝える（#774。送り直しても書き込みを
    /// 繰り返すだけ）
    #[tokio::test]
    async fn test_put_body_cut_off_after_success_is_not_resent() {
        let (base_url, count) =
            spawn_cut_off_body_server("200 OK", post_response_json("x"), 3).await;
        let handler = handler_for_local_server(base_url);

        let result = call_tool_with(
            &handler,
            "update_post",
            serde_json::json!({"post_id": 7, "featured_media_id": 3}),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(ref msg))
                if msg.contains("receiving its response failed") && msg.contains("Not retried automatically")),
            "got: {:?}",
            result
        );
        assert_eq!(request_count(&count), 1);
    }

    /// 成功の応答の本文が不正なUTF-8なら、置き換え文字で読み進めず、
    /// 再送もしない（#774）
    #[tokio::test]
    async fn test_success_body_with_invalid_utf8_is_not_parsed() {
        let mut body = br#"{"id":1,"status":"inherit","title":{"rendered":"a"#.to_vec();
        body.push(0xff);
        body.extend_from_slice(br#""}}"#);
        let (base_url, count) = spawn_fixed_bytes_response_server("200 OK", body).await;
        let handler = handler_for_local_server(base_url);

        let result = handler.get_media_item(1).await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(ref msg)) if msg.contains("could not be parsed")),
            "got: {:?}",
            result
        );
        assert_eq!(request_count(&count), 1);
    }

    /// `create_advanced_post`も`send_with_retry`を通る（#750）。429は再送し、
    /// 5xxは再送しない
    #[tokio::test]
    async fn test_create_advanced_post_retries_only_too_many_requests() {
        let (base_url, count) =
            spawn_fixed_response_server("429 Too Many Requests", "{}".to_string()).await;
        let handler = handler_for_local_server(base_url);
        let result = handler.create_advanced_post(draft_post_params()).await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(_))),
            "got: {:?}",
            result
        );
        assert_eq!(request_count(&count), 3);

        let (base_url, count) =
            spawn_fixed_response_server("500 Internal Server Error", "{}".to_string()).await;
        let handler = handler_for_local_server(base_url);
        let result = handler.create_advanced_post(draft_post_params()).await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(ref msg)) if msg.contains("Not retried automatically")),
            "got: {:?}",
            result
        );
        assert_eq!(request_count(&count), 1);

        // WordPressのエラーコードは、これまでどおりエラーに含める
        let body = r#"{"code":"empty_content","message":"Content, title, and excerpt are empty."}"#;
        let (base_url, count) =
            spawn_fixed_response_server("400 Bad Request", body.to_string()).await;
        let handler = handler_for_local_server(base_url);
        let result = handler.create_advanced_post(draft_post_params()).await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(ref msg)) if msg.contains("empty_content")),
            "got: {:?}",
            result
        );
        assert_eq!(request_count(&count), 1);
    }

    #[tokio::test]
    async fn test_unparseable_success_response_is_not_resent() {
        let (base_url, count) =
            spawn_fixed_response_server("200 OK", r#"{"unexpected":true}"#.to_string()).await;
        let handler = handler_for_local_server(base_url);

        let result = handler.delete_media(1, Some(true)).await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(ref msg)) if msg.contains("processed the request")),
            "got: {:?}",
            result
        );
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn test_unparseable_success_response_is_not_resent_for_upload() {
        // upload_media（execute_request_with_retry_rebuilding）も同じ
        let (base_url, count) =
            spawn_fixed_response_server("201 Created", r#"{"unexpected":true}"#.to_string()).await;
        let handler = handler_for_local_server(base_url);

        let result = handler.upload_media(PNG_HEADER, "a.png", "image/png").await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(_))),
            "got: {:?}",
            result
        );
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn test_not_implemented_is_not_retried() {
        // メディアのゴミ箱移動に未対応のサイトは501を返す。再送しても同じ
        let body = r#"{"code":"rest_trash_not_supported","message":"The post does not support trashing. Set 'force=true' to delete."}"#;
        let (base_url, count) =
            spawn_fixed_response_server("501 Not Implemented", body.to_string()).await;
        let handler = handler_for_local_server(base_url);

        let result = handler.delete_media(1, None).await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(ref msg)) if msg.contains("rest_trash_not_supported")),
            "got: {:?}",
            result
        );
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn test_is_retryable_status() {
        use reqwest::StatusCode;
        assert!(is_retryable_status(StatusCode::INTERNAL_SERVER_ERROR));
        assert!(is_retryable_status(StatusCode::BAD_GATEWAY));
        assert!(is_retryable_status(StatusCode::SERVICE_UNAVAILABLE));
        assert!(is_retryable_status(StatusCode::TOO_MANY_REQUESTS));
        assert!(!is_retryable_status(StatusCode::NOT_IMPLEMENTED));
        assert!(!is_retryable_status(StatusCode::NOT_FOUND));
        assert!(!is_retryable_status(StatusCode::OK));
    }

    #[test]
    fn test_is_edit_context_denied_matches_format_wp_error_output() {
        // 編集権限の不足（rest_forbidden_context）に加え、WAF等が別のコードや
        // HTMLで拒否した場合も、表示用コンテキストで取り直す
        for (status, body) in [
            (
                reqwest::StatusCode::UNAUTHORIZED,
                r#"{"code":"rest_forbidden_context","message":"Sorry, you are not allowed to edit this post."}"#,
            ),
            (
                reqwest::StatusCode::FORBIDDEN,
                r#"{"code":"rest_forbidden_context","message":"Sorry, you are not allowed to edit this post."}"#,
            ),
            (
                reqwest::StatusCode::FORBIDDEN,
                "<html><body>Blocked by security plugin</body></html>",
            ),
        ] {
            assert!(is_edit_context_denied(&McpError::ExternalApi(
                format_wp_error(status, body)
            )));
        }

        // 存在しない投稿やサーバーエラー、接続エラーでは取り直さない
        assert!(!is_edit_context_denied(&McpError::ExternalApi(
            format_wp_error(
                reqwest::StatusCode::NOT_FOUND,
                r#"{"code":"rest_post_invalid_id","message":"Invalid post ID."}"#,
            )
        )));
        assert!(!is_edit_context_denied(&McpError::ExternalApi(format!(
            "{} (after 3 attempts)",
            format_wp_error(reqwest::StatusCode::INTERNAL_SERVER_ERROR, "")
        ))));
        assert!(!is_edit_context_denied(&McpError::Other(
            "WordPress API error 401".to_string()
        )));
    }

    #[tokio::test]
    async fn test_read_body_limited() {
        assert_eq!(
            read_body_limited(response_with("hello"), 5).await.unwrap(),
            "hello"
        );
        let err = read_body_limited(response_with("hello!"), 5)
            .await
            .unwrap_err();
        assert!(
            matches!(err, McpError::ExternalApi(ref msg) if msg.contains("larger than")),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn test_read_error_body_reads_only_the_beginning() {
        let big = "x".repeat(MAX_ERROR_BODY_BYTES + 10);
        assert_eq!(
            read_error_body(response_with(&big)).await.len(),
            MAX_ERROR_BODY_BYTES
        );
        assert_eq!(read_error_body(response_with("{}")).await, "{}");
    }

    /// `X-WP-TotalPages`がとても大きくても、`MAX_LIST_PAGES`ページで止め、
    /// 途中までの一覧を全件として返さない（#692）
    #[tokio::test]
    async fn test_fetch_all_pages_stops_at_the_page_limit() {
        use std::sync::atomic::Ordering;
        // 状態行の後ろに、ページ数のヘッダーを足す
        let (base, count) = spawn_fixed_response_server(
            "200 OK\r\nX-WP-TotalPages: 4294967295\r\nX-WP-Total: 1",
            "[]".to_string(),
        )
        .await;
        let handler = handler_for_local_server(base);
        let err = handler.get_posts(None).await.unwrap_err().to_string();
        assert!(err.contains("4294967295 pages"), "{err}");
        assert!(err.contains("per_page and page"), "{err}");
        assert_eq!(count.load(Ordering::SeqCst), MAX_LIST_PAGES as usize);
    }

    /// ちょうど`MAX_LIST_PAGES`ページなら、エラーにせず全件を返す
    #[tokio::test]
    async fn test_fetch_all_pages_reads_exactly_the_page_limit() {
        use std::sync::atomic::Ordering;
        assert_eq!(MAX_LIST_PAGES, 100);
        let (base, count) = spawn_fixed_response_server(
            "200 OK\r\nX-WP-TotalPages: 100\r\nX-WP-Total: 0",
            "[]".to_string(),
        )
        .await;
        let handler = handler_for_local_server(base);
        assert!(handler.get_posts(None).await.unwrap().is_empty());
        assert_eq!(count.load(Ordering::SeqCst), MAX_LIST_PAGES as usize);
    }

    /// 大きすぎる応答は、エラーにする（読み切らない）
    #[tokio::test]
    async fn test_too_large_response_is_an_error() {
        let (base, _count) =
            spawn_fixed_response_server("200 OK", "x".repeat(MAX_RESPONSE_BYTES + 1)).await;
        let handler = handler_for_local_server(base);
        let err = handler.get_posts(None).await.unwrap_err();
        assert!(
            matches!(err, McpError::ExternalApi(ref msg) if msg.contains("larger than 32 MB")),
            "{err:?}"
        );
    }

    // ---- #637: 検索・絞り込み・ページ ----

    /// 読んでいる間に一覧が変わり、前のページの最後が次のページに再び
    /// 現れたら、初めから読み直す（#755）
    #[tokio::test]
    async fn test_fetch_all_pages_rereads_when_an_item_repeats() {
        use std::sync::atomic::Ordering;
        let (base, count, request_lines) = spawn_sequence_server(vec![
            (TWO_PAGES, posts_page(&[1, 2])),
            (TWO_PAGES, posts_page(&[2, 3])),
            (TWO_PAGES, posts_page(&[1, 2])),
            (TWO_PAGES, posts_page(&[3, 4])),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let posts = handler.get_posts(None).await.unwrap();
        let ids: Vec<Option<u64>> = posts.iter().map(|post| post.id).collect();
        assert_eq!(ids, vec![Some(1), Some(2), Some(3), Some(4)]);
        assert_eq!(count.load(Ordering::SeqCst), 4);
        // 読み直しは1ページ目から
        assert_eq!(requested_pages(&request_lines), ["1", "2", "1", "2"]);
    }

    /// 読み直しても重なれば、不正確な一覧を返さずエラーにする（#755）
    #[tokio::test]
    async fn test_fetch_all_pages_fails_when_an_item_repeats_again() {
        use std::sync::atomic::Ordering;
        let (base, count, request_lines) = spawn_sequence_server(vec![
            (TWO_PAGES, posts_page(&[1, 2])),
            (TWO_PAGES, posts_page(&[2, 3])),
            (TWO_PAGES, posts_page(&[1, 2])),
            (TWO_PAGES, posts_page(&[2, 3])),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let err = handler.get_posts(None).await.unwrap_err();
        assert!(
            matches!(err, McpError::ExternalApi(ref msg)
                if msg.contains("changed while mcp-rs was reading it") && msg.contains("Try again")),
            "{err:?}"
        );
        assert_eq!(count.load(Ordering::SeqCst), 4);
        assert_eq!(requested_pages(&request_lines), ["1", "2", "1", "2"]);
    }

    /// 重ならなければ、1回で読み終える（#755）
    #[tokio::test]
    async fn test_fetch_all_pages_reads_once_without_repeats() {
        use std::sync::atomic::Ordering;
        let (base, count, request_lines) = spawn_sequence_server(vec![
            (TWO_PAGES, posts_page(&[1, 2])),
            (TWO_PAGES, posts_page(&[3, 4])),
        ])
        .await;
        let handler = handler_for_local_server(base);
        assert_eq!(handler.get_posts(None).await.unwrap().len(), 4);
        assert_eq!(count.load(Ordering::SeqCst), 2);
        assert_eq!(requested_pages(&request_lines), ["1", "2"]);
    }

    // ---- #759: WordPressの見直し ----

    /// 一覧の残りの量より大きいページは、本文を読まずに断る（#759。以前は
    /// 読み終えてから合計を確かめていた）
    #[tokio::test]
    async fn test_fetch_all_pages_applies_the_remaining_budget_before_reading() {
        use std::sync::atomic::Ordering;
        let page = posts_page(&[1, 2]);
        let (base, count, _) = spawn_sequence_server(vec![
            (TWO_PAGES, page.clone()),
            (TWO_PAGES, posts_page(&[3, 4])),
        ])
        .await;
        let handler = handler_for_local_server(base.clone());
        let mut budget = ListReadBudget {
            max_bytes: page.len() + page.len() / 2,
            ..Default::default()
        };
        let err = handler
            .fetch_all_pages_once(
                &|n| format!("{base}/wp-json/wp/v2/posts?per_page=100&page={n}"),
                &mut budget,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, McpError::ExternalApi(ref msg) if msg.contains("in total, the most mcp-rs reads for one list")),
            "{err:?}"
        );
        assert_eq!(count.load(Ordering::SeqCst), 2);
        // 2ページ目は`Content-Length`で断り、読んでいない
        assert_eq!(budget.bytes, page.len());
    }

    /// 本文の受信に失敗して読み直したページは、失敗した試行で受け取った分も
    /// 一覧の読んだ量に数える（#759）
    #[tokio::test]
    async fn test_fetch_all_pages_counts_bytes_of_failed_attempts() {
        let page = posts_page(&[1, 2]);
        let (base, count) = spawn_cut_off_body_server("200 OK", page.clone(), 1).await;
        let handler = handler_for_local_server(base.clone());
        let mut budget = ListReadBudget::default();
        let (items, _) = handler
            .fetch_all_pages_once(
                &|n| format!("{base}/wp-json/wp/v2/posts?per_page=100&page={n}"),
                &mut budget,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(request_count(&count), 2);
        assert_eq!(budget.bytes, page.len() * 2);
    }

    /// 読んでいる間に、読み終えたページの項目が消えて総件数が変わったら、
    /// 初めから読み直す（#759。後ろのページがずれて1件欠け、件数の照合も
    /// 通ってしまうため）
    #[tokio::test]
    async fn test_fetch_all_pages_rereads_when_the_total_changes() {
        use std::sync::atomic::Ordering;
        const THREE_LEFT: &str = "200 OK\r\nX-WP-TotalPages: 2\r\nX-WP-Total: 3";
        let (base, count, request_lines) = spawn_sequence_server(vec![
            (TWO_PAGES, posts_page(&[1, 2])),
            // 2が消え、3が1ページ目にずれたので、2ページ目は4だけ
            (THREE_LEFT, posts_page(&[4])),
            (THREE_LEFT, posts_page(&[1, 3])),
            (THREE_LEFT, posts_page(&[4])),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let posts = handler.get_posts(None).await.unwrap();
        let ids: Vec<Option<u64>> = posts.iter().map(|post| post.id).collect();
        assert_eq!(ids, vec![Some(1), Some(3), Some(4)]);
        assert_eq!(count.load(Ordering::SeqCst), 4);
        assert_eq!(requested_pages(&request_lines), ["1", "2", "1", "2"]);
    }

    /// 本文の受信に失敗した試行で一覧の残りを使い切ったら、同じページを
    /// 送り直さない（PR #763のレビュー）
    #[tokio::test]
    async fn test_fetch_all_pages_does_not_resend_when_the_budget_is_used_up() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let page = posts_page(&[1, 2]);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let server_count = count.clone();
        let server_page = page.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                server_count.fetch_add(1, Ordering::SeqCst);
                let page = server_page.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    // 長さの分からない（chunked）本文を、途中で切る
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}",
                        page.len() + 100,
                        page
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        let base = format!("http://{addr}");
        let handler = handler_for_local_server(base.clone());
        let mut budget = ListReadBudget {
            max_bytes: page.len(),
            ..Default::default()
        };
        let err = handler
            .fetch_all_pages_once(
                &|n| format!("{base}/wp-json/wp/v2/posts?per_page=100&page={n}"),
                &mut budget,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, McpError::ExternalApi(ref msg) if msg.contains("in total, the most mcp-rs reads for one list")),
            "{err:?}"
        );
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(budget.bytes, page.len());
    }

    /// 本文がちょうど一覧の残りで終われば、成功のまま（PR #763のレビュー）
    #[tokio::test]
    async fn test_fetch_all_pages_accepts_a_body_that_ends_at_the_budget() {
        let page = posts_page(&[1, 2]);
        let (base, _, _) = spawn_sequence_server(vec![("200 OK", page.clone())]).await;
        let handler = handler_for_local_server(base.clone());
        let mut budget = ListReadBudget {
            max_bytes: page.len(),
            ..Default::default()
        };
        let (items, _) = handler
            .fetch_all_pages_once(
                &|n| format!("{base}/wp-json/wp/v2/posts?per_page=100&page={n}"),
                &mut budget,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(budget.bytes, page.len());
    }

    /// 読んでいる間に一覧が減り、後ろのページが範囲の外になった（400の
    /// `rest_post_invalid_page_number`）ら、初めから読み直す（PR #763の
    /// レビュー）
    #[tokio::test]
    async fn test_fetch_all_pages_rereads_when_a_page_goes_out_of_range() {
        use std::sync::atomic::Ordering;
        const INVALID_PAGE: &str = r#"{"code":"rest_post_invalid_page_number","message":"The page number requested is larger than the number of pages available."}"#;
        let (base, count, request_lines) = spawn_sequence_server(vec![
            (TWO_PAGES, posts_page(&[1, 2])),
            ("400 Bad Request", INVALID_PAGE.to_string()),
            (
                "200 OK\r\nX-WP-TotalPages: 1\r\nX-WP-Total: 2",
                posts_page(&[1, 3]),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let posts = handler.get_posts(None).await.unwrap();
        let ids: Vec<Option<u64>> = posts.iter().map(|post| post.id).collect();
        assert_eq!(ids, vec![Some(1), Some(3)]);
        assert_eq!(count.load(Ordering::SeqCst), 3);
        assert_eq!(requested_pages(&request_lines), ["1", "2", "1"]);

        // 1ページだけを読むときと、ほかの400は、そのままエラー
        assert!(!is_invalid_page_number_error(&McpError::ExternalApi(
            format_wp_error(
                reqwest::StatusCode::BAD_REQUEST,
                r#"{"code":"rest_invalid_param","message":"Invalid parameter(s): status"}"#,
            )
        )));
        let (base, _, _) =
            spawn_sequence_server(vec![("400 Bad Request", INVALID_PAGE.to_string())]).await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(&handler, "get_posts", serde_json::json!({"page": 9})).await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(ref msg)) if msg.contains("rest_post_invalid_page_number")),
            "{result:?}"
        );
    }

    /// バイトのまま読む。不正なUTF-8を置き換え文字にしない（PR #763のレビュー）
    #[tokio::test]
    async fn test_read_body_bytes_limited_keeps_the_bytes() {
        let bytes = vec![b'"', 0xff, b'"'];
        let response = reqwest::Response::from(http::Response::new(bytes.clone()));
        assert_eq!(read_body_bytes_limited(response, 10).await.unwrap(), bytes);
        let response = reqwest::Response::from(http::Response::new(bytes));
        assert!(read_body_bytes_limited(response, 2).await.is_err());
    }
}
