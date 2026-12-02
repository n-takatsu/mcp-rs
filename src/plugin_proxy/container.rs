//! コンテナで動かすプラグイン（`docker run`の引数、通信先の許可リストの中継のプロキシとネットワーク）

use super::*;

pub(super) const DEFAULT_CONTAINER_NETWORK: &str = "none";

pub(super) const DEFAULT_CONTAINER_MEMORY: &str = "512m";

pub(super) const DEFAULT_CONTAINER_PIDS_LIMIT: u32 = 256;

pub(super) const DEFAULT_DOCKER_COMMAND: &str = "docker";

/// 読み取り専用のルートファイルシステムで、書き込める作業領域
pub(super) const CONTAINER_TMPFS: &str = "/tmp:rw,noexec,nosuid,size=64m";

/// コンテナに付けるラベル（値はプラグイン名）
pub(super) const CONTAINER_LABEL: &str = "mcp-rs.plugin";

/// 許可した行き先にだけ通信させる`container.network`の値（#615）
pub(super) const ALLOWLIST_NETWORK: &str = "allowlist";

/// 中継のプロキシの既定のイメージ（このmcp-rsと同じ版）
pub(super) const DEFAULT_EGRESS_PROXY_IMAGE: &str =
    concat!("ghcr.io/n-takatsu/mcp-rs:", env!("CARGO_PKG_VERSION"));

/// `network = "allowlist"`のプラグインの名前の長さの上限。プロキシの
/// コンテナの名前（`mcp-rs-`・`-`・12文字・`-egress`の27文字を足す）が、
/// DNSのラベルの上限の63文字に収まるように
pub(super) const MAX_PLUGIN_NAME_LEN_WITH_ALLOWLIST: usize = 63 - 27;

/// 中継のプロキシの使ってよいメモリ・プロセス数
pub(super) const EGRESS_PROXY_MEMORY: &str = "64m";

pub(super) const EGRESS_PROXY_PIDS_LIMIT: u32 = 256;

/// 中継のプロキシのtokioの作業スレッドの数（`TOKIO_WORKER_THREADS`）。
/// 既定はCPUの数なので、CPUの多いホストでも、プロセス数の上限に
/// かからないようにする（PR #828のレビュー）
pub(super) const EGRESS_PROXY_WORKER_THREADS: u32 = 2;

/// プラグインにプロキシを教える環境変数。`env`では渡せない
pub(super) const PROXY_ENV_VARS: &[&str] =
    &["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"];

/// コマンドラインのオプションの値として使う文字列を検証する。
pub(super) fn validate_option_value(field: &str, value: &str) -> Result<(), String> {
    if value.is_empty()
        || value.starts_with('-')
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!(
            "{} '{}' is not valid (it must not be empty, start with '-' or contain spaces)",
            field, value
        ));
    }
    Ok(())
}

/// `--mount`の値はカンマ区切りのため、パスにカンマ・引用符は使えない。
pub(super) fn validate_mount_path(field: &str, path: &str) -> Result<(), String> {
    if path.is_empty()
        || path
            .chars()
            .any(|c| matches!(c, ',' | '"' | '\'') || c.is_control())
    {
        return Err(format!(
            "container mount {} '{}' must not be empty or contain commas or quotes",
            field, path
        ));
    }
    Ok(())
}

/// コンテナで起動するための、dockerコマンドの引数
#[derive(Debug)]
pub(super) struct ContainerLaunch {
    pub(super) program: String,
    pub(super) args: Vec<String>,
    pub(super) container_name: String,
    /// `network = "allowlist"`のとき、内部のネットワークと中継のプロキシ
    pub(super) egress: Option<EgressLaunch>,
}

/// `network = "allowlist"`（#615）で、プラグインの前に用意するもの
#[derive(Debug)]
pub(super) struct EgressLaunch {
    /// プラグインを入れる、外に出られない内部のネットワーク
    pub(super) network: String,
    /// プロキシだけが外に出るためのネットワーク（ユーザー定義のブリッジ）。
    /// 既定の`bridge`は、ユーザー定義のネットワークと同じ`docker run`に
    /// 指定できない（PR #828のレビュー）
    pub(super) outside_network: String,
    /// 中継のプロキシのコンテナの名前
    pub(super) proxy_name: String,
    /// 中継のプロキシを起動する`docker run`の引数
    pub(super) proxy_args: Vec<String>,
    /// 出入り口を切り離せないエンジンでも起動する（`allow_unisolated_gateway`、#860）
    pub(super) allow_unisolated_gateway: bool,
}

