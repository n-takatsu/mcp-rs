//! WordPress credentials in the OS credential store (#533).
//!
//! Claude Desktop passes MCP servers only a fixed set of environment
//! variables plus the `env` of its JSON config, while Claude Code and
//! terminals pass the user's environment. Credentials read from environment
//! variables therefore had to be written twice. The OS credential store is
//! readable the same way whichever client starts mcp-rs:
//!
//! - Windows: Credential Manager (generic credential `<name>.mcp-rs`)
//! - macOS: Keychain (service `mcp-rs`, account `<name>`)
//! - Linux and other Unix: Secret Service (GNOME Keyring, KWallet, ...)
//!
//! The config file refers to an entry by name:
//!
//! ```toml
//! [handlers.wordpress]
//! url = "https://example.com"
//! enabled = true
//! keyring = "example.com"
//! ```
//!
//! The entry holds the site URL, the username and the Application Password,
//! as one JSON secret, so a single `mcp-rs wordpress-keyring set <name>` is
//! all that is needed. Secret values never appear in error messages.
//!
//! The site URL ties the entry to one site (#541): mcp-rs uses the entry
//! only when the `url` of the config file has the same origin (scheme, host
//! and port). Otherwise a config file someone else wrote (for example in a
//! repository opened in Claude Code) could name the entry with
//! `url = "https://attacker.example"` and receive the password.

use std::fmt;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// Service name of every mcp-rs entry in the OS credential store.
pub const KEYRING_SERVICE: &str = "mcp-rs";

/// Why credentials could not be read from or written to the credential store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyringError {
    /// The entry name is empty.
    EmptyName,
    /// No entry with this name.
    NotFound(String),
    /// The OS credential store could not be used (for example no Secret
    /// Service on a headless Linux server or in a container).
    Unavailable(String),
    /// The entry exists but does not hold mcp-rs WordPress credentials.
    Invalid(String),
    /// The site URL is not an http(s) URL.
    InvalidSiteUrl(String),
    /// The entry was stored without a site URL (before #541).
    MissingSiteUrl(String),
    /// The entry belongs to another site than the `url` of the config file.
    SiteMismatch {
        name: String,
        stored: String,
        configured: String,
    },
}

impl fmt::Display for KeyringError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyName => write!(f, "the keyring entry name is empty"),
            Self::NotFound(name) => write!(
                f,
                "no WordPress credentials named '{name}' in the OS credential store. Register them with `mcp-rs wordpress-keyring set {name}`"
            ),
            Self::Unavailable(reason) => write!(
                f,
                "the OS credential store is not available ({reason}). Use environment variables (${{VAR}}) in the config file instead"
            ),
            Self::Invalid(name) => write!(
                f,
                "the keyring entry '{name}' does not hold mcp-rs WordPress credentials. Register it again with `mcp-rs wordpress-keyring set {name}`"
            ),
            Self::InvalidSiteUrl(url) => write!(
                f,
                "'{url}' is not a site URL: use the address of the WordPress site, starting with https:// (or http://)"
            ),
            Self::MissingSiteUrl(name) => write!(
                f,
                "the credentials named '{name}' were stored without the site URL. Register them again with `mcp-rs wordpress-keyring set {name}`, which also asks for the site URL"
            ),
            Self::SiteMismatch {
                name,
                stored,
                configured,
            } => write!(
                f,
                "the credentials named '{name}' are for {stored}, but url in the config file is {configured}. They are not sent to another site. Fix url, or register credentials for {configured} with `mcp-rs wordpress-keyring set <name>`"
            ),
        }
    }
}

impl std::error::Error for KeyringError {}

/// A place that keeps one secret string per entry name. The OS credential
/// store in production, an in-memory map in tests.
pub trait SecretStore {
    /// The secret, or `None` if there is no entry with this name.
    fn get(&self, name: &str) -> Result<Option<Zeroizing<String>>, KeyringError>;
    /// Create or replace the entry.
    fn set(&self, name: &str, secret: &str) -> Result<(), KeyringError>;
    /// Delete the entry. `false` if there was none.
    fn delete(&self, name: &str) -> Result<bool, KeyringError>;
}

/// The OS credential store, under the [`KEYRING_SERVICE`] service.
pub struct OsKeyring;

/// Whether the credential store of this OS could be started. Started once, on
/// first use, and then used for every entry.
#[cfg(feature = "os-keyring")]
static OS_STORE: std::sync::LazyLock<keyring_core::Result<()>> =
    std::sync::LazyLock::new(start_os_store);

#[cfg(feature = "os-keyring")]
fn start_os_store() -> keyring_core::Result<()> {
    #[cfg(target_os = "windows")]
    keyring_core::set_default_store(windows_native_keyring_store::Store::new()?);
    #[cfg(target_os = "macos")]
    keyring_core::set_default_store(apple_native_keyring_store::keychain::Store::new()?);
    #[cfg(all(
        unix,
        not(any(target_os = "macos", target_os = "ios", target_os = "android"))
    ))]
    keyring_core::set_default_store(zbus_secret_service_keyring_store::Store::new()?);
    Ok(())
}

#[cfg(feature = "os-keyring")]
impl OsKeyring {
    fn entry(name: &str) -> Result<keyring_core::Entry, KeyringError> {
        // Why the store failed to start (for example no D-Bus session on a
        // Linux server)
        if let Err(reason) = &*OS_STORE {
            return Err(KeyringError::Unavailable(reason.to_string()));
        }
        keyring_core::Entry::new(KEYRING_SERVICE, name).map_err(map_keyring_error)
    }
}

