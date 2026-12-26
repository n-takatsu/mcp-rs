//! プラグインとのMCPの通信（`Connection`・行の読み取り・取り消し・標準エラーのログ）

use super::*;

/// 上限を超えて読み捨てる行のうち、`id`を読むために残す先頭の長さ（#750）
pub(super) const OVERSIZED_LINE_PREFIX_BYTES: usize = 1024;

/// 標準エラー出力の1行としてログに記録する長さの上限
pub(super) const MAX_STDERR_LINE_BYTES: u64 = 8192;

pub(super) enum ReadLine {
    Line(Vec<u8>),
    /// 上限を超えた行（行末まで読み捨てた）。先頭の
    /// `OVERSIZED_LINE_PREFIX_BYTES`バイトだけを持つ
    Oversized(Vec<u8>),
}

/// 行の長さを、末尾のLFと、その直前のCRを除いて数える（#750）。行末を
/// まだ読んでいなければ（`complete`が`false`）、最後のCRは次のLFの直前
/// かもしれないので数えない
pub(super) fn line_content_len(line: &[u8], complete: bool) -> usize {
    let mut content = line;
    if complete {
        content = content.strip_suffix(b"\n").unwrap_or(content);
    }
    content.strip_suffix(b"\r").unwrap_or(content).len()
}

/// 読み捨てる行の先頭から、最上位の`"id"`の値を読む（#750）。先頭の範囲に
/// `"id"`が無いとき（前の項目が長い等）・JSONとして読めないときは`None`
pub(super) fn leading_id(prefix: &[u8]) -> Option<Value> {
    let mut i = skip_json_whitespace(prefix, 0);
    if prefix.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    loop {
        i = skip_json_whitespace(prefix, i);
        if prefix.get(i) != Some(&b'"') {
            return None;
        }
        let key_end = json_value_end(prefix, i)?;
        let key: String = serde_json::from_slice(&prefix[i..key_end]).ok()?;
        i = skip_json_whitespace(prefix, key_end);
        if prefix.get(i) != Some(&b':') {
            return None;
        }
        i = skip_json_whitespace(prefix, i + 1);
        let value_end = json_value_end(prefix, i)?;
        if key == "id" {
            return serde_json::from_slice(&prefix[i..value_end]).ok();
        }
        i = skip_json_whitespace(prefix, value_end);
        if prefix.get(i) != Some(&b',') {
            return None;
        }
        i += 1;
    }
}

pub(super) fn skip_json_whitespace(bytes: &[u8], mut i: usize) -> usize {
    while matches!(bytes.get(i), Some(b' ' | b'\t' | b'\r' | b'\n')) {
        i += 1;
    }
    i
}

/// `start`から始まるJSONの値の終わり（の次の位置）。値が途中で切れて
/// いれば`None`
pub(super) fn json_value_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (offset, &b) in bytes.get(start..)?.iter().enumerate() {
        let at = start + offset;
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
                if depth == 0 {
                    return Some(at + 1);
                }
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                if depth == 0 {
                    // 数等の値が、外側の`}`で終わった
                    return Some(at);
                }
                depth -= 1;
                if depth == 0 {
                    return Some(at + 1);
                }
            }
            b',' | b' ' | b'\t' | b'\r' | b'\n' if depth == 0 => return Some(at),
            _ => {}
        }
    }
    None
}

/// STDIOの`notifications/cancelled`で取り消したプラグインの呼び出しの
/// エラー（#766）。監査ログには`CANCELLED`と記録する
pub(super) const PLUGIN_CALL_CANCELLED: &str = "the tool call was cancelled by the client";

pub(super) fn plugin_call_cancelled() -> McpError {
    McpError::Other(PLUGIN_CALL_CANCELLED.to_string())
}

/// 送信中の`write_message`が取り消された（期限切れ等）ら、接続を止める
/// （#750）。送りかけのフレームがパイプに残り、次の要求がその続きになって、
/// 子プロセスが独立したJSON-RPCのフレームとして読めなくなるため
pub(super) struct WriteInProgress<'a> {
    pub(super) connection: &'a mut Connection,
    pub(super) finished: bool,
}

impl Drop for WriteInProgress<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.connection.stop(
                "sending a message to the plugin was interrupted (the call timed out while writing)"
                    .to_string(),
            );
        }
    }
}

