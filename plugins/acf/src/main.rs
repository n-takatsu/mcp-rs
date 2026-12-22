//! An mcp-rs plugin for the WordPress plugin Advanced Custom Fields (ACF) (#789).
//!
//! It is an MCP server over standard input and output. It does not hold the
//! site's password and does not connect to the site itself: it sends each
//! request to mcp-rs as `mcp-rs/wordpress/request`, and mcp-rs adds the
//! credentials of the site named in the plugin's `wordpress_sites` and sends
//! it to the site's REST API. See "Using a WordPress site registered in
//! mcp-rs" in the mcp-rs documentation.

mod server;
mod tools;

use std::io::{self, BufWriter};

fn main() {
    let settings = tools::Settings::from_env(|name| std::env::var(name).ok());
    let stdin = io::stdin().lock();
    let stdout = BufWriter::new(io::stdout().lock());
    if let Err(e) = server::Server::new(stdin, stdout, settings).run() {
        // 標準エラーは、mcp-rsのログ・`mcp_rs_status`に出る
        eprintln!("mcp-rs-acf: {e}");
        std::process::exit(1);
    }
}