/// `keyring_core::Error` messages do not contain the secret, but `BadEncoding`
/// carries the raw bytes, so only the kind is reported for it.
#[cfg(feature = "os-keyring")]
fn map_keyring_error(error: keyring_core::Error) -> KeyringError {
    match error {
        keyring_core::Error::BadEncoding(_) | keyring_core::Error::BadDataFormat(_, _) => {
            KeyringError::Unavailable("the stored value could not be read".to_string())
        }
        other => KeyringError::Unavailable(other.to_string()),
    }
}

#[cfg(feature = "os-keyring")]
impl SecretStore for OsKeyring {
    fn get(&self, name: &str) -> Result<Option<Zeroizing<String>>, KeyringError> {
        match Self::entry(name)?.get_password() {
            Ok(secret) => Ok(Some(Zeroizing::new(secret))),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(e) => Err(map_keyring_error(e)),
        }
    }

    fn set(&self, name: &str, secret: &str) -> Result<(), KeyringError> {
        Self::entry(name)?
            .set_password(secret)
            .map_err(map_keyring_error)
    }

    fn delete(&self, name: &str) -> Result<bool, KeyringError> {
        match Self::entry(name)?.delete_credential() {
            Ok(()) => Ok(true),
            Err(keyring_core::Error::NoEntry) => Ok(false),
            Err(e) => Err(map_keyring_error(e)),
        }
    }
}

/// Built without the `os-keyring` feature (the Docker image): every call
/// fails with the reason.
#[cfg(not(feature = "os-keyring"))]
impl SecretStore for OsKeyring {
    fn get(&self, _name: &str) -> Result<Option<Zeroizing<String>>, KeyringError> {
        Err(not_built())
    }

    fn set(&self, _name: &str, _secret: &str) -> Result<(), KeyringError> {
        Err(not_built())
    }

    fn delete(&self, _name: &str) -> Result<bool, KeyringError> {
        Err(not_built())
    }
}

#[cfg(not(feature = "os-keyring"))]
fn not_built() -> KeyringError {
    KeyringError::Unavailable(
        "this mcp-rs was built without the os-keyring feature, as the Docker image is".to_string(),
    )
}

/// WordPress credentials as kept in one keyring entry.
pub struct WordPressKeyringCredentials {
    /// The site the credentials are for, as an origin
    /// (`https://example.com`, see [`site_origin`]), #541. Empty for an
    /// entry stored before #541.
    pub site_url: String,
    pub username: String,
    pub application_password: Zeroizing<String>,
}

impl fmt::Debug for WordPressKeyringCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WordPressKeyringCredentials")
            .field("site_url", &self.site_url)
            .field("username", &self.username)
            .field("application_password", &"[REDACTED]")
            .finish()
    }
}

/// The JSON layout of the secret. `kind` tells mcp-rs entries apart from
/// other secrets that happen to use the same name.
#[derive(Serialize, Deserialize)]
struct StoredCredentials {
    kind: String,
    /// The site's origin (#541). Missing in entries stored before #541
    #[serde(default)]
    url: String,
    username: String,
    password: String,
}

const STORED_KIND: &str = "wordpress";

fn check_name(name: &str) -> Result<&str, KeyringError> {
    let name = name.trim();
    if name.is_empty() {
        Err(KeyringError::EmptyName)
    } else {
        Ok(name)
    }
}

/// The origin of a site URL (`scheme://host[:port]`, lowercase, without the
/// default port), #541. `None` unless it is an http(s) URL with a host.
pub fn site_origin(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
        return None;
    }
    Some(parsed.origin().ascii_serialization())
}

/// Whether `url` is an `http://` URL of this machine (`localhost`,
/// `127.x.x.x` or `[::1]`), #839. A disposable WordPress for trying changes
/// (such as `wp-env`) runs there without HTTPS, and what is sent to it does
/// not leave the machine. A URL with a user name or password is not one.
pub fn is_local_http_url(url: &str) -> bool {
    url::Url::parse(url.trim()).is_ok_and(|parsed| {
        parsed.scheme() == "http"
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && is_loopback_url(&parsed)
    })
}

