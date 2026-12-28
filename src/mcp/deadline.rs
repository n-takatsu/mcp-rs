//! 要求1件の期限（#916）
//!
//! HTTPの層（`/mcp`・`/ws`）は、要求1件を処理する時間に上限を持つ。上限を
//! 過ぎると処理をその場で止めるので、項目を1つずつ順に処理するツールは、
//! それまでの結果を返せない。HTTPの層は、要求ごとに期限を
//! [`with_call_deadline`]で設定する。ツールは、[`deadline_is_near`]で次の
//! 項目を始めるかを決め、[`before_deadline`]で1つの項目を期限の前に打ち切り、
//! そこまでの結果と、処理していない項目を返す。
//!
//! STDIOには、この期限が無い（どの関数も、期限が無いものとして動く）。

use std::future::Future;
use std::time::Duration;
use tokio::time::Instant;

/// 処理中の要求の期限と、期限の長さ
#[derive(Clone, Copy, Debug)]
struct CallDeadline {
    deadline: Instant,
    limit: Duration,
}

impl CallDeadline {
    /// 結果を書いて返すために残す時間。期限の長さの1/10で、10秒まで。監査
    /// ログのファイルのロックを待つ時間（5秒）より長くとる（PR #918の
    /// レビュー）
    fn reserve(&self) -> Duration {
        (self.limit / 10).min(Duration::from_secs(10))
    }

    /// 項目の処理を打ち切る時刻
    fn cut_off(&self) -> Instant {
        self.deadline
            .checked_sub(self.reserve())
            .unwrap_or(self.deadline)
    }

    /// 監査ログの書き込みを待つのをやめる時刻（#945）。[`Self::cut_off`]と
    /// 期限の真ん中。項目の処理を打ち切った後に書き込みを待つ時間と、結果を
    /// 返す時間の、両方を残す
    fn audit_cut_off(&self) -> Instant {
        self.deadline
            .checked_sub(self.reserve() / 2)
            .unwrap_or(self.deadline)
    }

    /// 期限が近いとする時刻（残りが期限の長さの1/4）
    fn near(&self) -> Instant {
        self.deadline
            .checked_sub(self.limit / 4)
            .unwrap_or(self.deadline)
    }
}

tokio::task_local! {
    static CALL_DEADLINE: CallDeadline;
}

/// 期限を`limit`後として、`future`を実行する（#916）。期限そのものは
/// 止めない（止めるのは呼び出し元。HTTPの層は`tokio::time::timeout`で
/// 止める）
pub async fn with_call_deadline<F: Future>(limit: Duration, future: F) -> F::Output {
    let deadline = CallDeadline {
        deadline: Instant::now() + limit,
        limit,
    };
    CALL_DEADLINE.scope(deadline, future).await
}

/// 今の要求の期限を、別のタスク（`tokio::spawn`）で動かす`future`に引き継ぐ
/// （#916）。期限が無ければ、そのまま
pub fn carry_call_deadline<F: Future>(future: F) -> impl Future<Output = F::Output> {
    let current = CALL_DEADLINE.try_with(|d| *d).ok();
    async move {
        match current {
            Some(deadline) => CALL_DEADLINE.scope(deadline, future).await,
            None => future.await,
        }
    }
}

/// 処理中の要求の期限。期限が無ければ（STDIO等）`None`
pub fn call_deadline() -> Option<Instant> {
    CALL_DEADLINE.try_with(|d| d.deadline).ok()
}

/// 一括の処理で、次の項目を始めずに止めるか（#916）。期限までの残りが、
/// 期限の長さの1/4を切ったら`true`。期限が無ければ`false`
pub fn deadline_is_near() -> bool {
    CALL_DEADLINE
        .try_with(|d| Instant::now() >= d.near())
        .unwrap_or(false)
}

/// 期限を過ぎて止めた（[`before_deadline`]）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeadlineReached;

/// `future`を、期限より少し前（結果を返す時間を残す）までに終わらなければ
/// 止める（#916）。止めたら`Err(DeadlineReached)`。期限が無ければ、
/// そのまま待つ
pub async fn before_deadline<F: Future>(future: F) -> Result<F::Output, DeadlineReached> {
    match CALL_DEADLINE.try_with(CallDeadline::cut_off) {
        Ok(cut_off) => tokio::time::timeout_at(cut_off, future)
            .await
            .map_err(|_| DeadlineReached),
        Err(_) => Ok(future.await),
    }
}

