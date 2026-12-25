//! プラグインをKubernetesのJobとして起動する（#413、#392の段階3）
//!
//! `kubectl`で、Job（とSecret・NetworkPolicy）を作り、`kubectl attach -i`で
//! Podの標準入出力につなぐ。認証は`kubectl`のもの（kubeconfig、または
//! クラスタ内のServiceAccount）をそのまま使う。
//!
//! - `env`の値はSecretに入れ、マニフェストとして標準入力で渡す（コマンド
//!   ラインに載せない）。SecretはJobを所有者にして作り、Jobと一緒に消える
//!   ようにする。そのため、Jobを一時停止（`spec.suspend`）で先に作り、
//!   Secretを作った後で一時停止を解く（#700）
//! - Jobは`backoffLimit: 0`（再起動しない）・`ttlSecondsAfterFinished`付き。
//!   mcp-rsが強制終了しても、Podは標準入力が閉じて終わり、Jobは消える
//! - 停止時・終了時は、`kubectl delete`でJobとSecretを消す
//! - `network = "allowlist"`（#830）では、`allowed_hosts`にだけ中継する
//!   プロキシ（`mcp-rs egress-proxy`）を別のPodで動かす。プラグインのPodは、
//!   NetworkPolicyで、そのプロキシのPodの待ち受けのポートにしかつながない
//!   （DNSにもつながない）。プロキシのアドレス（PodのIP）は`HTTPS_PROXY`等で
//!   教える。同じPodのサイドカーにしないのは、NetworkPolicyがPodの中の
//!   コンテナを分けられないため。プロキシのPodとNetworkPolicyもJobを所有者に
//!   して作り、Jobと一緒に消えるようにする

use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tracing::info;

use super::{
    truncate, validate_option_value, Cleanup, CleanupOnDrop, ALLOWLIST_NETWORK, CONTAINER_LABEL,
    DEFAULT_EGRESS_PROXY_IMAGE, EGRESS_PROXY_WORKER_THREADS, PROXY_ENV_VARS,
};
use crate::config::{PluginConfig, PluginKubernetesConfig};

pub(super) const DEFAULT_KUBECTL_COMMAND: &str = "kubectl";
const DEFAULT_MEMORY: &str = "512Mi";
const DEFAULT_CPU: &str = "500m";
const DEFAULT_RUN_AS_USER: u32 = 65532;
const DEFAULT_START_TIMEOUT_SECS: u64 = 120;
/// 終わったJob（とPod・Secret）を、Kubernetesが消すまでの時間
const JOB_TTL_SECONDS: u64 = 60;
/// Podの起動を待つ以外の、`kubectl`の1回の実行の待ち時間
const KUBECTL_TIMEOUT: Duration = Duration::from_secs(30);
const POD_POLL_INTERVAL: Duration = Duration::from_secs(1);
/// プラグインのコンテナ名
const CONTAINER_NAME: &str = "plugin";
/// 通信を拒否するNetworkPolicyの名前と、その対象にするラベル
pub(super) const NETWORK_POLICY_NAME: &str = "mcp-rs-plugin-deny-all";
pub(super) const NETWORK_LABEL: &str = "mcp-rs.network";
/// Job・Pod・Secretを1回の起動ごとに見分けるラベル
const INSTANCE_LABEL: &str = "mcp-rs.instance";
/// `network = "allowlist"`の中継のプロキシのPodに付けるラベル（値は
/// プラグインの`mcp-rs.instance`と同じ）。プラグインのPodと見分けるため、
/// プロキシのPodには`mcp-rs.instance`を付けない
const EGRESS_PROXY_LABEL: &str = "mcp-rs.egress-proxy";
/// 中継のプロキシのコンテナ名
const EGRESS_PROXY_CONTAINER_NAME: &str = "egress-proxy";
/// 中継のプロキシのPodの上限
const EGRESS_PROXY_MEMORY: &str = "64Mi";
const EGRESS_PROXY_CPU: &str = "250m";
/// これらの理由で待っているPodは、待っても起動しない
const FATAL_WAITING_REASONS: &[&str] = &[
    "ErrImagePull",
    "ImagePullBackOff",
    "InvalidImageName",
    "CreateContainerError",
];

/// 起動の準備ができた`kubectl attach`と、後片付け
pub(super) struct Prepared {
    pub command: Command,
    pub cleanup: Cleanup,
    pub start_timeout: Duration,
}

/// `kubectl`のコマンドと、すべての実行に付ける`--context`・`--namespace`
struct Kubectl {
    program: String,
    target_args: Vec<String>,
    env: Vec<(String, String)>,
}

impl Kubectl {
    fn command(&self, args: &[String]) -> Command {
        let mut command = Command::new(&self.program);
        // kubectlは本体と同じ環境変数で動かす（kubeconfigの場所や、
        // 認証プラグインが使う変数のため）。プラグイン（Pod）には渡らない
        command
            .args(args)
            .args(&self.target_args)
            .env_clear()
            .envs(self.env.iter().cloned());
        #[cfg(windows)]
        {
            command.creation_flags(0x0800_0000);
        }
        command
    }