/// Whether the host of `url` is this machine (`localhost`, `127.x.x.x` or
/// `[::1]`), #839
pub fn is_loopback_url(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Check that `credentials` (named `name`) are for the site at
/// `configured_url`, the `url` of the config file (#541). The scheme counts:
/// credentials stored for https are not sent over http.
pub fn check_site(
    name: &str,
    credentials: &WordPressKeyringCredentials,
    configured_url: &str,
) -> Result<(), KeyringError> {
    let configured = site_origin(configured_url)
        .ok_or_else(|| KeyringError::InvalidSiteUrl(configured_url.to_string()))?;
    if credentials.site_url.is_empty() {
        return Err(KeyringError::MissingSiteUrl(name.to_string()));
    }
    if credentials.site_url != configured {
        return Err(KeyringError::SiteMismatch {
            name: name.to_string(),
            stored: credentials.site_url.clone(),
            configured,
        });
    }
    Ok(())
}

/// Read the WordPress credentials named `name`.
pub fn load_wordpress_credentials(
    store: &dyn SecretStore,
    name: &str,
) -> Result<WordPressKeyringCredentials, KeyringError> {
    let name = check_name(name)?;
    let secret = store
        .get(name)?
        .ok_or_else(|| KeyringError::NotFound(name.to_string()))?;
    let stored: StoredCredentials =
        serde_json::from_str(&secret).map_err(|_| KeyringError::Invalid(name.to_string()))?;
    let stored = Zeroizing::new(stored);
    if stored.kind != STORED_KIND || stored.username.is_empty() || stored.password.is_empty() {
        return Err(KeyringError::Invalid(name.to_string()));
    }
    Ok(WordPressKeyringCredentials {
        site_url: stored.url.clone(),
        username: stored.username.clone(),
        application_password: Zeroizing::new(stored.password.clone()),
    })
}

/// Create or replace the WordPress credentials named `name`, then read them
/// back to make sure startup will find the same values.
pub fn store_wordpress_credentials(
    store: &dyn SecretStore,
    name: &str,
    credentials: &WordPressKeyringCredentials,
) -> Result<(), KeyringError> {
    let name = check_name(name)?;
    if credentials.username.is_empty() || credentials.application_password.is_empty() {
        return Err(KeyringError::Invalid(name.to_string()));
    }
    let site_url = site_origin(&credentials.site_url)
        .ok_or_else(|| KeyringError::InvalidSiteUrl(credentials.site_url.clone()))?;
    let secret = Zeroizing::new(
        serde_json::to_string(&StoredCredentials {
            kind: STORED_KIND.to_string(),
            url: site_url.clone(),
            username: credentials.username.clone(),
            password: credentials.application_password.to_string(),
        })
        .map_err(|_| KeyringError::Invalid(name.to_string()))?,
    );
    store.set(name, &secret)?;

    let read_back = load_wordpress_credentials(store, name)?;
    if read_back.site_url != site_url
        || read_back.username != credentials.username
        || *read_back.application_password != *credentials.application_password
    {
        return Err(KeyringError::Unavailable(
            "the stored credentials did not read back unchanged".to_string(),
        ));
    }
    Ok(())
}

/// Delete the WordPress credentials named `name`. `false` if there were none.
pub fn delete_wordpress_credentials(
    store: &dyn SecretStore,
    name: &str,
) -> Result<bool, KeyringError> {
    store.delete(check_name(name)?)
}

/// Database credentials as kept in one keyring entry (#590).
///
/// Like the site URL of WordPress credentials (#541), the entry records
/// where the password is for: the host, the port and the user. mcp-rs uses
/// the entry only when `[database]` in the config file names the same ones,
/// so a config file someone else wrote cannot send the password to another
/// server.
pub struct DatabaseKeyringCredentials {
    /// The host as written in `[database]` (compared ignoring case)
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: Zeroizing<String>,
}

impl fmt::Debug for DatabaseKeyringCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DatabaseKeyringCredentials")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

#[derive(Serialize, Deserialize)]
struct StoredDatabaseCredentials {
    kind: String,
    host: String,
    port: u16,
    username: String,
    password: String,
}

impl zeroize::Zeroize for StoredDatabaseCredentials {
    fn zeroize(&mut self) {
        self.host.zeroize();
        self.username.zeroize();
        self.password.zeroize();
    }
}

const STORED_DATABASE_KIND: &str = "database";

/// Whether two database hosts are the same. Host names are compared without
/// case, as DNS does; a Unix socket path (starting with `/`) is compared
/// exactly, because file systems may tell case apart (#692).
fn same_database_host(a: &str, b: &str) -> bool {
    if a.starts_with('/') || b.starts_with('/') {
        a == b
    } else {
        a.eq_ignore_ascii_case(b)
    }
}

/// Read the database credentials named `name` and check that they are for
/// `host`, `port` and `username` (the values of `[database]`).
pub fn load_database_credentials(
    store: &dyn SecretStore,
    name: &str,
    host: &str,
    port: u16,
    username: &str,
) -> Result<DatabaseKeyringCredentials, String> {
    let name = check_name(name).map_err(|e| e.to_string())?;
    let not_database = || {
        format!(
            "the keyring entry '{name}' does not hold mcp-rs database credentials. Store them with `mcp-rs database-keyring set {name}`"
        )
    };
    let secret = store.get(name).map_err(|e| e.to_string())?.ok_or_else(|| {
        format!(
            "no database credentials named '{name}' in the OS credential store. Store them with `mcp-rs database-keyring set {name}`"
        )
    })?;
    let stored: StoredDatabaseCredentials =
        serde_json::from_str(&secret).map_err(|_| not_database())?;
    let stored = Zeroizing::new(stored);
    if stored.kind != STORED_DATABASE_KIND || stored.username.is_empty() {
        return Err(not_database());
    }
    if !same_database_host(&stored.host, host.trim())
        || stored.port != port
        || stored.username != username
    {
        return Err(format!(
            "the database credentials named '{name}' are for {}@{}:{}, but [database] is {}@{}:{}. They are not sent to another server. Fix [database], or store them again with `mcp-rs database-keyring set {name}`",
            stored.username, stored.host, stored.port, username, host.trim(), port
        ));
    }
    Ok(DatabaseKeyringCredentials {
        host: stored.host.clone(),
        port: stored.port,
        username: stored.username.clone(),
        password: Zeroizing::new(stored.password.clone()),
    })
}

/// What a keyring entry holds, as `mcp-rs database-keyring show` and
/// `delete` see it (#628). The password is not read out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabaseEntry {
    /// mcp-rs database credentials for this server and user
    Database {
        host: String,
        port: u16,
        username: String,
    },
    /// An entry that is not mcp-rs database credentials (for example
    /// WordPress credentials)
    Other,
}

/// The entry named `name`, or `None` if there is none.
pub fn database_entry(
    store: &dyn SecretStore,
    name: &str,
) -> Result<Option<DatabaseEntry>, String> {
    let name = check_name(name).map_err(|e| e.to_string())?;
    let Some(secret) = store.get(name).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    Ok(Some(
        match serde_json::from_str::<StoredDatabaseCredentials>(&secret) {
            Ok(stored) => {
                let stored = Zeroizing::new(stored);
                if stored.kind == STORED_DATABASE_KIND {
                    DatabaseEntry::Database {
                        host: stored.host.clone(),
                        port: stored.port,
                        username: stored.username.clone(),
                    }
                } else {
                    DatabaseEntry::Other
                }
            }
            Err(_) => DatabaseEntry::Other,
        },
    ))
}