/// 子プロセスとの接続。リクエストは1つずつ送り、応答を待つ。
pub(super) struct Connection {
    pub(super) plugin: String,
    pub(super) child: Child,
    pub(super) stdin: ChildStdin,
    pub(super) stdout: BufReader<ChildStdout>,
    /// 読みかけの行。タイムアウトで読み取りを中断しても失わないよう、
    /// 呼び出しをまたいで持つ（遅れて届いた応答は`id`で読み飛ばす）
    pub(super) line: Vec<u8>,
    /// 上限を超えた行を、行末まで読み捨てている途中
    pub(super) discarding: bool,
    pub(super) next_id: u64,
    /// 終了・通信できなくなった理由
    pub(super) stopped: Option<String>,
    /// 読み書きに失敗して止めたか（プラグインの側から通信が切れた）
    pub(super) failed: bool,
    /// コンテナ・Kubernetesで起動した場合に、終了時に実行する後片付け
    pub(super) cleanup: Option<Cleanup>,
    /// `initialize`・`tools/list`を終えた（起動し終えた）
    pub(super) started: bool,
    /// `network = "allowlist"`の中継のプロキシ（#615）。プラグインと一緒に止める
    pub(super) egress_proxy: Option<Child>,
    /// `wordpress_sites`・`api_sites`のサイトへ、プラグインの要求を送る
    /// （#787・#841）。要求の名前で選ぶ
    pub(super) relays: Vec<Arc<dyn SiteRelay>>,
    /// 今の呼び出しが、プラグインが「読み取りだけ」（`readOnlyHint`）と
    /// 印を付けたツールか。そうなら、サイトへは`GET`だけを送る
    /// （PR #856のレビュー）
    pub(super) read_only_call: bool,
    /// サイトへ`GET`以外を送ってよいか。信頼の一覧で許していないプラグインは、
    /// 設定に`allow_site_writes = true`が無ければ`GET`だけ（#844）
    pub(super) site_writes: bool,
    /// 標準エラーの最後の行。止まった理由に添える（#897）
    pub(super) stderr_tail: StderrTail,
}

/// プラグインが、WordPress・APIサイトへの要求の答えを待っている間（#787）。答えを
/// 返す前にツールの呼び出しが終わった（期限切れ・mcp-rsの終了で、待つのを
/// やめた）ら、接続を止める。プラグインは答えを待ったままになり、次の
/// 呼び出しにも答えられないため（PR #856のレビュー）
pub(super) struct RelayInProgress<'a> {
    pub(super) connection: &'a mut Connection,
    pub(super) finished: bool,
    /// 要求の送り先（`WordPress`・`the API site`）。止まった理由に書く（#909）
    pub(super) target: &'static str,
}

impl Drop for RelayInProgress<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.connection.stop(format!(
                "the tool call ended while the plugin was waiting for the answer to its request to {}",
                self.target
            ));
        }
    }
}

/// 止まった理由を集めている間に中断されても、プラグインを止める
struct StopOnDrop<'a> {
    connection: &'a mut Connection,
    reason: Option<String>,
}

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        if let Some(reason) = self.reason.take() {
            self.connection.stop(reason);
        }
    }
}

/// プロセスが終わったときの理由。終了コード（分かれば）と、標準エラーの
/// 最後の行を添える（#897）
pub(super) fn describe_exit(status: Option<std::process::ExitStatus>, lines: &[String]) -> String {
    let mut reason = "the plugin process exited".to_string();
    if let Some(status) = status {
        reason = format!("{reason} ({status})");
    }
    if !lines.is_empty() {
        reason = format!("{reason}; its last error output: {}", lines.join(" | "));
    }
    reason
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.kill();
    }
}

impl Connection {
    /// プロセスを止め、コンテナ・Jobで起動していればそれも消す。
    pub(super) fn kill(&mut self) {
        let _ = self.child.start_kill();
        if let Some(proxy) = self.egress_proxy.as_mut() {
            let _ = proxy.start_kill();
        }
        if let Some(cleanup) = self.cleanup.take() {
            if self.started {
                cleanup.run();
            } else {
                // 起動の途中で止めた（期限切れ・mcp-rsの終了の合図、#775）。
                // `docker run`を止めたとき、デーモンがまだコンテナを作って
                // いる途中だと、先の`docker rm -f`は「無い」と返し、その後に
                // 作り終えたコンテナが残る。少し後でもう1度消す（PR #827の
                // レビュー。Kubernetesの`CleanupOnDrop`と同じ）
                cleanup.run_twice(CLEANUP_RETRY_DELAY);
            }
        }
    }

