# mcp-rs-mastodon

An [mcp-rs](https://github.com/n-takatsu/mcp-rs) plugin that announces your articles on [Mastodon](https://joinmastodon.org/): it drafts, posts and schedules the announcement, lists and cancels scheduled posts, and reads the reactions (favourites, boosts, replies, quotes). It does not hold the access token and does not connect to Mastodon itself: mcp-rs adds the token stored with `mcp-rs api-site-keyring set` and sends the requests (`api_sites`, v0.33.0 and later).

Tools: `draft_post` (posts nothing; shows what would be posted), `post_status`, `get_scheduled_posts`, `cancel_scheduled_post` and `get_post_reactions`.

```bash
cargo build --release --manifest-path plugins/mastodon/Cargo.toml
cargo test --manifest-path plugins/mastodon/Cargo.toml
```

How to set it up: "The Mastodon plugin" in [the plugin documentation](https://n-takatsu.github.io/mcp-rs/docs/plugins/#the-mastodon-plugin).