/// `docker run`の引数を組み立てる。`env_keys`は、値をdockerコマンドの
/// 環境変数で渡す変数名（コマンドラインには名前だけを載せ、値は他の
/// ユーザーからプロセス一覧で見えないようにする）。
pub(super) fn container_launch(
    config: &PluginConfig,
    container: &PluginContainerConfig,
    env_keys: &[&str],
    instance: &str,
) -> Result<ContainerLaunch, String> {
    let program = container
        .docker_command
        .as_deref()
        .unwrap_or(DEFAULT_DOCKER_COMMAND)
        .trim()
        .to_string();
    if program.is_empty() {
        return Err("container.docker_command is empty".to_string());
    }
    validate_option_value("container.image", container.image.trim())?;
    let network = container
        .network
        .as_deref()
        .unwrap_or(DEFAULT_CONTAINER_NETWORK);
    validate_option_value("container.network", network)?;
    if !network
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    {
        return Err(format!(
            "container.network '{}' may only contain letters, digits, '_', '.' and '-'",
            network
        ));
    }
    if network == "host" {
        warn!(
            "Plugin '{}' uses the host network: it can reach every service on this machine and the network",
            config.name
        );
    }
    let allowlist = network == ALLOWLIST_NETWORK;
    if !allowlist && container.allowed_hosts.is_some() {
        return Err(format!(
            "container.allowed_hosts needs network = \"{ALLOWLIST_NETWORK}\""
        ));
    }
    if !allowlist && container.egress_proxy_image.is_some() {
        return Err(format!(
            "container.egress_proxy_image needs network = \"{ALLOWLIST_NETWORK}\""
        ));
    }
    let memory = container
        .memory
        .as_deref()
        .unwrap_or(DEFAULT_CONTAINER_MEMORY);
    validate_option_value("container.memory", memory)?;

    let container_name = format!("mcp-rs-{}-{}", config.name, instance);
    let egress = if allowlist {
        Some(egress_launch(config, container, &container_name)?)
    } else {
        None
    };
    let network = egress
        .as_ref()
        .map_or(network, |egress| egress.network.as_str());
    let mut args: Vec<String> = vec![
        "run".into(),
        "-i".into(),
        "--rm".into(),
        "--init".into(),
        "--pull=never".into(),
        format!("--name={}", container_name),
        format!("--label={}={}", CONTAINER_LABEL, config.name),
        format!("--network={}", network),
        "--cap-drop=ALL".into(),
        "--security-opt=no-new-privileges".into(),
    ];
    if container.read_only.unwrap_or(true) {
        args.push("--read-only".into());
        args.push(format!("--tmpfs={}", CONTAINER_TMPFS));
    }
    args.push(format!("--memory={}", memory));
    args.push(format!(
        "--pids-limit={}",
        container.pids_limit.unwrap_or(DEFAULT_CONTAINER_PIDS_LIMIT)
    ));
    if let Some(cpus) = &container.cpus {
        validate_option_value("container.cpus", cpus)?;
        args.push(format!("--cpus={}", cpus));
    }
    if let Some(user) = &container.user {
        validate_option_value("container.user", user)?;
        args.push(format!("--user={}", user));
    }
    if let Some(dir) = &config.working_dir {
        if !dir.starts_with('/') {
            return Err(format!(
                "working_dir '{}' must be a path in the container (starting with '/')",
                dir
            ));
        }
        args.push(format!("--workdir={}", dir));
    }
    for key in env_keys {
        if key.is_empty() || key.contains('=') || key.chars().any(char::is_whitespace) {
            return Err(format!("environment variable name '{}' is not valid", key));
        }
        if is_docker_cli_env_var(key) {
            return Err(format!(
                "environment variable '{}' cannot be passed to a container plugin (mcp-rs passes it to the docker command itself)",
                key
            ));
        }
        if egress.is_some() && PROXY_ENV_VARS.contains(key) {
            return Err(format!(
                "environment variable '{}' cannot be set with network = \"{ALLOWLIST_NETWORK}\" (mcp-rs sets it to its proxy)",
                key
            ));
        }
        args.push(format!("--env={}", key));
    }
    if let Some(egress) = &egress {
        // プロキシの名前は、内部のネットワークでDockerが引く。値は秘密ではない
        for key in PROXY_ENV_VARS {
            args.push(format!(
                "--env={}=http://{}:{}",
                key,
                egress.proxy_name,
                crate::egress_proxy::LISTEN_PORT
            ));
        }
    }
    for mount in &container.mounts {
        validate_mount_path("source", &mount.source)?;
        validate_mount_path("target", &mount.target)?;
        if !std::path::Path::new(&mount.source).is_absolute() {
            return Err(format!(
                "container mount source '{}' must be an absolute path",
                mount.source
            ));
        }
        if !std::path::Path::new(&mount.source).exists() {
            return Err(format!(
                "container mount source '{}' does not exist",
                mount.source
            ));
        }
        if !mount.target.starts_with('/') || mount.target == "/" {
            return Err(format!(
                "container mount target '{}' must be a path in the container (starting with '/', not '/' itself)",
                mount.target
            ));
        }
        let mut value = format!("type=bind,source={},target={}", mount.source, mount.target);
        if mount.read_only.unwrap_or(true) {
            value.push_str(",readonly");
        }
        args.push(format!("--mount={}", value));
    }
    args.push(container.image.trim().to_string());
    if !config.command.trim().is_empty() {
        args.push(config.command.clone());
    }
    args.extend(config.args.iter().cloned());
    Ok(ContainerLaunch {
        program,
        args,
        container_name,
        egress,
    })
}

