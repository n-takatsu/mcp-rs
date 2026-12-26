//! プラグインの信頼度（#844）
//!
//! プラグインを、公式（mcp-rsが作ったもの）・コミュニティ（審査を通ったもの）・
//! 未検証（それ以外）に分ける。信頼度は設定ファイルの自己申告では決めず、
//! mcp-rsの鍵で署名した信頼の一覧（`~/.config/mcp-rs/plugin-trust.json`と、
//! その署名`plugin-trust.json.sig`）から決める。他人が書いた設定ファイルが、
//! 未検証のプラグインを公式と名乗らせられないように。
//!
//! 一覧には、プラグインの実行ファイルとイメージのsha256のダイジェストを載せる。
//! 動かすものが一覧のダイジェストと一致したときだけ、一覧の信頼度にする。
//!
//! - コンテナ・Kubernetes: イメージをダイジェストで固定したもの
//!   （`...@sha256:<64桁>`）。タグだけのイメージは、中身が変わりうるので未検証。
//!   `docker_command`・`kubectl_command`に、`docker`・`podman`・`kubectl`
//!   以外（パスや、ほかのプログラムの名前）を書いたものも、イメージと違う
//!   ものを動かせるので未検証
//! - 子プロセス: `command`が実行ファイルのパスのもの（設定ファイルのフォルダ
//!   からの相対パスは、読むときに絶対パスにしている）。`PATH`から探す名前
//!   （`npx`等）は、何が動くか決まらないので未検証。`LD_PRELOAD`等の、別の
//!   コードを読み込ませる環境変数を`env`に書いたものも未検証
//!
//! 一覧は、リリースのワークフロー（release-binaries.yml）が、`plugins/`の下の
//! プラグインの実行ファイルから作って署名し、リリースに付ける。一覧が無い間、
//! 一覧の署名が合わない間は、すべてのプラグインを未検証として扱う。
//!
//! 表示（`plugin list`・`plugin ui`・`mcp-rs check`・ログ・`mcp_rs_status`）と、
//! 未検証の既定の守り（`plugin add`・`plugin keyring set`での確認、子プロセスで
//! 動かすときの警告、サイトへの書き込みの許可）は、ここで決めた信頼度を使う。

use crate::config::PluginConfig;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// 信頼の一覧のファイルの名前（`~/.config/mcp-rs/`の中）
pub(crate) const TRUST_LIST_FILE: &str = "plugin-trust.json";

/// 信頼の一覧の署名のファイルの名前（Ed25519の署名64バイトを、base64で書く）
pub(crate) const TRUST_LIST_SIGNATURE_FILE: &str = "plugin-trust.json.sig";

/// 信頼の一覧に署名するmcp-rsの公開鍵（Ed25519の32バイトを、base64で書く）。
/// どれか1つで署名が合えば受け入れる（鍵を替えるときに、新旧を並べるため）。
/// 対の秘密鍵は、GitHubの環境plugin-trust-signingのsecretにあり、リリースの
/// ワークフロー（release-binaries.yml）が、署名の後にここの鍵で確かめる。
/// ワークフローは`"<base64>"`の形で探すので、1つずつ引用符で囲んで書く
const TRUST_LIST_KEYS: &[&str] = &[
    // 2026-12-25に作った鍵（#844）
    "H2TkO+xSMdz4YOPgHAQsnja3V5ole6p+YGDlNr8OJLw=",
];

/// `TRUST_LIST_KEYS`の鍵のバイト列。32バイトにならないものは飛ばす
/// （テストで、すべて32バイトになることを確かめる）
fn trust_list_keys() -> Vec<[u8; 32]> {
    use base64::Engine;
    TRUST_LIST_KEYS
        .iter()
        .filter_map(|key| {
            base64::engine::general_purpose::STANDARD
                .decode(key)
                .ok()?
                .try_into()
                .ok()
        })
        .collect()
}

/// 読む一覧の大きさの上限
const MAX_TRUST_LIST_BYTES: u64 = 1024 * 1024;

/// ダイジェストを求める実行ファイルの大きさの上限
const MAX_PROGRAM_BYTES: u64 = 1024 * 1024 * 1024;

