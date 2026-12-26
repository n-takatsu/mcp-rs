//! The MCP server over standard input and output, and the requests to mcp-rs
//! over the same connection (`mcp-rs/api/request`).
//!
//! mcp-rs sends one request at a time to a plugin, so while a tool waits for
//! the answer to its `mcp-rs/api/request`, the only messages expected are
//! that answer and notifications. When `notifications/cancelled` names the
//! tool call being handled, the plugin stops waiting and ends the call
//! without answering it (mcp-rs stops the plugin if it keeps waiting); the
//! late answer to the abandoned request is ignored when it arrives.

use std::io::{self, BufRead, Write};

use serde_json::{json, Value};

use crate::time;
use crate::tools::{self, Relay, RelayError, Settings, ToolError};

/// The method of the requests to mcp-rs (#841)
const REQUEST_METHOD: &str = "mcp-rs/api/request";

/// The MCP protocol versions this plugin speaks (newest first)
const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub struct Server<R, W> {
    reader: R,
    writer: W,
    settings: Settings,
    next_request_id: u64,
}

impl<R: BufRead, W: Write> Server<R, W> {
    pub fn new(reader: R, writer: W, settings: Settings) -> Self {
        Self {
            reader,
            writer,
            settings,
            next_request_id: 1,
        }
    }

    /// Answer messages until standard input ends
    pub fn run(mut self) -> io::Result<()> {
        while let Some(message) = self.read_message()? {
            self.handle(message)?;
        }
        Ok(())
    }

    /// The next JSON-RPC message, or `None` at the end of the input
    fn read_message(&mut self) -> io::Result<Option<Value>> {
        loop {
            let mut line = String::new();
            if self.reader.read_line(&mut line)? == 0 {
                return Ok(None);
            }
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<Value>(&line) {
                Ok(message) if message.is_object() => return Ok(Some(message)),
                // 行の中身は出さない（何が入っているか分からないため）
                _ => eprintln!("mcp-rs-mastodon: ignored a line that is not a JSON-RPC message"),
            }
        }
    }

    fn send(&mut self, message: &Value) -> io::Result<()> {
        serde_json::to_writer(&mut self.writer, message)?;
        self.writer.write_all(b"\n")?;
        self.writer.flush()
    }

    fn handle(&mut self, message: Value) -> io::Result<()> {
        // 応答（前の要求への遅れた答え等）と通知には、答えない
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            return Ok(());
        };
        let Some(id) = message.get("id").cloned() else {
            return Ok(());
        };
        let params = message.get("params").cloned().unwrap_or(json!({}));
        let reply = match method {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools::definitions(&self.settings) })),
            "tools/call" => match self.call_tool(&id, &params)? {
                Some(reply) => reply,
                // 取り消された呼び出しには答えない（MCPの決まり）
                None => return Ok(()),
            },
            _ => Err((-32601, "method not found".to_string())),
        };
        let message = match reply {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, message)) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": code, "message": message }
            }),
        };
        self.send(&message)
    }

    fn initialize(&mut self, params: &Value) -> Value {
        let version = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .filter(|v| PROTOCOL_VERSIONS.contains(v))
            .unwrap_or(PROTOCOL_VERSIONS[0]);
        // mcp-rsが知らせるサイト（環境変数と同じもの）
        if let Some(sites) = tools::sites_from_initialize(params) {
            self.settings.sites = sites;
        }
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": {} },
            "serverInfo": {
                "name": "mcp-rs-mastodon",
                "version": env!("CARGO_PKG_VERSION")
            }
        })
    }

    fn call_tool(
        &mut self,
        id: &Value,
        params: &Value,
    ) -> io::Result<Option<Result<Value, (i64, String)>>> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let args = params.get("arguments").cloned().unwrap_or(Value::Null);
        let mut relay = ServerRelay {
            server: self,
            call_id: id.clone(),
            io_error: None,
            cancelled: false,
        };
        let outcome = tools::call(&name, &args, &mut relay, time::now(), tools::REQUEST_BUDGET);
        if let Some(e) = relay.io_error {
            return Err(e);
        }
        if relay.cancelled {
            return Ok(None);
        }
        // 結果は文字列だけで返す（`structuredContent`にも入れると、同じ内容が
        // 2回入り、mcp-rsの`max_response_bytes`に早く届くため）
        Ok(Some(match outcome {
            Ok(result) => Ok(json!({
                "content": [{
                    "type": "text",
                    "text": serde_json::to_string_pretty(&result).unwrap_or_default()
                }],
                "isError": false
            })),
            Err(ToolError::Failed(message)) => Ok(json!({
                "content": [{ "type": "text", "text": message }],
                "isError": true
            })),
            Err(ToolError::Unknown(message)) => Err((-32602, message)),
        }))
    }
}