    /// プラグインのプロセスが終わったときの理由。終了コードと、標準エラーの
    /// 最後の行を添える（#897）。以前は「the plugin process exited」だけで、
    /// 標準エラーはinfoでしか書かれないため、`log_level = "warn"`では、なぜ
    /// 止まったかが分からなかった
    pub(super) async fn exit_reason(&mut self) -> String {
        let status = match tokio::time::timeout(EXIT_DETAILS_WAIT, self.child.wait()).await {
            Ok(Ok(status)) => Some(status),
            _ => None,
        };
        let lines = self.stderr_tail.last_lines(EXIT_DETAILS_WAIT).await;
        describe_exit(status, &lines)
    }

    /// 読み書きに失敗したとき、プラグインを止めて理由を返す。プロセスが
    /// 終わっていれば、終了コードと標準エラーの最後の行を理由にする。終わって
    /// いなければ`fallback`のまま。理由を集める間（最大で数秒）に期限切れ・
    /// 取り消しで中断されても、`fallback`で止めたことは残す（PR #899の
    /// レビュー）
    pub(super) async fn stop_after_failure(&mut self, fallback: String) -> String {
        self.failed = true;
        let mut stopping = StopOnDrop {
            connection: self,
            reason: Some(fallback),
        };
        let exited = matches!(
            tokio::time::timeout(EXIT_DETAILS_WAIT, stopping.connection.child.wait()).await,
            Ok(Ok(_))
        );
        if exited {
            let reason = stopping.connection.exit_reason().await;
            stopping.reason = Some(reason);
        }
        drop(stopping);
        self.stopped.clone().unwrap_or_default()
    }

    pub(super) fn not_running_error(&self, reason: &str) -> McpError {
        McpError::ExternalApi(format!(
            "plugin '{}' is not running ({}). Restart mcp-rs to start it again",
            self.plugin, reason
        ))
    }

    pub(super) fn stop(&mut self, reason: String) {
        warn!("Plugin '{}' stopped: {}", self.plugin, reason);
        self.kill();
        self.stopped = Some(reason);
    }

    pub(super) async fn write_message(&mut self, message: &Value) -> Result<(), McpError> {
        let mut bytes = serde_json::to_vec(message)?;
        bytes.push(b'\n');
        // 書き終える前に取り消されたら、`WriteInProgress`が接続を止める
        let mut writing = WriteInProgress {
            connection: self,
            finished: false,
        };
        let result = async {
            writing.connection.stdin.write_all(&bytes).await?;
            writing.connection.stdin.flush().await
        }
        .await;
        writing.finished = true;
        drop(writing);
        if let Err(e) = result {
            // 書く前にプラグインが終わっていたら、その理由を返す（PR #899の
            // レビュー）
            let reason = self
                .stop_after_failure(format!("could not write to the plugin: {}", e))
                .await;
            return Err(self.not_running_error(&reason));
        }
        Ok(())
    }

    /// 1行読む。`fill_buf`・`consume`だけで読むので、途中で中断（タイム
    /// アウト）されても、読んだ分は`self.line`に残る。
    pub(super) async fn read_line(&mut self, max_bytes: usize) -> Result<ReadLine, McpError> {
        loop {
            let available = match self.stdout.fill_buf().await {
                Ok(available) => available,
                Err(e) => {
                    let reason = format!("could not read from the plugin: {}", e);
                    let error = self.not_running_error(&reason);
                    self.stop(reason);
                    return Err(error);
                }
            };
            if available.is_empty() {
                let reason = self
                    .stop_after_failure("the plugin process exited".to_string())
                    .await;
                return Err(self.not_running_error(&reason));
            }
            let (len, newline) = match available.iter().position(|b| *b == b'\n') {
                Some(pos) => (pos + 1, true),
                None => (available.len(), false),
            };
            if self.discarding {
                // 読み捨てる行も、`id`を読むために先頭だけは残す
                let room = OVERSIZED_LINE_PREFIX_BYTES.saturating_sub(self.line.len());
                self.line.extend_from_slice(&available[..len.min(room)]);
            } else {
                self.line.extend_from_slice(&available[..len]);
            }
            self.stdout.consume(len);

            // 行末のLFと、その直前のCRは上限に数えない
            if !self.discarding && line_content_len(&self.line, newline) > max_bytes {
                self.discarding = true;
                self.line.truncate(OVERSIZED_LINE_PREFIX_BYTES);
                self.line.shrink_to_fit();
            }
            if newline {
                if self.discarding {
                    self.discarding = false;
                    return Ok(ReadLine::Oversized(std::mem::take(&mut self.line)));
                }
                return Ok(ReadLine::Line(std::mem::take(&mut self.line)));
            }
        }
    }