/// 一覧の形の版。これ以外の版の一覧は読まない
const TRUST_LIST_FORMAT: u32 = 1;

/// 子プロセスに別のコードを読み込ませる環境変数。`env`にあれば、実行ファイルが
/// 一覧に載っていても未検証にする
const LOADER_ENV_VARS: [&str; 7] = [
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "LD_AUDIT",
    "DYLD_INSERT_LIBRARIES",
    "DYLD_LIBRARY_PATH",
    "DYLD_FRAMEWORK_PATH",
    "DYLD_FALLBACK_LIBRARY_PATH",
];

/// 子プロセスに別のコードを読み込ませる環境変数か（[`LOADER_ENV_VARS`]）。
/// 資格情報ストアからは渡さない（`env`に書けば未検証になる。PR #944のレビュー）
pub(crate) fn is_loader_env_var(name: &str) -> bool {
    LOADER_ENV_VARS.iter().any(|v| v.eq_ignore_ascii_case(name))
}

/// プラグインの信頼度
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PluginTrust {
    /// mcp-rsが作ったプラグイン
    Official,
    /// 審査を通ったプラグイン
    Community,
    /// 上のどちらでもないプラグイン
    Unverified,
}

impl PluginTrust {
    /// 設定の`[[plugins]]`の信頼度
    pub(crate) fn of_config(config: &PluginConfig) -> Self {
        listed(config).map_or(PluginTrust::Unverified, |plugin| plugin.trust)
    }

    /// 表示に使う名前
    pub(crate) fn label(self) -> &'static str {
        match self {
            PluginTrust::Official => "official",
            PluginTrust::Community => "community",
            PluginTrust::Unverified => "unverified",
        }
    }

    /// 未検証なら`true`
    pub(crate) fn is_unverified(self) -> bool {
        self == PluginTrust::Unverified
    }
}

/// 一覧で、`allow_site_writes = true`無しにサイトへの書き込みを許すか。
/// 公式はいつも許し、コミュニティは一覧の`site_writes`で決める（審査で許した
/// ものだけ）。一覧に無いものは許さない
pub(crate) fn listed_site_writes(config: &PluginConfig) -> bool {
    listed(config).is_some_and(|plugin| plugin.site_writes)
}

/// 未検証のプラグインで起きうることの説明（`plugin add`・`plugin keyring set`）
pub(crate) const UNVERIFIED_NOTICE: &str = "mcp-rs has not checked who made this plugin or what it does. It can return wrong or harmful results to the AI, and it can use whatever you give it (environment variables, API keys, the hosts it may reach) as it likes";

/// 一覧に載ったプラグイン
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListedPlugin {
    /// プラグインのID（例：`io.github.n-takatsu/mcp-rs-woocommerce`）
    pub(crate) id: String,
    /// 一覧での信頼度（公式・コミュニティ）
    pub(crate) trust: PluginTrust,
    /// `allow_site_writes = true`無しに、サイトへの書き込みを許すか
    pub(crate) site_writes: bool,
}

/// 署名を確かめた信頼の一覧
#[derive(Debug, Default)]
pub(crate) struct TrustList {
    /// 一覧を作った時（一覧に書いてあるまま。表示に使う）
    issued_at: String,
    /// ダイジェスト（小文字の16進64桁）から、載ったプラグイン
    by_digest: HashMap<String, ListedPlugin>,
}

/// 一覧のファイルの形
#[derive(serde::Deserialize)]
struct TrustListFile {
    format: u32,
    issued_at: String,
    plugins: Vec<TrustListEntry>,
}

/// 一覧のファイルの、プラグイン1つ
#[derive(serde::Deserialize)]
struct TrustListEntry {
    id: String,
    trust: PluginTrust,
    #[serde(default)]
    site_writes: bool,
    sha256: Vec<String>,
}