/// What kind of credentials a keyring entry holds, by its stored `kind`
/// (#684). The secret itself is not read out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// mcp-rs WordPress credentials
    WordPress,
    /// mcp-rs database credentials
    Database,
    /// The environment variables of a plugin (#616)
    Plugin,
    /// The API key of an `[api_sites.<name>]` site (#841)
    ApiSite,
    /// Not mcp-rs credentials (another program's secret, or an unknown kind)
    Other,
}

/// The kind of the entry named `name`, or `None` if there is none.
pub fn entry_kind(store: &dyn SecretStore, name: &str) -> Result<Option<EntryKind>, KeyringError> {
    #[derive(Deserialize)]
    struct Kind {
        kind: String,
    }
    let name = check_name(name)?;
    let Some(secret) = store.get(name)? else {
        return Ok(None);
    };
    Ok(Some(match serde_json::from_str::<Kind>(&secret) {
        Ok(stored) if stored.kind == STORED_KIND => EntryKind::WordPress,
        Ok(stored) if stored.kind == STORED_DATABASE_KIND => EntryKind::Database,
        Ok(stored) if stored.kind == STORED_PLUGIN_KIND => EntryKind::Plugin,
        Ok(stored) if stored.kind == STORED_API_SITE_KIND => EntryKind::ApiSite,
        _ => EntryKind::Other,
    }))
}

/// Create or replace the database credentials named `name`, then read them
/// back to make sure startup will find the same values.
pub fn store_database_credentials(
    store: &dyn SecretStore,
    name: &str,
    credentials: &DatabaseKeyringCredentials,
) -> Result<(), String> {
    let name = check_name(name).map_err(|e| e.to_string())?;
    if credentials.username.is_empty() || credentials.host.trim().is_empty() {
        return Err("the database host and user name must not be empty".to_string());
    }
    let secret = Zeroizing::new(
        serde_json::to_string(&StoredDatabaseCredentials {
            kind: STORED_DATABASE_KIND.to_string(),
            host: credentials.host.trim().to_string(),
            port: credentials.port,
            username: credentials.username.clone(),
            password: credentials.password.to_string(),
        })
        .map_err(|e| e.to_string())?,
    );
    store.set(name, &secret).map_err(|e| e.to_string())?;
    let read_back = load_database_credentials(
        store,
        name,
        &credentials.host,
        credentials.port,
        &credentials.username,
    )?;
    if *read_back.password != *credentials.password {
        return Err("the stored credentials did not read back unchanged".to_string());
    }
    Ok(())
}

/// The environment variables of one plugin, as kept in one keyring entry
/// (#616).
///
/// Like the site URL of WordPress credentials (#541), the entry records
/// what it is for: `runs`, the plugin's image (without tag and digest) or
/// its command and arguments (`PluginConfig::keyring_binding`). mcp-rs
/// passes the values only to a plugin that runs the same, so a config file
/// someone else wrote cannot hand them to another program.
pub struct PluginKeyringCredentials {
    pub runs: String,
    pub env: std::collections::BTreeMap<String, Zeroizing<String>>,
}

impl fmt::Debug for PluginKeyringCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginKeyringCredentials")
            .field("runs", &self.runs)
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .finish()
    }
}

#[derive(Serialize, Deserialize)]
struct StoredPluginCredentials {
    kind: String,
    runs: String,
    env: std::collections::BTreeMap<String, String>,
}

impl zeroize::Zeroize for StoredPluginCredentials {
    fn zeroize(&mut self) {
        self.runs.zeroize();
        for value in self.env.values_mut() {
            value.zeroize();
        }
    }
}

const STORED_PLUGIN_KIND: &str = "plugin";

/// The plugin entry named `name` as stored, or why it is not one. `None`
/// if there is no entry with this name.
fn read_plugin_entry(
    store: &dyn SecretStore,
    name: &str,
) -> Result<Option<Zeroizing<StoredPluginCredentials>>, String> {
    let Some(secret) = store.get(name).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    match serde_json::from_str::<StoredPluginCredentials>(&secret) {
        Ok(stored) if stored.kind == STORED_PLUGIN_KIND => Ok(Some(Zeroizing::new(stored))),
        Ok(stored) => {
            drop(Zeroizing::new(stored));
            Err(not_plugin(name))
        }
        Err(_) => Err(not_plugin(name)),
    }
}

fn not_plugin(name: &str) -> String {
    format!(
        "the keyring entry '{name}' does not hold the environment variables of an mcp-rs plugin"
    )
}

