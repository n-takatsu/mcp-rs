# mcp-rs-redirection

An [mcp-rs](https://github.com/n-takatsu/mcp-rs) plugin for the WordPress plugin [Redirection](https://redirection.me/): it lists the redirects and their groups, adds a redirect (for example, a 301 from an article's old URL after its slug changed), and changes or turns off a redirect. It does not hold the site's password and does not connect to the site itself: mcp-rs adds the credentials of a site registered in `[handlers.wordpress]` and sends the requests (`wordpress_sites`, v0.32.0 and later).

Tools: `get_redirects`, `get_redirect_groups`, `create_redirect` and `update_redirect`. It does not delete redirects.

```bash
cargo build --release --manifest-path plugins/redirection/Cargo.toml
cargo test --manifest-path plugins/redirection/Cargo.toml
```

How to set it up: "The Redirection plugin" in [the plugin documentation](https://n-takatsu.github.io/mcp-rs/docs/plugins/#the-redirection-plugin).