impl TrustList {
    /// 一覧のファイルの中身`bytes`と、署名のファイルの中身`signature`を確かめて
    /// 読む。`keys`のどれかで署名が合わなければ読まない（中身を見る前に
    /// 確かめる）
    pub(crate) fn verify(bytes: &[u8], signature: &str, keys: &[[u8; 32]]) -> Result<Self, String> {
        use base64::Engine;
        if keys.is_empty() {
            return Err("this build of mcp-rs has no key to check the list with".to_string());
        }
        let signature = base64::engine::general_purpose::STANDARD
            .decode(signature.trim())
            .map_err(|_| format!("{TRUST_LIST_SIGNATURE_FILE} is not base64"))?;
        let signed = keys.iter().any(|key| {
            ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
                .verify(bytes, &signature)
                .is_ok()
        });
        if !signed {
            return Err(format!(
                "the signature in {TRUST_LIST_SIGNATURE_FILE} does not match {TRUST_LIST_FILE}"
            ));
        }
        let file: TrustListFile = serde_json::from_slice(bytes)
            .map_err(|e| format!("{TRUST_LIST_FILE} is signed but cannot be read: {e}"))?;
        if file.format != TRUST_LIST_FORMAT {
            return Err(format!(
                "{TRUST_LIST_FILE} has format {}, which this version of mcp-rs cannot read (it reads format {TRUST_LIST_FORMAT})",
                file.format
            ));
        }
        let mut by_digest = HashMap::new();
        for entry in file.plugins {
            if entry.trust.is_unverified() {
                return Err(format!(
                    "{TRUST_LIST_FILE} lists '{}' as unverified",
                    entry.id
                ));
            }
            let plugin = ListedPlugin {
                site_writes: entry.trust == PluginTrust::Official || entry.site_writes,
                trust: entry.trust,
                id: entry.id,
            };
            for digest in entry.sha256 {
                if !is_sha256_hex(&digest) {
                    return Err(format!(
                        "{TRUST_LIST_FILE} has a digest of '{}' that is not 64 lowercase hex digits",
                        plugin.id
                    ));
                }
                // 1つのダイジェストを2つのプラグインに載せた一覧は、どちらとも
                // 決められないので読まない
                if let Some(other) = by_digest.insert(digest, plugin.clone()) {
                    if other != plugin {
                        return Err(format!(
                            "{TRUST_LIST_FILE} lists the same digest for '{}' and '{}'",
                            other.id, plugin.id
                        ));
                    }
                }
            }
        }
        Ok(Self {
            issued_at: file.issued_at,
            by_digest,
        })
    }

    /// ダイジェストの載ったプラグイン
    fn lookup(&self, digest: &str) -> Option<&ListedPlugin> {
        self.by_digest.get(digest)
    }

    /// 載っているプラグインの数
    pub(crate) fn plugin_count(&self) -> usize {
        let mut ids: Vec<&str> = self.by_digest.values().map(|p| p.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        ids.len()
    }

    /// 一覧を作った時
    pub(crate) fn issued_at(&self) -> &str {
        &self.issued_at
    }
}

/// 小文字の16進64桁か
fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// 一覧のファイルと署名のファイルのあるフォルダ（`~/.config/mcp-rs`）
pub(crate) fn trust_list_dir() -> Option<PathBuf> {
    crate::config::home_dir_from_env()
        .map(|home| PathBuf::from(home).join(".config").join("mcp-rs"))
}

/// 一覧を読んだ結果
#[derive(Debug)]
pub(crate) enum TrustListState {
    /// 一覧のファイルが無い
    Missing,
    /// 一覧はあるが、使えない（理由）
    Invalid(String),
    /// 署名を確かめた一覧
    Loaded(TrustList),
}

/// `dir`の一覧を読み、`keys`で確かめる
pub(crate) fn read_trust_list(dir: &Path, keys: &[[u8; 32]]) -> TrustListState {
    let path = dir.join(TRUST_LIST_FILE);
    let bytes = match read_limited(&path, MAX_TRUST_LIST_BYTES) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return TrustListState::Missing,
        Err(e) => return TrustListState::Invalid(format!("cannot read {}: {e}", path.display())),
    };
    let signature_path = dir.join(TRUST_LIST_SIGNATURE_FILE);
    let signature = match read_limited(&signature_path, 4096) {
        Ok(signature) => String::from_utf8_lossy(&signature).into_owned(),
        Err(e) => {
            return TrustListState::Invalid(format!(
                "cannot read {}: {e}",
                signature_path.display()
            ))
        }
    };
    match TrustList::verify(&bytes, &signature, keys) {
        Ok(list) => TrustListState::Loaded(list),
        Err(e) => TrustListState::Invalid(e),
    }
}

