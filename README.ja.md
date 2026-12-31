# <img src="website/assets/favicon.svg" alt="" width="36" height="36"> mcp-rs

AIに頼んで、WordPressのサイトを運営できます。mcp-rsは、ClaudeやGitHub CopilotなどのAIのクライアントから、サイトの作業をできるようにするMCP（Model Context Protocol）のサーバーです。必要なら、データベースも読めます。

> 📖 **[日本語](README.ja.md)** | **[English](README.md)**

[![Version](https://img.shields.io/badge/Version-v0.37.0-blue)](https://github.com/n-takatsu/mcp-rs/releases/tag/v0.37.0)
![Implementation](https://img.shields.io/badge/WordPress_Tools-37_Available-green)
![License](https://img.shields.io/badge/License-MIT%2FApache--2.0-green)

たとえば、こう頼めます。

- 「営業時間の変更のお知らせを下書きして、月曜の9時に予約投稿して」
- 「すべての記事の古い商品名を置き換えて。先に、どこが変わるか見せて」
- 「この下書きを公開する前に、リンク切れと、代替テキストの無い画像が無いか確かめて」

## 🚀 クイックスタート

HTTPSで公開しているWordPressのサイトと、その[アプリケーションパスワード](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#setting-up-application-passwords)（ユーザー → プロフィール）が要ります。データベースだけを使うなら、サイトは要りません。

**1. インストール**（Windows x64・macOS Apple Silicon・Linux x64）

```powershell
# Windows（Scoop）
scoop bucket add n-takatsu https://github.com/n-takatsu/scoop-bucket
scoop install n-takatsu/mcp-rs
```

```bash
# macOS・Linux（Homebrew）
brew install n-takatsu/tap/mcp-rs
```

パッケージマネージャーを使わない場合は、[インストールスクリプト](https://n-takatsu.github.io/mcp-rs/docs/guides/#install-script)・[Claude Desktopの拡張機能](https://n-takatsu.github.io/mcp-rs/docs/guides/#claude-desktop-extension)・[ほかの方法](https://n-takatsu.github.io/mcp-rs/docs/guides/#install)があります。

**2. セットアップ** いくつかの質問に答えます。接続を確かめ、Claude Desktop・Claude Code・GitHub Copilot（VS Code）に登録します。変える前には、1つずつ確かめます。

```bash
mcp-rs init
```

**3. 試す** AIのクライアントを再起動して、「最新の記事を一覧にして」と頼みます。うまく動かないときは、[確かめ方](https://n-takatsu.github.io/mcp-rs/docs/guides/#check)を見てください。`init`が設定したものを外すには、`mcp-rs uninstall`を動かします。

## ✨ 特長

投稿・固定ページ・メディア・コメント・カテゴリー・タグなど、WordPressの日常の作業を頼めます（[すべてのツール](https://n-takatsu.github.io/mcp-rs/docs/wordpress/)）。そのほかに、次の特長があります。

- **小さく、安全に直せる**: 記事全体を送らずに[1つのブロックだけ](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#blocks)を直せます。[多くの記事の置き換え](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#replace)は、変わる所を見てから実行できます
- **公開前に確かめられる**: [見出し・リンク・代替テキスト](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#post-structure)と、[SNSでの見え方](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#before-publishing)を確かめます
- **パスワードをファイルに書かない**: `mcp-rs init`が、OSの資格情報ストアに入れます（[ほかの方法](https://n-takatsu.github.io/mcp-rs/docs/guides/#credentials)）
- **必要なツールだけを見せる**: AIが選びやすいように、既定では23個です。メニュー・サイトの設定・表示の速さなどは、[設定で足せます](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#tool-groups)
- **複数のサイトも、WordPress以外も**: [複数のサイト](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#sites)、[データベース](https://n-takatsu.github.io/mcp-rs/docs/database/)（PostgreSQL・MySQL・MariaDB・SQLite・Redis・MongoDB。許さない限り、読むだけ）、[ほかのMCPサーバー](https://n-takatsu.github.io/mcp-rs/docs/plugins/)を、1つにまとめて使えます
- **サーバーとしても動かせる**: HTTPモードでは、[APIキーかOAuth 2.1の認証、呼び出し元ごとのツールの制限、TLS、監査ログ](https://n-takatsu.github.io/mcp-rs/docs/security/)を使えます

実際の例: デモサイトの[redring.jp](https://redring.jp/)は、mcp-rsで作り、更新しています。

![mcp-rsの構成: AIのクライアントがSTDIOかHTTPでつなぎ、mcp-rsが呼び出しを確かめて、WordPressのサイト・データベース・プラグインのツールを提供する](https://raw.githubusercontent.com/n-takatsu/mcp-rs/develop/website/assets/architecture.svg)

## 📚 ドキュメント

ドキュメントのサイトは英語です。

- [Getting Started](https://n-takatsu.github.io/mcp-rs/docs/guides/): 入れ方、設定ファイル、クライアントごとの設定、ログファイル
- [WordPress](https://n-takatsu.github.io/mcp-rs/docs/wordpress/)・[データベース](https://n-takatsu.github.io/mcp-rs/docs/database/)・[プラグイン](https://n-takatsu.github.io/mcp-rs/docs/plugins/)
- [セキュリティ](https://n-takatsu.github.io/mcp-rs/docs/security/)・[APIリファレンス](https://n-takatsu.github.io/mcp-rs/docs/api/)・[アーキテクチャ](https://n-takatsu.github.io/mcp-rs/docs/architecture/)・[Dockerガイド](./docs/DOCKER_GUIDE.md)
- 日本語: [Claude Desktopの設定](./project-docs/CLAUDE_DESKTOP_INTEGRATION.md)・[Claude Codeの設定](./project-docs/CLAUDE_CODE_INTEGRATION.md)

## 🤝 開発への参加

不具合の報告や提案は、[Issue](https://github.com/n-takatsu/mcp-rs/issues)へどうぞ。ビルドの方法と、変更の送り方は、[CONTRIBUTING.md](CONTRIBUTING.md)（英語）にあります。

## 📄 ライセンス

[MIT](LICENSE-MIT)か[Apache 2.0](LICENSE-APACHE)の、好きなほうを選べます。
