//! プラグインのコンテナ・Job等の後片付け（`Cleanup`・`CleanupOnDrop`・`wait_for_cleanups`）

use super::*;

/// プラグインを止めたときに、コンテナ・Jobを消すコマンド。dockerや
/// kubectlのプロセスを止めても、コンテナ・Jobが残ることがないように、
/// 終了時に実行する（`docker rm -f`・`kubectl delete job`）。
pub(super) struct Cleanup {
    pub(super) program: String,
    pub(super) args: Vec<String>,
    pub(super) env: Vec<(String, String)>,
    /// 失敗の文面が「既に消えていた」なら、成功とみなす。`docker rm -f`・
    /// `podman rm -f`だけ。`kubectl delete`は`--ignore-not-found`で、既に無ければ
    /// 成功で終わるので、失敗はいつも知らせる（認証のコマンドの失敗の文面に
    /// `No such container`が入ることもあるため。PR #685のレビュー）
    pub(super) ignore_already_removed: bool,
    /// 続けて実行する後片付け（`network = "allowlist"`の内部のネットワークを
    /// 消す等、#615）。このコマンドが失敗しても実行する
    pub(super) then: Option<Box<Cleanup>>,
}

impl Cleanup {
    /// コマンドを実行する（終了を待たない）。既に消えていれば何もしない。
    pub(super) fn run(self) {
        self.spawn(None);
    }

    /// コマンドを実行し、`delay`の後にもう1度実行する（終了を待たない）。
    /// 作る要求（`kubectl create`）の途中で打ち切ったとき、APIサーバーが
    /// 受け取っていた要求は、消した後に作り終えることがある。少し後で
    /// もう1度消して、残さない（PR #698のレビュー）。`--ignore-not-found`
    /// なので、2回目に消すものが無くても成功する
    pub(super) fn run_twice(self, delay: std::time::Duration) {
        self.spawn(Some(delay));
    }

    pub(super) fn spawn(self, again_after: Option<std::time::Duration>) {
        // 終了を待って回収するため、別スレッドで実行する。mcp-rsの終了前に
        // `wait_for_cleanups`で待てるよう、スレッドを覚えておく（PR #672の
        // レビュー）。失敗は、`wait_for_cleanups`が返す（#684）。2回実行する
        // ときは、最後の結果を返す
        let handle = std::thread::spawn(move || {
            let mut result = self.execute();
            if let Some(delay) = again_after {
                std::thread::sleep(delay);
                result = self.execute();
            }
            if let Err(error) = result {
                CLEANUP_FAILURES
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(error);
            }
        });
        let mut pending = PENDING_CLEANUPS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pending.retain(|h| !h.is_finished());
        pending.push(handle);
    }

    /// コマンドを実行し、終了を待つ。起動できない・失敗したら、その理由を
    /// 返す（#684）。既に消えていた場合は成功
    pub(super) fn execute(&self) -> Result<(), String> {
        let result = self.execute_one();
        let Some(then) = &self.then else {
            return result;
        };
        // 前が失敗しても実行し、両方の失敗を返す（PR #828のレビュー。前の
        // 失敗だけを返すと、残ったネットワークに気づけない）
        match (result, then.execute()) {
            (Ok(()), next) => next,
            (Err(error), Ok(())) => Err(error),
            (Err(error), Err(next)) => Err(format!("{error}; {next}")),
        }
    }