/// 監査ログの書き込みを、期限の直前（結果を返す時間を残す）まで待つ（#945）。
/// 待つのをやめても書き込みが止まらないよう、`future`には別のタスクの
/// `JoinHandle`を渡す。期限が無ければ、終わるまで待つ
pub async fn before_audit_deadline<F: Future>(future: F) -> Result<F::Output, DeadlineReached> {
    match CALL_DEADLINE.try_with(CallDeadline::audit_cut_off) {
        Ok(cut_off) => tokio::time::timeout_at(cut_off, future)
            .await
            .map_err(|_| DeadlineReached),
        Err(_) => Ok(future.await),
    }
}

/// `future`を、期限が近くなる（[`deadline_is_near`]）までに終わらなければ
/// 止める（#916）。後にまだ要求を送る処理（記事の複製で、画像の後に記事を
/// 作る等）が、その時間を残すために使う
pub async fn until_deadline_is_near<F: Future>(future: F) -> Result<F::Output, DeadlineReached> {
    match CALL_DEADLINE.try_with(CallDeadline::near) {
        Ok(near) => tokio::time::timeout_at(near, future)
            .await
            .map_err(|_| DeadlineReached),
        Err(_) => Ok(future.await),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_no_deadline_outside_the_scope() {
        assert!(call_deadline().is_none());
        assert!(!deadline_is_near());
        assert_eq!(before_deadline(async { 1 }).await, Ok(1));
    }

    #[tokio::test(start_paused = true)]
    async fn test_deadline_is_near_in_the_last_quarter() {
        with_call_deadline(Duration::from_secs(120), async {
            assert!(call_deadline().is_some());
            assert!(!deadline_is_near());
            tokio::time::sleep(Duration::from_secs(89)).await;
            assert!(!deadline_is_near());
            tokio::time::sleep(Duration::from_secs(2)).await;
            assert!(deadline_is_near());
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn test_before_deadline_leaves_time_for_the_result() {
        with_call_deadline(Duration::from_secs(120), async {
            let started = Instant::now();
            let result = before_deadline(tokio::time::sleep(Duration::from_secs(300))).await;
            assert_eq!(result, Err(DeadlineReached));
            // 10秒を残して止める
            assert_eq!(started.elapsed(), Duration::from_secs(110));
        })
        .await;
        with_call_deadline(Duration::from_secs(10), async {
            assert_eq!(before_deadline(async { 3 }).await, Ok(3));
            let started = Instant::now();
            let _ = before_deadline(tokio::time::sleep(Duration::from_secs(60))).await;
            // 期限の長さの1/10を残す
            assert_eq!(started.elapsed(), Duration::from_secs(9));
        })
        .await;
    }

    /// 項目の処理を打ち切った後も、監査ログを待つ時間と、結果を返す時間が残る
    /// （#945）
    #[tokio::test(start_paused = true)]
    async fn test_before_audit_deadline_is_between_the_cut_off_and_the_deadline() {
        assert_eq!(before_audit_deadline(async { 1 }).await, Ok(1));
        for (limit, expected) in [
            (Duration::from_secs(1), Duration::from_millis(950)),
            (Duration::from_secs(120), Duration::from_secs(115)),
        ] {
            with_call_deadline(limit, async {
                let started = Instant::now();
                let _ = before_deadline(tokio::time::sleep(limit * 2)).await;
                let result = before_audit_deadline(tokio::time::sleep(limit * 2)).await;
                assert_eq!(result, Err(DeadlineReached));
                assert_eq!(started.elapsed(), expected);
            })
            .await;
        }
    }

    #[tokio::test]
    async fn test_deadline_is_carried_to_a_spawned_task() {
        let outside = tokio::spawn(carry_call_deadline(async { call_deadline() }));
        assert!(outside.await.unwrap().is_none());
        with_call_deadline(Duration::from_secs(120), async {
            let deadline = call_deadline();
            let task = tokio::spawn(carry_call_deadline(async { call_deadline() }));
            assert_eq!(task.await.unwrap(), deadline);
            assert!(deadline.is_some());
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn test_until_deadline_is_near_leaves_a_quarter() {
        assert_eq!(until_deadline_is_near(async { 1 }).await, Ok(1));
        with_call_deadline(Duration::from_secs(120), async {
            let started = Instant::now();
            let result = until_deadline_is_near(tokio::time::sleep(Duration::from_secs(300))).await;
            assert_eq!(result, Err(DeadlineReached));
            assert_eq!(started.elapsed(), Duration::from_secs(90));
        })
        .await;
    }
}
