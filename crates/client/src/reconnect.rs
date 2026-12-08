use crate::session::Session;
use anyhow::Result;
use std::{
    future::Future,
    sync::{atomic::Ordering, Arc},
    time::Duration,
};

#[derive(Debug)]
pub struct Retryable(pub &'static str);
impl std::fmt::Display for Retryable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for Retryable {}

fn was_replaced(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        matches!(cause.downcast_ref::<quinn::ConnectionError>(),
            Some(quinn::ConnectionError::ApplicationClosed(close))
            if close.error_code.into_inner() == u64::from(voicechat_protocol::SESSION_REPLACED))
    })
}

pub fn is_retryable(error: &anyhow::Error) -> bool {
    !was_replaced(error)
        && error.chain().any(|cause| {
            cause.is::<Retryable>()
                || matches!(
                    cause.downcast_ref::<quinn::ConnectionError>(),
                    Some(
                        quinn::ConnectionError::TimedOut
                            | quinn::ConnectionError::Reset
                            | quinn::ConnectionError::ApplicationClosed(_)
                    )
                )
        })
}
pub async fn drive<F, Fut>(session: Arc<Session>, mut attempt: F) -> Result<()>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<()>>,
{
    let mut delay = 1u64;
    loop {
        if session.stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        session.connected.store(false, Ordering::Relaxed);
        let result = tokio::select! {
            biased;
            _ = session.cancelled() => return Ok(()),
            result = attempt() => result,
        };
        let was_connected = session.connected.swap(false, Ordering::Relaxed);
        match result {
            Ok(()) => return Ok(()),
            Err(error) if was_replaced(&error) => {
                anyhow::bail!("Эта учётная запись открыта в другом окне или на другом ПК");
            }
            Err(error) if is_retryable(&error) => {
                if was_connected {
                    delay = 1;
                }
                tracing::warn!(%error, retry_seconds = delay, "connection interrupted; reconnecting");
                {
                    let mut view = session.view.lock().unwrap();
                    view.participants.clear();
                    view.roster_revision = 0;
                    view.rtt_ms = 0;
                }
                for seconds in (1..=delay).rev() {
                    session.status(format!(
                        "Связь недоступна: {error}. Повтор через {seconds} с. Можно отключиться."
                    ));
                    tokio::select! {
                        biased;
                        _ = session.cancelled() => return Ok(()),
                        _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                    }
                }
                delay = (delay * 2).min(15);
            }
            Err(error) => {
                tracing::error!(%error, "connection failed; user action required");
                return Err(error);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    #[tokio::test]
    async fn retries_network_failures_but_not_invalid_credentials() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let count = attempts.clone();
        tokio::time::timeout(
            Duration::from_secs(3),
            drive(Arc::new(Session::default()), move || {
                let n = count.fetch_add(1, Ordering::Relaxed);
                async move {
                    if n == 0 {
                        Err(quinn::ConnectionError::Reset.into())
                    } else {
                        Ok(())
                    }
                }
            }),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(attempts.load(Ordering::Relaxed), 2);
        let count = attempts.clone();
        let result = drive(Arc::new(Session::default()), move || {
            count.fetch_add(1, Ordering::Relaxed);
            async { anyhow::bail!("unauthorized") }
        })
        .await;
        assert!(result.is_err());
        assert_eq!(attempts.load(Ordering::Relaxed), 3);
        assert!(!is_retryable(
            &quinn::ConnectionError::VersionMismatch.into()
        ));
    }
    #[tokio::test]
    async fn cancellation_interrupts_backoff_and_inflight_attempt() {
        let session = Arc::new(Session::default());
        let stop = session.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            stop.stop.store(true, Ordering::Relaxed);
        });
        tokio::time::timeout(
            Duration::from_millis(500),
            drive(session, || async {
                Err(quinn::ConnectionError::TimedOut.into())
            }),
        )
        .await
        .unwrap()
        .unwrap();
        let session = Arc::new(Session::default());
        let stop = session.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            stop.stop.store(true, Ordering::Relaxed);
        });
        tokio::time::timeout(
            Duration::from_millis(500),
            drive(session, || std::future::pending::<Result<()>>()),
        )
        .await
        .unwrap()
        .unwrap();
    }
}