    /// 実行して、標準出力を返す。失敗したらkubectlのエラーメッセージを返す。
    async fn run(&self, args: &[String], input: Option<&str>) -> Result<String, String> {
        let mut command = self.command(args);
        command
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .map_err(|e| format!("could not start '{}': {}", self.program, e))?;
        if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
            stdin
                .write_all(input.as_bytes())
                .await
                .map_err(|e| format!("could not write to kubectl: {}", e))?;
        }
        let output = tokio::time::timeout(KUBECTL_TIMEOUT, child.wait_with_output())
            .await
            .map_err(|_| {
                format!(
                    "kubectl {} did not finish within {} seconds",
                    args.first().map(String::as_str).unwrap_or(""),
                    KUBECTL_TIMEOUT.as_secs()
                )
            })?
            .map_err(|e| format!("could not run kubectl: {}", e))?;
        if !output.status.success() {
            return Err(format!(
                "kubectl {} failed: {}",
                args.first().map(String::as_str).unwrap_or(""),
                truncate(String::from_utf8_lossy(&output.stderr).trim(), 500)
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// DNSラベル（名前空間名）として正しいか
fn is_dns_label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 63
        && value
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !value.starts_with('-')
        && !value.ends_with('-')
}

/// 設定を検証する。
pub(super) fn validate(
    config: &PluginConfig,
    kubernetes: &PluginKubernetesConfig,
) -> Result<(), String> {
    let field = |name: &str| format!("kubernetes.{}", name);
    validate_option_value(&field("image"), kubernetes.image.trim())?;
    if let Some(namespace) = &kubernetes.namespace {
        if !is_dns_label(namespace) {
            return Err(format!(
                "kubernetes.namespace '{}' is not a valid namespace name",
                namespace
            ));
        }
    }
    if let Some(context) = &kubernetes.context {
        validate_option_value(&field("context"), context)?;
    }
    match kubernetes.network.as_deref() {
        None | Some("none") | Some("allow") | Some(ALLOWLIST_NETWORK) => {}
        Some(other) => {
            return Err(format!(
                "kubernetes.network '{}' must be \"none\", \"{ALLOWLIST_NETWORK}\" or \"allow\"",
                other
            ))
        }
    }
    let allowlist = is_allowlist(kubernetes);
    if allowlist {
        let hosts = kubernetes.allowed_hosts.as_deref().unwrap_or_default();
        crate::egress_proxy::parse_allowed_hosts(hosts).map_err(|e| {
            format!("kubernetes.{e} (network = \"{ALLOWLIST_NETWORK}\" needs allowed_hosts, such as [\"api.example.com:443\"])")
        })?;
        validate_option_value(
            &field("egress_proxy_image"),
            &egress_proxy_image(kubernetes),
        )?;
    } else if kubernetes.allowed_hosts.is_some() {
        return Err(format!(
            "kubernetes.allowed_hosts needs network = \"{ALLOWLIST_NETWORK}\""
        ));
    } else if kubernetes.egress_proxy_image.is_some() {
        return Err(format!(
            "kubernetes.egress_proxy_image needs network = \"{ALLOWLIST_NETWORK}\""
        ));
    }
    if let Some(memory) = &kubernetes.memory {
        validate_option_value(&field("memory"), memory)?;
    }
    if let Some(cpu) = &kubernetes.cpu {
        validate_option_value(&field("cpu"), cpu)?;
    }
    if kubernetes.run_as_user == Some(0) {
        return Err("kubernetes.run_as_user must not be 0 (root)".to_string());
    }
    if let Some(policy) = &kubernetes.image_pull_policy {
        if !["Always", "IfNotPresent", "Never"].contains(&policy.as_str()) {
            return Err(format!(
                "kubernetes.image_pull_policy '{}' must be Always, IfNotPresent or Never",
                policy
            ));
        }
    }
    if kubernetes
        .kubectl_command
        .as_deref()
        .is_some_and(|c| c.trim().is_empty())
    {
        return Err("kubernetes.kubectl_command is empty".to_string());
    }
    if let Some(dir) = &config.working_dir {
        if !dir.starts_with('/') {
            return Err(format!(
                "working_dir '{}' must be a path in the container (starting with '/')",
                dir
            ));
        }
    }
    for key in config.env.keys() {
        // Secretのキーとして使える文字だけ
        if key.is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
        {
            return Err(format!(
                "environment variable name '{}' cannot be used with kubernetes (use letters, digits, '-', '.' and '_')",
                key
            ));
        }
        if allowlist && PROXY_ENV_VARS.contains(&key.as_str()) {
            return Err(format!(
                "environment variable '{}' cannot be set with network = \"{ALLOWLIST_NETWORK}\" (mcp-rs sets it to its proxy)",
                key
            ));
        }
    }
    Ok(())
}

fn is_allowlist(kubernetes: &PluginKubernetesConfig) -> bool {
    kubernetes.network.as_deref() == Some(ALLOWLIST_NETWORK)
}

/// すべて拒否するNetworkPolicy（`mcp-rs-plugin-deny-all`）の対象にするか
/// （`none`と`allowlist`）
fn needs_deny_all(kubernetes: &PluginKubernetesConfig) -> bool {
    kubernetes.network.as_deref().unwrap_or("none") != "allow"
}

fn egress_proxy_image(kubernetes: &PluginKubernetesConfig) -> String {
    kubernetes
        .egress_proxy_image
        .as_deref()
        .unwrap_or(DEFAULT_EGRESS_PROXY_IMAGE)
        .trim()
        .to_string()
}

/// ラベルの値（63文字以内、英数字で始まり英数字で終わる）にする
fn label_value(plugin: &str) -> String {
    let value: String = plugin.chars().take(63).collect();
    value
        .trim_matches(|c: char| !c.is_ascii_alphanumeric())
        .to_string()
}

/// Job・Secretの名前（DNSラベル、63文字以内）
fn job_name(plugin: &str, instance: &str) -> String {
    let plugin: String = plugin.replace('_', "-").chars().take(40).collect();
    let plugin = plugin.trim_matches('-');
    format!("mcp-rs-{}-{}", plugin, instance)
}

fn labels(plugin: &str, instance: &str) -> Map<String, Value> {
    let mut labels = Map::new();
    labels.insert(CONTAINER_LABEL.into(), json!(label_value(plugin)));
    labels.insert(INSTANCE_LABEL.into(), json!(instance));
    labels
}

fn network_policy_manifest() -> Value {
    json!({
        "apiVersion": "networking.k8s.io/v1",
        "kind": "NetworkPolicy",
        "metadata": {
            "name": NETWORK_POLICY_NAME,
            "labels": { "app.kubernetes.io/managed-by": "mcp-rs" }
        },
        "spec": {
            // このラベルのPodは、受信・送信ともにすべて拒否する（許可の
            // ルールを1つも持たない）
            "podSelector": { "matchLabels": { NETWORK_LABEL: "none" } },
            "policyTypes": ["Ingress", "Egress"]
        }
    })
}

/// `name`・`uid`のJobを所有者にする（Jobが消えると、Kubernetesが消す）
fn owned_by_job(name: &str, job_uid: &str) -> Value {
    json!([{ "apiVersion": "batch/v1", "kind": "Job", "name": name, "uid": job_uid }])
}

/// 中継のプロキシのPod（と、そのNetworkPolicy）の名前
fn egress_proxy_name(name: &str) -> String {
    format!("{}-egress", name)
}

/// `network = "allowlist"`で作るもの: 中継のプロキシのPodと、プラグインと
/// プロキシのそれぞれのNetworkPolicy。どれもJobを所有者にする
fn egress_manifests(
    kubernetes: &PluginKubernetesConfig,
    name: &str,
    plugin: &str,
    instance: &str,
    job_uid: &str,
) -> Value {
    let proxy = egress_proxy_name(name);
    let port = crate::egress_proxy::LISTEN_PORT;
    let proxy_selector = json!({ "matchLabels": { EGRESS_PROXY_LABEL: instance } });
    let plugin_selector = json!({ "matchLabels": { INSTANCE_LABEL: instance } });
    // PodのIPはIPv6のこともある（IPv6のクラスター・IPv6が先のデュアル
    // スタック）。`[::]`と`0.0.0.0`の両方を渡し、待ち受けられた方で待ち受ける
    // （#830のレビュー。`0.0.0.0`を後にするのは、`--listen`を1つしか受けない
    // 前の版のプロキシのイメージでも、IPv4では今までどおり動くように）
    let mut args = vec![
        crate::egress_proxy::SUBCOMMAND.to_string(),
        "--listen".to_string(),
        format!("[::]:{}", port),
        "--listen".to_string(),
        format!("0.0.0.0:{}", port),
    ];
    for host in kubernetes.allowed_hosts.as_deref().unwrap_or_default() {
        args.push("--allow".to_string());
        args.push(host.trim().to_string());
    }
    let proxy_pod = json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": {
            "name": proxy,
            "labels": {
                CONTAINER_LABEL: label_value(plugin),
                EGRESS_PROXY_LABEL: instance
            },
            "ownerReferences": owned_by_job(name, job_uid)
        },
        "spec": {
            "restartPolicy": "Never",
            "automountServiceAccountToken": false,
            "enableServiceLinks": false,
            "terminationGracePeriodSeconds": 5,
            "securityContext": {
                "runAsNonRoot": true,
                "runAsUser": DEFAULT_RUN_AS_USER,
                "runAsGroup": DEFAULT_RUN_AS_USER,
                "seccompProfile": { "type": "RuntimeDefault" }
            },
            "containers": [{
                "name": EGRESS_PROXY_CONTAINER_NAME,
                "image": egress_proxy_image(kubernetes),
                "args": args,
                "env": [{ "name": "TOKIO_WORKER_THREADS", "value": EGRESS_PROXY_WORKER_THREADS.to_string() }],
                "ports": [{ "containerPort": port, "protocol": "TCP" }],
                "readinessProbe": {
                    "tcpSocket": { "port": port },
                    "periodSeconds": 1
                },
                "securityContext": {
                    "allowPrivilegeEscalation": false,
                    "capabilities": { "drop": ["ALL"] },
                    "readOnlyRootFilesystem": true
                },
                "resources": {
                    "limits": { "memory": EGRESS_PROXY_MEMORY, "cpu": EGRESS_PROXY_CPU }
                }
            }]
        }
    });
    let policy = |policy_name: String, spec: Value| {
        json!({
            "apiVersion": "networking.k8s.io/v1",
            "kind": "NetworkPolicy",
            "metadata": {
                "name": policy_name,
                "labels": {
                    "app.kubernetes.io/managed-by": "mcp-rs",
                    CONTAINER_LABEL: label_value(plugin)
                },
                "ownerReferences": owned_by_job(name, job_uid)
            },
            "spec": spec
        })
    };
    // プラグインのPod: 受信はすべて拒否し、送信はプロキシのPodの待ち受けの
    // ポートだけ（DNSも含め、ほかにはつながない）
    let plugin_policy = policy(
        name.to_string(),
        json!({
            "podSelector": plugin_selector,
            "policyTypes": ["Ingress", "Egress"],
            "egress": [{
                "to": [{ "podSelector": proxy_selector }],
                "ports": [{ "protocol": "TCP", "port": port }]
            }]
        }),
    );
    // プロキシのPod: 受信は、このプラグインのPodからの待ち受けのポートだけ。
    // 送信（名前の解決と行き先）は制限しない（行き先はプロキシが決め、
    // 公開でないアドレスにはつながない）
    let proxy_policy = policy(
        proxy,
        json!({
            "podSelector": proxy_selector,
            "policyTypes": ["Ingress"],
            "ingress": [{
                "from": [{ "podSelector": plugin_selector }],
                "ports": [{ "protocol": "TCP", "port": port }]
            }]
        }),
    );
    json!({
        "apiVersion": "v1",
        "kind": "List",
        "items": [plugin_policy, proxy_policy, proxy_pod]
    })
}