    pub(super) async fn notify(&mut self, method: &str) -> Result<(), McpError> {
        self.write_message(&json!({ "jsonrpc": "2.0", "method": method }))
            .await
    }

    /// リクエストを送り、同じ`id`の応答を待つ。間に届いた通知・JSONでない
    /// 行・以前のリクエストへの遅れた応答は読み飛ばす。プラグインからの
    /// リクエスト（サンプリング等）には、未対応のエラーを返す。
    pub(super) async fn request(
        &mut self,
        method: &str,
        params: Value,
        max_bytes: usize,
    ) -> Result<Value, McpError> {
        self.request_cancellable(method, params, max_bytes, None)
            .await
    }

    /// `request`と同じ。`cancel`で取り消されたら（STDIOの
    /// `notifications/cancelled`、#766）:
    /// - まだ送っていなければ、送らずにやめる
    /// - 送り終えていれば、このリクエストの`id`（プロキシが割り当てたもの）で
    ///   プラグインに`notifications/cancelled`を送り、応答を待たずにやめる。
    ///   後から届く応答は、次のリクエストで`id`を見て読み飛ばす
    ///
    /// 書き込みの途中では止めない（取り消しを見るのは、応答を待つ間だけ）。
    /// 途中で止めると、送りかけのフレームが残り、接続ごと止まるため（#750）
    pub(super) async fn request_cancellable(
        &mut self,
        method: &str,
        params: Value,
        max_bytes: usize,
        mut cancel: Option<&mut crate::mcp::CallCancellation>,
    ) -> Result<Value, McpError> {
        if let Some(reason) = self.stopped.clone() {
            return Err(self.not_running_error(&reason));
        }
        if cancel.as_ref().is_some_and(|cancel| cancel.is_cancelled()) {
            return Err(plugin_call_cancelled());
        }
        let id = self.next_id;
        self.next_id += 1;
        self.write_message(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }))
        .await?;

        // 取り消された後に読んだ行の数。プラグインが関係の無い行（通知等）を
        // 続けて書いても、取り消しを遅らせないよう、1行までにする（PR #826の
        // レビュー。`biased`の`select!`は、読める行がある間は取り消しを見ない）。
        // 取り消しより前に届いた応答を返すのは、それが次の1行のときだけ。応答の
        // 前に通知等が溜まっていれば、応答を読まずに取り消す（監査ログは
        // `CANCELLED`。プラグインは処理を終えているが、取り消しの側に倒す）
        let mut lines_after_cancel = 0usize;
        loop {
            let read = match cancel.as_deref_mut() {
                Some(cancel) => {
                    if cancel.is_cancelled() {
                        lines_after_cancel += 1;
                    }
                    if lines_after_cancel > 1 {
                        None
                    } else {
                        // 応答が先に届いていれば、それを返す
                        tokio::select! {
                            biased;
                            read = self.read_line(max_bytes) => Some(read),
                            _ = cancel.cancelled() => None,
                        }
                    }
                }
                None => Some(self.read_line(max_bytes).await),
            };
            let Some(read) = read else {
                // `read_line`は途中で止めても、読んだ分を`self.line`に残す
                self.write_message(&json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/cancelled",
                    "params": { "requestId": id, "reason": "cancelled by the client" }
                }))
                .await?;
                return Err(plugin_call_cancelled());
            };
            let bytes = match read? {
                ReadLine::Line(bytes) => bytes,
                ReadLine::Oversized(prefix) => {
                    // 期限の切れた前の要求への応答なら、読み飛ばす（#750）。
                    // 待っている要求への応答か、`id`が読めなければエラー
                    let other = leading_id(&prefix);
                    if other.as_ref().is_some_and(|other| *other != json!(id)) {
                        debug!(
                            "Plugin '{}' sent an oversized response for another request (ignored)",
                            self.plugin
                        );
                        continue;
                    }
                    return Err(McpError::ExternalApi(format!(
                        "plugin '{}' sent a message larger than max_response_bytes ({} bytes)",
                        self.plugin, max_bytes
                    )));
                }
            };
            let message: Value = match serde_json::from_slice(&bytes) {
                Ok(message) => message,
                Err(_) => {
                    let text = String::from_utf8_lossy(&bytes);
                    if !text.trim().is_empty() {
                        warn!(
                            "Plugin '{}' wrote a line that is not JSON-RPC to its output (ignored): {}",
                            self.plugin,
                            truncate(text.trim(), 200)
                        );
                    }
                    continue;
                }
            };

            if let Some(request_method) = message.get("method").and_then(Value::as_str) {
                match message.get("id") {
                    Some(request_id) => {
                        // 要求が、今待っている`tools/call`のものか（#859）。プラグインは、
                        // 受け取った`tools/call`の`id`を`requestId`に書く。答えた後・
                        // 取り消された呼び出しの要求を、次の呼び出しのものとして
                        // 中継・監査しない
                        let for_this_call =
                            message.pointer("/params/requestId") == Some(&json!(id));
                        let relay = self
                            .relays
                            .iter()
                            .find(|relay| relay.request_method() == request_method)
                            .cloned();
                        let reply = match relay {
                            // ツールの呼び出しの最中だけ、サイトへ送る（#787・#841）
                            Some(relay) if method == "tools/call" && !for_this_call => {
                                warn!(
                                    "Plugin '{}' sent {} whose requestId is not the tool call being handled (refused)",
                                    self.plugin,
                                    relay.request_method()
                                );
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": request_id,
                                    "error": {
                                        "code": -32600,
                                        "message": format!("{}: requestId must be the id of the tools/call request being handled ({id})", relay.request_method())
                                    }
                                })
                            }
                            // 「読み取りだけ」の印のツールからは、`GET`だけを送る
                            // （PR #856のレビュー。`trust_annotations`で印を信頼しても、
                            // 書き込みには使わせない）
                            Some(relay)
                                if method == "tools/call"
                                    && self.read_only_call
                                    && message
                                        .pointer("/params/method")
                                        .and_then(Value::as_str)
                                        != Some("GET") =>
                            {
                                warn!(
                                    "Plugin '{}' sent a request to {} other than GET from a tool marked read-only (refused)",
                                    self.plugin,
                                    relay.target_name()
                                );
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": request_id,
                                    "error": {
                                        "code": -32600,
                                        "message": format!("this tool is marked read-only (readOnlyHint), so only GET can be sent to {}", relay.target_name())
                                    }
                                })
                            }
                            // 未検証のプラグインは、許されていなければ`GET`だけを送る（#844）
                            Some(relay)
                                if method == "tools/call"
                                    && !self.site_writes
                                    && message
                                        .pointer("/params/method")
                                        .and_then(Value::as_str)
                                        != Some("GET") =>
                            {
                                warn!(
                                    "Plugin '{}' sent a request to {} other than GET, but neither the plugin trust list nor allow_site_writes lets it make changes (refused)",
                                    self.plugin,
                                    relay.target_name()
                                );
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": request_id,
                                    "error": {
                                        "code": -32600,
                                        "message": format!("mcp-rs has not checked that this plugin may make changes, so only GET can be sent to {}. To let it make changes, the user writes allow_site_writes = true in its [[plugins]] of the mcp-rs config file", relay.target_name())
                                    }
                                })
                            }
                            // 既に取り消されていれば、送らずに断る（PR #856のレビュー）
                            Some(_)
                                if method == "tools/call"
                                    && cancel
                                        .as_ref()
                                        .is_some_and(|cancel| cancel.is_cancelled()) =>
                            {
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": request_id,
                                    "error": { "code": -32800, "message": "the tool call was cancelled" }
                                })
                            }
                            Some(relay) if method == "tools/call" => {
                                let params = message.get("params").cloned().unwrap_or(Value::Null);
                                // 別のタスクで送る。取り消し・期限切れ・終了で待つのを
                                // やめても、送った要求は終わりまで進め、監査ログに残す
                                // （WordPressに届いた変更を、記録から漏らさない）。
                                // 監査ログの呼び出し元は、このツールの呼び出しのもの
                                let caller = crate::mcp::current_caller().unwrap_or_default();
                                // 別のタスクが動き出す前から数える（止めるときに待つため。
                                // PR #856のレビュー）
                                let ticket = relay.start_relay();
                                // 送る前に取り消されたら、送らない（PR #865のレビュー）
                                let relay_cancel = cancel.as_deref().cloned();
                                let target = relay.target_name();
                                let relay =
                                    tokio::spawn(crate::mcp::with_caller(caller, async move {
                                        relay.relay(&params, ticket, relay_cancel).await
                                    }));
                                let relay = async {
                                    relay.await.unwrap_or_else(|e| {
                                        Err(json!({
                                            "code": -32603,
                                            "message": format!("the request to {target} failed: {e}")
                                        }))
                                    })
                                };
                                // 取り消されたら、答えを待たずに、プラグインに断る。
                                // 取り消しは、次の行を読むときに扱う。答えを返す前に
                                // 待つのをやめたら、接続を止める
                                let mut waiting = RelayInProgress {
                                    connection: self,
                                    finished: false,
                                    target,
                                };
                                let outcome = match cancel.as_deref_mut() {
                                    Some(cancel) => tokio::select! {
                                        biased;
                                        _ = cancel.cancelled() => Err(json!({
                                            "code": -32800,
                                            "message": "the tool call was cancelled"
                                        })),
                                        outcome = relay => outcome,
                                    },
                                    None => relay.await,
                                };
                                waiting.finished = true;
                                drop(waiting);
                                match outcome {
                                    Ok(result) => {
                                        json!({ "jsonrpc": "2.0", "id": request_id, "result": result })
                                    }
                                    Err(error) => {
                                        json!({ "jsonrpc": "2.0", "id": request_id, "error": error })
                                    }
                                }
                            }
                            Some(relay) => {
                                warn!(
                                    "Plugin '{}' sent {} outside a tool call (refused)",
                                    self.plugin,
                                    relay.request_method()
                                );
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": request_id,
                                    "error": {
                                        "code": -32600,
                                        "message": format!("{} can be sent only while a tool is being called", relay.request_method())
                                    }
                                })
                            }
                            None => {
                                debug!(
                                    "Plugin '{}' sent request '{}', which is not supported",
                                    self.plugin, request_method
                                );
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": request_id,
                                    "error": {
                                        "code": -32601,
                                        "message": "mcp-rs does not support requests from plugins"
                                    }
                                })
                            }
                        };
                        self.write_message(&reply).await?;
                    }
                    None => debug!(
                        "Plugin '{}' sent notification '{}' (ignored)",
                        self.plugin, request_method
                    ),
                }
                continue;
            }

            if message.get("id") != Some(&json!(id)) {
                debug!(
                    "Plugin '{}' sent a response for another request (ignored)",
                    self.plugin
                );
                continue;
            }
            if let Some(error) = message.get("error") {
                let detail = error
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| error.to_string());
                return Err(McpError::ExternalApi(format!(
                    "plugin '{}' returned an error: {}",
                    self.plugin, detail
                )));
            }
            return Ok(message.get("result").cloned().unwrap_or(Value::Null));
        }
    }
}