/// Sends the tool's requests to mcp-rs over the server's connection
struct ServerRelay<'a, R, W> {
    server: &'a mut Server<R, W>,
    /// The `id` of the `tools/call` being handled. mcp-rs relays only the
    /// requests that name it (`requestId`)
    call_id: Value,
    /// The connection failed: stop the plugin after the call
    io_error: Option<io::Error>,
    /// mcp-rs cancelled the call (`notifications/cancelled`): send no more
    /// requests, and do not answer the call
    cancelled: bool,
}

impl<R: BufRead, W: Write> Relay for ServerRelay<'_, R, W> {
    fn request(&mut self, mut params: Value) -> Result<Value, RelayError> {
        if self.io_error.is_some() {
            return Err("the connection to mcp-rs failed".to_string().into());
        }
        if self.cancelled {
            return Err("the tool call was cancelled".to_string().into());
        }
        match self.exchange(&mut params) {
            Ok(reply) => reply,
            Err(e) => {
                self.io_error = Some(e);
                Err("the connection to mcp-rs failed".to_string().into())
            }
        }
    }
}

impl<R: BufRead, W: Write> ServerRelay<'_, R, W> {
    fn exchange(&mut self, params: &mut Value) -> io::Result<Result<Value, RelayError>> {
        params["requestId"] = self.call_id.clone();
        let id = format!("api-{}", self.server.next_request_id);
        self.server.next_request_id += 1;
        self.server.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": REQUEST_METHOD,
            "params": params
        }))?;
        loop {
            let Some(message) = self.server.read_message()? else {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "standard input ended while waiting for mcp-rs",
                ));
            };
            // 通知（`jsonrpc`が"2.0"で`id`の無いもの）だけを取り消しとみなす
            // （PR #911のレビュー）
            if message.get("method") == Some(&json!("notifications/cancelled"))
                && message.get("jsonrpc") == Some(&json!("2.0"))
                && message.get("id").is_none()
                && message
                    .get("params")
                    .and_then(|params| params.get("requestId"))
                    == Some(&self.call_id)
            {
                // この呼び出しが取り消された。答えを待つのをやめる（遅れて
                // 届く答えは、`id`が合わないので読み捨てる）
                self.cancelled = true;
                return Ok(Err("the tool call was cancelled".to_string().into()));
            }
            if message.get("method").is_some() {
                // mcp-rsは1度に1つしか送らないので、ふつうは来ない。`ping`には
                // 答え、ほかの要求は断る（答えないと、相手が待ち続けるため）
                if let Some(other) = message.get("id").cloned() {
                    let reply = if message.get("method") == Some(&json!("ping")) {
                        json!({ "jsonrpc": "2.0", "id": other, "result": {} })
                    } else {
                        json!({
                            "jsonrpc": "2.0",
                            "id": other,
                            "error": { "code": -32603, "message": "busy with another request" }
                        })
                    };
                    self.server.send(&reply)?;
                }
                continue;
            }
            if message.get("id") != Some(&json!(id)) {
                continue;
            }
            if let Some(error) = message.get("error") {
                let text = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error")
                    .to_string();
                // サイトの答えの状態（受け取った後に本文を読めなかったとき）
                let status = error
                    .get("data")
                    .and_then(|data| data.get("status"))
                    .and_then(Value::as_u64);
                return Ok(Err(RelayError {
                    message: text,
                    status,
                }));
            }
            return Ok(Ok(message.get("result").cloned().unwrap_or(Value::Null)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        Settings::from_env(|_| None)
    }

    /// Feed `input` (one message per line) and return the messages written
    fn run(input: &[Value]) -> Vec<Value> {
        let input: String = input.iter().map(|m| format!("{m}\n")).collect();
        let mut output = Vec::new();
        Server::new(input.as_bytes(), &mut output, settings())
            .run()
            .unwrap();
        String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn test_initialize_and_list_tools() {
        let out = run(&[
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": { "experimental": { "mcp-rs/api": { "sites": ["social"] } } }
            }}),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/list" }),
        ]);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0]["result"]["protocolVersion"], "2025-06-18");
        let tools = out[1]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 5);
        assert_eq!(
            tools[0]["inputSchema"]["properties"]["site"]["enum"],
            json!(["social"])
        );
        assert_eq!(out[2]["error"]["code"], -32601);
    }

    #[test]
    fn test_unknown_protocol_version_gets_the_latest() {
        let out = run(&[
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "1999-01-01" } }),
        ]);
        assert_eq!(out[0]["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);
    }

    /// A tool call sends `mcp-rs/api/request` with the call's id, and answers
    /// with the result once mcp-rs answers
    #[test]
    fn test_tool_call_goes_through_mcp_rs() {
        let out = run(&[
            json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {
                "name": "get_post_reactions", "arguments": { "status_ids": ["123"] }
            }}),
            // 待つ間に届く通知と、ほかの要求
            json!({ "jsonrpc": "2.0", "method": "notifications/message", "params": {} }),
            json!({ "jsonrpc": "2.0", "id": 8, "method": "ping" }),
            json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/list" }),
            json!({ "jsonrpc": "2.0", "id": "api-1", "result": {
                "status": 200, "headers": {}, "body": { "id": "123", "favourites_count": 4 }
            }}),
        ]);
        assert_eq!(
            out[0],
            json!({ "jsonrpc": "2.0", "id": "api-1", "method": "mcp-rs/api/request",
                    "params": { "requestId": 7, "method": "GET", "path": "/api/v1/statuses/123" } })
        );
        assert_eq!(out[1], json!({ "jsonrpc": "2.0", "id": 8, "result": {} }));
        assert_eq!(out[2]["id"], 9);
        assert!(out[2].get("error").is_some());
        assert_eq!(out[3]["id"], 7);
        assert_eq!(out[3]["result"]["isError"], false);
        assert!(out[3]["result"].get("structuredContent").is_none());
        let text = out[3]["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(text).unwrap()["statuses"][0]["favourites"],
            4
        );
    }

    /// `notifications/cancelled`で、この呼び出しが取り消されたら、答えを
    /// 待つのをやめ、呼び出しに答えない。ほかの通知は読み捨て、遅れて届いた
    /// 答えも読み捨てる（#909）
    #[test]
    fn test_cancelled_call_stops_waiting() {
        let out = run(&[
            json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {
                "name": "get_post_reactions", "arguments": { "status_ids": ["123"] }
            }}),
            // ほかの呼び出しの取り消しと、ほかの通知は読み捨てる
            json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 6 } }),
            json!({ "jsonrpc": "2.0", "method": "notifications/message", "params": {} }),
            json!({ "jsonrpc": "2.0", "id": 8, "method": "ping" }),
            // 通知の形でないもの（`id`がある・`jsonrpc`が無い）は、取り消しと
            // みなさない（PR #911のレビュー）
            json!({ "jsonrpc": "2.0", "id": 99, "method": "notifications/cancelled", "params": { "requestId": 7 } }),
            json!({ "method": "notifications/cancelled", "params": { "requestId": 7 } }),
            json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 7, "reason": "user" } }),
            // 遅れて届いた答え
            json!({ "jsonrpc": "2.0", "id": "api-1", "result": {
                "status": 200, "headers": {}, "body": { "id": "123" }
            }}),
            json!({ "jsonrpc": "2.0", "id": 9, "method": "ping" }),
        ]);
        assert_eq!(out.len(), 4, "{out:?}");
        assert_eq!(out[0]["method"], REQUEST_METHOD);
        assert_eq!(out[1], json!({ "jsonrpc": "2.0", "id": 8, "result": {} }));
        assert_eq!(out[2]["id"], 99);
        assert!(out[2]["error"].is_object(), "{out:?}");
        assert_eq!(out[3], json!({ "jsonrpc": "2.0", "id": 9, "result": {} }));
    }

    #[test]
    fn test_refused_request_is_a_tool_error() {
        let out = run(&[
            json!({ "jsonrpc": "2.0", "id": "c1", "method": "tools/call", "params": {
                "name": "cancel_scheduled_post", "arguments": { "scheduled_id": "5" }
            }}),
            json!({ "jsonrpc": "2.0", "id": "api-1", "error": { "code": -32602, "message": "a read-only tool can only send GET" } }),
            json!({ "jsonrpc": "2.0", "id": "c2", "method": "tools/call", "params": { "name": "nope" } }),
        ]);
        assert_eq!(out[0]["params"]["requestId"], "c1");
        assert_eq!(out[1]["result"]["isError"], true);
        let text = out[1]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("read-only tool can only send GET"), "{text}");
        assert_eq!(out[2]["error"]["code"], -32602);
    }

    #[test]
    fn test_status_of_an_unread_answer_is_kept() {
        let out = run(&[
            json!({ "jsonrpc": "2.0", "id": "c1", "method": "tools/call", "params": {
                "name": "post_status", "arguments": { "status": "New article" }
            }}),
            json!({ "jsonrpc": "2.0", "id": "api-1", "error": {
                "code": -32603,
                "message": "could not read the response of the API site 'social'",
                "data": { "status": 200 }
            }}),
        ]);
        assert_eq!(out[1]["result"]["isError"], true);
        let text = out[1]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("200") && text.contains("was posted"),
            "{text}"
        );
    }

    #[test]
    fn test_input_ending_while_waiting_is_an_error() {
        let input = format!(
            "{}\n",
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
                "name": "get_scheduled_posts", "arguments": {}
            }})
        );
        let mut output = Vec::new();
        let result = Server::new(input.as_bytes(), &mut output, settings()).run();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn test_ignores_lines_that_are_not_json() {
        let input = "not json\n\n{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n";
        let mut output = Vec::new();
        Server::new(input.as_bytes(), &mut output, settings())
            .run()
            .unwrap();
        let reply: Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(reply["result"], json!({}));
    }
}