/// プラグインに渡す、プロキシの`HTTPS_PROXY`等。PodのIPで指す（プラグインは
/// DNSを使えない）。値は秘密ではないが、`env`と一緒にSecretで渡す
fn proxy_env(proxy_ip: &str) -> Vec<(String, String)> {
    let host = if proxy_ip.contains(':') {
        format!("[{}]", proxy_ip)
    } else {
        proxy_ip.to_string()
    };
    PROXY_ENV_VARS
        .iter()
        .map(|key| {
            (
                key.to_string(),
                format!("http://{}:{}", host, crate::egress_proxy::LISTEN_PORT),
            )
        })
        .collect()
}

/// `job_uid`のJobを所有者にしたSecret。作成がいつ確定しても、Jobが
/// もう無ければ、Kubernetesのガベージコレクションが消す（#700）
fn secret_manifest(
    name: &str,
    labels: &Map<String, Value>,
    env: &[(String, String)],
    job_uid: &str,
) -> Value {
    let data: Map<String, Value> = env.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    json!({
        "apiVersion": "v1",
        "kind": "Secret",
        "metadata": {
            "name": name,
            "labels": labels,
            "ownerReferences": owned_by_job(name, job_uid)
        },
        "type": "Opaque",
        "stringData": data
    })
}

fn job_manifest(
    config: &PluginConfig,
    kubernetes: &PluginKubernetesConfig,
    name: &str,
    labels: &Map<String, Value>,
    with_secret: bool,
) -> Value {
    let user = kubernetes.run_as_user.unwrap_or(DEFAULT_RUN_AS_USER);
    let mut pod_labels = labels.clone();
    // allowlistでも、すべて拒否するNetworkPolicyの対象にする。NetworkPolicyの
    // 許可は足し合わせなので、プロキシへの送信はこのプラグイン用の
    // NetworkPolicyで許す。後片付けで、Podが止まるより先にそれが消えても、
    // すべて拒否する方が残る（#830のレビュー）
    if needs_deny_all(kubernetes) {
        pod_labels.insert(NETWORK_LABEL.into(), json!("none"));
    }

    let mut container = json!({
        "name": CONTAINER_NAME,
        "image": kubernetes.image.trim(),
        "stdin": true,
        "stdinOnce": true,
        "tty": false,
        "securityContext": {
            "allowPrivilegeEscalation": false,
            "capabilities": { "drop": ["ALL"] },
            "readOnlyRootFilesystem": kubernetes.read_only.unwrap_or(true)
        },
        "resources": {
            "limits": {
                "memory": kubernetes.memory.as_deref().unwrap_or(DEFAULT_MEMORY),
                "cpu": kubernetes.cpu.as_deref().unwrap_or(DEFAULT_CPU)
            }
        },
        "volumeMounts": [{ "name": "tmp", "mountPath": "/tmp" }]
    });
    // Dockerと同じく、`command`と`args`でイメージのCMDを置き換える
    // （ENTRYPOINTはそのまま）
    let mut args: Vec<String> = Vec::new();
    if !config.command.trim().is_empty() {
        args.push(config.command.clone());
    }
    args.extend(config.args.iter().cloned());
    if !args.is_empty() {
        container["args"] = json!(args);
    }
    if let Some(dir) = &config.working_dir {
        container["workingDir"] = json!(dir);
    }
    if let Some(policy) = &kubernetes.image_pull_policy {
        container["imagePullPolicy"] = json!(policy);
    }
    if with_secret {
        container["envFrom"] = json!([{ "secretRef": { "name": name } }]);
    }

    let mut job = json!({
        "apiVersion": "batch/v1",
        "kind": "Job",
        "metadata": { "name": name, "labels": labels },
        "spec": {
            "backoffLimit": 0,
            "ttlSecondsAfterFinished": JOB_TTL_SECONDS,
            "template": {
                "metadata": { "labels": pod_labels },
                "spec": {
                    "restartPolicy": "Never",
                    "automountServiceAccountToken": false,
                    "enableServiceLinks": false,
                    "terminationGracePeriodSeconds": 5,
                    "securityContext": {
                        "runAsNonRoot": true,
                        "runAsUser": user,
                        "runAsGroup": user,
                        "seccompProfile": { "type": "RuntimeDefault" }
                    },
                    "containers": [container],
                    "volumes": [{
                        "name": "tmp",
                        "emptyDir": { "medium": "Memory", "sizeLimit": "64Mi" }
                    }]
                }
            }
        }
    });
    if with_secret {
        // 一時停止で作り、Secretを作ってから一時停止を解く（Podは一時停止を
        // 解くまで作られない）。`suspend`はKubernetes 1.21からのフィールドで、
        // `env`を使わないプラグインには付けない（古い版でも今までどおり作れる）
        job["spec"]["suspend"] = json!(true);
    }
    job
}