/// `path`を、`limit`バイトまで読む。超えたらエラー
fn read_limited(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(std::io::Error::other(format!("larger than {limit} bytes")));
    }
    Ok(bytes)
}

/// このプロセスで使う一覧（起動して初めて使う時に1回だけ読む。一覧を
/// 入れ替えたら、mcp-rsを起動し直す）。テストでは、利用者のフォルダの一覧を
/// 読まない
pub(crate) fn trust_list_state() -> &'static TrustListState {
    static STATE: OnceLock<TrustListState> = OnceLock::new();
    STATE.get_or_init(|| {
        if cfg!(test) {
            return TrustListState::Missing;
        }
        let state = match trust_list_dir() {
            Some(dir) => read_trust_list(&dir, &trust_list_keys()),
            None => TrustListState::Missing,
        };
        if let TrustListState::Invalid(reason) = &state {
            tracing::warn!(
                "The plugin trust list is not used, so every plugin is treated as unverified: {reason}"
            );
        }
        state
    })
}

/// `config`が動かすものの載った一覧の項目（このプロセスの一覧から）
fn listed(config: &PluginConfig) -> Option<ListedPlugin> {
    match trust_list_state() {
        TrustListState::Loaded(list) => listed_in(list, config),
        _ => None,
    }
}

/// `config`が動かすものの、`list`に載った項目
pub(crate) fn listed_in(list: &TrustList, config: &PluginConfig) -> Option<ListedPlugin> {
    let digest = runs_digest(config)?;
    list.lookup(&digest).cloned()
}

/// `config`が動かすもののダイジェスト。決められないものは`None`（未検証）
fn runs_digest(config: &PluginConfig) -> Option<String> {
    match (&config.container, &config.kubernetes) {
        (Some(container), _) => {
            if !is_known_program(
                container.docker_command.as_deref(),
                &KNOWN_CONTAINER_PROGRAMS,
            ) {
                return None;
            }
            image_digest(&container.image)
        }
        (None, Some(kubernetes)) => {
            if !is_known_program(
                kubernetes.kubectl_command.as_deref(),
                &KNOWN_KUBERNETES_PROGRAMS,
            ) {
                return None;
            }
            image_digest(&kubernetes.image)
        }
        (None, None) => {
            if config.env.keys().any(|key| is_loader_env_var(key)) {
                return None;
            }
            // 起動（`Command::new(&config.command)`）と同じパスで照合する。
            // 前後の空白を除くと、別のファイルを照合しうる（PR #944のレビュー）
            let command = Path::new(&config.command);
            command.is_absolute().then(|| program_digest(command))?
        }
    }
}

/// 信頼の一覧で照合してよい`docker_command`（`PATH`から探す、コンテナを
/// 動かすプログラムの名前）。ほかの名前（`bash`等）は、引数の`run ...`を
/// 別の意味に取り、イメージと違うものを動かせる（PR #939のレビュー）
const KNOWN_CONTAINER_PROGRAMS: [&str; 4] = ["docker", "podman", "docker.exe", "podman.exe"];

/// 信頼の一覧で照合してよい`kubectl_command`
const KNOWN_KUBERNETES_PROGRAMS: [&str; 2] = ["kubectl", "kubectl.exe"];

/// 書かなかったか、`known`のどれかか（パスで書いたものは、別のプログラムに
/// できるので含めない）
fn is_known_program(program: Option<&str>, known: &[&str]) -> bool {
    program.is_none_or(|program| known.contains(&program.trim()))
}

/// ダイジェストで固定したイメージの、ダイジェスト（16進64桁）
fn image_digest(image: &str) -> Option<String> {
    let (_, digest) = image.trim().rsplit_once("@sha256:")?;
    is_sha256_hex(digest).then(|| digest.to_string())
}

