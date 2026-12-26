//! An mcp-rs plugin that announces articles on Mastodon (#840).
//!
//! It is an MCP server over standard input and output. It does not hold the
//! Mastodon access token and does not connect to Mastodon itself: it sends
//! each request to mcp-rs as `mcp-rs/api/request`, and mcp-rs adds the token
//! stored with `mcp-rs api-site-keyring set` and sends it to the server named
//! in `[api_sites]` of the config file. See "Using another site's API without
//! giving the plugin its key" in the mcp-rs documentation.

mod server;
mod time;
mod tools;

use std::io::{self, BufWriter};

fn main() {
    let settings = tools::Settings::from_env(|name| std::env::var(name).ok());
    let stdin = io::stdin().lock();
    let stdout = BufWriter::new(io::stdout().lock());
    if let Err(e) = server::Server::new(stdin, stdout, settings).run() {
        // 標準エラーは、mcp-rsのログ・`mcp_rs_status`に出る
        eprintln!("mcp-rs-mastodon: {e}");
        std::process::exit(1);
    }
}