/// What a plugin binding (`PluginConfig::keyring_binding`) says, for people
/// to read: the image or the command, the number of arguments and where it
/// runs. The arguments and the values of `env` are not shown: they may hold
/// a token (PR #843 review). The binding itself is compared in full.
pub fn describe_plugin_binding(runs: &str) -> String {
    let unreadable = || "(something mcp-rs cannot read)".to_string();
    let Some(json) = runs.strip_prefix("plugin ") else {
        return unreadable();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return unreadable();
    };
    let text = |value: &serde_json::Value, key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    let arguments = value
        .get("args")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    let command = match text(&value, "command").filter(|c| !c.is_empty()) {
        Some(command) => format!("the command {command}"),
        None => "the image's command".to_string(),
    };
    let what = format!(
        "{command} with {arguments} argument{}",
        if arguments == 1 { "" } else { "s" }
    );
    let runtime = |key: &str| value.get(key).filter(|v| v.is_object());
    if let Some(container) = runtime("container") {
        format!(
            "the image {} in a container ({what})",
            text(container, "image").unwrap_or_default()
        )
    } else if let Some(kubernetes) = runtime("kubernetes") {
        format!(
            "the image {} on Kubernetes ({what}; context {}, namespace {})",
            text(kubernetes, "image").unwrap_or_default(),
            text(kubernetes, "context").unwrap_or_else(|| "(current)".to_string()),
            text(kubernetes, "namespace").unwrap_or_else(|| "(current)".to_string())
        )
    } else {
        format!(
            "{what} in {}",
            text(&value, "working_dir")
                .unwrap_or_else(|| "the folder mcp-rs starts in".to_string())
        )
    }
}

/// Read the plugin environment variables named `name` and check that they
/// are for a plugin that runs `runs` (`PluginConfig::keyring_binding`).
pub fn load_plugin_credentials(
    store: &dyn SecretStore,
    name: &str,
    runs: &str,
) -> Result<PluginKeyringCredentials, String> {
    let name = check_name(name).map_err(|e| e.to_string())?;
    let stored = read_plugin_entry(store, name)?.ok_or_else(|| {
        format!(
            "no plugin environment variables named '{name}' in the OS credential store. Store them with `mcp-rs plugin keyring set <plugin name>`"
        )
    })?;
    if stored.runs != runs {
        let stored_runs = describe_plugin_binding(&stored.runs);
        let configured = describe_plugin_binding(runs);
        // 表示が同じでも、引数等が違えば渡さない
        let detail = if stored_runs == configured {
            " (with other settings)"
        } else {
            ""
        };
        return Err(format!(
            "the environment variables named '{name}' are for a plugin that runs {stored_runs}, but this plugin runs {configured}{detail}. They are not passed to another program. Store them again with `mcp-rs plugin keyring set <plugin name>`"
        ));
    }
    Ok(PluginKeyringCredentials {
        runs: stored.runs.clone(),
        env: stored
            .env
            .iter()
            .map(|(key, value)| (key.clone(), Zeroizing::new(value.clone())))
            .collect(),
    })
}

/// What a plugin keyring entry holds, without the values (#616).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginEntry {
    /// mcp-rs plugin environment variables: what they are for and the
    /// variable names
    Plugin { runs: String, names: Vec<String> },
    /// An entry that is not plugin environment variables (for example
    /// WordPress credentials)
    Other,
}

/// The entry named `name`, or `None` if there is none.
pub fn plugin_entry(store: &dyn SecretStore, name: &str) -> Result<Option<PluginEntry>, String> {
    let name = check_name(name).map_err(|e| e.to_string())?;
    // 1回だけ読み、その中身で決める。読めなかったときは、そのエラーを返す
    // （2回目に読めても、別の種類とは扱わない。PR #865のレビュー）
    let Some(secret) = store.get(name).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    match serde_json::from_str::<StoredPluginCredentials>(&secret) {
        Ok(stored) => {
            let stored = Zeroizing::new(stored);
            if stored.kind == STORED_PLUGIN_KIND {
                Ok(Some(PluginEntry::Plugin {
                    runs: stored.runs.clone(),
                    names: stored.env.keys().cloned().collect(),
                }))
            } else {
                Ok(Some(PluginEntry::Other))
            }
        }
        Err(_) => Ok(Some(PluginEntry::Other)),
    }
}

/// Create or replace the plugin environment variables named `name`, then
/// read them back to make sure startup will find the same values.
pub fn store_plugin_credentials(
    store: &dyn SecretStore,
    name: &str,
    credentials: &PluginKeyringCredentials,
) -> Result<(), String> {
    let name = check_name(name).map_err(|e| e.to_string())?;
    if credentials.runs.trim().is_empty() {
        return Err("what the plugin runs must not be empty".to_string());
    }
    let stored = Zeroizing::new(StoredPluginCredentials {
        kind: STORED_PLUGIN_KIND.to_string(),
        runs: credentials.runs.clone(),
        env: credentials
            .env
            .iter()
            .map(|(key, value)| (key.clone(), value.to_string()))
            .collect(),
    });
    let secret = Zeroizing::new(serde_json::to_string(&*stored).map_err(|e| e.to_string())?);
    store.set(name, &secret).map_err(|e| e.to_string())?;
    let read_back = load_plugin_credentials(store, name, &credentials.runs)?;
    let same = read_back.env.len() == credentials.env.len()
        && read_back
            .env
            .iter()
            .all(|(key, value)| credentials.env.get(key).is_some_and(|v| **v == **value));
    if !same {
        return Err("the stored environment variables did not read back unchanged".to_string());
    }
    Ok(())
}

/// The credentials of an `[api_sites.<name>]` site (#841): one HTTP header
/// that mcp-rs adds to the requests that plugins send to the site.
///
/// Like the site URL of WordPress credentials (#541), the entry records the
/// origin the header is for. mcp-rs sends it only when the `url` of the
/// config file has the same origin, so a config file someone else wrote
/// cannot send the key to another server.
pub struct ApiSiteKeyringCredentials {
    /// The origin (`https://host[:port]`)
    pub site_url: String,
    /// The header name, such as `X-MICROCMS-API-KEY` or `Authorization`
    pub header: String,
    /// The header value (the API key, or `Bearer <token>`)
    pub value: Zeroizing<String>,
}

impl fmt::Debug for ApiSiteKeyringCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiSiteKeyringCredentials")
            .field("site_url", &self.site_url)
            .field("header", &self.header)
            .field("value", &"[REDACTED]")
            .finish()
    }
}

