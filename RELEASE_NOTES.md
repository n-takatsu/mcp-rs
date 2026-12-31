# mcp-rs Release Notes

## Version History (0.01 Increment Versioning)

Our project follows a detailed 0.01 increment versioning strategy to provide granular tracking of development progress and feature implementation.

## 📝 v0.37.0 - 設定ファイルの版と、Windowsの起動とzbusの脆弱性の修正

**Release Date:** 2026-12-31
**Focus:** 設定ファイルに版を付け、古い書き方を新しくするコマンドを足す。Visual C++のランタイムが無いWindowsでも起動できるようにし、Linux等で使う部品`zbus`の脆弱性を直す。今の設定ファイルは、直さなくてもそのまま使える

### ⚠️ 互換性

- **環境変数`BIND_ADDR`・`MCP_STDIO`を読まない**（#658）: 今までも効果は無かった。
  HTTPモードで待ち受けるアドレスは、`[transport.http]`の`addr`・`port`に書く
- **ライブラリとして使う場合**: `ServerConfig`の`bind_addr`・`stdio`を無くし、
  `StatusInfo`に`config_notice`を足した

### 🔒 セキュリティ

- **zbusを6.10.0に上げる**（RUSTSEC-2026-0740、#969）: Linuxと、FreeBSD等の
  そのほかのUnix（macOSを除く）で、OSの資格情報ストア（Secret Service）を使う
  とき、同じPCの別のプログラムが送ったメッセージで、D-Busの接続が切れたり、
  メモリーを大量に使ったりすることがあった。該当するなら、更新する。Windowsと
  macOSのmcp-rsには、この部品は入っていない

### ⚙️ 設定

- **`mcp-rs config migrate`**（#658）: 設定ファイルの古い書き方を、新しい書き方
  （版2）にする。控えを残し、`--dry-run`なら、何が変わるかを表示するだけ。
  古い書き方が残っていれば、ログ・`mcp-rs check`・`mcp_rs_status`で知らせる。
  mcp-rsが設定ファイルを自分から書き換えることはない

### 🔧 修正

- **Visual C++のランタイムが無いWindowsで起動できない不具合を直した**（#964）:
  「Visual C++ 再頒布可能パッケージ」を別に入れなくてよい
- **HTTPモードで、期限の直前に監査ログを待って、ツールの結果の代わりに408が
  返ることがある不具合を直した**（#945）
- **リンクの確認で、`&copy;`等を含むURLを、違うURLとして確かめる不具合を直した**
  （#945）

詳しくは[CHANGELOG](CHANGELOG.md)を参照。

## 📝 v0.36.0 - wingetで配る準備とzbusの脆弱性の修正

**Release Date:** 2026-12-28
**Focus:** Linuxで使う部品`zbus`の脆弱性を直し、wingetで配る準備をする。設定の変更は要らない

### ⚠️ 互換性

- **ライブラリとして使う場合**: 列挙型`update_check::InstallMethod`に`Winget`を足した。
  `match`ですべての値を書いているコードには、この値を足す

### 🔒 セキュリティ

- **zbusを6.9.0に上げる**（RUSTSEC-2026-0724、#959）: Linuxで、OSの資格情報ストア
  （Secret Service）を使うとき、同じPCの別のプログラムが送ったメッセージで、
  D-Busの接続が切れることがあった。Linuxで資格情報ストアを使っているなら、
  更新する。WindowsとmacOSのmcp-rsには、この部品は入っていない
- この修正のため、資格情報ストアを読み書きする部品を`keyring`から`keyring-core`に
  替えた。保存先は同じで、保存してある資格情報はそのまま使える

### 📦 導入

- **wingetで配る準備**（#634）: リリースに、winget用のzip
  （`mcp-rs-<版>-x86_64-pc-windows-msvc-winget.zip`）を付ける。wingetで入れた
  mcp-rsを見分けて、更新しても変わらないパスを登録し、wingetのコマンドを示す。
  wingetへの申請はこのリリースの後に行うので、まだ`winget install`では入らない
- **新しい版が出た直後に、インストールのスクリプトが404で失敗する不具合を直した**
  （#955）: すべてのファイルを付けてからリリースを公開する

詳しくは[CHANGELOG](CHANGELOG.md)を参照。

## 📝 v0.35.0 - ツールの数を絞る

**Release Date:** 2026-12-27
**Focus:** AIがツールを選びやすくなるよう、既定で一覧に出すツールを38個から23個に減らす。使う人だけが要るWordPressのツールは、設定の`tool_groups`で足す。v0.34.0で予告した、古いツール名24個をなくす

### ⚠️ 互換性（更新の前に確かめる）

- **使う人だけが要るWordPressのツールが、既定では一覧に出なくなる**（#949。
  互換性の無い変更）: 下のツールを使っているなら、`[handlers.wordpress]`に
  まとまりの名前を足し、mcp-rsを起動し直す。例:
  `tool_groups = ["menus", "settings"]`。すべて出すなら`tool_groups = ["all"]`

  | まとまり | ツール |
  |---|---|
  | `menus` | `get_menus`・`create_menu_item`・`update_menu_item` |
  | `blocks` | `get_reusable_blocks`・`create_reusable_block`・`get_block_patterns` |
  | `links_and_speed` | `check_external_links`・`measure_page_speed` |
  | `settings` | `get_settings`・`update_settings` |
  | `abilities` | `get_abilities`・`get_ability_result`（設定に`abilities`があれば、書かなくても出る） |

  `run_ability`は設定の`abilities`、`get_rest_data`と`run_rest_request`は
  `rest_namespaces`があるときだけ出る。どれも、設定が無ければこれまでも
  使えなかった