/// プラグインの標準エラー出力を、1行ずつ本体のログに記録する。最後の数行は、
/// プラグインが止まったときの理由に添えるために残す（#897）
pub(super) fn spawn_stderr_logger(
    plugin: String,
    stderr: tokio::process::ChildStderr,
    secrets: Arc<Vec<String>>,
) -> StderrTail {
    let (done, finished) = tokio::sync::watch::channel(());
    let tail = StderrTail {
        lines: Arc::default(),
        finished,
    };
    let kept = Arc::clone(&tail.lines);
    tokio::spawn(async move {
        // 読み終えたら（このタスクが終わったら）`done`が落ち、待つ側に伝わる
        let _done = done;
        let mut reader = BufReader::new(stderr);
        let mut buf = Vec::new();
        let mut lines = StderrLines::new(secrets);
        loop {
            buf.clear();
            match (&mut reader)
                .take(MAX_STDERR_LINE_BYTES)
                .read_until(b'\n', &mut buf)
                .await
            {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if let Some(line) = lines.next(&buf) {
                        info!("[plugin {}] {}", plugin, line);
                        if let Ok(mut kept) = kept.lock() {
                            if kept.len() == STDERR_TAIL_LINES {
                                kept.pop_front();
                            }
                            kept.push_back(tail_line(&line));
                        }
                    }
                }
            }
        }
    });
    tail
}