/// 実行ファイルのダイジェスト。大きさと更新時刻が同じ間は、求めたものを使う
/// （起動・表示のたびに読み直さない）。確かめた後、起動するまでにファイルを
/// 入れ替えることは、mcp-rsを動かす利用者と同じ権限があればできる。その
/// 権限があれば設定ファイルも書き換えられるので、ここでは防がない
fn program_digest(path: &Path) -> Option<String> {
    type Key = (u64, Option<std::time::SystemTime>);
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, (Key, String)>>> = OnceLock::new();
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_PROGRAM_BYTES {
        return None;
    }
    let key: Key = (metadata.len(), metadata.modified().ok());
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((cached, digest)) = cache.lock().ok()?.get(path) {
        if *cached == key {
            return Some(digest.clone());
        }
    }
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher).ok()?;
    let digest = hex_of(&hasher.finalize());
    cache
        .lock()
        .ok()?
        .insert(path.to_path_buf(), (key, digest.clone()));
    Some(digest)
}

/// バイト列の、小文字の16進
fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::KeyPair;

    /// テストの鍵の組（秘密鍵と、公開鍵32バイト）
    fn key_pair() -> (ring::signature::Ed25519KeyPair, [u8; 32]) {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let pair = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let public: [u8; 32] = pair.public_key().as_ref().try_into().unwrap();
        (pair, public)
    }

    fn sign(pair: &ring::signature::Ed25519KeyPair, bytes: &[u8]) -> String {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(pair.sign(bytes).as_ref())
    }

    const DIGEST_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const DIGEST_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn list_json(extra: &str) -> String {
        format!(
            r#"{{"format":1,"issued_at":"2026-12-24T00:00:00Z","plugins":[
                {{"id":"io.github.n-takatsu/official","trust":"official","sha256":["{DIGEST_A}"]}},
                {{"id":"io.example/community","trust":"community","sha256":["{DIGEST_B}"]}}{extra}
            ]}}"#
        )
    }

    fn signed_list(text: &str) -> TrustList {
        let (pair, public) = key_pair();
        TrustList::verify(text.as_bytes(), &sign(&pair, text.as_bytes()), &[public]).unwrap()
    }

    /// TOMLの`[[plugins]]`の1つ
    fn plugin(text: &str) -> PluginConfig {
        toml::from_str(&format!(
            "name = \"p\"
{text}"
        ))
        .unwrap()
    }

    fn container(image: &str) -> PluginConfig {
        plugin(&format!(
            "[container]
image = {image:?}
"
        ))
    }

    #[test]
    fn test_no_list_means_unverified() {
        // テストでは、利用者のフォルダの一覧を読まない
        assert!(matches!(trust_list_state(), TrustListState::Missing));
        assert_eq!(
            PluginTrust::of_config(&container(&format!("ghcr.io/a/b@sha256:{DIGEST_A}"))),
            PluginTrust::Unverified
        );
        assert!(!listed_site_writes(&plugin("command = \"/bin/x\"\n")));
        assert_eq!(PluginTrust::Unverified.label(), "unverified");
        assert_eq!(PluginTrust::Official.label(), "official");
        assert_eq!(PluginTrust::Community.label(), "community");
    }

    /// 本体に埋めた鍵は、すべて32バイトの公開鍵として読める
    #[test]
    fn test_embedded_keys_are_valid() {
        assert_eq!(trust_list_keys().len(), TRUST_LIST_KEYS.len());
    }

    /// リリースのワークフローと同じく、OpenSSLで署名した一覧を確かめられる
    /// （`openssl pkeyutl -sign -rawin`。鍵はこのテストのためだけに作ったもの）
    #[test]
    fn test_verify_openssl_signature() {
        use base64::Engine;
        let public: [u8; 32] = base64::engine::general_purpose::STANDARD
            .decode("VpO6449Poo10fP6jmc/fAAcMyCXiLabpxHwGMHuhUQA=")
            .unwrap()
            .try_into()
            .unwrap();
        let bytes = r#"{"format":1,"issued_at":"2026-12-25T00:00:00Z","release":"v0.0.0","plugins":[{"id":"io.github.n-takatsu/mcp-rs-acf","trust":"official","sha256":["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]}]}"#;
        let signature = "Ah9Dv223+TjMfsMXqV0WZTaE6ot78gVASjYXledVjSTXdQhpFj3V5iSeStFmCjgYPPyqD97ONRdDaw2hJ4r5AA==\n";
        let list = TrustList::verify(bytes.as_bytes(), signature, &[public]).unwrap();
        assert_eq!(
            list.lookup(DIGEST_A).unwrap().id,
            "io.github.n-takatsu/mcp-rs-acf"
        );
    }

    #[test]
    fn test_verify_signed_list() {
        let (pair, public) = key_pair();
        let bytes = list_json("");
        let list =
            TrustList::verify(bytes.as_bytes(), &sign(&pair, bytes.as_bytes()), &[public]).unwrap();
        assert_eq!(list.plugin_count(), 2);
        assert_eq!(list.issued_at(), "2026-12-24T00:00:00Z");
        let official = list.lookup(DIGEST_A).unwrap();
        assert_eq!(official.trust, PluginTrust::Official);
        assert!(official.site_writes, "official plugins may write");
        let community = list.lookup(DIGEST_B).unwrap();
        assert_eq!(community.trust, PluginTrust::Community);
        assert!(!community.site_writes, "only if the review allowed it");

        // 2つ目の鍵で署名したものも受け入れる（鍵の入れ替え）
        let (other, other_public) = key_pair();
        assert!(TrustList::verify(
            bytes.as_bytes(),
            &sign(&other, bytes.as_bytes()),
            &[public, other_public]
        )
        .is_ok());
    }

    #[test]
    fn test_reject_bad_signatures() {
        let (pair, public) = key_pair();
        let (other, _) = key_pair();
        let bytes = list_json("");
        let signature = sign(&pair, bytes.as_bytes());
        // 鍵が無い
        assert!(TrustList::verify(bytes.as_bytes(), &signature, &[])
            .unwrap_err()
            .contains("no key"));
        // 別の鍵の署名
        assert!(
            TrustList::verify(bytes.as_bytes(), &sign(&other, bytes.as_bytes()), &[public])
                .unwrap_err()
                .contains("does not match")
        );
        // 署名の後に、中身を変えた
        let changed = bytes.replace("\"community\"", "\"official\"");
        assert_ne!(changed, bytes);
        assert!(TrustList::verify(changed.as_bytes(), &signature, &[public])
            .unwrap_err()
            .contains("does not match"));
        // base64でない
        assert!(
            TrustList::verify(bytes.as_bytes(), "not base64!", &[public])
                .unwrap_err()
                .contains("base64")
        );
    }

    #[test]
    fn test_reject_bad_contents_even_if_signed() {
        let (pair, public) = key_pair();
        let verify = |text: &str| {
            TrustList::verify(text.as_bytes(), &sign(&pair, text.as_bytes()), &[public])
        };
        assert!(
            verify(&list_json("").replace("\"format\":1", "\"format\":2"))
                .unwrap_err()
                .contains("format 2")
        );
        assert!(verify(&list_json(
            r#",{"id":"x","trust":"unverified","sha256":[]}"#
        ))
        .unwrap_err()
        .contains("unverified"));
        assert!(verify(&list_json(
            r#",{"id":"x","trust":"community","sha256":["ABC"]}"#
        ))
        .unwrap_err()
        .contains("64 lowercase hex"));
        let duplicate = format!(r#",{{"id":"x","trust":"community","sha256":["{DIGEST_A}"]}}"#);
        assert!(verify(&list_json(&duplicate))
            .unwrap_err()
            .contains("same digest"));
        assert!(verify("not json").unwrap_err().contains("cannot be read"));
    }

    #[test]
    fn test_listed_container_and_kubernetes() {
        let list = signed_list(&list_json(""));
        let pinned = format!("ghcr.io/n-takatsu/x:1.0@sha256:{DIGEST_A}");
        assert_eq!(
            listed_in(&list, &container(&pinned)).unwrap().trust,
            PluginTrust::Official
        );
        // タグだけ、一覧に無いダイジェスト
        assert!(listed_in(&list, &container("ghcr.io/n-takatsu/x:1.0")).is_none());
        assert!(listed_in(&list, &container(&format!("x@sha256:{}", "c".repeat(64)))).is_none());
        // パスのdocker_commandは、イメージと違うものを動かせる
        let mut custom = container(&pinned);
        custom.container.as_mut().unwrap().docker_command = Some("/tmp/docker".into());
        assert!(listed_in(&list, &custom).is_none());
        let mut shell = container(&pinned);
        shell.container.as_mut().unwrap().docker_command = Some("bash".into());
        assert!(listed_in(&list, &shell).is_none());
        let mut podman = container(&pinned);
        podman.container.as_mut().unwrap().docker_command = Some("podman".into());
        assert!(listed_in(&list, &podman).is_some());

        let kubernetes = |image: &str, kubectl: Option<&str>| {
            let kubectl = kubectl
                .map(|program| {
                    format!(
                        "kubectl_command = {program:?}
"
                    )
                })
                .unwrap_or_default();
            plugin(&format!(
                "[kubernetes]
image = {image:?}
{kubectl}"
            ))
        };
        let pinned_b = format!("registry.example/c@sha256:{DIGEST_B}");
        assert_eq!(
            listed_in(&list, &kubernetes(&pinned_b, None))
                .unwrap()
                .trust,
            PluginTrust::Community
        );
        assert!(listed_in(&list, &kubernetes(&pinned_b, Some("./kubectl"))).is_none());
        assert!(listed_in(&list, &kubernetes(&pinned_b, Some("sh"))).is_none());
        assert!(listed_in(&list, &kubernetes(&pinned_b, Some("kubectl"))).is_some());
    }

    #[test]
    fn test_listed_process() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("plugin-bin");
        std::fs::write(&program, b"official plugin").unwrap();
        let digest = hex_of(&Sha256::digest(b"official plugin"));
        let list = signed_list(&format!(
            r#"{{"format":1,"issued_at":"t","plugins":[{{"id":"o","trust":"official","sha256":["{digest}"]}}]}}"#
        ));
        let process = |command: &str| {
            plugin(&format!(
                "command = {command:?}
"
            ))
        };
        let absolute = program.to_string_lossy().into_owned();
        assert_eq!(listed_in(&list, &process(&absolute)).unwrap().id, "o");
        // PATHから探す名前、相対パスは決まらない
        assert!(listed_in(&list, &process("plugin-bin")).is_none());
        assert!(listed_in(&list, &process("./plugin-bin")).is_none());
        // 別のコードを読み込ませる環境変数
        let mut preload = process(&absolute);
        preload.env.insert("ld_preload".into(), "/tmp/x.so".into());
        assert!(listed_in(&list, &preload).is_none());
        // 起動するのと同じパスで照合する（末尾の空白を除かない。PR #944の
        // レビュー）。Windowsは、ファイル名の末尾の空白を除いて開くので、
        // 同じファイルになる
        #[cfg(unix)]
        assert!(listed_in(&list, &process(&format!("{absolute} "))).is_none());
        // 中身が変わったら（大きさも変わる）、一覧に無いものになる
        std::fs::write(&program, b"changed official plugin").unwrap();
        assert!(listed_in(&list, &process(&absolute)).is_none());
    }

    #[test]
    fn test_read_trust_list_files() {
        let dir = tempfile::tempdir().unwrap();
        let (pair, public) = key_pair();
        assert!(matches!(
            read_trust_list(dir.path(), &[public]),
            TrustListState::Missing
        ));
        let bytes = list_json("");
        std::fs::write(dir.path().join(TRUST_LIST_FILE), &bytes).unwrap();
        // 署名のファイルが無い
        assert!(matches!(
            read_trust_list(dir.path(), &[public]),
            TrustListState::Invalid(_)
        ));
        std::fs::write(
            dir.path().join(TRUST_LIST_SIGNATURE_FILE),
            format!("{}\n", sign(&pair, bytes.as_bytes())),
        )
        .unwrap();
        assert!(matches!(
            read_trust_list(dir.path(), &[public]),
            TrustListState::Loaded(_)
        ));
        // 大きすぎる一覧は読まない
        std::fs::write(
            dir.path().join(TRUST_LIST_FILE),
            vec![b' '; MAX_TRUST_LIST_BYTES as usize + 1],
        )
        .unwrap();
        match read_trust_list(dir.path(), &[public]) {
            TrustListState::Invalid(reason) => assert!(reason.contains("larger than"), "{reason}"),
            other => panic!("{other:?}"),
        }
    }
}