- **v0.34.0で一覧から外した、WordPressの古いツール名24個をなくした**（#951。
  互換性の無い変更）: `delete_post`・`get_plugins`・`get_media_item`・
  `set_front_page`等。呼ぶと、WordPressに何も送らず、代わりのツールと使い方を
  書いたエラーを返す。プロンプト・スクリプトに残っていれば、新しい名前に
  替える。対応の表は
  [WordPressの文書](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#tools-merged-in-v0340)にある
- **HTTPモードのAPIキー・アクセストークンの`tools`**: 古い名前だけを書いたキーでは、
  そのツールを使えなくなる。更新したら`mcp-rs check`を実行すると、残っている
  古い名前と、一覧に出していないツールの名前を警告する
- **ライブラリとして使う場合**: `WordPressConfig`に`tool_groups`を足し、
  トレイト`McpHandler`の`renamed_tool`をなくした

### 🧰 ツールの一覧

- **設定する場所**（#949）: 複数のサイトでは、サイトごとにも書ける。Claude Desktopの
  拡張機能では、設定の「More tools」の欄に書く
- **一覧に無いツールを頼んだとき**（#949）: AIには、足す設定を書いたエラーが返る。
  `mcp_rs_status`と`mcp-rs check`も、出していないまとまりを示す
- READMEと文書のツールの数を、クライアントに見える数（`mcp_rs_status`を含めて
  23個）にそろえた

詳しくは[CHANGELOG](CHANGELOG.md)を参照。

## 📝 v0.34.0 - プラグイン

**Release Date:** 2026-12-26
**Focus:** WordPressのプラグイン（Redirection・ACF・WooCommerce）とMastodonを扱う、mcp-rsのプラグインを足し、実行ファイルをリリースに付ける。プラグインを信頼度で分け、確かめられないプラグインには、サイトの変更を既定で許さない。WordPressのツールを57個から37個にまとめ、v0.33.0で予告した古い名前をなくす。v0.32.0とv0.33.0からの変更のレビューの指摘も直す

### ⚠️ 互換性（更新の前に確かめる）

- **未検証のプラグインは、サイトを読むだけになる**（#844。互換性の無い変更）:
  信頼度が未検証のプラグインには、`wordpress_sites`・`api_sites`のサイトへ`GET`
  だけを送らせる。作る・変える・消すプラグイン（v0.33.0で足したmicroCMSの
  プラグインも）を使っているなら、下の「リリースのプラグインと信頼の一覧」の
  とおりに公式として動かすか、その`[[plugins]]`に`allow_site_writes = true`を
  書く。一覧を置かなければ、すべてのプラグインが未検証になる
- **v0.33.0で一覧から外した、WordPressの古いツール名16個をなくした**（#914。
  互換性の無い変更）: `create_advanced_post`・`get_categories`・`get_pages`等。
  呼ぶと、WordPressに何も送らず、代わりのツールを書いたエラーを返す。対応の
  表は[WordPressの文書](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#tools-renamed-in-v0330)にある
- **WordPressのツールの名前をさらにまとめた**（#926。互換性の無い変更）:
  `delete_post`・`get_media_item`・`get_site_health`・`update_comment`等、24個を
  一覧から外した。v0.34.0のあいだは古い名前でも前の版の引数で動き、結果に
  新しい使い方を書き添える。次の版でなくなるので、プロンプト・スクリプト・
  APIキーの`tools`を新しい名前に替える。対応の表は
  [WordPressの文書](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#tools-merged-in-v0340)にある
- **HTTPモードのAPIキー・アクセストークンの`tools`**（#914・#926）: 残っている
  古い名前は、`mcp-rs check`が代わりの名前と合わせて警告する。まとめたツールは、
  できることが増えている。`delete_item`を許したキーは、投稿・コメント・メディア・
  カテゴリーやタグ・メニューの項目のどれも消せる。`get_post`・`get_revisions`・
  `get_media`・`get_menus`を許していたキーは、まとめた分も読める。
  プロンプト`announce_post`には`check_post`、リソース`wordpress://media/{id}`には
  `get_media`が要る
- **`mcp-rs plugin add`**（#844）: 未検証のプラグインを足すかの確認の既定を
  「足さない」にした
- **ライブラリとして使う場合**: `HttpConfig`に`response_timeout_secs`、
  `HttpTransportConfig`に`response_timeout_seconds`を足した。`StatusInfo`と、
  トレイト`McpHandler`の変更は、CHANGELOGにある

### 🔌 プラグイン

- **リリースのプラグインと信頼の一覧**（#844）: リリースに、5つのプラグイン
  （microCMS・Mastodon・Redirection・ACF・WooCommerce）の実行ファイル
  （Windows・macOS（Apple silicon）・Linux）と、mcp-rsの鍵で署名した一覧
  （`plugin-trust.json`・`plugin-trust.json.sig`）を付けた。一覧の2つのファイルを
  `~/.config/mcp-rs`に置き、同じリリースの実行ファイルのパスを`command`に書くと、
  公式のプラグインになり、`allow_site_writes`は要らない。手順は
  [プラグインの文書](https://n-takatsu.github.io/mcp-rs/docs/plugins/#trust-levels)にある
- **信頼度の表示**（#844）: 公式・コミュニティ・未検証を、`mcp-rs plugin list`・
  `plugin ui`・`mcp-rs check`・`mcp_rs_status`・起動のログに出す
- **Redirection**（#789）: リダイレクトを読み、足し、変える。記事のスラッグを
  変えたときに、古いURLから張れる。削除はしない
- **ACF（Advanced Custom Fields）**（#789）: カスタムフィールドを読み、変える
- **WooCommerce**（#789）: 商品・価格・在庫を読み、変える。商品は下書きで足す。
  注文と顧客は扱わない
- **Mastodon**（#840）: 記事の公開を告知する。投稿の前の確認・予約投稿・反応の
  数の取得

Redirection・ACF・WooCommerceのプラグインは、本体に登録したサイトを、
パスワードを持たずに使う。

### 📝 WordPress

- **ほかのサイトへのリンクの確認**（#895）: `check_external_links`が、公開した
  記事の切れたリンクと、転送されるリンクを、記事ごとに報告する
- **テーマ・CSSの変更を手元で試す**（#839）: 手元の機械で動かす、使い捨ての
  WordPressを`http://`で登録でき、`get_debug_log`でPHPのエラーを読める。
  パスワード等らしい部分は、伏せてから返す（すべてを見つけられるとは
  限らない）。mcp-rsは、使い捨てのWordPressを起動しない
- **長い一括処理**（#916）: HTTPモードで要求の上限が近づくと、次の項目を始めずに
  止め、そこまでの結果と残りを返す。上限は`[transport.http]`の
  `response_timeout_seconds`で変えられる

### 🔧 レビューの指摘とセキュリティ

- **v0.32.0からv0.33.0までの変更のレビュー**（#910）: 監査ログに確かめていない
  値を残さない、結果を実際に保存されたものに合わせる、ブロックの読み取り等
- **v0.33.0からの変更のレビュー**（#943・#944。#946で直した）: `get_debug_log`で
  複数行の秘密の値が残る、監査ログに応答の値が残る等
- **`ammonia`**: RUSTSEC-2026-0716の修正版4.1.11に上げた。mcp-rsの使い方は、
  この脆弱性の条件に当たらない

詳しくは[CHANGELOG](CHANGELOG.md)を参照。

## 📝 v0.33.0 - WordPressの強化

**Release Date:** 2026-12-16
**Focus:** WordPressの道具を広げ、整理する。記事をMarkdownで書く・ブロック単位で直す・まとめて置き換える・サイトの間で写す道具、公開の前の確認・SEO・表示の速さ・サイトの運用の道具、プラグインのREST APIとAbilities APIを使う道具を足し、同じことをするツールは1つにまとめる。プラグインに、WordPress以外のサイトのAPIを、APIキーを渡さずに使わせる。v0.32.0からの変更のレビューの指摘も直す

### ⚠️ 互換性（更新の前に確かめる）

- **プラグインの`env`の`${VAR}`を使えなくした**（#866。互換性の無い変更）:
  値に`${...}`があるプラグインは起動しない。更新の前に`env`を確かめ、APIキーは
  `env`から消して`mcp-rs plugin keyring set <name>`で資格情報ストアへ入れ、
  秘密でない値は値そのものを書く。更新した後は、`mcp-rs check`と
  `mcp_rs_status`が、どの変数かを示す。WordPress・`[database]`・HTTPの
  APIキーの`${VAR}`は、今までどおり使える
- **WordPressのツールの名前**（#795・#876）: 似たツールをまとめ、16個の古い
  名前（`create_advanced_post`・`get_categories`・`get_pages`等）を一覧から
  外した。v0.33.0のあいだは古い名前でも動き、結果に新しい名前を書き添える。
  次の版でなくなるので、プロンプト・スクリプト・APIキーの`tools`を新しい
  名前に替える。対応の表は[WordPressの文書](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#tools-renamed-in-v0330)にある
- **HTTPモードのAPIキー・アクセストークンの`tools`**（#795・#876）: まとめた
  ツールは、できることが増えている。`create_post`を許したキーは、固定ページの
  作成・予約投稿等もできる。`get_posts`は固定ページ、`get_terms`等はどの
  タクソノミーにも使える。`set_front_page`は、トップページを最新の投稿にも
  できる。公開させたくないときは、WordPressのユーザーを寄稿者にする。
  プロンプト`draft_post`には`create_post`と`get_terms`、リソース
  `wordpress://categories`・`wordpress://tags`には`get_terms`が要る
- **ログの分け方の既定**（`[server.log_module] separation`。#898）: 単一
  ファイルにした。書き先は今までと同じで、起動のたびに出ていたWARNが
  出なくなる
- **ログの`target`**（#858・#867）: ファイルを分けたので、
  `mcp_rs::handlers::wordpress::client`等になる。`target`で絞り込んでいる
  場合は、`mcp_rs::handlers::wordpress`で始まるものを選ぶ
- **プラグインのWordPressの中継**: WooCommerceの顧客
  （`/wp-json/wc/<版>/customers`）への`GET`以外を断る（顧客のパスワードを
  変えて、中継を通らずに入れるようになるため）
- **プラグインの標準エラー**（#909）: 資格情報ストアの値は、短くても伏せる。
  `args`の秘密らしい値（`--token=...`の`=`の後ろ、`--api-key`等の次の引数）も、
  6文字以上なら伏せる（短い値は伏せないので、秘密は資格情報ストアに入れる）
- **ライブラリとして使う場合**: `plugin_proxy::PluginWordPressSites`を
  `plugin_proxy::PluginSites`に替えた（WordPressのサイトと`api_sites`を
  合わせて持つ）。`start_plugins_until`等は、これを受け取る。`serde_json`の
  下限を1.0.157に上げた

### ✍️ 記事を書く・直す

- **Markdownで書く**（#835・#875）: `create_post`・`update_post`・
  `update_post_block`に`content_format: "markdown"`を渡すと、ブロックエディター
  と同じ形のブロックに変える。画像は、メディアライブラリの画像と結び付ける
- **ブロック単位で直す**（#812）: `get_post_blocks`で番号と版を読み、
  `update_post_block`で1つだけ差し替え・足し・消す
- **2つの版の差分**（#811）: `compare_revisions`
- **まとめて置き換える**（#837）: `replace_in_posts`。既定は確かめるだけで、
  置き換えるときは、渡した記事（IDと版）を1回に50件まで置き換える。確かめた
  後に変わった記事は飛ばす。ただし、版を確かめてから保存するまでの短い間
  （別々の要求）に別の人が保存した変更は見分けられず、上書きすることがある。
  確かめた記事だけを渡しているかは見分けないので、渡す記事は呼ぶ側で選ぶ
- **画像の縮小とWebP**（#834）: `upload_media`の`max_width`・`max_height`・
  `convert_to`・`quality`
- **サイトの間で写す**（#813）: `copy_post_between_sites`（サイトが2つ以上の
  とき）。画像・カテゴリー・タグも写し、既定は下書き。パスワードで保護した
  記事は写さない

### 🔍 公開の前の確認・SEO・表示の速さ

- **公開の前**（#836）: 下書きのプレビューのURL、`check_social_preview`（SNSで
  出る題・説明・画像）、告知文を書くプロンプト`announce_post`
- **SEO**（#783）: `check_post_structure`（見出し・サイトの中の切れたリンク・
  altの無い画像）、`get_media`の`missing_alt`、`get_posts`の更新日での絞り込み
- **表示の速さ**（#838）: `measure_page_speed`（Google PageSpeed Insights）。
  公開したページのURLをGoogleへ送る。APIキーは任意で、資格情報ストアに入れる

### 🧰 サイトの運用

- **小さな道具**（#814）: コメントの一括処理（`update_comments`）、サイトヘルス
  （`get_site_health`）、使われていないメディアの候補（`get_unused_media`）、
  投稿者（`get_users`）、Markdownの書き出し（`get_post_markdown`）
- **WordPress本体の機能**（#786）: サイト内検索、プラグインとテーマの一覧、
  再利用ブロック、ブロックパターン、ナビゲーションメニューの項目
- **Abilities API**（#885。WordPress 6.9から）: `get_abilities`・
  `get_ability_result`・`run_ability`。Yoast SEOのSEOタイトル等も読み書き
  できる。データを変えるabilityは、設定の`abilities`で許したものだけ
- **プラグインのREST API**（#788）: `get_rest_data`・`run_rest_request`。設定の
  `rest_namespaces`で許した名前空間とメソッドだけ。既定は何も使わない

### 🔌 プラグイン

- **WordPress以外のサイトのAPI**（#841）: `[api_sites.<名前>]`と`[[plugins]]`の
  `api_sites`で、APIキーを渡さずに使わせる。キーは`mcp-rs api-site-keyring set`で
  OSの資格情報ストアに入れ、本体が要求に付けて送る
- **microCMSのプラグイン**（#841）: 上の仕組みを使い、microCMSのコンテンツを
  読み、下書きで作る・変える。リリースのファイルには入らないので、
  `plugins/microcms`をビルドして使う
- **止まった理由**（#897）: 終了コードと標準エラーの最後の行を、ログと
  `mcp_rs_status`に出す。起動できなかったプラグインがあれば、MCP
  クライアントに知らせる
- **`mcp-rs check`**（#866）: `env`に直接書いたAPIキーらしい値を警告する

### 🔧 レビューの指摘とセキュリティ

- **v0.32.0からの変更のレビュー**（#907・#908。#909で直した）: WebPへの変換の
  失敗でmcp-rs全体が止まる、保護した記事を写す、監査ログ・標準エラーに値が
  残る等
- **`serde_json`**: RUSTSEC-2026-0650（信頼できない入力で、スタックが溢れうる）と
  RUSTSEC-2026-0649の修正版1.0.157に上げた

### 🛠️ 開発

- `src/handlers/wordpress.rs`（#858）と`src/plugin_proxy/mod.rs`（#867）を、
  役割ごとのファイルに分けた（処理は変えない）
- CIで、`plugins/`のパッケージも確かめる

詳しくは[CHANGELOG](CHANGELOG.md)を参照。

## 🔌 v0.32.0 - プラグイン

**Release Date:** 2026-12-01
**Focus:** MCPのサーバーを、mcp-rsのプラグインとして探して入れ、管理しやすくする（`mcp-rs plugin`・ブラウザの画面・MCP Registry）。プラグインのAPIキーをOSの資格情報ストアから渡し、コンテナ・Kubernetesのプラグインの外への通信を、許可した行き先にだけ絞る。プラグインに、本体に登録したWordPressのサイトを、パスワードを渡さずに使わせる。動いている間に`[[plugins]]`の変更を反映する。v0.31.0からの変更のレビューの指摘も直す

### ⚠️ 互換性（更新の前に確かめる）

今までの設定は、そのまま使える。次の点で、動きが変わる。

- **動いている間の`[[plugins]]`の反映**（#849）: mcp-rsは、数秒ごとに設定
  ファイルを確かめ、`[[plugins]]`の変更（足す・止める・消す・設定を変える）を、
  再起動せずに反映する。設定ファイルを書ける人は、再起動しなくてもプラグイン
  （プログラム）を起動できるようになる。設定ファイルは本人だけが書けるように
  しておく。止めるには`[server] reload_plugins = false`
- **ツールの一覧**（#849）: `initialize`で`tools.listChanged`を`true`にし、
  STDIOモードでは、一覧が変わると`notifications/tools/list_changed`を送る。
  HTTPモードの一覧の`ttlMs`は、5分から1分にした
- **`docker_command`・`kubectl_command`の相対パス**: `./bin/docker`のように
  区切りを含む相対パスは、`command`と同じく、設定ファイルのフォルダを基準に
  する（今までは、mcp-rsを起動したフォルダ）。名前だけ（`podman`等）は、
  今までどおり`PATH`から探す
- **プラグインの標準エラー**（#861）: mcp-rsのログに書くとき、プラグインに
  渡した値（`env`と`keyring`の値。6文字以上）を`***`にする。8KBを超える
  行は、中身を書かない（書かなかったことだけを書く）
- **`mcp-rs database-keyring set`**（#861）: 「`[database]`を変えるか」は、
  パスワードを入れる前に聞く。質問の間に設定ファイルが変わっていれば、
  パスワードも入れない
- **ライブラリとして使う場合**: ハンドラーの一覧を、動いている間に入れ替え
  られるようにした（`mcp::HandlerRegistry`、`McpServer::registry`）。
  `RequestDispatcher`は、作った後に足した・外したハンドラーも使う。
  `plugin_proxy::start_plugins_until`（#775で足した）は、プラグインに使わせる
  WordPressのサイト（`PluginWordPressSites`）を受け取る

### 🔌 プラグインを探して入れ、管理する（#616）

- **`mcp-rs plugin`**: `list`・`enable`・`disable`・`remove`で、設定ファイルの
  `[[plugins]]`を管理する（コメントを残し、前のファイルを控えに残す）。
  `search`は、MCPの公式のレジストリ（MCP Registry）から探す
- **`mcp-rs plugin add <サーバーの名前>`**: MCP Registryのサーバーを
  `[[plugins]]`に書き足す
  - Dockerのイメージがあれば、コンテナで動かし、イメージをダイジェストで
    固定する。外への通信は、要るかと行き先を聞いて、許可リスト（下）にする
  - npm・PyPIのパッケージは、隔離されない子プロセスになることを示して、
    はっきり確かめてから書く。版は固定し、ちょうど決まらない版・既定と
    違うレジストリは断る
  - 秘密の値（APIキー等）は設定ファイルに書かず、OSの資格情報ストアに入れる
  - レジストリの中身は誰でも書けるので、起動するプログラムの動きを変える
    環境変数・`docker run`の引数・`${...}`の値は書かずに知らせる
- **`mcp-rs plugin ui`**: 手元のブラウザの画面で、一覧・有効・無効・削除と、
  MCP Registryを探して入れることができる。`127.0.0.1`だけで待ち受け、1回だけ
  使えるURLとセッションのトークン、`Host`・オリジンの確かめ、CSPで、ほかの
  サイトから操作されないように守る
- **APIキーをOSの資格情報ストアから渡す**: `[[plugins]]`に`keyring = "<名前>"`
  と書くと、その項目の環境変数を渡す。`mcp-rs plugin keyring set`で入れる。
  項目は、入れたときのプラグインの設定（何を、どこで、どう動かすか）に
  結び付き、別のものを動かす設定には渡さない

### 🛡️ 外への通信を、許可した行き先にだけ絞る（#615・#830）

- コンテナのプラグインに`network = "allowlist"`と`allowed_hosts`
  （`["api.example.com:443"]`、`*.example.com:443`も可）を足した。プラグインは
  外に出られないネットワークに入り、許可した行き先にだけ、mcp-rsの中継の
  プロキシ（`mcp-rs egress-proxy`、mcp-rsのDockerイメージで動く）を通して
  つながる。今までは、通信は無し（`none`）か全部（`bridge`）だった
- Kubernetesのプラグインでも使える（プロキシは別のPodで動き、NetworkPolicyで
  プラグインの送信をプロキシにだけ許す）
- 守るのは行き先の名前とポート。許した行き先そのものへの持ち出しや、
  プロンプトインジェクションは防げない
- Docker 28以降が要る（内部のネットワークの出入り口を切り離すため。古い
  エンジン・Podmanでは起動しない。`allow_unisolated_gateway = true`で、
  警告して起動する）

### 📝 プラグインに、本体のWordPressのサイトを使わせる（#787）

- `[[plugins]]`に`wordpress_sites = ["shop"]`と書くと、プラグインは、ツールの
  呼び出しの最中に`mcp-rs/wordpress/request`を本体に送り、本体が資格情報を
  付けて、そのサイトのREST API（`/wp-json/`の下）へ送る。WooCommerce等の
  ツールを、本体に入れずにプラグインで足せる
- サイトのユーザー名・アプリケーションパスワードは、プラグインに渡さない。
  サイトのURLも設定としては渡さない（サイトの応答の`link`ヘッダー・本文の
  リンクには出る）。プラグインの通信を開けずに済む
- 使えるのは、書いたサイトのHTTPSの`/wp-json/`の下だけ。転送は追わない。
  要求は属する呼び出し（`requestId`）に結び付け、1回ずつ監査ログに残す。
  「読み取りだけ」の印のツールからは`GET`だけを送る
- プラグインを作る人向けの要求と答えの形は、プラグインの文書に書いた

### 🔄 そのほかのプラグインの変更

- **動いたままの反映**（#849）: 上の「互換性」を参照
- **取り消しを伝える**（#766）: STDIOで取り消したプラグインのツールの呼び出しを、
  プラグインにも`notifications/cancelled`で伝え、応答を待たずに終える
- **起動の途中の終了**（#775）: プラグインの起動の途中で終了の合図を受けたら、
  起動を待たずにやめ、コンテナ・Job等を片付けて終わる
- **文書**: MCPのサーバーをmcp-rsのプラグインとして足す意味（監査ログ・
  回数の制限・隔離・通信の許可リスト・資格情報ストア）と、知らないプラグインを
  使うときの案内を書いた

### 🔧 v0.31.0からの変更のレビューの指摘（#857）

- **#859**: WordPressへの中継で、`query`の`_method`（WordPressがメソッドを
  上書きする）等を断り、GETだけの制限を抜けられないようにした。要求を
  親の呼び出しに結び付けた
- **#860**: 後片付けのコマンドに期限を付けた。Kubernetesのコンテナの状態を
  名前で選ぶ。中継のプロキシで、無通信のトンネルを閉じる
- **#861**: プラグインの標準エラーの秘密の値を伏せる。`plugin keyring set`・
  `database-keyring set`を同時に動かしたときに、別の実行が入れた値を
  消さない

### 🔧 このリリースのPRのレビューの指摘（#865）

v0.32.0のリリースのPR（#865）のレビュー（CodeRabbit）の指摘を直した。主なもの:

- **WordPressへの中継**: 送る前に呼び出しが取り消されたら、送らない。
  `query`の`rest_route`（送り先のルートを変える）と、`application-passwords`の
  あるパス・ユーザーを変える要求（`/wp-json/wp/v2/users`への`GET`以外）・
  バッチのAPI（サイトに入れる新しいパスワードを作ったり、パスワードを変えたり
  して、プラグインが中継を通らずに入れるようになる）を断る。`query`の配列は、WordPressにすべての値が届く
  `name[]=`の形で送る
- **`mcp-rs plugin keyring set`**: 質問の間に設定ファイルが変わっていたら、
  保存しない。`wordpress_sites`のあるプラグインの`MCP_RS_WORDPRESS_SITES`を、
  値を聞く前に断る
- そのほか、中継のプロキシのヘッダーの大きさと接続の期限、設定ファイルを
  読めないときのログ、後片付け・`uninstall`の案内、文書

### 🛠️ 開発

- Claude CodeがPRを作るときの決まり（`.claude/CLAUDE.md`）と、CodeRabbitの
  設定（`.coderabbit.yaml`）を足した（#833）。`CONTRIBUTING.md`を今の
  進め方に書き直した

詳しくは[CHANGELOG](CHANGELOG.md)を参照。

## 🗄️ v0.31.0 - データベース

**Release Date:** 2026-11-28
**Focus:** `[database]`で、SQLite・Redis・MongoDBを使えるようにし、SELECTの実行計画を返す`explain_query`を足す。ライブラリとして使う場合の、データベースのコード（列の暗号化・ゼロトラスト・マイクロセグメンテーション・MySQL）のレビューの指摘を直す（列の暗号化は外した）。v0.30.0からの変更のレビューの指摘と、`upload_media`のエラーの案内（WordPress）も直す。ライブラリとして使う場合は、互換性の無い変更があるので、更新の前に「互換性」を確かめる

### ⚠️ 互換性（更新の前に確かめる）

mcp-rsの実行ファイル（`[database]`の設定）で使っていた設定は、そのまま
使える。次のうち、「ライブラリとして使う場合」と書いたものは、mcp-rsの
実行ファイルの動きを変えない。

- **カスタム投稿タイプの`/wp/v2`の外のタクソノミー**（#785）:
  `categories`・`tags`・`terms`の項目のIDを、その名前空間の一覧で確かめて
  から送る。無いIDがあるとき、確かめられないとき（一覧が読めない、同じ
  `rest_base`のタクソノミーが2つ以上ある等）は、送らずに断る（以前は
  確かめずに送り、WordPressがそのIDを飛ばして、今の項目を外しえた）。
  空の配列での全部外しは、今までどおり送る
- **`mcp-rs init`**（#785）: 今の設定ファイルを置き換えると答えた後、
  質問の間に別のところで設定ファイルが変わった（か、無かったファイルが
  作られた）ら、書かずに止める。もう一度`init`を実行する
- **ライブラリとして使う場合: マイクロセグメンテーションの許可のリソース**
  （#609）: `with_micro_segmentation`の許可を、`execute_command`にも
  かける。書き込む表には`write`（`DELETE`は`delete`）、文の中で読む表には
  `read`が要る（`REPLACE INTO`等は`delete`も）。表の名前は、比べる前に
  そろえるので、**許可のリソースを大文字まじりで書いていた場合は、次の
  ように書き直す**。許可のリソースの側は、書いたとおりに比べる。小文字に
  するのはASCIIの文字（A〜Z）だけで、ほかの文字はそのまま（SQLiteの
  `ÄNotes`は`Änotes`。#825）
  - PostgreSQL: 引用符なしで使う表は小文字にする（`public.Users`は
    `public.users`。`database:pg:Users`は`database:pg:users`）。
    `"Users"`のように引用符で囲んで使う表は、そのまま（`public."Users"`は
    小文字にしない。リソースは`Users`）
  - SQLite: 引用符で囲んだ名前も含めて、すべてのASCIIの文字を小文字にする
    （`database:sqlite:Notes`は`database:sqlite:notes`）
  - 書き直さないと、SQLに合わなくなり、断る側になる（読めるはずの表が
    読めない）
  - 表の名前を確かに拾えない書き方は、`execute_query`でも断る:
    `TABLE name`、引用符の中に`.`のある名前（`"public.users"`）、表を
    文字列で読むPostgreSQLの関数（`query_to_xml`・`crosstab`等）
- **ライブラリとして使う場合: ゼロトラストの既定のポリシー**（#768）:
  `MicroSegmentation::default()`・`setup_default_policies()`の`user`の
  ポリシーが、引数の取り違えで、すべてのリソース（`*`）を読めた。今は
  `/api/public/*`だけ。既定のポリシーに頼って`user`にほかのリソースを
  読ませていた場合は、ポリシーを足す
- **ライブラリとして使う場合: 列の暗号化を外した**（#768）:
  `handlers::database::column_encryption`・`column_encryption_rbac`、
  `DatabaseHandler::with_column_encryption`、`column_provenance`の
  `resolve_column_provenance`等、HSM（`security::hsm`、Cargoの機能`hsm`、
  `cryptoki`）、その表のマイグレーションを外した。鍵の管理に13件の指摘が
  あり、直すには作り直しが要るため。`DatabaseHandler::execute_query_as`は
  残る。列を伏せる・復号する処理に頼っていた場合は、呼び出しを消すだけでは
  足りない（#823）。`execute_query`は列をデータベースの値のまま返すので、
  見せてよい列だけを読めるロール・ビュー等を、更新の前に用意する。保存済みの
  暗号文は、復号されないまま返る
- **ライブラリとして使う場合: MySQL・MariaDBのエンジン**（#768）:
  `MySqlEngine::connect`は、最初の設定と違う接続先の設定を断る（接続先ごとに
  エンジンを作る）。ループバック以外のホストで`ssl_mode`を省略したら断る。
  i64に入らない符号なしの整数・`last_insert_id`は、文字列で返す
- **ライブラリとして使う場合: SQLiteのエンジン**（#528）: `SqliteEngine`は、
  プールを1つ持ち、接続の間で共有する（以前は接続ごとにプールを作った）。
  `SqliteConnection::query`は、読み取り専用の接続で読む。
  `SqliteConnection::pool()`は外した（#823）。読み書きは
  `DatabaseConnection`のメソッド（`query`・`execute`・`prepare`・
  `begin_transaction`等）で行い、sqlxのプールが要るなら、呼ぶ側で作る
- **ライブラリとして使う場合: `redis`クレート**（#529）: 0.26から1.8に
  上げた（TLSはrustls）

### 🗄️ SQLite（#528）

- `engine = "sqlite"`と、`database`にデータベースのファイルのパスを書く
  （相対パスは設定ファイルのフォルダが基準）。ファイルは作らない。
  `host`・`username`・`ssl_mode`等を書いてあれば、データベースのツールを
  出さずに起動し、`mcp_rs_status`で理由を知らせる
- PostgreSQL・MySQLと同じ安全性にそろえた: 読み取り専用で開き、読み取りは
  ロールバックするトランザクションの中で行う。`allow_write = true`のとき
  だけ`execute_command`を出す。1つのSQLの時間の上限・行数とバイト数の上限
- `get_schema`は、表・ビューの列・主キー・外部キー・インデックスを返す
- SQLの関数`load_extension()`・`fts3_tokenizer()`を断る
- 同梱のSQLiteの脆弱性（RUSTSEC-2026-0459、#449）は、細工したファイルを
  開くと当たる。信頼できるファイルだけを開く
- 設定の例: `configs/database/sqlite.toml`

### 🟥 Redis（#529）

- `engine = "redis"`。Redis専用のツールを出す: `redis_command`（読み取りの
  コマンドを1つ）・`scan_keys`・`get_schema`。`allow_write = true`のときだけ
  `redis_write_command`
- 使えるのは、mcp-rsが決めた一覧のコマンドだけ（`KEYS`・`FLUSHALL`・
  `CONFIG`・`EVAL`・`MULTI`等は、`allow_write`でも使えない）
- まるごと返すコマンド・範囲は、送る前に数を確かめて`max_rows`を超えるなら
  断る。大きな値も、長さを確かめて`max_result_bytes`を超えるなら断る
- `redis_write_command`が、Redisが断ったのではない失敗（時間切れ・切断等）で
  終わったら、実行されたか分からないと書く（送り直すと`INCR`等が二重に当たる）
- `LPOP`・`RPOP`は、取り出す前に同じ範囲を`LRANGE`で読み、返す形のJSONが
  `max_result_bytes`を超えるなら、取り出さずに断る。取り出した結果は切らない
  （切った値は、もうリストに無い）。確かめた後にほかのクライアントがリストを
  変えたら、超える値を返すことがある
- 監査ログには、コマンドの名前と引数の数、失敗の種類だけを書く
- 設定の例: `configs/database/redis.toml`

### 🍃 MongoDB（#530）

- `engine = "mongodb"`。操作ごとのツールを出す: `find`・`aggregate`・
  `count_documents`・`get_schema`。`allow_write = true`のときだけ
  `insert_documents`・`update_documents`・`delete_documents`
- 書き込みの段（`$out`・`$merge`）と、JavaScriptを動かす演算子（`$where`・
  `$function`・`$accumulator`）は断る。`system.`のコレクションは使えない。
  空のフィルターの更新・削除、置き換えの更新も断る。`insert_documents`は
  あるコレクションにだけ挿入する
- 書いたホストにだけつなぐ（`directConnection`）。書き込むなら、`host`は
  プライマリー。新しい設定の項目`auth_source`（既定は`admin`）
- 読み取りの時間の上限は`maxTimeMS`で送る。書き込みには送れないので、
  時間が過ぎたら待つのをやめ、結果は分からないと書く（サーバーは続ける
  ことがある）。ドライバーは書き込みを送り直さない（`retryWrites`を切った）
- 待つのをやめた操作が接続のプールの大きさ（`max_connections`）に達したら、
  新しい操作を断る。埋まったままなら、`killOp`で止めるか、mcp-rsを起動し
  直す
- 値はExtended JSON（relaxed）で返し、フィルターでも受け付ける。監査ログ
  には、ツールとコレクションの名前だけを書く
- 設定の例: `configs/database/mongodb.toml`

Redis・MongoDBは、既定のビルド（リリースの実行ファイル・Dockerイメージ）に
含めた。CIで、実際のRedis・MongoDBでツールを確かめる。

### 🔍 explain_query（#646）

- SELECTの実行計画を返す（PostgreSQL・MySQL・MariaDB・SQLite）。
  PostgreSQLは`EXPLAIN (FORMAT JSON)`、MySQL・MariaDBは
  `EXPLAIN FORMAT=JSON`、SQLiteは`EXPLAIN QUERY PLAN`
- SQLは実行しない（`EXPLAIN ANALYZE`は送らない）。`execute_query`と同じ
  検査を通し、読み取り専用のトランザクションの中で聞いて、ロールバックする
- 読み取りだけのツールなので、`allow_write`に関わらず出す。計画が
  `max_result_bytes`を超えるなら、エラーにする

### 📝 WordPress（#819）

- `upload_media`の`file_path`が許可フォルダ（`upload_allowed_dirs`）の外を
  指したときのエラーに、使える許可フォルダと、ファイルをそこへ写して
  やり直すよう書く。一覧を出すのはstdioのときだけで、HTTP・WebSocketでは
  出さない。外のファイルと無いファイルは、今までどおり同じエラー
- `file_data`（base64）の説明に、小さなファイル向けで、使えるなら
  `file_path`を使うことを書いた

### 🔧 v0.30.0からの変更のレビューの指摘（#806〜#810）

v0.30.0からv0.31.0までの変更をまとめてレビューし（CodeRabbit、#806）、
見つかった指摘を直した。主なもの（上に書いたものを除く）:

- **マイクロセグメンテーション**（#807、ライブラリとして使う場合）: MySQLの
  複数の表の`UPDATE`・`DELETE`で、`JOIN`しただけの表に`read`を求める
  （`read`の許可なしに、その表の値を書き込みに使えた）。代入先の表を
  見分けられないときは、`JOIN`した表のすべてに書き込みと`read`を求める
- **MongoDB・Redis・SQLite**（#808）: 書き込みの成否が分からないときの
  伝え方をそろえた。コレクションの名前の前後の空白を削らない（`users `で
  `users`を読み書きしていた）。Redisの`HGETALL`の結果を切るとき、値が
  落ちなくなった。SQLiteの`:memory:`が、時間がたつと消えなくなった
  （ライブラリとして使う場合）
- **`mcp-rs check`**（#808）: `[database]`につなぐのを10秒で打ち切って
  いた。起動と同じだけ（12秒と`query_timeout_seconds`）待つ
- **リリースのワークフロー**（#809）: タグの実行をやり直しても、リリースに
  すでにあるファイルを置き換えない（作り直した`.mcpb`のハッシュが、MCP
  Registryに登録したものと合わなくなるため）。無いファイルだけを足す
- **文書・設定の例**（#810）: データベースの設定の例・ツールの説明・結合
  テストの文書を、実際の動きに合わせた

### 🔧 このリリースのPRのレビューの指摘（#823）

v0.31.0のリリースのPR（#822）のレビュー（CodeRabbit）の指摘を、#823で
直した。主なもの（上に書いたものを除く）:

- **Dockerイメージ**: Redis・MongoDBのエンジンが入っていなかった（`Dockerfile`が
  `database,mysql-backend`だけでビルドしていた）。既定のビルドと同じエンジンを
  入れる
- **`ssl_root_cert`の`${VAR}`**: 展開していなかった（どのエンジンでも、`${VAR}`の
  文字のままファイルを開いて失敗した）。`${VAR}`で始まるパスは、展開した値を
  そのまま使う（設定ファイルのフォルダを基準にしない）
- **MongoDB**: `insert_documents`で、mongosが結果を受け取れなかったエラー
  （`Write results unavailable`）が最初のドキュメントのとき、「入っていない」と
  言っていた。入ったか分からないと書く。接続のプールが埋まって始めなかった
  操作のエラーで、送っていないので送り直してよいことを先に書く
- **ライブラリとして使う場合**: `MySqlTransaction`が、パラメーターのJSON・日時を
  `NULL`にしていた。結果の符号なしの大きな整数・`TIME`の変換も、接続と同じにした
- **MCP Registryのワークフロー**: PRで`server.json`を確かめるジョブと、登録する
  ジョブを分け、確かめるジョブにはOIDCのトークンを取る権限を付けない
- **文書**: 表の名前を小文字にそろえる規則の説明、結合テストの手順

### ほかの変更

- 公式のMCP Registryに、`io.github.n-takatsu/mcp-rs`の名前で載せた（#668）。
  v0.31.0からは、リリースのタグで、新しいワークフロー`mcp-registry.yml`が
  `.mcpb`を自動で登録する（認証はGitHub ActionsのOIDC）

### 確かめていないこと

- `mcp-registry.yml`による、リリースのタグからの自動の登録（v0.30.0は、
  手で実行して登録した。v0.31.0が、初めての自動の登録になる）
- `.mcpb`を、Claude Desktopで入れて使えること

## 🧱 v0.30.0 - 本体の強化（WordPress・MCP・導入）

**Release Date:** 2026-11-26
**Focus:** 1つのmcp-rsで複数のWordPressのサイトを使い、コメント・リビジョン・カスタム投稿タイプを扱う。MCPのプロンプトとリソースのテンプレートを出す。Claude Desktopの拡張機能（`.mcpb`）を付け、`mcp-rs init`でデータベースだけ・2つ目以降のサイトも設定できる。過去の版のレビュー（CodeRabbit）の指摘を直す。いくつかの修正は今の設定の動きを変えるので、更新の前に「互換性」を確かめる

### ⚠️ 互換性（更新の前に確かめる）

- **リモートのデータベースの`ssl_mode`**（#722）: `[database]`の`host`が
  ループバック（`localhost`・`127.0.0.1`・`::1`。PostgreSQLはUnixソケット
  も）でなければ、`ssl_mode`を省略できない。省略すると、データベースの
  ツールを起動せず、理由と書き方を`mcp_rs_status`に出す（`mcp-rs check`も
  止める）。`ssl_mode = "verify-full"`か、使うモード（`"require"`等）を
  1行足す。PostgreSQLは、`PGSSLMODE`に正しい値があれば省略できる。
  `mcp-rs init`が書く設定ファイルは、既に`verify-full`を書いている
- **Dockerイメージ**（#631）: muslで静的にリンクした1つの実行ファイルにし、
  土台を`gcr.io/distroless/static-debian12:nonroot`にした。Debianの
  `libc6`・`libssl3`・`libstdc++6`等は入っていない。名前の解決（DNS）と
  メモリーの割り当ての動きが少し変わる。CAの証明書・タイムゾーンのデータ・
  `nonroot`のユーザーは今までどおり。リリースのLinuxの実行ファイル
  （glibc）は変わらない
- **WordPressの`url`**（#746・#759）: ユーザー名・パスワードを含むURL
  （`https://user:pass@…`）、URLとして読めない値、問い合わせ・フラグメントの
  あるURL（`?lang=ja`等）は、起動のときに断る（WordPressのツールが起動
  しない）。資格情報は`username`・`password`（か`keyring`）に書く。`/blog`
  等のサブディレクトリはよい
- **知らない`post_type`**（#642）: `post`・`page`と、設定の`post_types`で
  許したもの以外は断る。以前は、知らない値を投稿（`post`）として扱っていた
- **一覧の全件取得の上限**（#692）: 100ページ（10,000件）を超える一覧は、
  エラーにする。v0.29.0では、先頭の100ページを全件のように返していた。
  投稿・固定ページは、`per_page`・`page`で1ページずつ読める
- **`categories`・`tags`**（#750・#755）: 正の整数でない要素（`7.5`等）が
  1つでもあれば断る（以前は黙って落とし、置き換えで今のタグが外れた）。
  配列でない値も断る。固定ページや、カテゴリー・タグの無いカスタム投稿
  タイプに渡すと、送る前に断る（以前は、WordPressが無視するのに成功と
  返していた）。同じ分類を`categories`と`terms.categories`の2つで渡すのも断る
- **`terms`・`categories`・`tags`**（#774・#779）: タクソノミーに無い項目の
  IDを渡すと、送る前に断る（以前は、WordPressがそのIDを黙って飛ばし、
  ほかの項目だけを外して成功と返していた）。空の配列（全部外す）と、
  `/wp/v2`の外のタクソノミーは調べない
- **`slug`**（#750・#774・#779）: WordPressが保存すると空になる値（`!!!`、
  エンコードした`%c2%a0`、タグ・エンティティだけの値等）は、空と同じく
  断る。WordPressが残す値（`→`等の記号、`%c3%97`、`_`等）は通す
- **`get_comments`**（#639・#774）: コメントした人のメールアドレスを出さない。
  `post_id`が正の整数でなければ断る（以前は、全投稿のコメントを返していた）
- **`create_post_with_embeds`**（#680）: 本文に足さなかったURLを、結果に
  「Not embedded (unsupported URL)」として出す。YouTube・SNSのURLは、
  ホストが完全に一致するかで判定するので、ほかのサイトのURL
  （`https://example.org/x.com/…`等）は足さない。動画のIDを取り出せない
  YouTubeのURLも足さない
- **`wordpress_health_check`**（#759・#710）: 「Media Upload Possible」を
  「Media Readable」にした（`mcp-rs check`も）。確かめていない項目は、❌では
  なく「not checked」と理由を出す
- **プラグイン**（#750・#741）: `initialize`に、2025-11-25・2025-06-18・
  2025-03-26・2024-11-05以外の版で答えるプラグインは、起動しない。
  `[[plugins]]`の不正な値（`enabled = nan`等）は、読み込みのエラーにする。
  tasksでしか呼べないツール（`execution.taskSupport = "required"`）は、
  警告して登録しない
- **Kubernetesのプラグインの権限**（#700）: `env`を使うプラグインでは、
  `kubectl`に`jobs`の`get`・`patch`が要り、`secrets`の`patch`は要らなく
  なった。Kubernetes 1.22以降が要る。`env`を使わないプラグインは変わらない
- **HTTPモード**:
  - 同じ`name`のAPIキーが2つあると、起動しない（#724）
  - 許可していない`Origin`のCORSのpreflight（`OPTIONS /mcp`）に、200では
    なく403を返す（#741）
  - `tls_enabled = true`で、`min_tls_version`に1.3より新しい版
    （`"1.4"`等）を書くと、起動しない（#759）
  - `max_connections`・`websocket_max_connections`が大きすぎれば、起動で
    断る（#724。以前は起動の後にパニックした）
  - `enforce_https`（`tls_enabled`なし）は、`Forwarded`ヘッダーを要素に
    分け、信頼するプロキシが足した要素の`proto`だけを完全一致で比べる。
    形の正しくないヘッダーはHTTPSとみなさない（#759）
  - プロキシが送るTLSの版（`X-Forwarded-TLS-Version`・`X-SSL-Protocol`）は、
    `TLSv1.2`・`TLS 1.2`の形も読み、読めない値は断る（#724）
- **JSON-RPCの形**（#759）: オブジェクトでない・`jsonrpc`が`"2.0"`でない・
  `id`が文字列か数値でない（`id: null`を含む）・`params`がオブジェクトか
  配列（か`null`）でない要求には、`-32600`を返す。以前は、`id: null`を通知
  として黙って捨て、`jsonrpc`が違っても処理していた
- **STDIOモード**（#759・#617・#667）: ツールの処理中も次の行を読み、`ping`に
  すぐ答え、`notifications/cancelled`で同じ`id`の要求を止める（読み取り
  だけでないツールは、最後まで行い、応答だけを返さない）。順を待つ要求は
  64件（16 MiB）までで、超えれば`-32000`（server busy）。Ctrl+Cでは、
  プラグインを止めてから終了コード0で終わる。設定ファイルが無くても、
  エラーで終わらず、`mcp_rs_status`だけで起動する（HTTPモードと
  `mcp-rs check`、`--config`で渡したファイルが無いときは、今までどおり
  エラー）。既定の`~/.config/mcp-rs/config.toml`を権限等で確かめられない
  ときは、設定なしで起動せずにエラーで終わる（#774）
- **ログ**（#741・#759）: Windows以外で、空・相対パスの`XDG_STATE_HOME`は
  無視して`~/.local/state`を使う（ログ・監査ログの既定の場所が変わり
  うる）。ログの保持は、ファイルを切り替えるたびにも適用し、mcp-rsが作る
  名前（`mcp-rs.log`・`mcp-rs.log.YYYY-MM-DD`等）のファイルだけを消す
- **データベース**（#737）: PostgreSQLの整数の列に、範囲の外の数（`1e20`
  等）を渡すと、丸めずに断る。`WITH`の中の`VALUES`を使う読み取りのSQLは
  通す
- **`mcp-rs init`・`wordpress-keyring`**（#710・#724・#674）: `[transport]
  type = "http"`の設定ファイルは、クライアントに登録しない。Copilot CLIの
  設定は、`COPILOT_HOME`があればその中を使う。`wordpress-keyring set`は、
  `https://`でないサイトを登録しない。Windowsで、FAT32・exFAT等のACLの
  無いファイルシステムには、設定ファイル等を書かずにエラーにする。
  `init`は、環境変数`MCP_RS_CONFIG`が相対パスなら止める（クライアントは
  それぞれの作業フォルダで読むため。#774）
- **ライブラリとして使う場合**: mcp-rs本体の動きは変わらない
  - 本体が使わないものを外した（#760）: 動的な設定（`config::dynamic`）、
    WebSocketのクライアント（`transport::websocket`）、`types`のMCPの型
    （`Tool`・`Resource`・`Prompt`・`ServerInfo`等）、`AuditLogger::
    redact_user`、`RateLimiter`の認証の失敗の記録とブロック、IDSの通知の
    チャネル、`ApiKeyManager::generate_key`と`ApiKeyConfig`
    （`ApiKeyManager::new()`は引数を取らない）
  - `JsonRpcRequest`の`id`を`Option<RequestId>`にした（#760。通知は
    `None`）。`HttpTransport`のチャンネルで受け取る要求の`id`は、内部の
    相関ID（`"mcp-rs-1"`等）になる。応答の`id`にそのまま入れれば、
    クライアントには元の`id`で届く
  - `init_logging`は、tracingのsubscriberが既にあれば、panicせずにエラーを
    返す。IDSの`IDSConfig`の`enabled`・`alert_enabled`・
    `min_confidence_threshold`が効くようになった（#760）
  - `WordPressConfig`の`upload_allowed_dirs`・`post_types`と、
    `WordPressPost`の`content`を`Option`にした。
    `plugin_proxy::wait_for_cleanups`は`CleanupReport`を返す（#684）
  - IDSの`TrafficPattern`に`path_last_seen`を足した（#724）。
    `RequestData::query_params`は`HashMap<String, Vec<String>>`になる（#759）
  - PostgreSQLのエンジンは、作った設定と違う接続先・`ssl_mode`・
    `ssl_root_cert`の`connect`を`ConfigurationError`で断る（#758・#774）。
    `health_check`・`get_version`は接続先に問い合わせる（#758）
  - ゼロトラストのアクセスポリシーの時間の範囲は、終わりの分の終わり
    （`23:59`なら23:59:59）までを含む（#774）
  - `Cargo.toml`の下限を`url = "2.5.9"`・`mysql_async = "0.37"`に上げ、
    `mysql-backend`の機能に`lru = "0.18.2"`を足した

### 🌐 複数のWordPressのサイト（#640・#657）

- 1つのmcp-rsで、複数のサイトを使える。各サイトを
  `[handlers.wordpress.sites.<名前>]`に書き、`[handlers.wordpress]`には
  `enabled`・`default_site`・全サイト共通の設定だけを書く
- ツールは増やさず、各ツールに`site`の引数を足す（省けば既定のサイト）。
  資格情報・レート制限・監査ログは、サイトごと
- `mcp-rs check`はサイトごとに確かめ、`mcp_rs_status`はサイトを並べる。
  リソースは既定のサイトだけ
- 今までの形（`[handlers.wordpress]`に`url`を直接書く）は、そのまま使える
- `mcp-rs init`で、2つ目以降のサイトを足せる。1つのサイトの形なら、今の
  サイトにも名前を付けて`sites`の下に移し、`default_site`にする

### 📝 WordPress（#639・#641・#642・#680）

- **コメント**: `create_comment`（返信は`parent`）・`update_comment`（承認・
  スパム・ゴミ箱・本文の変更）・`delete_comment`（既定はゴミ箱）。
  `create_comment`は、既定で承認待ち（`hold`）で作る。WordPressが頼んだ
  状態と違う状態で作ったら、作成済みであることとIDを返してエラーにする
  （#779）。`get_comments`に`status`を足した
- **リビジョン**: `get_revisions`・`get_revision`・`restore_revision`。
  書き戻しは、題・本文・抜粋だけを変える。投稿タイプが対応しない項目
  （本文の無いカスタム投稿タイプ等）は送らず、結果には書き戻した項目だけを
  挙げる
- **抜粋**: `update_post`で抜粋（`excerpt`）を変えられ、`get_post`は抜粋も
  出す（#774）。抜粋に対応しない投稿タイプに抜粋だけを渡したら、エラーに
  する（#779）。本文に対応しない投稿タイプでは、本文もほかの変更に数えない
  （#784）
- **カスタム投稿タイプと独自のタクソノミー**: 設定の`post_types`
  （例: `["product"]`）に書いた型だけを使う（既定は今までどおり`post`・
  `page`だけ）。新しいツール: `get_post_types`・`get_taxonomies`・
  `get_terms`。`create_advanced_post`・`update_post`の`terms`で、
  タクソノミーの項目を付け替える
- **YouTube**: `create_post_with_embeds`で、Shorts・ライブ・
  `youtube-nocookie.com`のURLも動画プレーヤーにする
- `create_advanced_post`に`excerpt`を足した（#759）
- ツールの説明を書き直し、どのツールにも短い名前（`title`）を付けた
  （#676）。ツールの動きは変わらない

### 💬 MCPのプロンプトとリソースのテンプレート（#643・#644）

- **プロンプト**（`prompts/list`・`prompts/get`）: クライアントのメニュー
  （Claude Desktopの「+」等）から選ぶ定型の頼み方。`draft_post`・
  `review_post_seo`・`moderate_comments`・`summarize_table`
  （`[database]`のとき）。HTTPモードでは、プロンプトが使うツールをすべて
  使えるキー・トークンにだけ出す
- **リソースのテンプレート**（`resources/templates/list`）:
  `wordpress://post/{id}`・`wordpress://page/{id}`・`wordpress://media/{id}`
  で1件ずつ読む。読める範囲は今のリソースと同じ
- プラグインのプロンプトは、まだ中継しない

### 🧩 Claude Desktopの拡張機能（#632）

- リリースに`mcp-rs-<版>.mcpb`を付ける。Windows・macOS（Apple Silicon）・
  Linuxのmcp-rsを1つにまとめ、サイトのURL・ユーザー名・アプリケーション
  パスワードをClaude Desktopの画面で入力する
- データベース・複数のサイト・プラグインには、画面で設定ファイルを選ぶ
  （環境変数`MCP_RS_CONFIG`で渡す）
- 署名はしない（SHA256と出所の証明は付ける）

### 🧭 導入（#645・#667・#617・#674）

- `mcp-rs init`で、WordPressを使わずにデータベースだけを設定できる。最初に
  何を使うか（WordPress・データベース・両方）を聞く
- 設定ファイルが無くても、STDIOモードで`mcp_rs_status`だけで起動し、
  直し方（`mcp-rs init`か`--config`）を出す
- 設定ファイルのエラーで、足りない項目・知らない項目の名前を伏せない
  （値は今までどおり伏せる）
- Windowsで、`init`・`database-keyring`が書く設定ファイル・控え・一時
  ファイルを、本人・SYSTEM・Administratorsだけが使えるACLで作る

### 🔒 セキュリティ

- Windowsで、`upload_media`の`file_path`にUNCのパスを渡すと、SMBの接続が
  始まり、Windowsの資格情報が送られ得た。ドライブ名で始まるパスだけを
  受け付ける（#750）
- `upload_media`で、確かめたファイルと開いたファイルが同じかを比べる
  （シンボリックリンクへの差し替えを防ぐ）（#750）
- HTTPで、リプレイ攻撃対策とIDSの記録を、利用者（`sub`・`user_id`）まで
  分ける。本文を読む間にトークンの期限が切れたら401を返す。リプレイ
  攻撃対策の記録が上限に達したときの、全件の走査をやめた（#724）
- HTTPで、認証の失敗が続くアドレスを止める仕組みが、覚えるアドレスの上限に
  達しても、後のアドレスを数える（#705）
- 依存クレートを、勧告の修正版に上げた: `lru` 0.18.5（RUSTSEC-2026-0253）、
  `url` 2.5.9（RUSTSEC-2026-0592）

### 🔧 過去の版のレビューの指摘（#684・#692・#697・#705・#710・#717・#723・#724・#732・#737・#741・#744・#746・#750・#755・#758・#759・#760）

v0.15.0〜v0.21.0の変更と、v0.16.0以前からある`src`のレビュー（CodeRabbit）の
指摘のうち、本体に当たるものを直した。主なもの:

- **WordPress**: 全件取得で、ページの間に一覧が変わり、同じIDが2つのページに
  現れたとき（重なり）や、総件数・総ページ数が1ページ目から変わったとき
  （消えた分の欠け）に、初めから読み直す。総件数の変わらない削除と追加で
  1件欠けたときは気付けない（件数の照合は警告だけで、読み直さない）。
  `set_featured_image`・`create_post_with_featured_image`が画像を設定
  できなかったことを返す。`create_advanced_post`も、届いていない
  `429`・接続の失敗を再送する。監査ログの対象のIDと`isError`の記録を直した
- **HTTP**: 応答を読まないHTTP/2の相手の接続を閉じる。`/ws`のトークンの
  期限を、処理の直前にも確かめる
- **IDS**: CMD-001〜005・PATH-008・XSS-011の誤検知（Cookieの`;`、
  Markdownの`` `id` ``、jQueryの`$(...)`等でHTTP 403になった）を絞った。
  DDoS・頻度の学習・一時ブロックの判定を直した
- **MySQL・MariaDB**: 時間の上限で`KILL QUERY`を送る前に、同じサーバー・
  同じ接続かを確かめる（#723）。`COMMIT`の応答を確かめられなかったときは、
  データを確かめるよう返す。`params`にJSONのオブジェクト・配列も渡せる
- **終了とプラグイン**: SIGTERM・Ctrl+C・標準入出力の失敗で終わるときも、
  プラグインを止め、コンテナ・Job・Secretの後片付けを最長10秒待つ
  （#673・#759）
- **`mcp-rs init`**: 前の登録・資格情報の項目を、失敗・Ctrl+Cのときに戻す
  （#710・#715）。`uninstall`は戻さない。途中で止めたときは、Claude Desktopの
  設定ファイルの控え（外す前に残し、その場所を表示する）を手で元の場所に
  戻す。消した資格情報の項目は戻せないので、`init`で入れ直す
- **`mcp-rs init`・`uninstall`**: Claude Desktopの設定ファイルを本人だけが
  読めるように書く。シンボリックリンクの設定ファイルは、リンク先に書く
- **ログ**: STDIOモードで、ログを標準出力に書かない。ログの保持が、今の
  ファイルや別のプロセスのファイルを消さない
- テスト・開発用のcomposeから、起動しなかったPostgreSQLのセカンダリを
  外した（#732）
- MongoDB・Redisのエンジンは、`[database]`では使えないことを書いた
  （v0.31.0で使えるようにする予定）（#758）

### 🔧 このリリースのPRのレビューの指摘（#774）

v0.30.0のリリースのPR（#773）のレビュー（CodeRabbit）の指摘を、
#776・#777・#778で直した。主なもの（上の互換性に書いたものを除く）:

- **終了・ログ**: HTTPモードで、待ち受けを止めてからプラグインを止める。
  ログの切り替えで、前のファイルの先頭の行が書けなくても、新しいファイルに
  切り替わる。監査ログのファイルのロックは5秒まで待つ
- **STDIO・HTTP**: EOFの後の処理のパニックはエラーで終わる。キーが重複した
  JSONの要求を`-32600`で断る。`/ws`で期限までに終わらない要求には、`id`を
  付けたエラー（`-32001`）を返す
- **IDS**: CMD-005が`x;rm victim`のような普通の語の引数も検知する
- **WordPress**: PUTで、成功の状態コードの後に本文の受信が失敗しても
  送り直さない。不正なUTF-8の応答はエラーにする
- **`mcp-rs init`・`database-keyring`**: `database-keyring set`は、設定が
  使っている項目を変える前に聞き、断れば変えない。データベースの
  パスワードは、すべての質問と確認の後で入れる。Ctrl+C・エラーで終わる
  とき、設定ファイルに書いていない新しい資格情報の項目を消す。MySQL・
  MariaDBで`[::1]`のような角括弧付きのIPv6アドレスにつなげる

### 🔧 このリリースのPRの2回目・3回目のレビューの指摘（#779・#784）

#773の2回目・3回目のレビュー（CodeRabbit）の指摘を、#780・#781・#782・
#784で直した。主なもの（上に書いたものを除く）:

- **HTTP**: 認証の失敗の数が0に戻ったアドレスを、覚える表から消す
  （#705の変更で、認証の通るアドレスが表を埋め、新しいアドレスが429に
  なりえた）。`timeout_ms`（`request_timeout_seconds`）が、本文のある応答の
  送信の期限にも使われることを説明に書いた
- **`mcp-rs init`**: データベースの資格情報も、設定ファイルを書けなかった
  とき・Ctrl+Cのときに戻す。質問の間に設定ファイルが変わったら書かずに
  止める。質問の間に別のところで作られた項目を上書きしない。WordPressと
  データベースの両方を設定し、データベースにつながらなかったときは、
  入れ直したデータベースの資格情報を前の中身に戻す（#784）
- **`mcp-rs database-keyring set`**: 質問の間に設定ファイルが変わったら、
  書かずに止め、入れたパスワードを前の中身に戻す。始めに無かった項目が
  質問の間に作られていたら、上書きしない
- **設定**: `${a}/b-${c}`のように、値全体が1つの`${...}`でないパスを、
  埋まらなかった値として捨てない
- **`mcp-rs check`**: `--help`に、`MCP_RS_CONFIG`が`--config`より先に使われる
  ことを書いた。プラグインの後片付けの案内で、`docker_command`・
  `kubectl_command`に読み替えると書いた

### 確かめたこと

- Copilot CLI（Windows）で、`initialize`に戻らずに2026-07-28版でつながる
  こと（#570。2026-11-21、v0.29.0で確かめた）

### 確かめていないこと

- `.mcpb`を、Claude Desktopで入れて使えること（作るときに、公式のCLIで
  確かめる）
- 公式のMCP Registryへの登録（#668）は、このリリースの後に行う

## 🧭 v0.29.0 - 導入を簡単にする（続き）と使いやすさ

**Release Date:** 2026-11-19
**Focus:** ScoopとHomebrewで入れられる。`mcp-rs init`でデータベースも設定し、`mcp-rs uninstall`で外せる。新しい版があれば知らせる。`get_posts`・`get_pages`で検索・絞り込みができ、既存の投稿を予約投稿にできる

### ⚠️ 互換性

- **プラグインの相対パス**（#598）: `[[plugins]]`の、区切り文字を含む
  相対パスの`command`と`working_dir`は、設定ファイルのフォルダを基準に
  する。以前は、mcp-rsを起動したフォルダを基準にしていた。`node`のような
  名前だけのコマンドと、コンテナ・Kubernetesのプラグインは変わらない
- **プラグインのツールの名前**（#598）: 英数字・`_`・`-`・`.`以外を含む
  名前（128文字を超えるものも）のツールは、警告を出して使わない
- **WordPressの応答の大きさ**（#598）: 1つの応答は32MBまで、一覧の全件
  取得は合計64MB・100ページ（10,000件）まで。100ページを超える一覧は、
  先頭の100ページを返す
- **ライブラリとして使う場合**（#638）: 本体から使われていなかった
  データベースのモジュール（`loadbalancer`・`retry`・`advanced_security`・
  `data_masking`等と、古い`engines::postgres`）を消した。これらの型を
  使っていれば、ビルドできなくなる。mcp-rs本体の動きは変わらない

### 📦 ScoopとHomebrew（#578）

- Windows: `scoop bucket add n-takatsu https://github.com/n-takatsu/scoop-bucket`、
  `scoop install n-takatsu/mcp-rs`
- macOS（Apple Silicon）・Linux（x64）: `brew install n-takatsu/tap/mcp-rs`
- bucket・tapは、新しいリリースに自動で追いつく。`mcp-rs init`は、Homebrewで
  入れたmcp-rsを、版によらないパスで登録する

### 🗄️ データベースの設定（#590・#628）

- `mcp-rs init`で、WordPressに続けて、データベース（PostgreSQL・MySQL・
  MariaDB）も設定できる。パスワードはOSの資格情報ストアに入れ、設定
  ファイルには`[database]`の`keyring`（項目の名前）だけを書く
- 資格情報ストアの項目は、`host`・`port`・`username`と結び付いていて、
  値が違えば使わない
- `mcp-rs database-keyring set|show|delete <名前>`で、`init`を使わずに
  パスワードを入れる・見る・消す。既にある`[database]`の`password`を、
  `keyring`を使う形に書き換えることもできる

### 🧹 mcp-rs uninstall（#636）

- Claude Desktop・Claude Code・Copilotの、mcp-rsの登録と、資格情報ストアの
  項目を、1つずつ確かめてから外す。設定ファイルは、既定では残す
- mcp-rs自身は消さず、入れ方に合わせた消し方を示す

### 🔔 新しい版の知らせ（#635）

- `mcp-rs check`と`mcp_rs_status`で、新しい版があれば、入れ方（Scoop・
  Homebrew・インストールスクリプト等）に合わせた更新のしかたと一緒に知らせる
- GitHubには、版を含む`User-Agent`だけを送る。`[server] check_updates = false`
  で止められる

### 📝 WordPress（#637・#625）

- `get_posts`・`get_pages`で、`search`・`categories`・`tags`・`author`・
  `after`・`before`・`orderby`・`order`・`per_page`・`page`を指定できる。
  指定すると、そのページだけを読み、ページと総件数を出す。何も
  指定しなければ、今までどおり全件
- `update_post`の`date`で、既存の投稿を予約投稿にできる。`get_post`に
  公開日時を出し、`get_posts`の`status`で予約済み・下書きも一覧できる
- 日付の無い`status: "future"`は断る（WordPressがすぐに公開してしまうため）

### 確かめていないこと

- Copilotで、`initialize`に戻らずに2026-07-28版でつながること。v0.30.0で
  確かめる（#570）
- Scoop・Homebrewのbucket・tapが、このリリースに追いつくこと（1日以内）

## 🆕 v0.28.0 - MCPの2026-07-28版への対応

**Release Date:** 2026-11-18
**Focus:** MCPの仕様の2026-07-28版（`initialize`とセッションが無い版）に、新旧の両方を受ける形で対応する。今の`initialize`を使うクライアント（Claude Desktop等）は、今までどおり使える。`mcp-rs check`で、`[database]`と`[[plugins]]`も確かめる

### ⚠️ 互換性（HTTPモード）

STDIOモード（Claude Desktop・Claude Code・VS Code等）では、今までどおりに動く。HTTPモードでは、次の点が変わる。

- **`/mcp`で、`MCP-Protocol-Version`ヘッダーの無いリクエスト**: 対応する
  一番古い版（2024-11-05）で答える。以前は、最後の`initialize`（どの
  クライアントのものでも）の版で答えていた。2025-06-18以降のクライアントは、
  仕様どおりヘッダーを付けるので変わらない（#570・#596）
- **`/ws`**: 版は、接続ごとに、その接続の`initialize`で決まる。以前は、全部の
  接続で1つを共有していた
- **対応していない`MCP-Protocol-Version`**: エラーのコードが`-32600`から
  `-32022`になり、`data`に対応する版と要求された版が入る（HTTPの400は同じ）
- **エラーのコード**: リソースが無いときは`-32603`から`-32002`（2026-07-28の
  リクエストでは`-32602`）。`ping`には、`-32601`ではなく空の結果で答える

### 🆕 MCPの2026-07-28版（#570）

- **STDIO**（#618）: `server/discover`に、対応する版・能力・サーバーの情報を
  返す。`params._meta`に版があるリクエストは、`initialize`無しで、その
  リクエストだけその版で答える。版・クライアントの能力が無ければ`-32602`、
  対応していない版なら`-32022`。結果には`resultType`、一覧には`ttlMs`・
  `cacheScope`を付ける
- **HTTP（`/mcp`）**（#619）: `MCP-Protocol-Version: 2026-07-28`を受け、
  ヘッダー（`MCP-Protocol-Version`・`Mcp-Method`・`Mcp-Name`）と本文が合うかを
  確かめる。合わなければ400と`-32020`。知らないメソッドは404と`-32601`。
  セッションは持たず、APIキー・OAuthによるツールの制限と監査ログは、
  リクエストごとに効く。`/ws`は今までどおり（`initialize`を使う）
- **無くなったもの・変わったもの**（#620）: 古いエラーコード・
  `logging/setLevel`・`resources/subscribe`・サーバーからの要求は、使って
  いないことを確かめた。`ping`とリソースが無いときのエラーを、版に合わせた
- **アイコン**（#621）: `initialize`（2025-11-25以降）と`server/discover`の
  サーバーの情報に、mcp-rsのアイコン（PNGとSVG、`data:`のURI）を付ける
- `mcp_rs_status`に、使っている版の形（`legacy`か、リクエストごとの`_meta`か）と、
  対応する版を出す

### 🩺 mcp-rs check（#589）

- `[database]`: 設定（`engine`・`ssl_mode`・`ssl_root_cert`・`${VAR}`）、TLSの
  弱い設定の警告、つながってログインできるか（書き込みはしない。パスワードは
  表示しない）
- `[[plugins]]`: 起動に使うコマンド（`docker`・`kubectl`を含む）が見つかるかと、
  起動してツールの一覧を返すか（確かめたら止める）。Windowsで`npx`等を
  拡張子無しで書いていれば、`npx.cmd`と書くよう知らせる
- 接続・起動は、1つにつき10秒まで待つ。`--offline`では、つながず、起動しない

### 確かめていないこと

- Copilot（新旧の両方に対応）で、`initialize`に戻らずに2026-07-28版で
  つながること。v0.29.0で確かめる（#570）。Claude Desktopでは、`initialize`で
  今までどおりつながることを確かめた
- クライアントが、アイコンを表示するか

## 🔒 v0.27.0 - セキュリティの強化

**Release Date:** 2026-11-17
**Focus:** 2026-11-17のコードの点検で見つかったものを直す、セキュリティだけの版。直し方のいくつかは、今の設定で動いているものを止める（互換性の無い）変更なので、更新の前に「互換性」を確かめる

### ⚠️ 互換性（更新の前に確かめる）

- **HTTPモードでリバースプロキシの後ろ（`trusted_proxies`）**: APIキーかOAuthの
  認証が無いと、起動しない（#593）。mTLSは、プロキシの後ろでは認証に数えない。
  プロキシが認証するときは、`allow_unauthenticated_external = true`で明示する
- **`@read_only`のAPIキー・トークン**: プラグインのツールを、既定で含めない
  （#595）。確かめたプラグインは、`[[plugins]]`に`trust_annotations = true`を
  書くか、ツールを名前で許す
- **データベースの`ssl_mode = "verify-ca"`**（#594）: PostgreSQLでは使えない
  （`verify-full`を使う）。MySQL・MariaDBでは`ssl_root_cert`が要る。これらの
  設定では、データベースのツールが起動しない（`mcp_rs_status`に理由を出す）
- **ツールを制限した呼び出し元**: 一覧に無いツールは許さない。
  `mcp_rs_status`で、設定ファイル・ログの場所・ハンドラーとプラグインの状態を
  見せない（#596）
- **`execute_query`・`execute_command`**: 行の鍵（`FOR UPDATE`等）、サーバーの
  ファイル・ほかの接続に触れる関数、PostgreSQLの`U&"…"`、MySQLのヒント
  `SET_VAR`を断る（#597）

### 🔒 HTTPモード（#592・#593・#596）

- 処理中のリクエストが無いまま`request_timeout_seconds`（既定30秒）が過ぎた
  接続を閉じる。HTTP/2の何も送らない接続で、認証無しで`max_connections`を
  埋められた
- 1分に20回認証に失敗したアドレスは、その1分の残りを429で断る。16文字より
  短いAPIキーは、起動時に警告する。認証の失敗のログは、1分あたりの件数に
  上限を設け、JWTの`kid`はエスケープしてから書く
- `/ws`のメッセージも、IDSで確かめる

### 🔒 プラグインの「読み取りだけ」の印（#595）

- 印（`readOnlyHint`）はプラグイン自身が付けるので、`@read_only`は既定で
  信じない。使えなくなるツールは、起動時にログに書く

### 🔒 データベース（#594・#597）

- `verify-ca`で、公開のCAが発行したどのホストの証明書でも受け入れていた
- MySQL・MariaDBのSQLの検査を点検し直した。検査とサーバーの読み方の
  食い違いは見つからなかった（MySQL 8.4・MariaDB 11.4の結合テストで確かめる）
- 行の鍵と、サーバーの関数（`LOAD_FILE()`・`sys_exec()`・`pg_read_file()`・
  `pg_ls_*`・`lo_import()`・`dblink*`・`pg_terminate_backend()`等）を断る。
  権限を与えないのが本来の守りで、これは2つ目の守り

### 🧭 mcp-rs init（#599・#602）

- 置き換える登録の設定ファイルにしか無い設定（`[[plugins]]`・`[database]`等）を
  一覧にし、新しい設定に写せる。v0.26.0への移行で、手で登録していた設定の
  プラグイン等が抜け落ちたため
- 控えに平文のパスワードがあれば、消すかを聞く。Unixでは、設定ファイルを
  600、フォルダを700にする。設定ファイルは、一時ファイルに書いてから置き換える

### 📦 リリース（#599）

- ビルド済みのファイルに、GitHubの出所の証明（build provenance attestation）を
  付ける。`gh attestation verify <ファイル> -R n-takatsu/mcp-rs`で確かめられる
- ビルド済みのファイルに、`README.ja.md`も入れる

## 🧭 v0.26.0 - インストールスクリプトとmcp-rs init

**Release Date:** 2026-11-17
**Focus:** 導入を簡単にする（ROADMAPの「導入を簡単にする」の1〜3）。1行で入れるインストールスクリプトと、質問に答えて設定する`mcp-rs init`を足す。MySQL・MariaDBの`sql_mode`による、SQLの検査のすり抜けを直す

### ⚡ インストールスクリプト（#576）

- Windows: `irm https://raw.githubusercontent.com/n-takatsu/mcp-rs/main/install/install.ps1 | iex`
- macOS（Apple Silicon）・Linux（x64）:
  `curl -fsSL https://raw.githubusercontent.com/n-takatsu/mcp-rs/main/install/install.sh | sh`
- 最新（または`MCP_RS_VERSION`の版）のリリースをダウンロードし、SHA256を
  確かめ、動くことを確かめてから`~/.mcp-rs/bin`に置く。管理者の権限は
  要らず、PATH等は変えない。最後に`mcp-rs init`を動かすかを聞く
- Windowsでは、クライアントが動かしているmcp-rsがあっても更新できる
- CIで、3つのOS（Windows PowerShell 5.1・PowerShell 7を含む）に実際の
  リリースを入れて確かめる

### 🧭 mcp-rs init（#575）

- WordPressのサイトのURL・ユーザー名・アプリケーションパスワードを聞いて
  OSの資格情報ストアに入れ、設定ファイル（`~/.config/mcp-rs/config.toml`）を
  書き、`mcp-rs check`と同じ確認をする。サインインが失敗したら、その場で
  入れ直せる
- Claude Desktop（設定ファイルに足す）・Claude Code・GitHub Copilot（VS Code）
  に登録する。1つずつ確かめてから行い、置き換えるファイルは控えを残す
- 別の名前でmcp-rsを起動する登録（手で登録したもの等）があれば、消すかを
  聞く。同じ設定ファイルのものは既定で消し、別の設定ファイルのものは既定で
  残す
- 最初の版は、WordPressだけを聞く（`[database]`は後で足す）

### 🔒 MySQL・MariaDBの`sql_mode`（#574）

- サーバーの`sql_mode`に`NO_BACKSLASH_ESCAPES`か`ANSI_QUOTES`（`ANSI`等にも
  含まれる）があると、SQLの検査とサーバーで文字列の区切りが食い違い、
  `SELECT … INTO OUTFILE`や`/*M! … */`の拒否をすり抜けられた。既定の設定
  では起きない
- mcp-rsの接続では、これらのモードを外す（ほかのモードは残す）。そのため、
  mcp-rsの接続では`"…"`は文字列になる。名前は`` `…` ``で囲む

### 🔧 修正・そのほか

- `mcp-rs check`と`wordpress_health_check`で、サインインが失敗したのに、
  権限とメディアが「OK」と出ていた
- READMEの導入手順を3段に短くし、手で入れる手順・クライアントごとの設定・
  ログファイルは、サイトの[Getting Started](https://n-takatsu.github.io/mcp-rs/docs/guides/)
  に移した（#577）
- `serde_json`の`preserve_order`を有効にした。mcp-rsが返すJSONのキーは、
  作った順になる（ライブラリとして使うときの`serde_json::Map`の順番も変わる）

### 互換性

- 設定ファイル・ツールに、互換性のない変更は無い
- MySQL・MariaDBで、サーバーが`ANSI_QUOTES`のとき、`"…"`を名前として書いた
  SQLは、mcp-rsでは文字列として読まれる

## 🐬 v0.25.0 - MySQL・MariaDBと、ビルド済みのmcp-rs

**Release Date:** 2026-11-17
**Focus:** `[database]`で、MySQL・MariaDBを使えるようにする。リリースに、ビルド済みのmcp-rsを付ける。設定を確かめるコマンド`mcp-rs check`を足す

### 🐬 MySQL・MariaDB（#527）

- `engine = "mysql"`（MySQL 8.0以降）・`engine = "mariadb"`（MariaDB 10.6
  以降。CIでは11.4で確かめた）で、PostgreSQLと同じツール・上限・監査ログを
  使える。既定は読み取りだけで、パラメーターは`?`
- `execute_query`は`START TRANSACTION READ ONLY`の中で実行してロールバック
  する。SELECTの時間は、MySQLは`MAX_EXECUTION_TIME`、MariaDBは
  `max_statement_time`で止め、それ以外は別の接続からの`KILL QUERY`で止める
- 行数・バイト数の上限に達したら、残りを受け取らずに接続を閉じる。プールに
  戻す接続はリセットする（`COM_RESET_CONNECTION`）
- TLSは`ssl_mode`（`allow`以外）。`ssl_root_cert`を書いたときは、そのCAだけを
  信頼する
- MySQLかMariaDBかは、つないだサーバーの版で決める。MariaDBだけが実行する
  コメント（`/*M! … */`）は、中身を検査できないので拒否する
- 既定のビルド・配るバイナリ・Dockerイメージに含める（約0.7MB増）
- 残る点: `sql_mode`に`NO_BACKSLASH_ESCAPES`があるサーバーでは、SQLの検査と
  文字列の読み方が食い違う（#574。既定の設定では起きない）

### 📦 ビルド済みのmcp-rs（#564）

- 各リリースに、Windows（x64）・macOS（Apple Silicon）・Linux（x64、
  glibc 2.35以降）のmcp-rsを付ける。Rustは要らない
- それぞれの`.sha256`と、まとめた`SHA256SUMS`も付ける。署名はしない。
  ダウンロード・確かめ方・止められたときの開き方はREADMEに書いた

### 🩺 `mcp-rs check`（#565）

- MCPのクライアントを使わずに、設定ファイルが読めるか（誤りの行と理由）、
  WordPressの資格情報を読めるか、サイトにつながり認証が通るか、ログと
  監査ログを書けるかを表示する。誤りがあれば終了コード1
- `[database]`・`[[plugins]]`・HTTPモードの設定は、まだ確かめない

### 🧩 VS Code（GitHub Copilot）（#521）

- Copilotのチャットからmcp-rsを使う手順を、READMEとwebsiteのガイドに書いた
  （`copilot mcp add`で登録し、資格情報は資格情報ストアから読む）

### 🔧 修正

- `wordpress_health_check`（と`mcp-rs check`）で、サイトに届くかを、認証の
  要らない`/wp-json/`で確かめるようにした。以前は管理者だけが読める設定を
  見ていたので、投稿者・寄稿者のアカウントでは「届かない」となっていた

### 互換性

- 設定ファイル・ツールに、互換性のない変更は無い
- `mysql-backend`を既定の機能にした。`--no-default-features`でビルドすると、
  MySQL・MariaDBは含まれない

## 🔐 v0.24.0 - セキュリティの見直しとOSの資格情報ストア

**Release Date:** 2026-11-15
**Focus:** WordPressの資格情報を、OSの資格情報ストアから読めるようにする。全体のセキュリティの見直し（#538〜#543）の指摘を直す。`configs/`の設定ファイルの例を、今の形に揃える

### ⚠️ 移行の注意（利用者の操作が要るもの）

- **`--config`無しでは、今のフォルダの設定ファイルを読まない**（#541）:
  `mcp-config.toml`・`config.toml`・`config/mcp.toml`を今のフォルダに置いて
  使っていた場合は、`--config <絶対パス>`を付けるか、
  `~/.config/mcp-rs/config.toml`に置く
- **HTTPモードで、ループバック以外で待ち受けるときは、認証が要る**（#540）:
  APIキー・OAuth・mTLSのどれも無いと起動しない。前に置いたもの（ログインを
  求めるリバースプロキシ等）が認証するときだけ、
  `allow_unauthenticated_external = true`を書く
- **リバースプロキシのヘッダーを使う設定は、`trusted_proxies`が要る**
  （#543）: `tls_enabled`無しの`enforce_https`・証明書のピン留めと、
  `ids_trust_forwarded_for`は、`trusted_proxies`にプロキシのアドレスを
  書かないと起動しない
- **Docker ComposeのPostgreSQLは、`docker-compose.postgres.yml`に分けた**
  （#543）: `POSTGRES_PASSWORD`の既定値（`changeme`）は無くなり、設定しないと
  止まる。`docker compose -f docker-compose.yml -f docker-compose.postgres.yml up -d`
  で使う

### 🔑 OSの資格情報ストア（#533・#541）

- `[handlers.wordpress]`に`keyring = "<名前>"`と書き、
  `mcp-rs wordpress-keyring set <名前>`でサイトのURL・ユーザー名・
  アプリケーションパスワードを登録する（Windowsの資格情報マネージャー、
  macOSのキーチェーン、LinuxのSecret Service）。Claude Desktop・Claude Code・
  ターミナルのどれから起動しても、同じ1か所から読む
- 登録したサイトのURLと、設定の`url`が同じときだけ使う。パスワードを、
  ほかのサイトへ送らない
- HTTPモードのAPIキーでも、`${VAR}`（環境変数）を使えるようにした（#534）

### 🔐 セキュリティの見直し（#538〜#543）

- **HTTPモード**: 同時の接続数・リクエストの大きさ・受け取る時間に上限を
  付けた。WebSocket（`/ws`）は、無通信・トークンの期限・止まった相手を
  閉じる。応答の送信は、64KB/秒より遅い回線では、大きな応答で切れることが
  ある。認証の失敗の監査ログには、1分あたりの上限を付けた。APIキー・
  スコープのツールの制限を、リソースにも効かせた（#538）
- **プロキシ・IDS・リプレイ攻撃対策**: プロキシのヘッダーは
  `trusted_proxies`からだけ使う。IDSは、呼び出し元を`X-User-ID`ではなく、
  認証した呼び出し元かIPで見分け、記録に上限を付けた。リプレイ攻撃対策の
  nonceは、呼び出し元ごとに覚える
- **データベース**: `execute_query`の結果に、大きさの上限（既定10MB）を
  付けた。プールで使い回す接続に、セッションの設定が残らないようにした。
  TLSの設定（`ssl_root_cert`）の誤りで、確かめずにつながらないようにした。
  `get_schema`は外部キーとインデックスも返し、NaN・±Infinityは文字列で
  返す（#539・#543）
- **ログと秘密情報**: Unix系で、ログを本人だけが読める権限で作る。
  設定ファイルの誤りのエラーで、値（パスワードのことがある）を出さない。
  暗号化した資格情報の鍵の導出を、60万回にした（今の暗号文はそのまま
  読める。60万回にするには作り直す）
- **CI**: 外部のアクションをSHAで固定し、ワークフローの権限を減らした（#542）
- 使われていないコード（認証の無いTCPのサーバー、単独のWebSocketの
  サーバー等）を削除した

### 🧹 設定ファイルの例（#557）

- `configs/`の例を、今のmcp-rsが読む形に直した。存在しない
  「ファイルシステムハンドラー」等、黙って無視されていたキーを消し、
  `examples/multi-handler.toml`を、WordPress・PostgreSQL・プラグインを
  一緒に使う例にした。例が古くならないよう、テストで確かめる
- 効いていなかった`[transport.stdio]`の設定を削除した（書いてあっても
  無視する）

### 互換性のない変更（ライブラリ）

設定の構造体への項目の追加（`HttpConfig`・`WordPressConfig`・
`EncryptedCredentials`等）と、使われていない型・モジュールの削除
（`McpServer::run`・`transport::websocket::server`・`StdioTransport`・
`handlers::multi`・`handlers::generic`・`transport::stdio`等）がある。
詳しくはCHANGELOGを参照。このため0.24.0とした

## 🗄️ v0.23.0 - データベースのツールとDockerのイメージ

**Release Date:** 2026-11-12
**Focus:** 1つのPostgreSQLにつなぐデータベースのツールを既定のビルドに入れる。Dockerのイメージが起動しなかったのを直す。受け取って使っていなかった設定・引数と、実態と合わないコード・ドキュメントを取り除く

### 🗄️ データベースのツール（#453）

- 設定ファイルの`[database]`に接続先を書くと、`execute_query`（SELECT）・
  `get_schema`のツールが使える。`allow_write = true`のときだけ
  `execute_command`（INSERT・UPDATE・DELETE、1文だけ）も出す
- `execute_query`は、読み取り専用のトランザクションの中で実行して
  ロールバックする。`WITH`の中の書き込みと`SELECT … INTO`も拒否する。
  読み取り専用のロールで接続することを勧める
- パラメーターはSQLに埋め込まずバインドし、PostgreSQLが期待する型に合わせて
  送る。1つのSQLの時間（既定30秒）と行数（既定1000行）に上限がある
- `password`等は`${VAR}`で渡せ、ログ・`mcp_rs_status`・エラーには出さない。
  つながらなくても、データベースだけを飛ばしてmcp-rsは起動し、理由を
  `mcp_rs_status`に出す
- ツールの呼び出しは、SQLと結果を監査ログに記録する（パラメーターの値は
  記録しない）

### 🐳 Dockerのイメージ（#497）

- 既定の引数が存在しないオプション`--transport stdio`だったため、起動
  しなかった。既定の引数を`--config /app/config/mcp-config.toml`にした
- `docker-compose.yml`は設定ファイルのマウント・ポート8081・名前付き
  ボリュームでの監査ログの保存にした。`docs/DOCKER_GUIDE.md`を、STDIO
  （Claude Desktop・Claude Code）とHTTPの実際の使い方に書き直した
- CIで、イメージの起動と`initialize`・`mcp_rs_status`への応答、監査ログが
  ボリュームに残ることを確かめる

### 🧹 実態と合わないものを取り除く（#459・#499）

- 受け取って使っていなかった設定・引数を削除した（`PasswordHasher`の
  `salt_rounds`、`DatabaseHandler`の`DatabaseSecurity`等）。何もせずに成功を
  返すだけだった`availability`モジュールも削除した。動作は変わらない
- README・website・ドキュメントを実際の機能に合わせて書き直し、存在しない
  機能を説明するページと、ビルドされない古いコードを削除した
- クレート全体の`#![allow(dead_code)]`を外し、CIのclippyでも使われない
  コードを警告にした

### ⚠️ 挙動の変更

- **Docker**: イメージは設定ファイル（`/app/config/mcp-config.toml`）を
  マウントして使う。HTTPモードでは、`[transport.http]`に`addr = "0.0.0.0"`と
  `network_policy_reject_external_connections = false`が要る
- **既定のビルド**: `database`機能（PostgreSQL）を既定で含む。MySQLの
  エンジンは含めないようにした（`--features mysql-backend`）
- **互換性のない変更（ライブラリ）**: `PasswordHasher::new()`・
  `DatabaseHandler::new()`・`MySqlEngine::new(config)`・
  `MariaDbEngine::new(config)`・`MongoEngine::new_with_config(mongo_config)`
  等、使われていなかった引数を除いた。`new_without_security`と
  `handlers::database::availability`を削除した。このため0.23.0とした

## 🔐 v0.22.0 - MCP 2025-11-25とHTTPモードの安全性

**Release Date:** 2026-11-11
**Focus:** MCPのプロトコルの版2025-11-25に対応し、HTTPモードでブラウザーからの呼び出しを防ぐ。監査ログを通常のログと同じ場所に、本人だけが読める権限で置く

### 🆕 MCP 2025-11-25（#475）

- クライアントが`2025-11-25`を要求すれば（Claude Desktop等）その版で答える。
  `2025-06-18`・`2024-11-05`を要求するクライアントには、これまでどおりその版
  で答える
- `2025-11-25`では、`initialize`の`serverInfo`に`description`と`websiteUrl`を
  付ける。プラグインにも`2025-11-25`を要求する（古い版のプラグインも使える）
- tasks・elicitation・samplingのツール・アイコン等の任意の機能は使わない

### 🔐 HTTPモード: ブラウザーからの呼び出し（#484・#488）

- ブラウザーが付ける`Origin`ヘッダーを検証し、許可していないオリジンからの
  `/mcp`・`/`・`/ws`のリクエストにはHTTP 403で答える（MCPの仕様のMUST）。
  訪れたウェブページが、ブラウザー経由で（DNS rebindingを含む）mcp-rsの
  ツールを呼べないようにする
- 受け付けるのは、`Origin`が無いリクエスト（Claude Desktop等のAI
  クライアント）、ループバックのオリジン、`[transport.http] allowed_origins`
  に書いたオリジン。CORSも同じ規則になり、許可していないオリジンは
  ブラウザーのpreflightで止まる
- `initialize`の後のリクエストの`MCP-Protocol-Version`ヘッダーを読み、その版で
  答える。対応していない版にはHTTP 400

### 📝 監査ログ（#474・#489）

- 既定の保存先を、通常のログと同じユーザー領域にした。Windowsは
  `%USERPROFILE%\.mcp-rs\audit\audit.log`、それ以外は
  `~/.local/state/mcp-rs/audit/audit.log`等。Claude Desktop上のClaudeからも
  読め、通常のログと`instance`で突き合わせやすい
- Linux・macOSでは、フォルダを`700`、ファイルを`600`（本人だけ）で作る

### ⚠️ 挙動の変更

- **監査ログの場所**: `[audit] file_path`を書いていなければ、新しい場所に
  書く。以前の場所（設定ファイルと同じフォルダの`audit.log`、Claude Desktop
  では多くの場合`%APPDATA%\Claude\mcp-rs\audit.log`）のファイルは移さない。
  残っていれば、起動のたびにログにその場所を出す（消すか移すと出なくなる）。
  以前の場所を使い続けるなら`file_path = "audit.log"`
- **Docker**: 監査ログの既定の場所はコンテナの中
  （`/home/nonroot/.local/state/mcp-rs/audit`）。残すにはボリュームを
  マウントするか、`file_path`を指定する
- **HTTPモードを別のオリジンのウェブアプリから使っている場合**: そのオリジンを
  `allowed_origins`に加える
- 認証を設定していないHTTPモードは、同じPCのウェブページ（別のポートも）
  からは呼べる。防ぐにはAPIキーかOAuthを設定する
- **ライブラリとして使っている場合**: `HttpConfig`・`HttpTransportConfig`に
  `allowed_origins`が加わった。`..Default::default()`無しで作っていれば、
  項目を加える

## 📂 v0.21.0 - ログのファイルの切り替えとプロセスの識別

**Release Date:** 2026-11-11
**Focus:** ログのファイルをローカル時刻の日付で切り替え、どのプロセスが記録したかを、通常のログ・監査ログ・`mcp_rs_status`で突き合わせられるようにする

### 📂 ログのファイルの切り替え（#464・#472）

- ログのファイル名の日付と、新しいファイルに切り替える時刻を、UTCから
  ローカル時刻にした。日本では、以前は毎朝9:00に切り替わっていた。
  ファイル名の形式（`mcp-rs.log.YYYY-MM-DD`）と出力先は変わらない
- 動き続けているmcp-rsが日付でファイルを切り替えたとき、新しいファイルの
  先頭に見出しの行（`=== mcp-rs … continued at … / pid … / instance … ===`）
  を書く。前の日のファイルまでさかのぼらなくても、どのプロセスの記録か
  分かる
- 1件のログは1回で書くので、同じファイルに書く2つのプロセスの行は混ざらない

### 🔎 プロセスの識別（#468・#465）

- 監査ログの各記録の`metadata`に、`pid`と`instance`（プロセスの番号と起動
  時刻、例: `70580-20261110T130333`）を加えた。同じ値を、通常のログの
  見出しの行と`mcp_rs_status`の`Instance`の行にも出す
- Claude Desktopが1つの登録に対してmcp-rsを2つ起動すること、`[pid …]`で
  区別できることを、README・websiteに書いた
- 監査ログの`timestamp`はUTC（通常のログはローカル時刻）であることを
  websiteに書いた

### 🔒 依存関係（#450）

- jsonwebtokenを11.1.0に上げ、暗号の実装を`aws_lc_rs`（rustlsが既に使って
  いるもの）に変えた。crypto-bigint 0.5.5・p256・p384・rsaがビルドから
  無くなり、RUSTSEC-2026-0387の無視を外した。検証できる署名の方式は
  変わらない

### ⚠️ 挙動の変更

- **更新した日の注意**: 更新する前に書かれた記録は、以前のとおりUTCの日付の
  名前のファイルにある。日本では、更新した日の0:00〜8:59の記録が、前の日の
  日付の名前のファイルに入っていることがある
- 監査ログの`metadata`のキーが、アルファベット順に並ぶ。JSONのキーと値は
  変わらない
- **ライブラリとして使っている場合**: `AuditLogEntry::metadata`の型が
  `HashMap<String, String>`から`BTreeMap<String, String>`になった

## 🧹 v0.20.0 - 使っていないコードの整理

**Release Date:** 2026-11-10
**Focus:** 本体から使われていないコード・機能・依存関係を削除し、実態に合わない説明を直す。設定ファイルの環境変数の扱いを安全にする

### 🧹 使っていないコードの削除（#448）

- 本体（`mcp-rs`バイナリ）とデータベースのハンドラーのどちらからも使われて
  いないモジュールを削除した（約6.1万行）。WordPress・プラグイン・HTTP
  モードの認証等、本体の動作は変わらない
- 使っていない機能（features）と依存関係を削除し、依存するクレートは725個
  から591個に減った。WebSocketのクライアントのTLSをrustlsに揃え、OpenSSLを
  使わなくなった
- 削除した機能（脅威インテリジェンス・LLM・Kubernetes operator等）の
  ドキュメントとHelmチャート等を削除し、README・websiteの説明を実態に
  合わせた。データベースのハンドラーは、まだ本体につながっていない
  ことを明記した（#453）

### 🔒 設定ファイルの環境変数（#454）

- `${VAR}`を展開した値の一部をdebugのログに出していたのをやめ、変数名だけに
  した
- WordPressを有効にした設定で、参照した環境変数が無い場合等は、起動しない
  ようにした。どの項目のどの変数かを出す（値は出さない）

### 📂 ログの出力先（#441）

- `C:\Program Files\MCP-rs`にインストールした場合、ログが
  `%USERPROFILE%\.mcp-rs\logs`に出るのを、フォールバックとして表示しない
  ようにした。出力先は変わらない
- ログのファイル名の日付がUTCであること等を、README・websiteに書いた

### ⚠️ 挙動の変更

- WordPressを有効にした設定で、`${VAR}`の環境変数が無いか、`${`に対応する
  `}`が無いと、起動しない。以前は`[ERROR:VAR]`等の文字列を値にして起動して
  いた
- `--features`で、削除した機能（`websocket`・`security`・`full`等）を指定して
  ビルドしている場合は、外す。既定の機能（`default`）は空になった
- **ライブラリとして使っている場合**: 削除したモジュール（`mcp_rs::McpServer`
  等）を使っていれば、`mcp_rs::mcp::McpServer`等に変える。
  `McpConfig::expand_env_vars`等は`Result`を返す

## 🩺 v0.19.2 - 状態を確かめるツール

**Release Date:** 2026-11-09
**Focus:** AI（Claude Desktop・Claude Code等）から、mcp-rsの状態を確かめられるようにする

### ✅ `mcp_rs_status`ツール（#434）

- mcp-rs自身の状態を返す、読み取り専用のツール。WordPress・プラグインの
  有無にかかわらず、常に使える（ツールの一覧の先頭）
- バージョン・動作モード・プロトコル版・設定ファイル・ログと監査ログの
  書き込み先（ログが切り替わった場合はその理由）・各ハンドラーとプラグインの
  状態（起動できなかった理由を含む）を返す。フォルダの許可が無くても、
  ツールを呼ぶだけで確かめられる
- パスワード・キー・トークン・環境変数の値は含めない。HTTPモードで認証して
  いない呼び出し元には、バージョンだけを返す。呼び出しは監査ログに記録する
- `wordpress_health_check`の出力にも、バージョンの行を加えた

### ⚠️ 挙動の変更

- 知らない引数と、パスの無い`--config`があると、起動しない（#437）。理由と
  使い方を標準エラー出力に出し、終了コード2で終わる。v0.19.1では、ログに
  警告を出して無視していた。Claude Desktop等の設定（`args`）に
  `--config <path>`以外を書いている場合は、起動しなくなるので確かめる
- ツールの一覧（`tools/list`）の先頭に`mcp_rs_status`が加わる。HTTPモードで
  APIキー・トークンごとにツールを制限している場合（`tools`・`scope_tools`）、
  `@read_only`か`mcp_rs_status`を指定すると使える

## 🏷️ v0.19.1 - バージョンの表示

**Release Date:** 2026-11-08
**Focus:** インストールされているバージョンを確かめられるようにする

### ✅ `--version`・`--help`（#431）

- `mcp-rs --version`（`-V`）でバージョン（`mcp-rs 0.19.1`）を、`--help`
  （`-h`）で使い方を表示して終了する。サーバーは起動せず、設定ファイル・
  ログにも触れない。以前は`--version`を無視してサーバーとして起動し、入力を
  待ち続けていた
- `--config=<path>`の書き方も受け付ける

### ⚠️ 挙動の変更

- 知らない引数と、パスの無い`--config`は、ログに警告を出す（これまでどおり
  無視して起動する）。将来のバージョンでは、知らない引数があると起動しない
  ようにする予定。Claude Desktop等の設定（`args`）に`--config <path>`以外の
  引数を書いている場合は、警告が出ないか確かめる

## 🔐 v0.19.0 - HTTPモードの認可・ツールの権限・監査ログ

**Release Date:** 2026-11-08
**Focus:** HTTPモードを組織で安全に使うための機能（OAuth 2.1、ツールの権限、監査ログ）と、MCPのプロトコル版2025-06-18への対応

### ✅ HTTPモードのOAuth 2.1（#420）

- `[transport.http.oauth]`で、外部の認可サーバー（Keycloak・Okta・
  Microsoft Entra ID等）が発行したアクセストークン（JWT）を受け付ける。
  MCPの仕様（2025-06-18の「Authorization」）のリソースサーバーとして動き、
  ログイン（SSO・LDAP/AD・MFA）は認可サーバーが受け持つ
- 署名・発行者・有効期限・対象（`aud`）を確かめる。別のサービス向けの
  トークン、共有鍵（HS256等）・署名なしのトークンは受け付けない
- Protected Resource Metadata（RFC 9728）を公開し、401・403に
  `WWW-Authenticate`を付ける。APIキーと併用できる

### ✅ APIキー・トークンごとのツールの権限（#52）

- APIキーの`tools`、OAuthの`scope_tools`で、使えるツールを指定できる。
  ツール名、`*`を使うパターン（`fs__*`等）、`@read_only`（読み取り専用の
  ツール）が使える。省略時は、これまでどおりすべて使える
- 使えないツールは一覧に出さず、呼び出しは拒否して監査ログに残す

### ✅ 監査ログ（#416、#55）

- 書き込み先を`[audit]`で指定できる。省略時は、設定ファイルと同じフォルダの
  `audit.log`。サイズでのローテーション（既定100MB・5ファイル）を実装した
- ツール呼び出しの記録に、呼び出し元（`api_key:<name>`・`oauth:<client>`・
  STDIOは`local`）、利用者、IPアドレス、所要時間を加えた。HTTPモードの
  認証の失敗も記録する。キー・トークン・ツールの引数は記録しない

### ✅ MCPのプロトコル版2025-06-18（#417）

- クライアントが要求した版（`2025-06-18`・`2024-11-05`）で答える
- ツールのannotations（読み取り専用・破壊的等）、`outputSchema`、
  `structuredContent`を、`2025-06-18`で話すクライアントに渡す。WordPressの
  ツールにもannotationsを付けた

### ✅ プラグインの隔離（#411、#413）

- プラグインを、Dockerコンテナの中（`[plugins.container]`）や、Kubernetesの
  Job（`[plugins.kubernetes]`）として起動できる。既定でネットワークなし・
  読み取り専用のルートファイルシステム・リソースの上限付き

### 🐛 修正

- 監査ログが、mcp-rsの作業フォルダの`audit.log`に書かれていた問題（#416）。
  Claude Desktop等から起動した場合、記録されていなかった可能性が高い
- 監査ログの書き込みが、終わる前にファイルを閉じることがあった問題（#55で発見）
- `HttpTransport::transport_info()`が、待ち受けたアドレスの代わりに設定の
  アドレスを返しえた問題（#265）

### ⚠️ 挙動の変更

- 監査ログの書き込み先が、設定ファイルと同じフォルダの`audit.log`になった。
  起動時のログに書き込み先が出る（`📝 監査ログ: <path>`）。設定ファイルを
  使わずに起動した場合は、ファイルに書かない（`[audit] file_path`に絶対パスを
  指定すれば書く）
- WordPressの読み取りのツールも監査ログに記録する（以前は変更するツールだけ）。
  ログが増えるため、ローテーションの設定を確かめる
- `initialize`で、クライアントが`2025-06-18`を要求すれば`2025-06-18`で答える
  （以前は常に`2024-11-05`）。プラグインには`2025-06-18`を要求する

### 🗑️ 削除

- 本体から使われていなかったコードを削除した: `core`モジュール（#409）、
  `security::auth`のJWT・OAuth2・セッション認証・MFA・`compliance`等（#421）

### 📚 ライブラリとして使う場合

公開APIに互換性の無い変更がある。詳しくはCHANGELOG.mdを参照。

- `mcp::Tool`に項目を追加した（構造体リテラルには`..Default::default()`が要る）
- `transport::http::JsonRpcRequestHandler::handle_jsonrpc`に、呼び出し元
  （`mcp::Caller`）の引数を追加した
- `AuditConfig::default()`はファイルに書かない。`plugin_proxy::start_plugins`は
  監査ログを受け取る
- 上記の削除したモジュール・機能（features）の`mfa`・`mfa-full`

## 🌐 v0.18.4 - HTTPモードの修正

**Release Date:** 2026-11-08
**Focus:** HTTPモードで、MCPのリクエストが処理されていなかった問題の修正

### ✅ HTTPモード（#400）

- HTTPモード（`[transport] type = "http"`）で、MCPのリクエストが処理されず、
  すべて30秒後に`408`になっていた問題を修正。`/mcp`（と`/`）へのPOSTと、
  `enable_websocket_upgrade`が有効なら`/ws`のWebSocketで、STDIOモードと
  同じツール（WordPress・プラグイン）が使える
- 同じ`id`を使う複数のクライアントの応答が入れ替わらないよう、リクエスト
  ごとに直接処理する
- APIキー認証等の受け付け時のチェックは、これまでどおりかかる

### ⚠️ 挙動の変更

- プラグイン（`[[plugins]]`）が、HTTPモードでも起動するようになった
  （v0.18.3ではHTTPモードでは無視していた）。HTTPの待ち受けに届く人は
  誰でもプラグインのツールを呼べるため、自分のマシン以外から届く場合は
  APIキー認証を有効にする
- `[transport] type`が`stdio`・`http`以外（未指定を含む）の場合は、
  STDIOモードで動く（以前は処理しないまま待ち続けていた）

## 🔌 v0.18.3 - プラグイン（段階1）・投稿のスラッグ指定

**Release Date:** 2026-11-08
**Focus:** 別プロセスのMCPサーバーをプラグインとして中継する機能（#392の
段階1）と、投稿・固定ページのスラッグ指定

### ✅ プラグイン（#394、STDIOモードのみ）

- 設定の`[[plugins]]`で指定したコマンドを、別プロセスのMCPサーバーとして
  起動し、そのツールを`<プラグイン名>__<ツール名>`として使えるようにした。
  Node.js等、どの言語で書かれたMCPサーバーでも使える
- プラグインには本体の環境変数を渡さず、`env`で指定したものだけを渡す
  （WordPressの認証情報等は渡らない）。本体側で、レート制限・監査ログ・
  タイムアウト・応答サイズの上限をかける
- 起動できないプラグインは警告を出して飛ばし、本体は起動を続ける。
  異常終了・無応答のプラグインのツールはエラーを返す
- ファイル・ネットワークは隔離しない。信頼できるプラグインにのみ使う
  （コンテナでの隔離は今後、#392）。HTTPモードは#400の修正後に対応する
- 詳しくは`website/docs/plugins.md`

### ⚠️ プラグインを追加するときの注意

- 編集するのは、MCPクライアントの設定で`--config`に指定している設定
  ファイル（Claude デスクトップアプリなら`claude_desktop_config.json`の
  mcp-rsの`args`）。設定ファイルを複数持っている場合、他のファイルを
  編集しても反映されない
- v0.18.1以前のひな形から作った設定ファイルに残っている`[plugins]`
  （`search_paths`等）と`[plugins.*]`は、先に削除する。`[[plugins]]`と
  同じファイルにあるとmcp-rsが起動しない（エラーに、その旨を表示する）。
  プラグインを使わない場合は、残っていても問題ない

### ✅ WordPressツール

- 投稿・固定ページを作成・更新するツールに`slug`引数を追加（#398）。
  日本語のタイトルの記事に、英語のスラッグを付けられる。結果と`get_post`
  には、WordPressが実際に設定したスラッグを表示する

### ✅ MCPプロトコル

- STDIOモードで、登録したすべてのハンドラーのツール・リソースを扱うように
  した（#401）。`initialize`の`serverInfo`は`mcp-rs`と本体のバージョンに
  なった（以前は`mcp-rs-wordpress` 0.1.0）

## 🧹 v0.18.2 - WordPressへの再送の修正・未使用コードの削除

**Release Date:** 2026-11-07
**Focus:** タイムアウト・5xxのときに作成・削除のリクエストを再送していた
問題の修正と、本体に接続されていなかったコードの削除

### ✅ WordPressツール

- WordPressへのリクエストがタイムアウトや5xxで失敗したとき、作成（POST）・
  削除（DELETE）のリクエストを再送しないよう修正（#388）。1回目が処理済み
  だった場合に、`upload_media`でメディアが重複したり、`delete_*`で削除
  できているのに404のエラーになったりしていた。GET・PUTはこれまでどおり
  再送し、接続できなかった場合と429はメソッドを問わず再送する

### ⚠️ 削除したもの

本体に接続されておらず、動いていなかったコードを削除した。mcp-rsを
MCPサーバーとして使う場合の動作は変わらない。ライブラリとして使っている
場合は、以下の公開モジュールが無くなる

- 対話式のセットアップ（`--setup-config`等）と実行時の対話式コントローラー
  （#386）。`mcp_rs::runtime_control`・`config::ConfigSwitcher`を削除。
  設定ファイルは`configs/production/`のものを使う
- Kubernetes連携モジュール`src/k8s/`（`mcp_rs::k8s`）と、対応するCRD
  （#305）。オペレーター（`mcp-operator`）の`MCPServer`等は変更なし
- プラグイン実装（`mcp_rs::plugin`・`plugins`・`plugin_isolation`・
  `docker_runtime`、`docker-runtime`機能、オペレーターのPlugin）と、
  設定の`[plugins]`（#393）。`[plugins]`が設定ファイルに残っていても
  無視される。プラグイン機構は、各プラグインを独立したMCPサーバーとして
  別プロセスで動かす方式で作り直す（#392・#394）

### ✅ その他

- example`wordpress_blog_service_demo`が、Application Passwordの先頭
  4文字を表示していた問題を修正（#386）

## 🛠️ v0.18.1 - WordPressツールの改善・MCPプロトコル準拠の修正

**Release Date:** 2026-11-07
**Focus:** Claude Code・Claude デスクトップアプリから実機（redring.jp）で
使って見つかったWordPressツールの不具合修正と使い勝手の改善、MCPの
通知の扱いの修正

### ⚠️ 挙動の変更

- `create_advanced_post`・`create_post_with_embeds`は、`status`を指定
  しない場合に下書きを作成するようになった（#367）。公開するには
  `status: "publish"`を指定する。ライブラリの`PostCreateParams`の
  `Default`も`draft`になった
- `get_post`は本文を全文返し、既定では編集用の原文（Gutenbergのブロック
  区切りを含む）を返すようになった（#356）。以前の表示に近い形が必要な
  場合は`format: "text"`を指定する

### ✅ WordPressツール

- `upload_media`に`file_path`引数を追加（#380）。手元のファイルを
  指定してアップロードでき、AIがbase64を書き出す必要がなくなった。
  既定では無効で、`upload_allowed_dirs`で許可したフォルダの中だけを読む
- `get_post`にアイキャッチ画像（メディアIDとURL）を表示（#378）
- `delete_media`を`force: true`で呼ぶと、削除に成功しているのに404の
  エラーを返していた問題を修正（#383）。成功の応答を解析できないときに
  同じリクエストを再送していた。再送そのものもやめ、501は再送しない
- `create_post_with_featured_image`が常に失敗していた問題を修正（#367）

### ✅ 設定・認証情報

- `mcp-rs encrypt-wordpress-credentials`サブコマンドを追加（#355）。
  `encrypted_credentials`のセクションを生成する。パスワードは入力中も
  表示せず、コマンドライン引数でも受け付けない
- `--config`を省略して起動したときの設定読み込みの問題を修正（#375）。
  標準出力への出力でSTDIOの通信を壊すおそれ、`~`が展開されない、
  `[transport] type`が読み込めない、の3点

### ✅ MCPプロトコル

- STDIOサーバーが、JSON-RPCの通知にエラー応答を返していた問題を修正
  （#360）
- HTTP transportが、通知に本文付きの応答を返していた問題を修正（#374）。
  本文なしの`202 Accepted`を返す

### ✅ ビルド

- 開発用ビルドのデバッグ情報を行番号のみにし、`target`の肥大化（約70GB）
  を解消（#371）
- 将来非互換警告（`proc-macro-error2`）を解消（#369）

## 🔒 v0.18.0 - セキュリティ強化

**Release Date:** 2026-11-06
**Focus:** セキュリティ観点での不足点の洗い出し（Epic #341ほか）で見つかった、
実装済みだが実際のリクエストパスに配線されていなかったセキュリティ機能の
配線と、依存関係の脆弱性対応

### ⚠️ 挙動の変更

- `upload_media`は許可リストにある形式（画像・PDF・動画・音声）のみを
  受け付けるようになった。SVG・テキスト・Office文書（docx等）・movは
  拒否される。また拡張子がMIMEタイプと一致し、内容がその形式のマジック
  ナンバーを持つ必要がある
- WordPressを有効（`enabled = true`）にしているのに認証情報が無い設定は、
  起動時にエラーになる

### ✅ 認証・アクセス制御

- HTTP/WebSocket transportにAPIキー認証を追加（#342）。それまでは
  リスナーに到達できる任意のクライアントが、認証なしで`delete_post`等の
  変更系ツールを呼び出せた。`auth_enabled = true`で有効化し、
  `Authorization: Bearer <key>`または`X-Api-Key`でキーを送る。失効・
  期限切れのキーも拒否する。既定は無効で、STDIOは対象外
- WordPressツール呼び出しにレート制限を適用（#343）。`RateLimiter`は
  保持されていたが一度も参照されていなかった

### ✅ 監査ログ

- WordPressの変更系ツール（`create_*`/`update_*`/`delete_*`/
  `upload_*`/`set_*`）の呼び出しを、成功・失敗を問わず監査ログに記録
  （#344）。入力検証やレート制限で拒否された呼び出しも記録する
- 監査ログのファイル出力が追記ではなく毎回上書きになっており、最新の
  1件しか残っていなかった既存の不具合を修正

### ✅ 認証情報の保護

- 設定ファイルの`encrypted_credentials`を実際に復号して使うよう配線
  （#338）。復号鍵（マスターパスワード）は`WORDPRESS_MASTER_PASSWORD`
  環境変数からのみ読み込む。3つの設定読み込みパス（起動時・
  `--config`指定時・動的リロード）すべてに対応
- `WordPressConfig`/`WordPressHandler`のDebug出力でパスワードを伏せる

### ✅ メディアアップロードの検証

- `upload_media`にMIME許可リスト・拡張子とMIMEの一致・マジックナンバー
  による内容検証・ファイル名の検証・サイズ上限（10 MiB）を追加（#339）。
  WordPressは保存形式を拡張子で決めるため、拡張子を検証しないと画像と
  称してHTMLを保存させる格納型XSSが成立していた

### ✅ 依存関係の脆弱性

- v0.17.3に含まれていた既知の脆弱性10件のうち9件を依存関係の更新で
  解消（TLSの証明書検証に関わるrustls-webpki・webpki-rootsを含む）。
  修正版のないRUSTSEC-2026-0387（crypto-bigint）は、jsonwebtoken 11.x
  への破壊的な移行が必要なため理由を付けて無視
- `cargo audit`の日次定期実行を追加（#340）。それまでの定期実行は結果を
  握りつぶしており、脆弱性を含むブランチでも成功扱いになっていた。
  develop/mainを監査し、検知時はIssueを自動作成する

## 🛠️ v0.17.3 - WordPress実機バグ修正・ログ出力堅牢性向上

**Release Date:** 2026-10-13
**Focus:** Claude Desktop経由での実機（redring.jp、WordPress + AFFINGER）に
対する継続的な実機テストで見つかったWordPressハンドラーのバグ修正と、
ログ出力まわりの堅牢性向上

### ✅ WordPressハンドラー修正

- 一覧系（`get_posts`/`get_pages`/`get_categories`/`get_tags`/
  `get_comments`/`get_media`）がWordPressの既定`per_page=10`で頭打ちに
  なっていた問題を修正し、全ページ取得するように変更（`get_media`は
  `X-WP-Total`も併せて表示）
- WordPressのエラーレスポンス本文（`code`/`message`）を診断に活用する
  よう修正（以前はHTTPステータスのみで原因不明だった）
- `get_post`/`update_post`/`delete_post`が`/wp/v2/posts/{id}`しか
  叩いておらず、固定ページの読み取り・更新・削除ができなかった問題を
  `post_type`パラメーター追加で修正
- `create_post`系の既定ステータスを`publish`から`draft`に変更し、
  意図しない公開を防止
- 日本語slugの表示がパーセントエンコードされたままだった問題を修正
- 投稿本文のHTMLタグをプレーンテキスト化してから表示するよう変更
- `create_category`/`update_category`に`slug`/`parent`、
  `create_tag`/`update_tag`に`slug`パラメーターを追加
- `upload_media`を`multipart/form-data`方式に変更。生バイナリ+
  `Content-Disposition`方式では非ASCIIファイル名（日本語等）が
  `_`に置換され`unnamed-file`扱いになっていた問題を解消
- `tools/call`の失敗（WordPress APIエラー等）がJSON-RPCレベルの
  エラーとして返っていたのを、MCP仕様に沿った
  `CallToolResult{isError: true, content}`形式に修正

### ✅ ログ出力の堅牢性向上

- ログディレクトリが存在するが書き込み不可な場合（例:
  `C:\Program Files\...`配下に非昇格プロセスから書き込む場合）に
  `rolling::daily()`等の内部`.expect()`でサーバー全体がパニックして
  起動できなくなっていた問題を修正。フォールブルな`Builder::build()`
  に切り替え、失敗時はコンソール出力のみへ縮退するよう変更
- ログ出力先を、設定/既定のディレクトリ→`%USERPROFILE%\.mcp-rs\logs`
  （Windows）→`./logs`→システムテンプディレクトリの順に、実際の
  書き込み＋readback確認込みで解決するフォールバックチェーンを追加
  （`%LOCALAPPDATA%`はMSIXパッケージのClaude Desktopからの子プロセスで
  パス仮想化されうるため避けた）
- `non_blocking()`の書き込みガードが即座にdropされ、起動直後に
  バックグラウンドの書き込みスレッドが終了し、以後のログがほぼ
  すべて実際にはファイルへ届かなくなっていた重大な既存バグを修正
- 起動時に解決したログ出力先（フォールバック理由含む）を常にstderrへ
  告知し、`wordpress_health_check`にもファイルサイズ・最終書き込み
  時刻込みで表示するよう変更
- ファイル出力にANSIエスケープコードが混入していた問題を修正
- 複数のmcp-rsプロセスが同一ログファイルへ同時に書き込む場合に備え、
  各行に`[pid N]`を付与するカスタムフォーマッターを追加
- タイムスタンプをUTCからミリ秒精度・タイムゾーン付きのローカル時刻
  表記に統一
- `main.rs`のバージョン表記ハードコードを`env!("CARGO_PKG_VERSION")`
  に統一

## 🛠️ v0.17.2 - Claude Desktop起動不具合修正

**Release Date:** 2026-10-09
**Focus:** Claude Desktop（STDIO transport）から起動してもMCPサーバーが
リクエストを処理しなかった問題の修正

### ✅ 修正内容

- `Runtime::initialize()`がtransportを起動するだけで、実際にそれを
  読み続ける`Runtime::run()`を一度も呼んでいなかったため、通常起動
  パスではどのtransportでもリクエストが一切処理されていなかった。
  STDIO設定時は独立して動作する`McpServer::run_stdio()`
  （改行区切りJSON-RPCの読み取り・ディスパッチループ）へ
  ルーティングするよう変更
- `configs/production/claude-desktop.toml`等が`type = "stdio"`と
  書いているが`TransportConfig.transport_type`フィールドと一致せず
  黙って`None`にデシリアライズされ、上記の新しい分岐が発火しなかった
  問題を`#[serde(alias = "type")]`追加で修正
- 回帰テスト`test_transport_type_accepts_type_alias`を追加

## 🛠️ v0.17.1 - デプロイCI修正

**Release Date:** 2026-10-03
**Focus:** v0.17.0タグpush時にDockerイメージの公開が失敗していた問題の修正

### ✅ 修正内容

- `deploy.yml`の`docker/metadata-action`が、タグpush時に`{{branch}}`が
  空文字列になることで不正なDockerタグ（`ghcr.io/n-takatsu/mcp-rs:-<sha>`）
  を生成し、Dockerイメージのビルド・公開が失敗していた問題を修正
- 該当するSHAタグパターンをブランチrefの場合のみ有効化

## 🔐 v0.17.0 - エンタープライズセキュリティ強化完成 (Epic #219)

**Release Date:** 2026-10-03
**Focus:** mTLS・ゼロトラスト・HSM・IDS/IPS・量子耐性暗号・GDPR/CCPA対応まで、
多層防御のセキュリティ強化計画（Security Enhancement Phase 3）が全フェーズ完了

### ✅ Phase 3.1: Critical Security

1. **mTLS（相互TLS認証）** (#221, #254)
   - HTTPトランスポートへの完全実装
   - クライアント証明書なしのリクエストを拒否
   - 有効なCA署名証明書を受理
2. **ネットワークポリシーとローカル実行制限** (#220, #256)
   - bind時点でのローカル限定ポリシー適用
3. **なりすまし防止・リプレイ攻撃対策** (#222, #259)
   - HTTP / WebSocket / プラグインブローカーへの統合
4. **TLS/SSL強制とHSTS** (#224, #261)
   - HTTPトランスポートおよびWebSocket(WSS)の両方に強制適用

### ✅ Phase 3.2: High Priority Security

1. **カラムレベル暗号化 + RBAC統合** (#223, #260, #308)
   - `DatabaseHandler`のクエリパスへの実配線
   - 関連するビルディングブロックのバグ修正
2. **プラグイン間E2E暗号化の鍵交換フロー** (#225)
   - X25519 ECDH + HKDF-SHA256
   - Perfect Forward Secrecy・自動鍵ローテーション・グレースピリオド対応
3. **堅牢化修正**
   - `CommunicationBroker`のメッセージ配送不具合
   - Redisの`DEL`コマンドを既定でブロック
   - SQLiteトランザクション分離の修正
   - KubernetesのNetworkPolicyを実CNI下で検証・調整
   - プラグインネットワーク隔離の修正

### ✅ Phase 3.3: Advanced Security

1. **ゼロトラスト・マイクロセグメンテーション** (#226)
   - DBクエリ実行パスへの実配線
2. **HSM統合（PKCS#11）** (#227)
   - カラム暗号化への追加
3. **IDS/IPS** (#228)
   - 既存IDSをHTTPトランスポート層へ実配線
   - IPSブロックを実装

### ✅ Phase 3.4: Future Security（スコープ縮小の上で実装）

1. **量子耐性暗号（ML-KEM-768ハイブリッド鍵交換）** (#230)
   - プラグイン間E2E暗号化にX25519とのハイブリッドKEMコンバイナーとして追加
   - NIST FIPS 203準拠、RustCryptoファミリーの`ml-kem`クレートを採用
2. **GDPR/CCPAコンプライアンス自動化** (#229)
   - mcp-rs自身が保持するアカウントデータ（APIキー・セッション・監査ログ）に
     対する削除権・アクセス権として実装
   - 外部バックエンドDBのデータはスコープ外（データ所有側の責務）

### ✅ その他の統合・改善

- 脅威インテリジェンス統合 (#211)
- Dockerランタイム統合の完成 (#212)
- WebSocket Transport基盤の実装 (#213)
- PostgreSQL最適化 Phase 2 (#214)
- パフォーマンス最適化提案エンジン (#177)
- Analyticsモジュールのリファクタリング
- `cargo clippy --all-targets`警告の解消、WordPress関連の各種修正

## 🚀 v0.16.0 - WebSocket通信強化とプラグイン分離完成

**Release Date:** 2025-12-22  
**Focus:** WebSocket機能の大幅拡張とプラグイン分離システムの完成

### ✅ WebSocket Transport 大規模機能追加 (Issues #193-197)

#### 🌐 WebSocket Server & LLM Integration

**5つの主要機能を実装**:

1. **WebSocket Server Mode** (#197)
   - 双方向WebSocket通信のサーバーモード実装
   - 接続管理とクライアントトラッキング
   - Ping/Pongによるヘルスチェック機能
   - タイムアウト管理と自動切断

2. **LLM Streaming Integration** (#196)
   - **OpenAI GPT-4**: ストリーミングAPI完全対応
   - **Anthropic Claude 3.5 Sonnet**: リアルタイム応答生成
   - トークン使用量の追跡と統計情報
   - エラーハンドリングと自動再試行
   - 3つの実装例:
     - `websocket_echo_server.rs`: 210行（基本エコーサーバー）
     - `websocket_llm_chat.rs`: 204行（LLMチャット）
     - `websocket_load_balanced.rs`: 264行（負荷分散）

3. **Connection Pool & Load Balancing** (#195)
   - **3つの負荷分散アルゴリズム**:
     - RoundRobin: 順次分散
     - LeastConnections: 最小接続数優先
     - Random: ランダム分散
   - ヘルスチェックと自動フェイルオーバー
   - 接続プール管理と再利用
   - 詳細な統計情報とメトリクス

4. **Metrics, Rate Limiting & Compression** (#194)
   - **リアルタイムメトリクス**:
     - メッセージ数、バイト数、レイテンシ
     - 成功率、エラー率の追跡
   - **3種類のレート制限**:
     - TokenBucket: バースト対応
     - LeakyBucket: 均一な処理速度
     - SlidingWindow: 時間窓ベース
   - **メッセージ圧縮**: gzip/deflateで帯域幅削減

5. **Tests, Benchmarks & Documentation** (#193)
   - **統合テスト**: 224行の包括的テスト
   - **ベンチマーク**: 294行の性能測定コード
   - **詳細ドキュメント**: 3つの大型ガイド
     - `websocket-guide.md`: 508行
     - `websocket-performance.md`: 614行
     - `llm-integration-guide.md`: 631行

#### 📊 統計

- **新規ファイル**: 10個（examples 3個、tests 1個、benches 1個、docs 3個、実装2個）
- **追加コード行数**: 約2,950行
- **ドキュメント**: 1,753行の詳細ガイド
- **テスト**: 224テストケース（100% pass）

### ✅ Plugin Isolation System 完成 (Issue #190)

#### 🔌 プラグイン間通信とエラーハンドリング

**主要機能**:

1. **Inter-Plugin Communication** (`inter_plugin_comm.rs`)
   - メッセージベースの通信システム
   - Pub/Subパターンによるイベント配信
   - 型安全なメッセージングAPI
   - 581行の実装

2. **Advanced Error Handling** (`error_handler.rs`)
   - 包括的エラー分類と復旧戦略
   - エラーコンテキストの伝播
   - 自動リトライとサーキットブレーカー
   - 636行の堅牢な実装

3. **Enhanced Monitoring**
   - プラグイン稼働状態の詳細監視
   - リソース使用量トラッキング
   - パフォーマンスメトリクスとアラート

4. **Docker Runtime Support** (#185)
   - Dockerコンテナでのプラグイン実行
   - コンテナライフサイクル管理
   - セキュリティスキャンとコンプライアンス
   - 統合テスト: 270行（100% pass）

#### 📚 プラグイン開発者向けドキュメント

**4つの包括的ガイド**:

1. `docker-runtime-guide.md`: 454行（実装詳細）
2. `plugin-developer-guide.md`: 352行（開発者ガイド）
3. `plugin-security-guide.md`: 403行（セキュリティ）
4. `plugin-troubleshooting-guide.md`: 504行（トラブルシューティング）

**合計**: 1,713行の開発者サポートドキュメント

### 🧪 品質保証

- **全567テスト合格** (100% pass rate)
  - ライブラリテスト: 567/567 ✅
  - WebSocket統合テスト: 224ケース ✅
  - Docker Runtime統合テスト: 270行 ✅
  - プラグイン分離テスト: 432行 ✅
- **Clippy警告ゼロ**: 全モジュールでクリーン
- **フォーマットチェック通過**: cargo fmt準拠
- **ベンチマーク**: WebSocket、プラグイン分離の性能測定完備

### 📦 互換性

- **破壊的変更なし**: 完全な後方互換性を維持
- **Axum 0.8対応**: 最新フレームワークに完全対応
- **既存機能の保持**: 全ての既存機能が正常動作

### 🎯 主な改善点

1. **WebSocket通信の実用性向上**
   - LLMとの統合によりAIアプリケーション開発が容易に
   - 負荷分散とフェイルオーバーでエンタープライズ対応
   - メトリクスとレート制限で運用品質向上

2. **プラグインシステムの成熟**
   - プラグイン間通信により複雑なワークフロー実現
   - エラーハンドリングで安定性向上
   - Docker統合でデプロイメントが柔軟に

3. **開発者体験の向上**
   - 3,466行のドキュメント追加
   - 実践的な実装例3つ
   - トラブルシューティングガイド完備

### 📈 プロジェクト規模

- **総コード行数**: 約70,000行以上
- **ドキュメント**: 40,000行以上
- **テストカバレッジ**: 567テスト（100% pass）
- **ベンチマーク**: 15カテゴリ

---

## 🚀 v0.17.0 - Code Architecture Refactoring

**Release Date:** 2025-12-15
**Focus:** mod.rsアンチパターン解消による保守性・可読性の向上

### ✅ Major Refactoring (Issues #162-166)

#### 🏗️ Module Structure Improvements

**5つの主要モジュールを責務別に分割**:

1. **Analytics Modules** (#162)
   - `analytics/anomaly`: 302行 → 4ファイル (types, detector, realtime, mod)
   - `analytics/prediction`: 259行 → 4ファイル (types, predictor, trend, mod)

2. **Operator Module** (#163)
   - `operator`: 312行 → 6ファイル (types, resources, mcpserver, plugin, security, mod)

3. **Plugin Isolation Module** (#164)
   - `plugin_isolation`: 560行 → 5ファイル (types, config, manager, health, mod)
   - 最大のmod.rsファイルを分割

4. **Security IDS Module** (#165)
   - `security/ids`: 544行 → 4ファイル (types, config, detector, mod)

5. **Transport Module** (#166)
   - `transport`: 260行 → 6ファイル (types, transport_trait, error, config, factory, mod)

#### 📊 統計

- **削除**: 1,351行の巨大mod.rsファイル
- **追加**: 1,453行の明確に分離されたモジュール
- **新規ファイル**: 13個
- **変更ファイル**: 20個

#### ✨ メリット

- **Single Responsibility**: 各ファイルが1つの責務を持つ
- **Maintainability**: 型定義、設定、実装の明確な分離
- **Testability**: テストがより独立し理解しやすく
- **Navigation**: IDE内でのコードナビゲーション改善
- **Modularity**: 再利用性と拡張性の向上

#### 🧪 品質保証

- **全377テスト合格** (100% pass rate)
- **Clippy警告ゼロ**: 全モジュールでクリーン
- **フォーマットチェック通過**: cargo fmt準拠
- **Public API不変**: 破壊的変更なし

#### 📦 関連PR

- PR #168: Operator module refactoring
- PR #169: Plugin isolation module refactoring
- PR #170: Security IDS module refactoring
- PR #171: Transport module refactoring
- PR #172: Analytics modules refactoring (to develop)

---

## 🚀 v0.16.0 - PostgreSQL Phase 2 完成

**Release Date:** 2025-11-23
**Focus:** PostgreSQL統合とマルチデータベース対応の完全実装

### ✅ Phase 2 完了

#### 🗄️ PostgreSQL Engine 実装

- **PostgreSQL Backend**: sqlx 0.8を使用した完全なPostgreSQL対応
- **5個の実装モジュール** (1,254行)
  - `mod.rs`: DatabaseEngine trait実装
  - `connection.rs`: 接続プール管理とヘルスチェック
  - `prepared.rs`: パラメータ化クエリ実行 ($1, $2... プレースホルダ)
  - `transaction.rs`: ACID トランザクション・セーブポイント対応
  - `json_support.rs`: JSON/JSONB 型のネイティブサポート

#### ✨ 主要機能

- **パラメータ化クエリ**: SQLインジェクション防止の完全実装
- **トランザクション管理**: 4つの分離レベル (Serializable, RepeatableRead, ReadCommitted, ReadUncommitted)
- **セーブポイント**: ネストされたトランザクション対応
- **JSON操作**: PostgreSQLネイティブJSON/JSONB型のフルサポート
- **接続プール**: 健全性チェック・タイムアウト設定・統計情報取得

#### 🧪 テスト・品質保証

- **243テスト全て合格** (100% pass rate)
  - ライブラリテスト: 126/126 ✅
  - 統合テスト: 117/117 ✅
- **コンパイラ警告ゼロ**: clippy・rustc全て合格
- **IDE診断ゼロ**: VS Code warnings完全解決
- **ベンチマーク準備**: 15カテゴリ・484行

#### 🔧 開発環境配置

- **Docker Compose**: PostgreSQL 15 Alpine環境
- **VS Code設定**: cSpell・markdownlint・rust-analyzer最適化
- **CI/CD対応**: Pre-commit check完備

### 🎯 成功指標 (全て達成)

| 指標 | 目標 | 達成 |
|------|------|------|
| **テスト合格率** | 100% | ✅ 243/243 |
| **コンパイラエラー** | 0 | ✅ 0 |
| **警告** | 0 | ✅ 0 |
| **コード行数** | 1,254 | ✅ 実装完了 |

---

## 🚀 v0.15.0 - ユーザーフレンドリーな設定管理システム

**Release Date:** 2025-11-08
**Focus:** 初心者から上級者まで使いやすい包括的な設定管理とセットアップ体験

### 🎯 Major Features

#### 🔧 対話的設定セットアップ

- **`--setup-config`**: WordPress接続テスト付きの対話的設定作成ウィザード
- **`--demo-setup`**: 安全なデモンストレーションモードでの機能体験
- **リアルタイム接続検証**: WordPress API接続の即座テストと詳細エラー診断
- **クロスプラットフォーム対応**: crossterm使用のターミナルUI

#### 🔄 動的設定管理システム

- **`--switch-config`**: 実行時の設定ファイル動的切り替え
- **`--config <file>`**: カスタム設定ファイルの指定起動
- **`--reload-config`**: 設定の動的再読み込み（実行中サーバー向け）
- **設定ファイル自動検出**: `mcp-config.toml` → `config.toml` → `config/mcp.toml`

#### 🤖 自動化とユーザビリティ

- **設定ファイル不存在時の自動セットアップ起動**
- **包括的なヘルプシステム** (`--help`)
- **WordPress接続テスト機能** - 認証情報の即座検証
- **分かりやすい日本語エラーメッセージ**

### 🔧 Technical Improvements

#### 🏗️ 新しいモジュール構造

- **`src/setup/`**: 対話的セットアップシステム
  - `ui.rs`: crossterm使用のターミナルUI実装
  - `validator.rs`: WordPress接続検証とテスト
  - `demo.rs`: 安全なデモンストレーション環境
- **`src/config/dynamic.rs`**: 動的設定管理とリアルタイム切り替え

#### 🛡️ ロバストな入力処理

- **EOF検出と再試行制限**: パイプ入力時の無限ループ防止
- **入力ストリーム終了の適切な処理**
- **非対話環境での自動フォールバック**

#### 🎨 ユーザーエクスペリエンス向上

- **スピナーアニメーション**: 接続テスト中の視覚的フィードバック
- **カラフルなターミナル出力**: 成功/エラー/警告の色分け表示
- **プログレス表示**: セットアップ進行状況の明確な表示

### 🌐 ドキュメントとGitHub Pages

- **美しいランディングページ**: レスポンシブデザインのindex.html
- **GitHub Pages 404エラー修正**: 適切なJekyll設定とpermalink構造
- **包括的なREADME更新**: 動的設定管理機能の詳細説明

### 🧪 Testing & Validation

- **フォーマットチェック完全対応**: `cargo fmt --all -- --check` 通過
- **Clippy警告完全修正**: 冗長なクロージャの最適化
- **全コマンドオプションの動作確認**: `--setup-config`, `--switch-config`, etc.
- **WordPress接続テスト**: 実際のAPI接続による検証

### 📦 Dependencies Added

- `ratatui = "0.27"` - Terminal UI framework
- `crossterm = "0.27"` - Cross-platform terminal manipulation
- `tui-input = "0.8"` - Input handling utilities

---

## ✅ v0.14.0 - Policy Hot-Reload System (Epic #15)

**Release Date:** 2025-11-04
**Focus:** Live Configuration Management

### 📋 Policy Hot-Reload Features

- **Real-time Policy Monitoring**
  - File system watcher with debouncing (200ms)
  - Automatic detection of `.toml` policy changes
  - Non-blocking reload operations

- **4-Level Validation Pipeline**
  1. **Syntax Validation**: TOML parsing and structure verification
  2. **Semantic Validation**: Business logic and constraint checking
  3. **Security Validation**: Security rule verification and threat detection
  4. **Integration Validation**: Cross-component compatibility testing

- **Policy Application Engine**
  - Diff-based policy updates for minimal disruption
  - Rollback capabilities on validation failures
  - Comprehensive audit logging for all changes

### 📊 Performance Metrics

- **Reload Time**: 15-35ms end-to-end
- **Validation Speed**: 2-8ms per validation level
- **Memory Usage**: <5MB additional overhead
- **File Watch Latency**: <100ms detection time

### 🧪 Testing Coverage

- 6 comprehensive integration tests
- Hot-reload stress testing with rapid file changes
- Error handling validation for malformed policies
- Performance benchmarking suite

---

## 🗓️ Upcoming Releases

## v0.16.0 - Advanced Dashboard Features (Planned: 2025-11-06)

- Real-time charts and graphs visualization
- Historical metrics with trend analysis
- Alert system integration
- Export capabilities for monitoring data

## v0.17.0 - Auto-scaling & Health Checks (Planned: 2025-11-08)

- Automatic traffic adjustment based on SLA metrics
- Health check integration for validation
- Circuit breaker pattern implementation
- Promotion criteria automation

## v0.18.0 - Multi-Environment Deployment (Planned: 2025-11-10)

- Staging → Production pipeline automation
- Environment-specific policy management
- Cross-environment metrics comparison
- Advanced rollback strategies

---

## 📋 Version Numbering Strategy

We use a **0.01 increment versioning** approach for granular development tracking:

## Version Format: `0.XX.Y`

- **Major (0)**: Pre-1.0 development phase
- **Minor (XX)**: Feature releases with significant functionality (0.01 increments)
- **Patch (Y)**: Bug fixes and minor improvements within a feature release

## Development Phases

- **v0.01.0 - v0.10.0**: Foundation and Core Protocol Implementation
- **v0.11.0 - v0.20.0**: Advanced Features and Enterprise Capabilities
- **v0.21.0 - v0.30.0**: Cloud Integration and Scalability
- **v0.31.0 - v0.99.0**: Production Hardening and Ecosystem
- **v1.00.0+**: Production Release and Long-term Support

## Release Criteria for 0.01 Increments

Each 0.01 version must include:

1. **Functional Completeness**: All advertised features fully implemented
2. **Test Coverage**: Comprehensive integration and unit tests
3. **Documentation**: Updated README, architecture docs, and examples
4. **Performance Validation**: Benchmarking and optimization verification
5. **Code Quality**: Zero compiler warnings and clean code standards

---

## 🚀 Migration Guides

## Upgrading from v0.14.0 to v0.15.0

### New Dependencies

Add to your `Cargo.toml`:

```toml
ratatui = "0.27"
crossterm = "0.27"
tui-input = "0.8"

```

### API Changes

- New `CanaryDeploymentManager` for traffic management
- Dashboard integration through `run_dashboard()` function
- Enhanced event system with `CanaryEvent` types

### Configuration Updates

No breaking changes to existing policy configuration files.

---

## 📞 Support & Feedback

For questions about specific versions or upgrade assistance:

- **GitHub Issues**: [mcp-rs/issues](https://github.com/n-takatsu/mcp-rs/issues)
- **Discussions**: [mcp-rs/discussions](https://github.com/n-takatsu/mcp-rs/discussions)
- **Documentation**: [project-docs/](project-docs/)

---

*Last Updated: 2025-11-05*
*Current Version: v0.15.0*