/// Jobを作り、Podが動き始めるまで待って、`kubectl attach`のコマンドを返す。
pub(super) async fn prepare(
    config: &PluginConfig,
    kubernetes: &PluginKubernetesConfig,
    env: &[(String, String)],
) -> Result<Prepared, String> {
    validate(config, kubernetes)?;
    let start_timeout = Duration::from_secs(
        kubernetes
            .start_timeout_seconds
            .unwrap_or(DEFAULT_START_TIMEOUT_SECS),
    );
    let mut target_args = Vec::new();
    if let Some(context) = &kubernetes.context {
        target_args.push(format!("--context={}", context));
    }
    if let Some(namespace) = &kubernetes.namespace {
        target_args.push(format!("--namespace={}", namespace));
    }
    let kubectl = Kubectl {
        program: kubernetes
            .kubectl_command
            .as_deref()
            .unwrap_or(DEFAULT_KUBECTL_COMMAND)
            .trim()
            .to_string(),
        target_args,
        env: std::env::vars().collect(),
    };

    let instance = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
    let name = job_name(&config.name, &instance);
    let labels = labels(&config.name, &instance);
    let allowlist = is_allowlist(kubernetes);
    // allowlistでは、プロキシのアドレスをSecretで渡すので、`env`が無くても使う
    let with_secret = !env.is_empty() || allowlist;
    info!(
        "Plugin '{}' runs as Kubernetes Job '{}' (image '{}', namespace '{}', network '{}')",
        config.name,
        name,
        kubernetes.image.trim(),
        kubernetes.namespace.as_deref().unwrap_or("(current)"),
        kubernetes.network.as_deref().unwrap_or("none")
    );

    // ここからPodを待つまでの全体を、`start_timeout`に収める（PR #831のレビュー）
    let started = Instant::now();
    let timed_out = || {
        format!(
            "the plugin did not start within {} seconds (start_timeout_seconds)",
            start_timeout.as_secs()
        )
    };
    if needs_deny_all(kubernetes) {
        // 名前空間で共有するNetworkPolicy。後片付けでは消さない
        tokio::time::timeout(
            start_timeout,
            kubectl.run(
                &strings(&["apply", "-f", "-"]),
                Some(&network_policy_manifest().to_string()),
            ),
        )
        .await
        .map_err(|_| timed_out())??;
    }

    let mut delete_args = vec!["delete".to_string(), format!("job/{}", name)];
    if with_secret {
        delete_args.push(format!("secret/{}", name));
    }
    if allowlist {
        // Jobを所有者にしているので、Jobが消えればKubernetesも消すが、
        // 待たずに消す
        let proxy = egress_proxy_name(&name);
        delete_args.push(format!("pod/{}", proxy));
        delete_args.push(format!("networkpolicy/{}", name));
        delete_args.push(format!("networkpolicy/{}", proxy));
        info!(
            "Plugin '{}' can reach only {} (through the egress proxy pod '{}')",
            config.name,
            kubernetes
                .allowed_hosts
                .as_deref()
                .unwrap_or_default()
                .join(", "),
            proxy
        );
    }
    delete_args.extend(strings(&["--ignore-not-found", "--wait=false"]));
    delete_args.extend(kubectl.target_args.iter().cloned());
    // Job（Secretを使うなら一時停止）→ Jobを所有者にしたSecret → 一時停止を
    // 解く、の順に作る。Secretの作成の途中で打ち切られ、後片付けの後に
    // 作成が確定しても、所有者のJobが無いので、ガベージコレクションが消す
    // （#700）。ここから後で失敗したら、作ったものを消す。外から打ち切られた
    // （このFutureが落とされた）ときも、ガードが落ちるときに消す（#697）
    let cleanup = CleanupOnDrop::new(Cleanup {
        program: kubectl.program.clone(),
        args: delete_args,
        env: kubectl.env.clone(),
        ignore_already_removed: false,
        then: None,
    });
    // 作るところからPodを待つまでの全体を、`start_timeout`の残りで打ち切る（PR #831
    // のレビュー。`kubectl`の1回ごとの待ち時間は、残りの時間より長いことがある）。
    // 打ち切ったら、実行中の`kubectl`は止まり、`cleanup`が後片付けをする
    let result = tokio::time::timeout(start_timeout.saturating_sub(started.elapsed()), async {
        let uid = kubectl
            .run(
                &strings(&["create", "-f", "-", "-o", "jsonpath={.metadata.uid}"]),
                Some(&job_manifest(config, kubernetes, &name, &labels, with_secret).to_string()),
            )
            .await?;
        if with_secret {
            let uid = uid.trim();
            if uid.is_empty() {
                return Err(format!("kubectl did not report the uid of job/{}", name));
            }
            let mut secret_env = env.to_vec();
            if allowlist {
                // プラグインのPodは、一時停止を解くまで作られない。それまでに、
                // NetworkPolicyとプロキシのPodを作り、プロキシが待ち受けを
                // 始めるのを待つ
                kubectl
                    .run(
                        &strings(&["create", "-f", "-"]),
                        Some(
                            &egress_manifests(kubernetes, &name, &config.name, &instance, uid)
                                .to_string(),
                        ),
                    )
                    .await
                    .map_err(|e| {
                        format!(
                            "{} (network = \"{ALLOWLIST_NETWORK}\" needs the \"create\" and \"delete\" permissions on pods and networkpolicies)",
                            e
                        )
                    })?;
                // ここまでにかかった時間も、`start_timeout`に含める（#830のレビュー）
                let proxy_ip = wait_for_egress_proxy(
                    &kubectl,
                    &egress_proxy_name(&name),
                    start_timeout.saturating_sub(started.elapsed()),
                )
                .await?;
                secret_env.extend(proxy_env(&proxy_ip));
            }
            kubectl
                .run(
                    &strings(&["create", "-f", "-"]),
                    Some(&secret_manifest(&name, &labels, &secret_env, uid).to_string()),
                )
                .await?;
            kubectl
                .run(
                    &[
                        "patch".to_string(),
                        format!("job/{}", name),
                        "--type=merge".to_string(),
                        format!("--patch={}", json!({ "spec": { "suspend": false } })),
                    ],
                    None,
                )
                .await
                .map_err(|e| {
                    format!(
                        "{} (mcp-rs needs the \"get\" and \"patch\" permissions on jobs to start the job after creating its secret)",
                        e
                    )
                })?;
        }
        // プロキシを待った分も含めて、`start_timeout`に収める
        let remaining = start_timeout.saturating_sub(started.elapsed());
        wait_for_running_pod(&kubectl, &instance, remaining).await
    })
    .await
    .unwrap_or_else(|_| Err(timed_out()));
    // 失敗なら、`cleanup`が落ちるときに消す
    let pod = result?;
    let cleanup = cleanup.disarm();

    let command = kubectl.command(&[
        "attach".to_string(),
        "-i".to_string(),
        "-q".to_string(),
        format!("pod/{}", pod),
        format!("--container={}", CONTAINER_NAME),
    ]);
    Ok(Prepared {
        command,
        cleanup,
        start_timeout,
    })
}