    pub(super) fn execute_one(&self) -> Result<(), String> {
        let mut command = std::process::Command::new(&self.program);
        command
            .args(&self.args)
            .env_clear()
            .envs(self.env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("could not run `{}`: {}", self.command_line(), e))?;
        // 標準エラーは別のスレッドで読む（読まずに待つと、多く書いたときに止まる）
        // 終わった後も、標準エラーを受け継いだ子孫が残ると読み終わらないので、
        // 受け取るのにも期限を付ける（PR #863のレビュー）
        let (stderr_sender, stderr_receiver) = std::sync::mpsc::channel();
        if let Some(mut stderr) = child.stderr.take() {
            std::thread::spawn(move || {
                // 読むのは上限まで（PR #863のレビュー。書き続ける子孫がいても
                // 増え続けない。上限で読むのをやめ、パイプを閉じる）
                let mut text = Vec::new();
                let _ = std::io::Read::read_to_end(
                    &mut std::io::Read::take(&mut stderr, CLEANUP_STDERR_MAX_BYTES),
                    &mut text,
                );
                let _ = stderr_sender.send(text);
            });
        }
        // 返らないコマンドで、後の後片付けまで止めない（#860）。期限を過ぎたら
        // 止めて失敗とし、呼ぶ側（`execute`）が次のコマンドへ進む
        let started = std::time::Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if started.elapsed() >= CLEANUP_COMMAND_TIMEOUT => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "`{}` did not finish within {} seconds (stopped)",
                        self.command_line(),
                        CLEANUP_COMMAND_TIMEOUT.as_secs()
                    ));
                }
                Ok(None) => std::thread::sleep(std::time::Duration::from_millis(50)),
                Err(e) => {
                    return Err(format!(
                        "could not wait for `{}`: {}",
                        self.command_line(),
                        e
                    ))
                }
            }
        };
        if status.success() {
            return Ok(());
        }
        let stderr_bytes = stderr_receiver
            .recv_timeout(CLEANUP_STDERR_TIMEOUT)
            .unwrap_or_default();
        let stderr = String::from_utf8_lossy(&stderr_bytes);
        if self.ignore_already_removed && is_already_removed(&stderr) {
            return Ok(());
        }
        let stderr = stderr.trim();
        let mut message = format!("`{}` failed ({})", self.command_line(), status);
        if !stderr.is_empty() {
            message.push_str(": ");
            message.push_str(&truncate(stderr, 300));
        }
        Err(message)
    }

    /// 表示用のコマンド。環境変数（資格情報を含むことがある）は含めない
    pub(super) fn command_line(&self) -> String {
        std::iter::once(self.program.as_str())
            .chain(self.args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// 落とされたら`Cleanup`を実行する。作ったもの（KubernetesのJob・Secret）を
/// 準備の途中で外から打ち切られても（`tokio::time::timeout`等でFutureが
/// 落とされても）、残さないため（#697）。準備ができたら`disarm`で取り出す
pub(super) struct CleanupOnDrop(Option<Cleanup>);

impl CleanupOnDrop {
    pub(super) fn new(cleanup: Cleanup) -> Self {
        Self(Some(cleanup))
    }

    /// 後片付けを取り出す。落としても、もう実行しない
    pub(super) fn disarm(mut self) -> Cleanup {
        self.0
            .take()
            .expect("CleanupOnDrop holds the cleanup until it is disarmed")
    }
}

impl Drop for CleanupOnDrop {
    fn drop(&mut self) {
        if let Some(cleanup) = self.0.take() {
            // 作る要求の途中で落とされたときに、後から作り終えたものも消す
            cleanup.run_twice(CLEANUP_RETRY_DELAY);
        }
    }
}

/// 準備の途中で落とされたときに、もう1度消すまでの時間。`check`等が後片付けを
/// 待つ時間（10秒）に収まるようにする
pub(super) const CLEANUP_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(3);

/// 後片付けのコマンドが終わった後、標準エラーを読み終えるのを待つ時間（PR #863の
/// レビュー）
pub(super) const CLEANUP_STDERR_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// 後片付けのコマンドの標準エラーを読む上限（PR #863のレビュー）。失敗の
/// 知らせには、先頭の300文字だけを使う
pub(super) const CLEANUP_STDERR_MAX_BYTES: u64 = 64 * 1024;

/// 後片付けの1つのコマンド（`docker rm -f`・`kubectl delete`等）を待つ時間（#860）。
/// テストでは短くする
pub(super) const CLEANUP_COMMAND_TIMEOUT: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_secs(2)
} else {
    std::time::Duration::from_secs(60)
};

/// テストで、後片付けの結果（`PENDING_CLEANUPS`・`CLEANUP_FAILURES`）を
/// 読み出す（`wait_for_cleanups`）テストを、同時に動かさないためのロック。
/// 並べて動かすと、ほかのテストが登録した失敗を先に読み出してしまう
/// （PR #698のレビュー）
#[cfg(test)]
pub(crate) static CLEANUP_REGISTRY_TEST_LOCK: tokio::sync::Mutex<()> =
    tokio::sync::Mutex::const_new(());

/// 後片付けのコマンドが、消すものが既に無くて失敗したか。`docker run --rm`の
/// コンテナは止まると自分で消えるので、`docker rm -f`と重なることがある
pub(super) fn is_already_removed(stderr: &str) -> bool {
    let stderr = stderr.to_ascii_lowercase();
    [
        "no such container",
        "already in progress",
        "no container with name or id",
        // `docker network rm`（#615）
        "no such network",
    ]
    .iter()
    .any(|text| stderr.contains(text))
}

/// 実行中の後片付けのコマンド（`Cleanup::run`）
pub(super) static PENDING_CLEANUPS: std::sync::Mutex<Vec<std::thread::JoinHandle<()>>> =
    std::sync::Mutex::new(Vec::new());

/// 失敗した後片付けのコマンドと、その理由（#684）
pub(super) static CLEANUP_FAILURES: std::sync::Mutex<Vec<String>> =
    std::sync::Mutex::new(Vec::new());

/// 後片付けのコマンドを待った結果（`wait_for_cleanups`）
#[derive(Debug, Default)]
pub struct CleanupReport {
    /// 待ち終えずに残ったコマンドがある
    pub timed_out: bool,
    /// 失敗した・起動できなかったコマンドと、その理由（#684）
    pub failures: Vec<String>,
}

/// 後片付けのコマンド（`docker rm -f`・`kubectl delete`）の終了を、最長
/// `timeout`待つ。mcp-rsが終わる前に呼ぶ。待たないと、プロセスの終了で
/// コマンドのスレッドも終わり、コンテナ・Job・Secretが残ることがある
/// （PR #672のレビュー）。待ち終えなかったか、失敗したコマンドを返す（#684）
pub fn wait_for_cleanups(timeout: std::time::Duration) -> CleanupReport {
    let deadline = std::time::Instant::now() + timeout;
    let handles = std::mem::take(
        &mut *PENDING_CLEANUPS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    let mut report = CleanupReport::default();
    'handles: for handle in handles {
        // JoinHandleには時間を区切ったjoinが無いので、終わったかを見て待つ
        while !handle.is_finished() {
            if std::time::Instant::now() >= deadline {
                report.timed_out = true;
                break 'handles;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = handle.join();
    }
    report.failures = std::mem::take(
        &mut *CLEANUP_FAILURES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_proxy::tests::*;

    /// 後片付けのコマンドを覚えておき、終了を待てる（PR #672のレビュー）。
    /// 起動できなかったコマンドは、失敗として返す（#684）
    #[test]
    fn test_wait_for_cleanups() {
        let _registry = CLEANUP_REGISTRY_TEST_LOCK.blocking_lock();
        Cleanup {
            program: "mcp-rs-test-no-such-command".to_string(),
            args: vec!["job/test-684".to_string()],
            env: Vec::new(),
            ignore_already_removed: false,
            then: None,
        }
        .run();
        let report = wait_for_cleanups(std::time::Duration::from_secs(30));
        assert!(!report.timed_out);
        assert!(
            report.failures.iter().any(|failure| failure
                .starts_with("could not run `mcp-rs-test-no-such-command job/test-684`")),
            "{:?}",
            report.failures
        );
    }

    /// 準備の途中で落とされたら、後片付けを実行し、少し後でもう1度実行する
    /// （遅れて作り終えたものも消す。PR #698のレビュー）。取り出した後は
    /// 実行しない（#697）
    #[test]
    fn test_cleanup_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        // パスに空白があってもよい（PR #698のレビュー）
        let dropped = dir.path().join("dropped marker");
        drop(CleanupOnDrop::new(touch_cleanup(&dropped)));
        assert!(wait_for_lines(&dropped, 2), "{}", count_lines(&dropped));

        let disarmed = dir.path().join("disarmed");
        let cleanup = CleanupOnDrop::new(touch_cleanup(&disarmed)).disarm();
        // 取り出した後片付けは、呼べば1回だけ実行できる
        assert_eq!(count_lines(&disarmed), 0);
        cleanup.execute().unwrap();
        assert_eq!(count_lines(&disarmed), 1);
    }

    /// `tokio::time::timeout`で打ち切られたFutureの中のガードも、後片付けを
    /// 実行する（`mcp-rs check`がプラグインの起動を10秒で打ち切るとき。#697）
    #[tokio::test]
    async fn test_cleanup_runs_when_the_future_is_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("cancelled");
        let preparing = {
            let marker = marker.clone();
            async move {
                let _guard = CleanupOnDrop::new(touch_cleanup(&marker));
                // Podを待ち続ける代わり
                std::future::pending::<()>().await;
            }
        };
        let result = tokio::time::timeout(std::time::Duration::from_millis(50), preparing).await;
        assert!(result.is_err());
        assert!(wait_for_lines(&marker, 1));
    }

    /// `then`の後片付けは、前が失敗しても実行し、両方の失敗を返す（PR #828の
    /// レビュー）
    #[test]
    fn test_cleanup_then_runs_after_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let touched = dir.path().join("then");
        let mut first = exit_cleanup(1);
        first.then = Some(Box::new(touch_cleanup(&touched)));
        let error = first.execute().unwrap_err();
        assert!(error.contains("exit 1`"), "{error}");
        assert!(touched.exists(), "the next cleanup did not run");

        let mut both = exit_cleanup(1);
        both.then = Some(Box::new(exit_cleanup(2)));
        let error = both.execute().unwrap_err();
        assert!(
            error.contains("exit 1`") && error.contains("exit 2`"),
            "{error}"
        );

        let mut second_only = touch_cleanup(&dir.path().join("first"));
        second_only.then = Some(Box::new(exit_cleanup(3)));
        let error = second_only.execute().unwrap_err();
        assert!(error.contains("exit 3`"), "{error}");
    }

    /// 返らない後片付けのコマンドは、期限で止めて失敗とし、後のコマンドへ進む
    /// （#860）
    #[test]
    fn test_cleanup_command_that_hangs_is_stopped() {
        #[cfg(windows)]
        let (program, args) = (
            "powershell",
            vec![
                "-NoProfile".to_string(),
                "-Command".to_string(),
                "Start-Sleep -Seconds 30".to_string(),
            ],
        );
        #[cfg(not(windows))]
        let (program, args) = ("sleep", vec!["30".to_string()]);
        let dir = tempfile::tempdir().unwrap();
        let touched = dir.path().join("then");
        // Windowsのコマンドは、`SystemRoot`が無いと起動できない
        let env = std::env::var("SystemRoot")
            .map(|root| vec![("SystemRoot".to_string(), root)])
            .unwrap_or_default();
        let hanging = Cleanup {
            program: program.to_string(),
            args,
            env,
            ignore_already_removed: false,
            then: Some(Box::new(touch_cleanup(&touched))),
        };
        let started = std::time::Instant::now();
        let error = hanging.execute().unwrap_err();
        assert!(error.contains("did not finish within"), "{error}");
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        assert!(touched.exists(), "the next cleanup did not run");
    }

    /// 後片付けのコマンドが失敗したら、コマンドと終了コードを返す（#684）
    #[test]
    fn test_cleanup_execute_reports_failure() {
        let error = exit_cleanup(1).execute().unwrap_err();
        assert!(error.contains("exit 1`"), "{}", error);
        assert!(error.contains("failed"), "{}", error);
    }

    /// 「既に消えていた」の文面で成功とみなすのは、コンテナの後片付けだけ。
    /// kubectlの失敗は、同じ文面でも知らせる（PR #685のレビュー）
    #[test]
    fn test_already_removed_only_for_container_cleanups() {
        #[cfg(windows)]
        let (program, args) = (
            "cmd",
            vec![
                "/c".to_string(),
                "echo No such container: x 1>&2 & exit 1".to_string(),
            ],
        );
        #[cfg(not(windows))]
        let (program, args) = (
            "sh",
            vec![
                "-c".to_string(),
                "echo 'No such container: x' >&2; exit 1".to_string(),
            ],
        );
        let cleanup = |ignore_already_removed| Cleanup {
            program: program.to_string(),
            args: args.clone(),
            env: Vec::new(),
            ignore_already_removed,
            then: None,
        };
        assert_eq!(cleanup(true).execute(), Ok(()));
        let error = cleanup(false).execute().unwrap_err();
        assert!(error.contains("No such container"), "{}", error);
    }

    /// 後片付けのコマンドが成功したら、失敗にしない（#684）
    #[test]
    fn test_cleanup_execute_success() {
        assert_eq!(exit_cleanup(0).execute(), Ok(()));
    }

    /// 消すものが既に無いだけの失敗は、成功とみなす（#684）
    #[test]
    fn test_is_already_removed() {
        assert!(is_already_removed(
            "Error response from daemon: No such container: mcp-rs-fs-1"
        ));
        assert!(is_already_removed(
            "Error response from daemon: removal of container mcp-rs-fs-1 is already in progress"
        ));
        assert!(is_already_removed(
            "Error: no container with name or ID \"mcp-rs-fs-1\" found: no such container"
        ));
        assert!(!is_already_removed(
            "error: You must be logged in to the server (Unauthorized)"
        ));
        assert!(!is_already_removed(""));
    }
}