/// `network = "allowlist"`の内部のネットワークと中継のプロキシ（#615）。
/// プロキシは、内部のネットワークと外に出るネットワーク（どちらもユーザー
/// 定義）の両方につなぎ（`--network`を
/// 2つ。Docker 25以降）、プラグインと同じく、ケーパビリティを外し、読み取り
/// 専用で動かす
pub(super) fn egress_launch(
    config: &PluginConfig,
    container: &PluginContainerConfig,
    container_name: &str,
) -> Result<EgressLaunch, String> {
    // プロキシのコンテナの名前（`mcp-rs-<名前>-<12文字>-egress`）は、
    // プラグインが`HTTPS_PROXY`で引くホスト名になる。DNSのラベルの上限
    // （63文字）に収まる名前だけにする（PR #828のレビュー）。`mcp-rs check`
    // （`instance`が短い）も同じ上限で確かめる
    if config.name.len() > MAX_PLUGIN_NAME_LEN_WITH_ALLOWLIST {
        return Err(format!(
            "plugin name '{}' must be at most {} characters with network = \"{ALLOWLIST_NETWORK}\" (the proxy's container name is used as a host name)",
            config.name, MAX_PLUGIN_NAME_LEN_WITH_ALLOWLIST
        ));
    }
    let hosts = container.allowed_hosts.as_deref().unwrap_or_default();
    crate::egress_proxy::parse_allowed_hosts(hosts).map_err(|e| {
        format!("container.{e} (network = \"{ALLOWLIST_NETWORK}\" needs allowed_hosts, such as [\"api.example.com:443\"])")
    })?;
    let image = container
        .egress_proxy_image
        .as_deref()
        .unwrap_or(DEFAULT_EGRESS_PROXY_IMAGE)
        .trim();
    validate_option_value("container.egress_proxy_image", image)?;
    let network = format!("{container_name}-net");
    let outside_network = format!("{container_name}-out");
    let proxy_name = format!("{container_name}-egress");
    let mut proxy_args: Vec<String> = vec![
        "run".into(),
        "--rm".into(),
        "--init".into(),
        "--pull=never".into(),
        format!("--name={proxy_name}"),
        format!("--label={}={}", CONTAINER_LABEL, config.name),
        format!("--network={network}"),
        format!("--network={outside_network}"),
        "--cap-drop=ALL".into(),
        "--security-opt=no-new-privileges".into(),
        "--read-only".into(),
        format!("--memory={EGRESS_PROXY_MEMORY}"),
        format!("--pids-limit={EGRESS_PROXY_PIDS_LIMIT}"),
        format!("--env=TOKIO_WORKER_THREADS={EGRESS_PROXY_WORKER_THREADS}"),
        image.to_string(),
        crate::egress_proxy::SUBCOMMAND.into(),
        "--listen".into(),
        format!("0.0.0.0:{}", crate::egress_proxy::LISTEN_PORT),
    ];
    for host in hosts {
        proxy_args.push("--allow".into());
        proxy_args.push(host.trim().to_string());
    }
    Ok(EgressLaunch {
        network,
        outside_network,
        proxy_name,
        proxy_args,
        allow_unisolated_gateway: container.allow_unisolated_gateway.unwrap_or(false),
    })
}