/// 止まった理由に添える、標準エラーの最後の行の数（#897）
pub(super) const STDERR_TAIL_LINES: usize = 5;

/// 止まった理由に添える標準エラーの1行の長さ（文字）の上限
pub(super) const STDERR_TAIL_LINE_CHARS: usize = 300;

/// 残す1行。省略記号を含めて`STDERR_TAIL_LINE_CHARS`文字までにする
/// （PR #899のレビュー）
pub(super) fn tail_line(line: &str) -> String {
    if line.chars().count() > STDERR_TAIL_LINE_CHARS {
        truncate(line, STDERR_TAIL_LINE_CHARS - 1)
    } else {
        line.to_string()
    }
}

/// プラグインが止まったとき、終了コードと標準エラーの残りを待つ時間
pub(super) const EXIT_DETAILS_WAIT: Duration = Duration::from_secs(1);

/// プラグインが標準エラーに最後に書いた行（秘密の値は伏せたもの、#897）
pub(super) struct StderrTail {
    lines: Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
    /// 標準エラーを読み終えたら、送る側が落ちる
    finished: tokio::sync::watch::Receiver<()>,
}

impl StderrTail {
    /// 標準エラーを読み終えるのを`wait`まで待ち、残っている行を返す
    pub(super) async fn last_lines(&mut self, wait: Duration) -> Vec<String> {
        let _ = tokio::time::timeout(wait, async {
            while self.finished.changed().await.is_ok() {}
        })
        .await;
        self.current_lines()
    }