#[derive(Serialize, Deserialize)]
struct StoredApiSiteCredentials {
    kind: String,
    url: String,
    header: String,
    value: String,
}

impl zeroize::Zeroize for StoredApiSiteCredentials {
    fn zeroize(&mut self) {
        self.url.zeroize();
        self.header.zeroize();
        self.value.zeroize();
    }
}

const STORED_API_SITE_KIND: &str = "api-site";

/// Headers that mcp-rs sets itself or that change how the request is sent,
/// so an API site entry cannot hold them (#841)
const RESERVED_API_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "content-type",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "upgrade",
    "te",
    "trailer",
    "expect",
    "accept",
    "accept-encoding",
    "user-agent",
    "proxy-authorization",
    "proxy-connection",
];

/// Check the header name of an API site entry (#841).
pub fn check_api_header_name(header: &str) -> Result<(), String> {
    if header.is_empty() {
        return Err("the header name is empty".to_string());
    }
    if reqwest::header::HeaderName::from_bytes(header.as_bytes()).is_err() {
        return Err(format!("'{header}' is not a valid HTTP header name"));
    }
    if RESERVED_API_HEADERS
        .iter()
        .any(|reserved| header.eq_ignore_ascii_case(reserved))
    {
        return Err(format!(
            "the header '{header}' cannot be used: mcp-rs sets it itself or it changes how the request is sent"
        ));
    }
    Ok(())
}

/// Check the `url` of an API site (#841): an `https://` URL without a query,
/// a fragment, a user name or a password (credentials in the URL would be
/// sent as well). A path is allowed. Used both when the key is stored and at
/// startup, so a URL accepted by one is accepted by the other. The error does
/// not repeat the URL. Returns the URL without the trailing `/`.
pub fn check_api_site_url(url: &str) -> Result<url::Url, String> {
    let url = url.trim();
    if !url.starts_with("https://") {
        return Err("the url must start with https://".to_string());
    }
    let parsed = url::Url::parse(url.trim_end_matches('/'))
        .map_err(|e| format!("the url is not a valid URL ({e})"))?;
    if parsed.host().is_none() {
        return Err("the url has no host".to_string());
    }
    if parsed.query().is_some()
        || parsed.fragment().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(
            "the url must not have a query, a fragment, a user name or a password".to_string(),
        );
    }
    Ok(parsed)
}

/// Read the API site credentials named `name` and check that they are for
/// `configured_url` (the `url` of `[api_sites.<name>]`).
pub fn load_api_site_credentials(
    store: &dyn SecretStore,
    name: &str,
    configured_url: &str,
) -> Result<ApiSiteKeyringCredentials, String> {
    let credentials = read_api_site_credentials(store, name)?;
    let configured =
        site_origin(configured_url).ok_or_else(|| format!("'{configured_url}' is not a URL"))?;
    if credentials.site_url != configured {
        return Err(format!(
            "the keyring entry '{}' is for {}, not for {configured}. It is not sent to another site. Store it again with `mcp-rs api-site-keyring set {}`",
            name.trim(),
            credentials.site_url,
            name.trim()
        ));
    }
    Ok(credentials)
}

/// Read the API site credentials named `name`, without checking the site.
pub fn read_api_site_credentials(
    store: &dyn SecretStore,
    name: &str,
) -> Result<ApiSiteKeyringCredentials, String> {
    let name = check_name(name).map_err(|e| e.to_string())?;
    let secret = store.get(name).map_err(|e| e.to_string())?.ok_or_else(|| {
        format!(
            "no API key named '{name}' in the OS credential store. Store it with `mcp-rs api-site-keyring set {name}`"
        )
    })?;
    let invalid = || {
        format!(
            "the keyring entry '{name}' does not hold an mcp-rs API key. Store it again with `mcp-rs api-site-keyring set {name}`"
        )
    };
    let stored = Zeroizing::new(
        serde_json::from_str::<StoredApiSiteCredentials>(&secret).map_err(|_| invalid())?,
    );
    if stored.kind != STORED_API_SITE_KIND
        || stored.url.is_empty()
        || stored.value.is_empty()
        || check_api_header_name(&stored.header).is_err()
        // 送るときと同じ検査（改行等の入った値は、送る前に知らせる）
        || reqwest::header::HeaderValue::from_str(&stored.value).is_err()
    {
        return Err(invalid());
    }
    Ok(ApiSiteKeyringCredentials {
        site_url: stored.url.clone(),
        header: stored.header.clone(),
        value: Zeroizing::new(stored.value.clone()),
    })
}

/// Create or replace the API site credentials named `name`, then read them
/// back to make sure startup will find the same values. `site_url` must be
/// an `https://` URL; only its origin is stored.
pub fn store_api_site_credentials(
    store: &dyn SecretStore,
    name: &str,
    credentials: &ApiSiteKeyringCredentials,
) -> Result<(), String> {
    let name = check_name(name).map_err(|e| e.to_string())?;
    let site_url = check_api_site_url(&credentials.site_url)?
        .origin()
        .ascii_serialization();
    check_api_header_name(&credentials.header)?;
    if credentials.value.is_empty() {
        return Err("the header value is empty".to_string());
    }
    if reqwest::header::HeaderValue::from_str(&credentials.value).is_err() {
        return Err("the header value must be one line of visible characters".to_string());
    }
    let stored = Zeroizing::new(StoredApiSiteCredentials {
        kind: STORED_API_SITE_KIND.to_string(),
        url: site_url.clone(),
        header: credentials.header.clone(),
        value: credentials.value.to_string(),
    });
    let secret = Zeroizing::new(serde_json::to_string(&*stored).map_err(|e| e.to_string())?);
    store.set(name, &secret).map_err(|e| e.to_string())?;
    let read_back = load_api_site_credentials(store, name, &site_url)?;
    if read_back.header != credentials.header || *read_back.value != *credentials.value {
        return Err("the stored API key did not read back unchanged".to_string());
    }
    Ok(())
}

