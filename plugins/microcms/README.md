# mcp-rs-microcms

An [mcp-rs](https://github.com/n-takatsu/mcp-rs) plugin that lists, reads, drafts and edits [microCMS](https://microcms.io/) content. It does not hold the API key and does not connect to microCMS itself: mcp-rs adds the key stored with `mcp-rs api-site-keyring set` and sends the requests (`api_sites`, v0.33.0 and later).

Tools: `get_posts`, `get_post`, `create_post` (always a draft) and `update_post` (saved as a draft). It never publishes or deletes content.

```bash
cargo build --release --manifest-path plugins/microcms/Cargo.toml
cargo test --manifest-path plugins/microcms/Cargo.toml
```

How to set it up: "The microCMS plugin" in [the plugin documentation](https://n-takatsu.github.io/mcp-rs/docs/plugins/#the-microcms-plugin).
