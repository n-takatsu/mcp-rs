//! An mcp-rs plugin for microCMS (#841).
//!
//! It is an MCP server over standard input and output. It does not hold the
//! microCMS API key and does not connect to microCMS itself: it sends each
//! request to mcp-rs as `mcp-rs/api/request`, and mcp-rs adds the key stored
//! with `mcp-rs api-site-keyring set` and sends it to the site named in
//! `[api_sites]` of the config file. See "Using another site's API without
//! giving the plugin its key" in the mcp-rs documentation.

mod server;
mod tools;

use std::io::{self, BufWriter};

fn main() {
    let settings = match tools::Settings::from_env(|name| std::env::var(name).ok()) {
        Ok(settings) => settings,
        Err(e) => {
            // 標準エラーは、mcp-rsのログ・`mcp_rs_status`に出る
            eprintln!("mcp-rs-microcms: {e}");
            std::process::exit(2);
        }
    };
    let stdin = io::stdin().lock();
    let stdout = BufWriter::new(io::stdout().lock());
    if let Err(e) = server::Server::new(stdin, stdout, settings).run() {
        eprintln!("mcp-rs-microcms: {e}");
        std::process::exit(1);
    }
}