impl zeroize::Zeroize for StoredCredentials {
    fn zeroize(&mut self) {
        self.url.zeroize();
        self.username.zeroize();
        self.password.zeroize();
    }
}

/// An in-memory [`SecretStore`] for tests.
#[cfg(test)]
#[derive(Default)]
pub struct MemoryStore {
    entries: std::sync::Mutex<std::collections::HashMap<String, String>>,
}

#[cfg(test)]
impl SecretStore for MemoryStore {
    fn get(&self, name: &str) -> Result<Option<Zeroizing<String>>, KeyringError> {
        Ok(self
            .entries
            .lock()
            .unwrap()
            .get(name)
            .map(|s| Zeroizing::new(s.clone())))
    }

    fn set(&self, name: &str, secret: &str) -> Result<(), KeyringError> {
        self.entries
            .lock()
            .unwrap()
            .insert(name.to_string(), secret.to_string());
        Ok(())
    }

    fn delete(&self, name: &str) -> Result<bool, KeyringError> {
        Ok(self.entries.lock().unwrap().remove(name).is_some())
    }
}

/// A [`MemoryStore`] for tests whose first `set` succeeds, but whose next
/// `get` (the read-back) fails once. Later calls work normally.
#[cfg(test)]
#[derive(Default)]
pub struct ReadBackFailingStore {
    pub inner: MemoryStore,
    /// 0: before the first `set`, 1: the next `get` fails, 2: done
    state: std::sync::Mutex<u8>,
}

#[cfg(test)]
impl SecretStore for ReadBackFailingStore {
    fn get(&self, name: &str) -> Result<Option<Zeroizing<String>>, KeyringError> {
        let mut state = self.state.lock().unwrap();
        if *state == 1 {
            *state = 2;
            return Err(KeyringError::Unavailable("read-back failed".to_string()));
        }
        self.inner.get(name)
    }

    fn set(&self, name: &str, secret: &str) -> Result<(), KeyringError> {
        let mut state = self.state.lock().unwrap();
        if *state == 0 {
            *state = 1;
        }
        self.inner.set(name, secret)
    }