/// `status`（Podの`status`のjsonpath）の、名前が`name`のコンテナの状態の
/// jsonpath（#860。`containerStatuses[0]`は、補助のコンテナが足されると別の
/// コンテナを指す）
fn container_status(name: &str, status: &str) -> String {
    format!("{status}.containerStatuses[?(@.name==\"{name}\")]")
}

/// 中継のプロキシのPodが待ち受けを始める（`Ready`になる）まで待ち、PodのIPを返す。
async fn wait_for_egress_proxy(
    kubectl: &Kubectl,
    pod: &str,
    timeout: Duration,
) -> Result<String, String> {
    let started = Instant::now();
    let args = vec![
        "get".to_string(),
        format!("pod/{}", pod),
        // 補助のコンテナ（Istio等）が足されても、プロキシのコンテナの状態を
        // 名前で選ぶ（#860）
        format!(
            "--output=jsonpath={{.status.phase}}|{{.status.podIP}}|{{{status}.ready}}|{{{status}.state.waiting.reason}}|{{{status}.state.waiting.message}}",
            status = container_status(EGRESS_PROXY_CONTAINER_NAME, ".status")
        ),
    ];
    let mut last_state = String::from("no status yet");
    loop {
        if let Ok(output) = kubectl.run(&args, None).await {
            let mut parts = output.trim().splitn(5, '|');
            let phase = parts.next().unwrap_or("");
            let ip = parts.next().unwrap_or("");
            let ready = parts.next().unwrap_or("");
            let reason = parts.next().unwrap_or("");
            let message = parts.next().unwrap_or("");
            if phase == "Running" && ready == "true" && !ip.is_empty() {
                return Ok(ip.to_string());
            }
            if matches!(phase, "Succeeded" | "Failed") {
                return Err(format!(
                    "the egress proxy pod '{}' ended (phase {}); see kubectl logs {}",
                    pod, phase, pod
                ));
            }
            if FATAL_WAITING_REASONS.contains(&reason) {
                return Err(format!(
                    "the egress proxy pod '{}' cannot start: {} {} (pull the egress proxy image, or set egress_proxy_image)",
                    pod,
                    reason,
                    truncate(message, 300)
                ));
            }
            if !phase.is_empty() {
                last_state = if reason.is_empty() {
                    format!("pod '{}' is {}", pod, phase)
                } else {
                    format!("pod '{}' is {} ({})", pod, phase, reason)
                };
            }
        }
        if started.elapsed() >= timeout {
            return Err(format!(
                "the egress proxy pod did not become ready within {} seconds ({})",
                timeout.as_secs(),
                last_state
            ));
        }
        tokio::time::sleep(POD_POLL_INTERVAL).await;
    }
}