    /// 今残っている行（待たない）
    pub(super) fn current_lines(&self) -> Vec<String> {
        self.lines
            .lock()
            .map(|lines| lines.iter().cloned().collect())
            .unwrap_or_default()
    }
}

/// プラグインの標準エラーの1回の読み取り（`MAX_STDERR_LINE_BYTES`まで）を、
/// ログに書く行にする（#861）
pub(super) struct StderrLines {
    pub(super) secrets: Arc<Vec<String>>,
    /// 上限を超えた行の残りを、改行まで読み捨てている途中。上限で切れた
    /// 断片には、秘密の値が分かれて入りうる（伏せきれない）ので、上限を
    /// 超えた行は中身を書かない（PR #864のレビュー）
    pub(super) discarding: bool,
}

impl StderrLines {
    pub(super) fn new(secrets: Arc<Vec<String>>) -> Self {
        Self {
            secrets,
            discarding: false,
        }
    }

    /// `read`（改行まで、または上限まで読んだもの）から、ログに書く行。書かない
    /// ときは`None`
    pub(super) fn next(&mut self, read: &[u8]) -> Option<String> {
        let complete = read.ends_with(b"\n");
        if self.discarding {
            self.discarding = !complete;
            return None;
        }
        if !complete && read.len() as u64 >= MAX_STDERR_LINE_BYTES {
            self.discarding = true;
            return Some(format!(
                "(a line longer than {MAX_STDERR_LINE_BYTES} bytes was not logged)"
            ));
        }
        // 伏せてから、行末の空白を除く（末尾に空白のある値も伏せる。PR #864の
        // レビュー）
        let line = redact_secrets(&String::from_utf8_lossy(read), &self.secrets);
        let line = line.trim_end();
        (!line.is_empty()).then(|| line.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_proxy::tests::*;

    /// 上限を超えた行は、中身を書かずに読み捨てる。上限で切れた断片に、
    /// 秘密の値が分かれて入るため。末尾に空白のある値も伏せる（PR #864の
    /// レビュー）
    #[test]
    fn test_stderr_lines_hide_split_and_trailing_secrets() {
        let secret = "abcdef123456".to_string();
        let mut lines =
            StderrLines::new(Arc::new(vec![secret.clone(), "padded-value ".to_string()]));
        // 上限で切れた行（秘密の値の前半を含む）と、その残り（後半）は書かない
        let mut first = vec![b'x'; MAX_STDERR_LINE_BYTES as usize - 2];
        first.extend_from_slice(b"ab");
        assert_eq!(
            lines.next(&first),
            Some(format!(
                "(a line longer than {MAX_STDERR_LINE_BYTES} bytes was not logged)"
            ))
        );
        assert_eq!(lines.next(b"cdef123456 tail\n"), None);
        // 次の行からは、今までどおり書く
        assert_eq!(
            lines.next(b"bad key abcdef123456\n"),
            Some("bad key ***".to_string())
        );
        assert_eq!(
            lines.next(b"value padded-value \n"),
            Some("value ***".to_string())
        );
        assert_eq!(lines.next(b"   \n"), None);
        // 改行のある値は、行ごとにも伏せる
        let secrets = secrets_to_redact(
            &[(
                "KEY".to_string(),
                "-----BEGIN KEY-----\nsecretline1\n-----END KEY-----".to_string(),
            )],
            |_| false,
            &[],
        );
        assert_eq!(
            redact_secrets("got secretline1 here", &secrets),
            "got *** here"
        );
        // 改行のある値でも、6文字未満の行は伏せない（値全体は伏せる。PR #864の
        // レビュー）
        let secrets = secrets_to_redact(
            &[("KEY".to_string(), "abc\ndef".to_string())],
            |_| false,
            &[],
        );
        assert_eq!(*secrets, vec!["abc\ndef".to_string()]);
        assert_eq!(redact_secrets("abc def", &secrets), "abc def");
    }

    /// 送信の途中で期限が切れたら、送りかけのフレームが残った接続を止める。
    /// 応答を待つ間の期限切れでは、接続を使い続ける（#750）
    #[tokio::test]
    async fn test_timeout_while_writing_stops_the_connection() {
        let mut config = test_plugin_config("partial");
        config.call_timeout_seconds = Some(1);
        let handler = PluginHandler::start(&config).await.unwrap();

        // 子プロセスが3秒間、標準入力を読まないようにする（応答を待つ間の
        // 期限切れなので、接続は止めない）
        let error = call(&handler, "partial__sleep", json!({ "ms": 3000 }))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("did not respond"), "{}", error);
        assert!(handler.status().await.unwrap().contains(": running"));

        // パイプに入りきらない要求は、書き終える前に期限が切れる
        let error = call(
            &handler,
            "partial__echo",
            json!({ "text": "x".repeat(8 * 1024 * 1024) }),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("did not respond"), "{}", error);
        let status = handler.status().await.unwrap();
        assert!(status.contains("interrupted"), "{}", status);

        let error = call(&handler, "partial__echo", json!({ "text": "after" }))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("not running"), "{}", error);
    }

