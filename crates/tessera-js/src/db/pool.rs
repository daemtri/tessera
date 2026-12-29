//! Lightweight cancellable connection pool shared by all database drivers.

use super::error::{DbError, DbErrorKind};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy)]
pub(crate) struct PoolConfig {
    pub max_open: usize,
    pub max_idle: usize,
    pub max_lifetime: Duration,
    pub max_idle_time: Duration,
}

#[async_trait::async_trait]
pub(crate) trait PoolFactory: Send + Sync + 'static {
    type Conn: Send + 'static;

    async fn create(&self) -> Result<Self::Conn, DbError>;

    fn is_usable(&self, conn: &Self::Conn) -> bool;
}

struct IdleConn<C> {
    conn: C,
    created_at: Instant,
    idle_since: Instant,
}

struct PoolInner<F: PoolFactory> {
    config: PoolConfig,
    factory: F,
    semaphore: Arc<Semaphore>,
    idle: Mutex<VecDeque<IdleConn<F::Conn>>>,
}

pub(crate) struct Pool<F: PoolFactory> {
    inner: Arc<PoolInner<F>>,
}

impl<F: PoolFactory> Pool<F> {
    pub(crate) fn new(config: PoolConfig, factory: F) -> Self {
        let max_open = config.max_open.max(1);
        let max_idle = config.max_idle.min(max_open);
        let adjusted = PoolConfig {
            max_open,
            max_idle,
            ..config
        };
        Self {
            inner: Arc::new(PoolInner {
                config: adjusted,
                factory,
                semaphore: Arc::new(Semaphore::new(max_open)),
                idle: Mutex::new(VecDeque::new()),
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn idle_count(&self) -> usize {
        self.inner
            .idle
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .len()
    }

    pub(crate) async fn acquire(
        &self,
        cancel: &CancellationToken,
    ) -> Result<PooledConn<F>, DbError> {
        if cancel.is_cancelled() {
            return Err(DbErrorKind::Canceled.into());
        }
        let permit = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(DbErrorKind::Canceled.into()),
            permit = self.inner.semaphore.clone().acquire_owned() => {
                permit.map_err(|_| DbError::from(DbErrorKind::ConnectionFailed))?
            }
        };

        loop {
            let entry = {
                let mut idle = self.inner.idle.lock().unwrap_or_else(|err| err.into_inner());
                idle.pop_back()
            };
            let Some(entry) = entry else {
                break;
            };
            let expired = entry.created_at.elapsed() > self.inner.config.max_lifetime;
            let idle_expired = entry.idle_since.elapsed() > self.inner.config.max_idle_time;
            if expired || idle_expired || !self.inner.factory.is_usable(&entry.conn) {
                drop(entry.conn);
                continue;
            }
            return Ok(PooledConn {
                inner: self.inner.clone(),
                conn: Some(entry.conn),
                created_at: entry.created_at,
                permit: Some(permit),
            });
        }

        if cancel.is_cancelled() {
            return Err(DbErrorKind::Canceled.into());
        }
        let create = self.inner.factory.create();
        tokio::pin!(create);
        let conn = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(DbErrorKind::Canceled.into()),
            result = &mut create => result?,
        };
        Ok(PooledConn {
            inner: self.inner.clone(),
            conn: Some(conn),
            created_at: Instant::now(),
            permit: Some(permit),
        })
    }
}

pub(crate) struct PooledConn<F: PoolFactory> {
    inner: Arc<PoolInner<F>>,
    conn: Option<F::Conn>,
    created_at: Instant,
    permit: Option<OwnedSemaphorePermit>,
}

impl<F: PoolFactory> PooledConn<F> {
    pub(crate) fn conn_mut(&mut self) -> &mut F::Conn {
        self.conn.as_mut().expect("pooled connection is present")
    }

    pub(crate) fn release(mut self) {
        let Some(conn) = self.conn.take() else {
            return;
        };
        let expired = self.created_at.elapsed() > self.inner.config.max_lifetime;
        let keep = self.inner.config.max_idle > 0
            && !expired
            && self.inner.factory.is_usable(&conn);
        if keep {
            let mut idle = self.inner.idle.lock().unwrap_or_else(|err| err.into_inner());
            if idle.len() < self.inner.config.max_idle {
                idle.push_back(IdleConn {
                    conn,
                    created_at: self.created_at,
                    idle_since: Instant::now(),
                });
            }
        }
        self.permit.take();
    }
}

impl<F: PoolFactory> Drop for PooledConn<F> {
    fn drop(&mut self) {
        // Dropping without release explicitly discards the connection.
        self.conn.take();
        self.permit.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::error::DbErrorKind;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

    struct DropCounter(Arc<AtomicUsize>);
    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct TestConn {
        id: usize,
        _drop: DropCounter,
    }

    #[derive(Clone)]
    struct TestFactory {
        next_id: Arc<AtomicUsize>,
        created: Arc<AtomicUsize>,
        dropped: Arc<AtomicUsize>,
        fail_next: Arc<AtomicUsize>,
    }

    impl TestFactory {
        fn new() -> Self {
            Self {
                next_id: Arc::new(AtomicUsize::new(0)),
                created: Arc::new(AtomicUsize::new(0)),
                dropped: Arc::new(AtomicUsize::new(0)),
                fail_next: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    #[async_trait::async_trait]
    impl PoolFactory for TestFactory {
        type Conn = TestConn;

        async fn create(&self) -> Result<Self::Conn, DbError> {
            if self.fail_next.load(Ordering::SeqCst) > 0 {
                self.fail_next.fetch_sub(1, Ordering::SeqCst);
                return Err(DbErrorKind::ConnectionFailed.into());
            }
            let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
            self.created.fetch_add(1, Ordering::SeqCst);
            Ok(TestConn {
                id,
                _drop: DropCounter(self.dropped.clone()),
            })
        }

        fn is_usable(&self, _conn: &Self::Conn) -> bool {
            true
        }
    }

    fn config(max_open: usize, max_idle: usize) -> PoolConfig {
        PoolConfig {
            max_open,
            max_idle,
            max_lifetime: Duration::from_secs(60),
            max_idle_time: Duration::from_secs(60),
        }
    }

    #[tokio::test]
    async fn pool_enforces_max_open_and_cancel_waiting_acquire() {
        let factory = TestFactory::new();
        let pool = Arc::new(Pool::new(config(1, 1), factory.clone()));
        let cancel = CancellationToken::new();
        let first = pool.acquire(&cancel).await.unwrap();
        assert_eq!(factory.created.load(Ordering::SeqCst), 1);

        let cancel_wait = CancellationToken::new();
        let wait_token = cancel_wait.clone();
        let pool_wait = pool.clone();
        let waiter = tokio::spawn(async move { pool_wait.acquire(&wait_token).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!waiter.is_finished(), "second acquire must wait for max_open=1");
        cancel_wait.cancel();
        let err = tokio::time::timeout(Duration::from_millis(300), waiter)
            .await
            .expect("canceled acquire must return promptly")
            .unwrap()
            .err()
            .expect("canceled acquire fails");
        assert_eq!(err.kind, DbErrorKind::Canceled);

        first.release();
        let mut second = pool.acquire(&cancel).await.unwrap();
        assert_eq!(factory.created.load(Ordering::SeqCst), 1);
        assert_eq!(second.conn_mut().id, 1);
    }

    #[tokio::test]
    async fn pool_reuses_idle_discards_dropped_and_bounds_idle() {
        let factory = TestFactory::new();
        let pool = Arc::new(Pool::new(config(1, 1), factory.clone()));
        let cancel = CancellationToken::new();
        let mut first = pool.acquire(&cancel).await.unwrap();
        let id = first.conn_mut().id;
        first.release();
        assert_eq!(factory.dropped.load(Ordering::SeqCst), 0);

        let mut again = pool.acquire(&cancel).await.unwrap();
        assert_eq!(again.conn_mut().id, id);
        drop(again); // dropped without release: never returns to idle
        assert_eq!(factory.dropped.load(Ordering::SeqCst), 1);

        let fresh = pool.acquire(&cancel).await.unwrap();
        assert_eq!(factory.created.load(Ordering::SeqCst), 2);
        fresh.release();

        // max_open=2, max_idle=1: releasing two connections drops the excess.
        let factory = TestFactory::new();
        let pool = Arc::new(Pool::new(config(2, 1), factory.clone()));
        let a = pool.acquire(&cancel).await.unwrap();
        let b = pool.acquire(&cancel).await.unwrap();
        assert_eq!(factory.created.load(Ordering::SeqCst), 2);
        a.release();
        b.release();
        assert_eq!(factory.dropped.load(Ordering::SeqCst), 1);
        let one = pool.acquire(&cancel).await.unwrap();
        let two = pool.acquire(&cancel).await.unwrap();
        // one idle connection reused, other created fresh
        assert_eq!(factory.created.load(Ordering::SeqCst), 3);
        drop(one);
        drop(two);
    }

    #[tokio::test]
    async fn pool_expires_idle_and_lifetime_and_retries_failed_create() {
        let cancel = CancellationToken::new();
        let factory = TestFactory::new();
        let mut cfg = config(1, 1);
        cfg.max_idle_time = Duration::from_millis(20);
        let pool = Arc::new(Pool::new(cfg, factory.clone()));
        let first = pool.acquire(&cancel).await.unwrap();
        first.release();
        tokio::time::sleep(Duration::from_millis(40)).await;
        let second = pool.acquire(&cancel).await.unwrap();
        assert_eq!(factory.created.load(Ordering::SeqCst), 2);
        assert_eq!(factory.dropped.load(Ordering::SeqCst), 1);
        second.release();

        let factory = TestFactory::new();
        let mut cfg = config(1, 1);
        cfg.max_lifetime = Duration::from_millis(20);
        let pool = Arc::new(Pool::new(cfg, factory.clone()));
        let first = pool.acquire(&cancel).await.unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        first.release(); // expired connection is dropped on release
        assert_eq!(factory.dropped.load(Ordering::SeqCst), 1);
        let second = pool.acquire(&cancel).await.unwrap();
        assert_eq!(factory.created.load(Ordering::SeqCst), 2);
        second.release();

        let factory = TestFactory::new();
        factory.fail_next.store(1, Ordering::SeqCst);
        let pool = Arc::new(Pool::new(config(1, 1), factory.clone()));
        let err = pool.acquire(&cancel).await.err().expect("first create fails");
        assert_eq!(err.kind, DbErrorKind::ConnectionFailed);
        let ok = pool.acquire(&cancel).await.unwrap();
        assert_eq!(factory.created.load(Ordering::SeqCst), 1);
        ok.release();
    }
}
