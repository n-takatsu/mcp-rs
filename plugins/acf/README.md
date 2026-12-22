# mcp-rs-acf

An [mcp-rs](https://github.com/n-takatsu/mcp-rs) plugin for the WordPress plugin [Advanced Custom Fields](https://www.advancedcustomfields.com/) (ACF): it reads and changes the custom fields of a post, page, custom post type item or term, through the `acf` that ACF (5.11 and later) adds to WordPress's REST API. It does not hold the site's password and does not connect to the site itself: mcp-rs adds the credentials of a site registered in `[handlers.wordpress]` and sends the requests (`wordpress_sites`, v0.32.0 and later).

Tools: `get_fields` and `update_fields`.

```bash
cargo build --release --manifest-path plugins/acf/Cargo.toml
cargo test --manifest-path plugins/acf/Cargo.toml
```

How to set it up: "The ACF plugin" in [the plugin documentation](https://n-takatsu.github.io/mcp-rs/docs/plugins/#the-acf-plugin).