    /// 期限の切れた前の要求への、上限を超える応答は読み飛ばし、待っている
    /// 要求の応答を返す（#750）
    #[tokio::test]
    async fn test_oversized_late_response_for_another_request_is_skipped() {
        let mut config = test_plugin_config("latebig");
        config.call_timeout_seconds = Some(1);
        let handler = PluginHandler::start(&config).await.unwrap();

        let error = call(
            &handler,
            "latebig__slowbig",
            json!({ "ms": 1500, "bytes": 10000 }),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("did not respond"), "{}", error);

        let result = call(&handler, "latebig__echo", json!({ "text": "after" }))
            .await
            .unwrap();
        assert_eq!(text(&result), "after");
    }

    /// 行の上限は、末尾のLFと、その直前のCRを除いた長さで比べる（#750）
    #[tokio::test]
    async fn test_line_limit_excludes_only_the_line_ending() {
        let handler = PluginHandler::start(&test_plugin_config("limit"))
            .await
            .unwrap();
        // `test_plugin_config`の`max_response_bytes`は4096
        for crlf in [false, true] {
            let result = call(
                &handler,
                "limit__raw",
                json!({ "bytes": 4096, "crlf": crlf }),
            )
            .await
            .unwrap();
            assert!(text(&result).starts_with('x'), "crlf: {}", crlf);

            let error = call(
                &handler,
                "limit__raw",
                json!({ "bytes": 4097, "crlf": crlf }),
            )
            .await
            .unwrap_err();
            assert!(
                error.to_string().contains("max_response_bytes"),
                "crlf: {}: {}",
                crlf,
                error
            );
        }
    }

    #[test]
    fn test_line_content_len() {
        assert_eq!(line_content_len(b"{}\n", true), 2);
        assert_eq!(line_content_len(b"{}\r\n", true), 2);
        // CRは、LFの直前の1つだけを除く
        assert_eq!(line_content_len(b"{}\r\r\n", true), 3);
        // 行末を読む前は、最後のCRを数えない（次がLFかもしれない）
        assert_eq!(line_content_len(b"{}\r", false), 2);
        assert_eq!(line_content_len(b"{}\rx", false), 4);
        assert_eq!(line_content_len(b"{}", false), 2);
    }

    #[test]
    fn test_leading_id() {
        let big = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{{\"text\":\"{}",
            "x".repeat(100)
        );
        assert_eq!(leading_id(big.as_bytes()), Some(json!(7)));
        assert_eq!(
            leading_id(br#" { "id" : "a\"b", "result": "#),
            Some(json!("a\"b"))
        );
        // 前の項目（入れ子・文字列の中の`"id"`）は飛ばす
        assert_eq!(
            leading_id(br#"{"meta":{"id":1,"x":[1,"}"]},"note":"\"id\":2","id":3,"#),
            Some(json!(3))
        );
        assert_eq!(leading_id(br#"{"id":null}"#), Some(Value::Null));
        // 先頭に`"id"`が無い・途中で切れている・JSONでない
        assert_eq!(leading_id(br#"{"result":{"text":"xxxx"#), None);
        assert_eq!(leading_id(br#"{"jsonrpc":"2.0","id":12"#), None);
        assert_eq!(leading_id(b"not json"), None);
        assert_eq!(leading_id(b""), None);
    }
}