    fn delete(&self, name: &str) -> Result<bool, KeyringError> {
        self.inner.delete(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credentials(username: &str, password: &str) -> WordPressKeyringCredentials {
        WordPressKeyringCredentials {
            site_url: "https://example.com".to_string(),
            username: username.to_string(),
            application_password: Zeroizing::new(password.to_string()),
        }
    }

    #[test]
    fn test_store_load_delete() {
        let store = MemoryStore::default();
        store_wordpress_credentials(
            &store,
            "example.com",
            &credentials("editor\"quote", "abcd EFGH 1234"),
        )
        .unwrap();

        let loaded = load_wordpress_credentials(&store, " example.com ").unwrap();
        assert_eq!(loaded.site_url, "https://example.com");
        assert_eq!(loaded.username, "editor\"quote");
        assert_eq!(loaded.application_password.as_str(), "abcd EFGH 1234");
        assert!(!format!("{loaded:?}").contains("abcd"));

        // Replacing keeps one entry with the new values
        store_wordpress_credentials(&store, "example.com", &credentials("editor", "new pw"))
            .unwrap();
        let loaded = load_wordpress_credentials(&store, "example.com").unwrap();
        assert_eq!(loaded.application_password.as_str(), "new pw");

        assert!(delete_wordpress_credentials(&store, "example.com").unwrap());
        assert!(!delete_wordpress_credentials(&store, "example.com").unwrap());
        assert_eq!(
            load_wordpress_credentials(&store, "example.com").unwrap_err(),
            KeyringError::NotFound("example.com".to_string())
        );
    }

    #[test]
    fn test_rejects_empty_and_foreign_entries() {
        let store = MemoryStore::default();
        assert_eq!(
            load_wordpress_credentials(&store, "  ").unwrap_err(),
            KeyringError::EmptyName
        );
        assert!(store_wordpress_credentials(&store, "x", &credentials("", "pw")).is_err());
        assert!(store_wordpress_credentials(&store, "x", &credentials("u", "")).is_err());

        // Another program's secret under the same name is not used as-is
        store.set("other", "plain-password").unwrap();
        assert_eq!(
            load_wordpress_credentials(&store, "other").unwrap_err(),
            KeyringError::Invalid("other".to_string())
        );
        store
            .set(
                "other",
                r#"{"kind":"github","username":"u","password":"p"}"#,
            )
            .unwrap();
        assert_eq!(
            load_wordpress_credentials(&store, "other").unwrap_err(),
            KeyringError::Invalid("other".to_string())
        );
    }

    /// 手元の機械の`http://`のURLだけを、使い捨てのサイトとして許す（#839）
    #[test]
    fn test_is_local_http_url() {
        for local in [
            "http://localhost:8888",
            "http://LOCALHOST/wp/",
            "http://127.0.0.1:8080",
            "http://127.1.2.3",
            "http://[::1]:8888",
        ] {
            assert!(is_local_http_url(local), "{local}");
        }
        for other in [
            "https://localhost:8888",
            "http://example.com",
            "http://localhost.example.com",
            "http://192.168.0.10",
            "http://user:pw@localhost:8888",
            "http://[::2]",
            "localhost:8888",
            "",
        ] {
            assert!(!is_local_http_url(other), "{other}");
        }
    }

    /// サイトのURLは、オリジン（スキーム・ホスト・ポート）で比べる（#541）
    #[test]
    fn test_site_origin_and_check_site() {
        assert_eq!(
            site_origin(" HTTPS://Example.COM:443/blog/ ").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            site_origin("http://localhost:8080/wp").as_deref(),
            Some("http://localhost:8080")
        );
        for invalid in ["example.com", "ftp://example.com", "", "https://"] {
            assert_eq!(site_origin(invalid), None, "{invalid}");
        }
        // 保存するときに、オリジンにそろえる
        let store = MemoryStore::default();
        let mut stored = credentials("editor", "pw");
        stored.site_url = "https://Example.com/wp-admin/".to_string();
        store_wordpress_credentials(&store, "a", &stored).unwrap();
        let loaded = load_wordpress_credentials(&store, "a").unwrap();
        assert_eq!(loaded.site_url, "https://example.com");
        stored.site_url = "example.com".to_string();
        assert_eq!(
            store_wordpress_credentials(&store, "a", &stored).unwrap_err(),
            KeyringError::InvalidSiteUrl("example.com".to_string())
        );

        // 同じサイト（パスは見ない）なら使える
        check_site("a", &loaded, "https://example.com/blog").unwrap();
        // 別のホスト・スキーム・ポートには使わない
        for other in [
            "https://attacker.example",
            "http://example.com",
            "https://example.com:8443",
            "https://example.com.attacker.example",
        ] {
            let err = check_site("a", &loaded, other).unwrap_err();
            assert!(matches!(err, KeyringError::SiteMismatch { .. }), "{other}");
            let message = err.to_string();
            assert!(message.contains("https://example.com"), "{message}");
            assert!(!message.contains("pw"), "{message}");
        }
        // URLを持たない古い項目は、作り直しを案内する
        store
            .set(
                "old",
                r#"{"kind":"wordpress","username":"u","password":"p"}"#,
            )
            .unwrap();
        let old = load_wordpress_credentials(&store, "old").unwrap();
        let err = check_site("old", &old, "https://example.com").unwrap_err();
        assert_eq!(err, KeyringError::MissingSiteUrl("old".to_string()));
        assert!(err.to_string().contains("mcp-rs wordpress-keyring set old"));
    }

    #[test]
    fn test_error_messages_point_to_the_fix() {
        let not_found = KeyringError::NotFound("example.com".to_string()).to_string();
        assert!(not_found.contains("mcp-rs wordpress-keyring set example.com"));
        let unavailable = KeyringError::Unavailable("no D-Bus".to_string()).to_string();
        assert!(unavailable.contains("${VAR}"));
    }

    fn database_credentials(password: &str) -> DatabaseKeyringCredentials {
        DatabaseKeyringCredentials {
            host: "db.example.com".to_string(),
            port: 5432,
            username: "reader".to_string(),
            password: Zeroizing::new(password.to_string()),
        }
    }

    #[test]
    fn test_database_credentials_round_trip_and_server_check() {
        let store = MemoryStore::default();
        store_database_credentials(&store, "app@db", &database_credentials("s3cret")).unwrap();
        let loaded =
            load_database_credentials(&store, "app@db", "DB.example.com", 5432, "reader").unwrap();
        assert_eq!(*loaded.password, "s3cret");
        assert!(!format!("{:?}", loaded).contains("s3cret"));

        // 別のサーバー・ポート・ユーザーには使わない（パスワードを出さない）
        for (host, port, user) in [
            ("attacker.example", 5432, "reader"),
            ("db.example.com", 6543, "reader"),
            ("db.example.com", 5432, "admin"),
        ] {
            let err = load_database_credentials(&store, "app@db", host, port, user).unwrap_err();
            assert!(err.contains("not sent to another server"), "{err}");
            assert!(!err.contains("s3cret"));
        }

        let err = load_database_credentials(&store, "missing", "db.example.com", 5432, "reader")
            .unwrap_err();
        assert!(err.contains("mcp-rs database-keyring set missing"), "{err}");

        // WordPressの項目は、データベースの資格情報として使わない
        store_wordpress_credentials(&store, "site", &credentials("editor", "app pass")).unwrap();
        let err = load_database_credentials(&store, "site", "db.example.com", 5432, "reader")
            .unwrap_err();
        assert!(
            err.contains("does not hold mcp-rs database credentials"),
            "{err}"
        );
    }

    /// ホスト名は大文字小文字を区別しないが、Unixソケットのパスは区別する
    /// （#692）
    #[test]
    fn test_database_credentials_for_a_unix_socket() {
        assert!(same_database_host("db.example.com", "DB.Example.COM"));
        assert!(same_database_host(
            "/var/run/postgresql",
            "/var/run/postgresql"
        ));
        assert!(!same_database_host("/tmp/Db", "/tmp/db"));
        assert!(!same_database_host("/tmp/db", "localhost"));

        let store = MemoryStore::default();
        let socket = DatabaseKeyringCredentials {
            host: "/tmp/Db".to_string(),
            port: 5432,
            username: "reader".to_string(),
            password: Zeroizing::new("s3cret".to_string()),
        };
        store_database_credentials(&store, "socket", &socket).unwrap();
        assert!(load_database_credentials(&store, "socket", "/tmp/Db", 5432, "reader").is_ok());
        let err =
            load_database_credentials(&store, "socket", "/tmp/db", 5432, "reader").unwrap_err();
        assert!(err.contains("not sent to another server"), "{err}");
    }
}