/// JobのPodが`Running`になるまで待ち、Pod名を返す。
async fn wait_for_running_pod(
    kubectl: &Kubectl,
    instance: &str,
    timeout: Duration,
) -> Result<String, String> {
    let started = Instant::now();
    let args = vec![
        "get".to_string(),
        "pods".to_string(),
        format!("--selector={}={}", INSTANCE_LABEL, instance),
        format!(
            "--output=jsonpath={{.items[0].metadata.name}}|{{.items[0].status.phase}}|{{{status}.state.waiting.reason}}|{{{status}.state.waiting.message}}",
            status = container_status(CONTAINER_NAME, ".items[0].status")
        ),
    ];
    let mut last_state = String::from("no pod yet");
    loop {
        // Podがまだ無いと、jsonpathがエラーになることがある
        if let Ok(output) = kubectl.run(&args, None).await {
            let mut parts = output.trim().splitn(4, '|');
            let pod = parts.next().unwrap_or("").to_string();
            let phase = parts.next().unwrap_or("");
            let reason = parts.next().unwrap_or("");
            let message = parts.next().unwrap_or("");
            if !pod.is_empty() {
                match phase {
                    "Running" => return Ok(pod),
                    "Succeeded" | "Failed" => {
                        return Err(format!(
                            "the plugin pod '{}' ended before mcp-rs could connect (phase {})",
                            pod, phase
                        ))
                    }
                    _ => {}
                }
                if FATAL_WAITING_REASONS.contains(&reason) {
                    return Err(format!(
                        "the plugin pod '{}' cannot start: {} {}",
                        pod,
                        reason,
                        truncate(message, 300)
                    ));
                }
                last_state = if reason.is_empty() {
                    format!("pod '{}' is {}", pod, phase)
                } else {
                    format!("pod '{}' is {} ({})", pod, phase, reason)
                };
            }
        }
        if started.elapsed() >= timeout {
            return Err(format!(
                "the plugin pod did not start within {} seconds ({})",
                timeout.as_secs(),
                last_state
            ));
        }
        tokio::time::sleep(POD_POLL_INTERVAL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// コンテナの状態は、名前で選ぶ（#860）
    #[test]
    fn test_container_status_is_selected_by_name() {
        assert_eq!(
            container_status("egress-proxy", ".status"),
            ".status.containerStatuses[?(@.name==\"egress-proxy\")]"
        );
    }
    use std::collections::HashMap;

    fn kubernetes_config(image: &str) -> PluginKubernetesConfig {
        PluginKubernetesConfig {
            image: image.to_string(),
            namespace: None,
            context: None,
            network: None,
            memory: None,
            cpu: None,
            run_as_user: None,
            read_only: None,
            image_pull_policy: None,
            start_timeout_seconds: None,
            kubectl_command: None,
            allowed_hosts: None,
            egress_proxy_image: None,
        }
    }

    fn plugin_config(name: &str, kubernetes: PluginKubernetesConfig) -> PluginConfig {
        PluginConfig {
            name: name.to_string(),
            command: String::new(),
            args: Vec::new(),
            env: HashMap::new(),
            keyring: None,
            working_dir: None,
            container: None,
            kubernetes: Some(kubernetes),
            enabled: None,
            call_timeout_seconds: None,
            max_response_bytes: None,
            rate_limit: None,
            trust_annotations: None,
            wordpress_sites: Vec::new(),
            api_sites: Vec::new(),
            allow_site_writes: None,
        }
    }

    #[test]
    fn test_job_manifest_isolates_by_default() {
        let kubernetes = kubernetes_config("example/server:1.0");
        let mut config = plugin_config("my_plugin", kubernetes.clone());
        config.command = "python".to_string();
        config.args = vec!["-m".to_string(), "server".to_string()];
        let name = job_name(&config.name, "abc123");
        assert_eq!(name, "mcp-rs-my-plugin-abc123");
        let labels = labels(&config.name, "abc123");
        let job = job_manifest(&config, &kubernetes, &name, &labels, true);

        // Secretを使うので、一時停止で作る
        assert_eq!(job["spec"]["suspend"], json!(true));
        assert_eq!(job["spec"]["backoffLimit"], json!(0));
        assert_eq!(
            job["spec"]["ttlSecondsAfterFinished"],
            json!(JOB_TTL_SECONDS)
        );
        let template = &job["spec"]["template"];
        assert_eq!(
            template["metadata"]["labels"],
            json!({
                "mcp-rs.plugin": "my_plugin",
                "mcp-rs.instance": "abc123",
                "mcp-rs.network": "none"
            })
        );
        let pod = &template["spec"];
        assert_eq!(pod["restartPolicy"], json!("Never"));
        assert_eq!(pod["automountServiceAccountToken"], json!(false));
        assert_eq!(pod["enableServiceLinks"], json!(false));
        assert_eq!(
            pod["securityContext"],
            json!({
                "runAsNonRoot": true,
                "runAsUser": 65532,
                "runAsGroup": 65532,
                "seccompProfile": { "type": "RuntimeDefault" }
            })
        );
        let container = &pod["containers"][0];
        assert_eq!(container["image"], json!("example/server:1.0"));
        assert_eq!(container["args"], json!(["python", "-m", "server"]));
        assert!(container.get("command").is_none());
        assert_eq!(container["stdin"], json!(true));
        assert_eq!(container["stdinOnce"], json!(true));
        assert_eq!(
            container["securityContext"],
            json!({
                "allowPrivilegeEscalation": false,
                "capabilities": { "drop": ["ALL"] },
                "readOnlyRootFilesystem": true
            })
        );
        assert_eq!(
            container["resources"]["limits"],
            json!({ "memory": "512Mi", "cpu": "500m" })
        );
        assert_eq!(
            container["envFrom"],
            json!([{ "secretRef": { "name": "mcp-rs-my-plugin-abc123" } }])
        );
        assert_eq!(
            pod["volumes"][0]["emptyDir"],
            json!({ "medium": "Memory", "sizeLimit": "64Mi" })
        );
    }

    #[test]
    fn test_job_manifest_applies_options() {
        let mut kubernetes = kubernetes_config("example/server");
        kubernetes.network = Some("allow".to_string());
        kubernetes.memory = Some("1Gi".to_string());
        kubernetes.cpu = Some("2".to_string());
        kubernetes.run_as_user = Some(1000);
        kubernetes.read_only = Some(false);
        kubernetes.image_pull_policy = Some("Always".to_string());
        let mut config = plugin_config("p", kubernetes.clone());
        config.working_dir = Some("/work".to_string());
        let labels = labels("p", "x");
        let job = job_manifest(&config, &kubernetes, "n", &labels, false);
        let pod = &job["spec"]["template"]["spec"];
        let container = &pod["containers"][0];

        // Secretを使わないので、`suspend`を付けない
        assert!(job["spec"].get("suspend").is_none());
        assert!(job["spec"]["template"]["metadata"]["labels"]
            .get(NETWORK_LABEL)
            .is_none());
        assert_eq!(pod["securityContext"]["runAsUser"], json!(1000));
        assert_eq!(
            container["securityContext"]["readOnlyRootFilesystem"],
            json!(false)
        );
        assert_eq!(
            container["resources"]["limits"],
            json!({ "memory": "1Gi", "cpu": "2" })
        );
        assert_eq!(container["imagePullPolicy"], json!("Always"));
        assert_eq!(container["workingDir"], json!("/work"));
        // commandもargsも無ければ、イメージのものをそのまま使う
        assert!(container.get("args").is_none());
        assert!(container.get("envFrom").is_none());
    }

    #[test]
    fn test_secret_and_network_policy_manifests() {
        let labels = labels("p", "x");
        let env = vec![("API_KEY".to_string(), "secret-value".to_string())];
        let secret = secret_manifest("n", &labels, &env, "uid-1");
        assert_eq!(secret["kind"], json!("Secret"));
        assert_eq!(secret["stringData"], json!({ "API_KEY": "secret-value" }));
        assert_eq!(secret["metadata"]["labels"]["mcp-rs.instance"], json!("x"));
        // 作る時点で、Jobが所有者になっている
        assert_eq!(
            secret["metadata"]["ownerReferences"],
            json!([{ "apiVersion": "batch/v1", "kind": "Job", "name": "n", "uid": "uid-1" }])
        );

        let policy = network_policy_manifest();
        assert_eq!(policy["metadata"]["name"], json!(NETWORK_POLICY_NAME));
        assert_eq!(
            policy["spec"],
            json!({
                "podSelector": { "matchLabels": { "mcp-rs.network": "none" } },
                "policyTypes": ["Ingress", "Egress"]
            })
        );
    }

    fn allowlist_config() -> PluginKubernetesConfig {
        let mut kubernetes = kubernetes_config("example/server");
        kubernetes.network = Some(ALLOWLIST_NETWORK.to_string());
        kubernetes.allowed_hosts = Some(vec![
            "api.example.com:443".to_string(),
            " *.example.org:443 ".to_string(),
        ]);
        kubernetes
    }

    #[test]
    fn test_job_manifest_with_allowlist() {
        let kubernetes = allowlist_config();
        let config = plugin_config("p", kubernetes.clone());
        assert!(validate(&config, &kubernetes).is_ok());
        let labels = labels("p", "x");
        let job = job_manifest(&config, &kubernetes, "n", &labels, true);
        // すべて拒否するNetworkPolicyの対象にもする（このプラグイン用のものが
        // 先に消えても、送信は止まったまま）
        assert_eq!(
            job["spec"]["template"]["metadata"]["labels"][NETWORK_LABEL],
            json!("none")
        );
        assert_eq!(job["spec"]["suspend"], json!(true));
    }

    #[test]
    fn test_egress_manifests() {
        let mut kubernetes = allowlist_config();
        kubernetes.egress_proxy_image = Some("registry.example/mcp-rs:1".to_string());
        let list = egress_manifests(&kubernetes, "mcp-rs-p-x", "p", "x", "uid-1");
        let items = list["items"].as_array().unwrap();
        assert_eq!(items.len(), 3);
        let owner = json!([{ "apiVersion": "batch/v1", "kind": "Job", "name": "mcp-rs-p-x", "uid": "uid-1" }]);
        for item in items {
            assert_eq!(item["metadata"]["ownerReferences"], owner, "{}", item);
        }

        // プラグインのPodは、受信を拒否し、送信はプロキシの待ち受けだけ
        let plugin_policy = &items[0];
        assert_eq!(plugin_policy["metadata"]["name"], json!("mcp-rs-p-x"));
        assert_eq!(
            plugin_policy["spec"],
            json!({
                "podSelector": { "matchLabels": { "mcp-rs.instance": "x" } },
                "policyTypes": ["Ingress", "Egress"],
                "egress": [{
                    "to": [{ "podSelector": { "matchLabels": { "mcp-rs.egress-proxy": "x" } } }],
                    "ports": [{ "protocol": "TCP", "port": 3128 }]
                }]
            })
        );
        // プロキシのPodは、このプラグインのPodからだけ受ける
        let proxy_policy = &items[1];
        assert_eq!(proxy_policy["metadata"]["name"], json!("mcp-rs-p-x-egress"));
        assert_eq!(
            proxy_policy["spec"],
            json!({
                "podSelector": { "matchLabels": { "mcp-rs.egress-proxy": "x" } },
                "policyTypes": ["Ingress"],
                "ingress": [{
                    "from": [{ "podSelector": { "matchLabels": { "mcp-rs.instance": "x" } } }],
                    "ports": [{ "protocol": "TCP", "port": 3128 }]
                }]
            })
        );

        let pod = &items[2];
        assert_eq!(pod["kind"], json!("Pod"));
        assert_eq!(pod["metadata"]["name"], json!("mcp-rs-p-x-egress"));
        // プラグインのPodを待つときのラベル（mcp-rs.instance）は付けない
        assert_eq!(
            pod["metadata"]["labels"],
            json!({ "mcp-rs.plugin": "p", "mcp-rs.egress-proxy": "x" })
        );
        assert_eq!(pod["spec"]["automountServiceAccountToken"], json!(false));
        let container = &pod["spec"]["containers"][0];
        assert_eq!(container["image"], json!("registry.example/mcp-rs:1"));
        assert_eq!(
            container["args"],
            json!([
                "egress-proxy",
                "--listen",
                "[::]:3128",
                "--listen",
                "0.0.0.0:3128",
                "--allow",
                "api.example.com:443",
                "--allow",
                "*.example.org:443"
            ])
        );
        assert_eq!(
            container["securityContext"],
            json!({
                "allowPrivilegeEscalation": false,
                "capabilities": { "drop": ["ALL"] },
                "readOnlyRootFilesystem": true
            })
        );
        assert_eq!(
            container["readinessProbe"]["tcpSocket"],
            json!({ "port": 3128 })
        );
    }

    #[test]
    fn test_proxy_env_points_at_the_pod_ip() {
        let env = proxy_env("10.244.0.7");
        assert_eq!(env.len(), 4);
        assert!(env
            .iter()
            .all(|(_, value)| value == "http://10.244.0.7:3128"));
        assert!(env.iter().any(|(key, _)| key == "HTTPS_PROXY"));
        assert!(env.iter().any(|(key, _)| key == "http_proxy"));
        assert_eq!(proxy_env("fd00::7")[0].1, "http://[fd00::7]:3128");
    }

    #[test]
    fn test_validate_allowlist_settings() {
        let check = |modify: &dyn Fn(&mut PluginConfig, &mut PluginKubernetesConfig),
                     expected: &str| {
            let mut kubernetes = allowlist_config();
            let mut config = plugin_config("p", kubernetes.clone());
            modify(&mut config, &mut kubernetes);
            let error = validate(&config, &kubernetes).unwrap_err();
            assert!(error.contains(expected), "{}: {}", expected, error);
        };
        check(&|_, k| k.allowed_hosts = None, "allowed_hosts");
        check(
            &|_, k| k.allowed_hosts = Some(vec!["10.0.0.1:443".to_string()]),
            "allowed_hosts",
        );
        check(
            &|_, k| k.egress_proxy_image = Some("--x".to_string()),
            "egress_proxy_image",
        );
        check(
            &|c, _| {
                c.env
                    .insert("HTTPS_PROXY".to_string(), "http://x".to_string());
            },
            "HTTPS_PROXY",
        );
        check(
            &|_, k| k.network = Some("allow".to_string()),
            "allowed_hosts needs network",
        );
        check(
            &|_, k| {
                k.network = None;
                k.allowed_hosts = None;
                k.egress_proxy_image = Some("img".to_string());
            },
            "egress_proxy_image needs network",
        );
    }

    #[test]
    fn test_names_and_labels_stay_within_kubernetes_limits() {
        let long = "a".repeat(62) + "_b";
        let name = job_name(&long, "0123456789ab");
        assert!(name.len() <= 63, "{}", name);
        assert!(is_dns_label(&name), "{}", name);
        let value = label_value(&long);
        assert!(value.len() <= 63);
        assert!(value.ends_with(|c: char| c.is_ascii_alphanumeric()));
        assert_eq!(label_value("my_plugin"), "my_plugin");
    }

    #[test]
    fn test_validate_rejects_invalid_settings() {
        let check = |modify: &dyn Fn(&mut PluginConfig, &mut PluginKubernetesConfig),
                     expected: &str| {
            let mut kubernetes = kubernetes_config("example/image");
            let mut config = plugin_config("bad", kubernetes.clone());
            modify(&mut config, &mut kubernetes);
            let error = validate(&config, &kubernetes).unwrap_err();
            assert!(error.contains(expected), "{}: {}", expected, error);
        };
        check(&|_, k| k.image = String::new(), "image");
        check(&|_, k| k.image = "--x".to_string(), "image");
        check(
            &|_, k| k.namespace = Some("Bad_NS".to_string()),
            "namespace",
        );
        check(&|_, k| k.context = Some("-x".to_string()), "context");
        check(&|_, k| k.network = Some("host".to_string()), "network");
        check(&|_, k| k.memory = Some("1 Gi".to_string()), "memory");
        check(&|_, k| k.run_as_user = Some(0), "root");
        check(
            &|_, k| k.image_pull_policy = Some("always".to_string()),
            "image_pull_policy",
        );
        check(
            &|_, k| k.kubectl_command = Some(" ".to_string()),
            "kubectl_command",
        );
        check(
            &|c, _| c.working_dir = Some("work".to_string()),
            "working_dir",
        );
        check(
            &|c, _| {
                c.env.insert("BAD KEY".to_string(), "v".to_string());
            },
            "BAD KEY",
        );

        let kubernetes = kubernetes_config("example/image");
        assert!(validate(&plugin_config("ok", kubernetes.clone()), &kubernetes).is_ok());
    }
}