/// `docker`（か`docker_command`）の`Command`。コンソールのウィンドウを開かない。
/// 待つのをやめた（期限切れ・終了の合図）ら止める（PR #828のレビュー。
/// `docker network create`も、返らなければ残さない）
pub(super) fn docker_command(program: &str, env: &[(String, String)]) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .envs(env.iter().cloned())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        command.creation_flags(0x0800_0000);
    }
    command
}

/// `docker network create`の、内部のネットワークの出入り口（ゲートウェイ）を
/// 切り離すオプション（Docker 28以降、#615）
pub(super) const ISOLATED_GATEWAY_OPTIONS: &[&str] = &[
    "com.docker.network.bridge.gateway_mode_ipv4=isolated",
    "com.docker.network.bridge.gateway_mode_ipv6=isolated",
];

/// ゲートウェイを切り離せる（`gateway_mode`）Dockerの版
pub(super) const ISOLATED_GATEWAY_MIN_DOCKER: u32 = 28;

/// エンジン（`docker version`のServer）の版の、最初の数。読めなければ
/// `None`（Podman等の版は5等なので、28より小さいとみなす）
pub(super) async fn engine_major_version(program: &str, env: &[(String, String)]) -> Option<u32> {
    let output = docker_command(program, env)
        .args(["version", "--format", "{{.Server.Version}}"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .await
        .ok()
        .filter(|output| output.status.success())?;
    parse_major_version(&String::from_utf8_lossy(&output.stdout))
}

/// `"29.9.3"`の`29`
pub(super) fn parse_major_version(version: &str) -> Option<u32> {
    version
        .trim()
        .split(['.', '-', '+'])
        .next()
        .and_then(|major| major.parse().ok())
}

/// `args`（`network create …`）にラベルと名前を足して、ネットワークを作る
pub(super) async fn create_network(
    plugin: &str,
    program: &str,
    env: &[(String, String)],
    mut args: Vec<String>,
    network: &str,
) -> Result<(), String> {
    args.push(format!("--label={CONTAINER_LABEL}={plugin}"));
    args.push(network.to_string());
    let created = docker_command(program, env)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .await
        .map_err(|e| format!("could not run `{program} network create`: {e}"))?;
    if !created.status.success() {
        return Err(format!(
            "could not create the network '{}' for allowed_hosts: {}",
            network,
            truncate(String::from_utf8_lossy(&created.stderr).trim(), 300)
        ));
    }
    Ok(())
}

/// 内部のネットワークを作り、中継のプロキシを起動して、待ち受けを始めるまで
/// 待つ（#615）。返すプロキシの子プロセスは、プラグインと一緒に止める
/// 内部のネットワークの出入り口を切り離すか（`true`）、切り離さずに作るか
/// （`false`）。切り離せないエンジンでは、`allow`のときだけ作る（#860）。版が
/// 読めなければ作らない（PR #828のレビュー。`docker version`の一時的な失敗で、
/// 切り離さずに作らない）
pub(super) fn isolate_gateway(
    program: &str,
    major: Option<u32>,
    allow: bool,
) -> Result<bool, String> {
    match major {
        Some(major) if major >= ISOLATED_GATEWAY_MIN_DOCKER => Ok(true),
        Some(_) if allow => Ok(false),
        Some(major) => Err(format!(
            "the container engine (version {major}) cannot isolate the gateway of the internal network for allowed_hosts, so the plugin could reach services on the Docker host without the egress proxy. Use Docker {ISOLATED_GATEWAY_MIN_DOCKER} or later, or set allow_unisolated_gateway = true in [plugins.container] to start it anyway"
        )),
        None => Err(format!(
            "could not read the version of the container engine (`{program} version`), which decides whether the internal network for allowed_hosts can isolate its gateway"
        )),
    }
}

pub(super) async fn start_egress_proxy(
    plugin: &str,
    program: &str,
    env: &[(String, String)],
    egress: &EgressLaunch,
    timeout: Duration,
) -> Result<Child, String> {
    // プラグインの入る内部のネットワーク。`--internal`だけでは、プラグインが
    // ネットワークの出入り口（ゲートウェイ）のアドレスで、Dockerのホストの
    // サービスにつながる（Docker 29.9で確かめた。PR #828のレビュー）。
    // Docker 28以降の`gateway_mode`を`isolated`にして、出入り口のアドレスを
    // 持たせない。受け付けない版（27以前、Podman等）では付けずに作り、警告する
    let internal = |isolated: bool| {
        let mut args = vec![
            "network".to_string(),
            "create".to_string(),
            "--internal".to_string(),
        ];
        if isolated {
            args.extend(
                ISOLATED_GATEWAY_OPTIONS
                    .iter()
                    .flat_map(|option| ["--opt".to_string(), option.to_string()]),
            );
        }
        args
    };
    //
    // 切り離すかは、エンジンの版で決める（PR #828のレビュー。作るのに失敗した
    // だけで切り離さずに作り直すと、Docker 28以降の一時的な失敗でも穴が開く）。
    // 失敗したら、切り離さずに作り直すことはしない
    // 版が読めないときは、起動しない（PR #828のレビュー。`docker version`の
    // 一時的な失敗で、切り離さずに作らない）
    let major = engine_major_version(program, env).await;
    let isolated = isolate_gateway(program, major, egress.allow_unisolated_gateway)?;
    create_network(plugin, program, env, internal(isolated), &egress.network).await?;
    if !isolated {
        warn!(
            "Plugin '{}': the gateway of the internal network is not isolated (the engine is version {}; allowed by allow_unisolated_gateway). The plugin may reach services on the Docker host at the gateway address without the egress proxy. Docker {} or later isolates it",
            plugin,
            major.unwrap_or_default(),
            ISOLATED_GATEWAY_MIN_DOCKER
        );
    }
    // プロキシだけが外に出るネットワーク
    let outside = vec!["network".to_string(), "create".to_string()];
    create_network(plugin, program, env, outside, &egress.outside_network).await?;
    let mut proxy = docker_command(program, env)
        .args(&egress.proxy_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start the egress proxy with '{program}': {e}"))?;
    if let Some(stderr) = proxy.stderr.take() {
        spawn_stderr_logger(format!("{plugin}/egress"), stderr, Arc::default());
    }
    let stdout = proxy
        .stdout
        .take()
        .ok_or("could not read the egress proxy's output")?;
    let ready = tokio::time::timeout(timeout, async {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.trim() == crate::egress_proxy::READY_LINE {
                return true;
            }
        }
        false
    })
    .await;
    match ready {
        Ok(true) => Ok(proxy),
        Ok(false) => Err(format!(
            "the egress proxy exited before it was ready (its messages are in the log lines starting with \"[plugin {plugin}/egress]\". The image must be pulled beforehand with `docker pull`)"
        )),
        Err(_) => Err(format!(
            "the egress proxy did not start within {} seconds",
            timeout.as_secs()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PluginMountConfig;
    use crate::plugin_proxy::tests::*;

    /// 出入り口を切り離せないエンジン（Docker 27以前・Podman等）では、
    /// `allow_unisolated_gateway`のときだけ起動する（#860）
    #[test]
    fn test_isolate_gateway() {
        assert_eq!(isolate_gateway("docker", Some(28), false), Ok(true));
        assert_eq!(isolate_gateway("docker", Some(29), true), Ok(true));
        let e = isolate_gateway("docker", Some(27), false).unwrap_err();
        assert!(e.contains("allow_unisolated_gateway = true"), "{e}");
        assert_eq!(isolate_gateway("podman", Some(5), true), Ok(false));
        let e = isolate_gateway("docker", None, true).unwrap_err();
        assert!(e.contains("could not read the version"), "{e}");
    }

    #[test]
    fn test_container_launch_isolates_by_default() {
        let mut container = container_config("example/fs:1.0");
        container.mounts = vec![
            PluginMountConfig {
                source: mount_source(),
                target: "/data".to_string(),
                read_only: None,
            },
            PluginMountConfig {
                source: mount_source(),
                target: "/out".to_string(),
                read_only: Some(false),
            },
        ];
        let mut config = container_plugin_config("fs", container.clone());
        config.args = vec!["/data".to_string()];
        let launch = container_launch(&config, &container, &["API_KEY", "MODE"], "abc123").unwrap();

        assert_eq!(launch.program, "docker");
        assert_eq!(launch.container_name, "mcp-rs-fs-abc123");
        let source = mount_source();
        let expected: Vec<String> = [
            "run",
            "-i",
            "--rm",
            "--init",
            "--pull=never",
            "--name=mcp-rs-fs-abc123",
            "--label=mcp-rs.plugin=fs",
            "--network=none",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
            "--read-only",
            "--tmpfs=/tmp:rw,noexec,nosuid,size=64m",
            "--memory=512m",
            "--pids-limit=256",
            // 値はコマンドラインに載せない
            "--env=API_KEY",
            "--env=MODE",
            &format!("--mount=type=bind,source={},target=/data,readonly", source),
            &format!("--mount=type=bind,source={},target=/out", source),
            "example/fs:1.0",
            // commandを省略すると、argsはイメージのENTRYPOINTに渡る
            "/data",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(launch.args, expected);
    }

    #[test]
    fn test_parse_major_version() {
        assert_eq!(
            parse_major_version(
                "29.9.3
"
            ),
            Some(29)
        );
        assert_eq!(parse_major_version("27.5.1"), Some(27));
        assert_eq!(parse_major_version("28.0.0-rc.1"), Some(28));
        assert_eq!(parse_major_version("5.4.2"), Some(5));
        assert_eq!(parse_major_version(""), None);
        assert_eq!(parse_major_version("unknown"), None);
    }

    /// `network = "allowlist"`（#615）: プラグインは内部のネットワークに入れ、
    /// プロキシを環境変数で教える。プロキシは内部のネットワークと外に出る
    /// ネットワーク（`-out`）に
    /// つなぎ、許可した行き先だけを渡す
    #[test]
    fn test_container_launch_with_allowlist() {
        let mut container = container_config("example/search:1.0");
        container.network = Some("allowlist".to_string());
        container.allowed_hosts = Some(vec![
            "api.example.com:443".to_string(),
            "*.cdn.example.com:443".to_string(),
        ]);
        let config = container_plugin_config("search", container.clone());
        let launch = container_launch(&config, &container, &["API_KEY"], "abc123").unwrap();
        assert!(launch
            .args
            .contains(&"--network=mcp-rs-search-abc123-net".to_string()));
        assert!(!launch.args.iter().any(|a| a == "--network=allowlist"));
        for key in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
            assert!(
                launch.args.contains(&format!(
                    "--env={key}=http://mcp-rs-search-abc123-egress:3128"
                )),
                "{key}: {:?}",
                launch.args
            );
        }
        let egress = launch.egress.unwrap();
        assert_eq!(egress.network, "mcp-rs-search-abc123-net");
        assert_eq!(egress.outside_network, "mcp-rs-search-abc123-out");
        assert_eq!(egress.proxy_name, "mcp-rs-search-abc123-egress");
        let expected: Vec<String> = [
            "run",
            "--rm",
            "--init",
            "--pull=never",
            "--name=mcp-rs-search-abc123-egress",
            "--label=mcp-rs.plugin=search",
            "--network=mcp-rs-search-abc123-net",
            "--network=mcp-rs-search-abc123-out",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
            "--read-only",
            "--memory=64m",
            "--pids-limit=256",
            "--env=TOKIO_WORKER_THREADS=2",
            DEFAULT_EGRESS_PROXY_IMAGE,
            "egress-proxy",
            "--listen",
            "0.0.0.0:3128",
            "--allow",
            "api.example.com:443",
            "--allow",
            "*.cdn.example.com:443",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(egress.proxy_args, expected);

        // プロキシのイメージを変えられる
        container.egress_proxy_image = Some("registry.example.com/mcp-rs:0.32.0".to_string());
        let launch = container_launch(&config, &container, &[], "x").unwrap();
        assert!(launch
            .egress
            .unwrap()
            .proxy_args
            .contains(&"registry.example.com/mcp-rs:0.32.0".to_string()));
    }

    #[test]
    fn test_container_launch_rejects_invalid_allowlist() {
        let check = |container: PluginContainerConfig, env: &[&str], expected: &str| {
            let config = container_plugin_config("bad", container.clone());
            let error = container_launch(&config, &container, env, "x").unwrap_err();
            assert!(error.contains(expected), "{error}");
        };
        let mut allowlist = container_config("example/search:1.0");
        allowlist.network = Some("allowlist".to_string());
        // 行き先が無い・形が違う
        check(allowlist.clone(), &[], "allowed_hosts is empty");
        let mut bad = allowlist.clone();
        bad.allowed_hosts = Some(vec!["1.2.3.4:443".to_string()]);
        check(bad, &[], "not an IP address");
        let mut bad = allowlist.clone();
        bad.allowed_hosts = Some(vec!["api.example.com".to_string()]);
        check(bad, &[], "needs a port");
        // プロキシの環境変数は`env`で渡せない
        let mut ok = allowlist.clone();
        ok.allowed_hosts = Some(vec!["api.example.com:443".to_string()]);
        check(ok, &["HTTPS_PROXY"], "sets it to its proxy");
        // 名前が長いと、プロキシのホスト名がDNSのラベルの上限を超える
        let mut long = allowlist.clone();
        long.allowed_hosts = Some(vec!["api.example.com:443".to_string()]);
        let config = container_plugin_config(&"a".repeat(37), long.clone());
        let error = container_launch(&config, &long, &[], "x").unwrap_err();
        assert!(error.contains("at most 36 characters"), "{error}");
        let config = container_plugin_config(&"a".repeat(36), long.clone());
        let launch = container_launch(&config, &long, &[], "abcdef123456").unwrap();
        assert_eq!(launch.egress.unwrap().proxy_name.len(), 63);
        // `allowlist`でないのに`allowed_hosts`・`egress_proxy_image`
        let mut other = container_config("example/search:1.0");
        other.network = Some("bridge".to_string());
        other.allowed_hosts = Some(vec!["api.example.com:443".to_string()]);
        check(other, &[], "needs network = \"allowlist\"");
        let mut other = container_config("example/search:1.0");
        other.egress_proxy_image = Some("x/y:1".to_string());
        check(other, &[], "needs network = \"allowlist\"");
    }

    #[test]
    fn test_container_launch_applies_options() {
        let mut container = container_config("python:3.12-alpine");
        container.network = Some("bridge".to_string());
        container.memory = Some("1g".to_string());
        container.cpus = Some("0.5".to_string());
        container.pids_limit = Some(64);
        container.read_only = Some(false);
        container.user = Some("1000:1000".to_string());
        container.docker_command = Some("podman".to_string());
        let mut config = container_plugin_config("py", container.clone());
        config.command = "python".to_string();
        config.args = vec!["-c".to_string(), "print(1)".to_string()];
        config.working_dir = Some("/work".to_string());
        let launch = container_launch(&config, &container, &[], "x").unwrap();

        assert_eq!(launch.program, "podman");
        for expected in [
            "--network=bridge",
            "--memory=1g",
            "--cpus=0.5",
            "--pids-limit=64",
            "--user=1000:1000",
            "--workdir=/work",
        ] {
            assert!(launch.args.iter().any(|a| a == expected), "{}", expected);
        }
        assert!(!launch.args.iter().any(|a| a == "--read-only"));
        assert_eq!(
            launch.args[launch.args.len() - 4..],
            ["python:3.12-alpine", "python", "-c", "print(1)"]
        );
    }

    #[test]
    fn test_container_launch_rejects_invalid_settings() {
        let check = |modify: &dyn Fn(&mut PluginConfig, &mut PluginContainerConfig),
                     env_keys: &[&str],
                     expected: &str| {
            let mut container = container_config("example/image");
            let mut config = container_plugin_config("bad", container.clone());
            modify(&mut config, &mut container);
            let error = container_launch(&config, &container, env_keys, "x").unwrap_err();
            assert!(error.contains(expected), "{}: {}", expected, error);
        };
        check(&|_, c| c.image = String::new(), &[], "image");
        check(&|_, c| c.image = "--privileged".to_string(), &[], "image");
        check(&|_, c| c.image = "a b".to_string(), &[], "image");
        check(
            &|_, c| c.network = Some("container:other".to_string()),
            &[],
            "network",
        );
        check(&|_, c| c.memory = Some("-1".to_string()), &[], "memory");
        check(
            &|_, c| c.docker_command = Some(" ".to_string()),
            &[],
            "docker_command",
        );
        check(
            &|cfg, _| cfg.working_dir = Some("relative".to_string()),
            &[],
            "working_dir",
        );
        // dockerコマンド自体の環境変数と区別できない名前
        check(&|_, _| {}, &["PATH"], "PATH");
        check(&|_, _| {}, &["DOCKER_HOST"], "DOCKER_HOST");
        check(&|_, _| {}, &["A=B"], "not valid");
        let mount = |source: String, target: &str| PluginMountConfig {
            source,
            target: target.to_string(),
            read_only: None,
        };
        check(
            &|_, c| c.mounts = vec![mount("relative/dir".to_string(), "/data")],
            &[],
            "absolute",
        );
        check(
            &|_, c| c.mounts = vec![mount(format!("{},readonly=false", mount_source()), "/data")],
            &[],
            "commas",
        );
        check(
            &|_, c| c.mounts = vec![mount(mount_source(), "data")],
            &[],
            "target",
        );
        check(
            &|_, c| c.mounts = vec![mount(mount_source(), "/")],
            &[],
            "target",
        );
        let missing = std::env::temp_dir().join("mcp-rs-surely-missing-mount-source");
        check(
            &|_, c| c.mounts = vec![mount(missing.to_string_lossy().into_owned(), "/data")],
            &[],
            "does not exist",
        );
    }

    #[tokio::test]
    async fn test_container_plugin_without_docker_fails_to_start_with_hint() {
        let mut container = container_config("example/image");
        container.docker_command = Some("mcp-rs-surely-missing-docker-command".to_string());
        let error = PluginHandler::start(&container_plugin_config("nodocker", container))
            .await
            .err()
            .unwrap();
        assert!(error.contains("could not start"), "{}", error);
        assert!(error.contains("docker pull"), "{}", error);
    }

    #[tokio::test]
    async fn test_container_plugin_is_isolated_in_docker() {
        if !docker_tests_enabled() {
            return;
        }
        let pulled = std::process::Command::new("docker")
            .args(["pull", "-q", DOCKER_TEST_IMAGE])
            .status()
            .unwrap();
        assert!(pulled.success());

        let data_dir = std::env::temp_dir().join(format!(
            "mcp-rs-docker-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::write(data_dir.join("hello.txt"), "hello from host").unwrap();

        let mut container = container_config(DOCKER_TEST_IMAGE);
        container.mounts = vec![PluginMountConfig {
            source: data_dir.to_string_lossy().into_owned(),
            target: "/data".to_string(),
            read_only: None,
        }];
        let mut config = container_plugin_config("dockertest", container);
        config.command = "python".to_string();
        config.args = vec![
            "-u".to_string(),
            "-c".to_string(),
            DOCKER_TEST_SERVER.to_string(),
        ];
        config
            .env
            .insert("PLUGIN_TOKEN".to_string(), "secret-value".to_string());
        config.call_timeout_seconds = Some(60);
        let handler = PluginHandler::start(&config).await.unwrap();

        let result = call(&handler, "dockertest__probe", json!({}))
            .await
            .unwrap();
        let probe: Value = serde_json::from_str(text(&result)).unwrap();
        assert_eq!(probe["token"], json!("secret-value"));
        // 本体（テストの実行環境）の環境変数は渡らない
        let env: Vec<&str> = probe["env"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        for (host_key, _) in std::env::vars() {
            if host_key.starts_with("CARGO") || host_key.starts_with("MCP_RS") {
                assert!(!env.contains(&host_key.as_str()), "{} leaked", host_key);
            }
        }
        assert_eq!(probe["network"], json!("blocked"));
        assert_eq!(probe["write_root"], json!("blocked"));
        assert_eq!(probe["write_tmp"], json!("ok"));
        assert_eq!(probe["read_mount"], json!("hello from host"));
        assert_eq!(probe["write_mount"], json!("blocked"));
        assert_eq!(probe["cap_eff"], json!("0000000000000000"));

        // 止めると、コンテナも残らない
        assert!(!docker_containers_with_label("dockertest").is_empty());
        drop(handler);
        let mut remaining = String::new();
        for _ in 0..50 {
            remaining = docker_containers_with_label("dockertest");
            if remaining.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        assert!(remaining.is_empty(), "containers left: {}", remaining);
        let _ = std::fs::remove_dir_all(&data_dir);
    }
}
