# mcp-rs-woocommerce

An [mcp-rs](https://github.com/n-takatsu/mcp-rs) plugin for the WordPress plugin [WooCommerce](https://woocommerce.com/): it reads and changes the shop's products, their prices, sales and stock, through WooCommerce's REST API (`/wp-json/wc/v3`). It does not read or change orders or customers. It does not hold the site's password and does not connect to the site itself: mcp-rs adds the credentials of a site registered in `[handlers.wordpress]` and sends the requests (`wordpress_sites`, v0.32.0 and later), so WooCommerce's REST API keys are not needed.

Tools: `get_products`, `get_product`, `get_variations`, `get_product_categories`, `create_product`, `update_product` and `update_variation`.

```bash
cargo build --release --manifest-path plugins/woocommerce/Cargo.toml
cargo test --manifest-path plugins/woocommerce/Cargo.toml
```

How to set it up: "The WooCommerce plugin" in [the plugin documentation](https://n-takatsu.github.io/mcp-rs/docs/plugins/#the-woocommerce-plugin).
