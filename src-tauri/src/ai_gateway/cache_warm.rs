//! Cold-prefix coordination for upstream implicit prefix caches.
//!
//! Upstream implicit caches are populated during prefill. Concurrent requests
//! that share a long static prefix but start arriving at the same time all
//! reach an empty prefix cache and each pay a full miss. This module lets one
//! request lead for a shared prefix and parks matching siblings until the
//! leader's upstream has accepted the response (first successful bytes), so the
//! siblings find the prefix cache already warm. Once a prefix is warm, later
//! requests pass through without coordination for [`WARM_TTL`]. A leader that
//! never delivers a successful response releases its waiters on drop so one of
//! them can take over.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

/// How long a prefix stays considered warm without another successful leader.
const WARM_TTL: Duration = Duration::from_secs(5 * 60);

/// Maximum time a follower waits for the current leader before proceeding on
/// its own. It bounds pathological stalls without dropping the request.
const WAIT_TIMEOUT: Duration = Duration::from_secs(120);

/// Maximum tracked prefix entries; LRU eviction only removes idle entries that
/// hold neither an active leader nor a live warm marker.
const MAX_ENTRIES: usize = 2048;

struct Flight {
    signal: watch::Sender<bool>,
}

impl Flight {
    fn new() -> Self {
        let (signal, _) = watch::channel(false);
        Self { signal }
    }
}

struct Entry {
    flight: Option<Arc<Flight>>,
    warm_until: Option<Instant>,
    last_used: Instant,
}

impl Entry {
    fn new(now: Instant) -> Self {
        Self {
            flight: None,
            warm_until: None,
            last_used: now,
        }
    }
}

struct WarmStore {
    entries: HashMap<String, Entry>,
    warm_ttl: Duration,
    wait_timeout: Duration,
}

impl WarmStore {
    fn new(warm_ttl: Duration, wait_timeout: Duration) -> Self {
        Self {
            entries: HashMap::new(),
            warm_ttl,
            wait_timeout,
        }
    }

    fn prune(&mut self, now: Instant) {
        self.entries.retain(|_, entry| {
            entry.flight.is_some()
                || entry
                    .warm_until
                    .is_some_and(|until| until > now)
        });
        while self.entries.len() > MAX_ENTRIES {
            let oldest = self
                .entries
                .iter()
                .filter(|(_, entry)| entry.flight.is_none())
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone());
            let Some(key) = oldest else {
                break;
            };
            self.entries.remove(&key);
        }
    }
}

struct LeaseInner {
    store: Arc<Mutex<WarmStore>>,
    key: String,
    flight: Option<Arc<Flight>>,
    finished: AtomicBool,
}

impl LeaseInner {
    fn finish(&self, success: bool) {
        if self.finished.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(flight) = self.flight.as_ref() else {
            return;
        };
        let now = Instant::now();
        {
            let mut store = lock(&self.store);
            let warm_ttl = store.warm_ttl;
            if let Some(entry) = store.entries.get_mut(&self.key) {
                if entry
                    .flight
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, flight))
                {
                    entry.flight = None;
                    entry.warm_until = success.then(|| now + warm_ttl);
                    entry.last_used = now;
                }
            }
        }
        let _ = flight.signal.send(success);
    }
}

impl Drop for LeaseInner {
    fn drop(&mut self) {
        if self.flight.is_some() {
            self.finish(false);
        }
    }
}

/// Lease held for one request participating in prefix coordination.
#[derive(Clone)]
pub(in crate::ai_gateway) struct WarmLease {
    inner: Option<Arc<LeaseInner>>,
}

impl WarmLease {
    pub(in crate::ai_gateway) fn none() -> Self {
        Self { inner: None }
    }

    /// Signal that the upstream has produced a successful response (or its
    /// first streamed bytes), so the shared prefix cache is now populated.
    pub(in crate::ai_gateway) fn mark_ready(&self) {
        if let Some(inner) = self.inner.as_ref() {
            inner.finish(true);
        }
    }
}

fn lock(store: &Mutex<WarmStore>) -> std::sync::MutexGuard<'_, WarmStore> {
    store.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

static GLOBAL_STORE: OnceLock<Arc<Mutex<WarmStore>>> = OnceLock::new();

fn global_store() -> &'static Arc<Mutex<WarmStore>> {
    GLOBAL_STORE.get_or_init(|| Arc::new(Mutex::new(WarmStore::new(WARM_TTL, WAIT_TIMEOUT))))
}

/// Join or lead the cache warm-up for `scope`.
pub(in crate::ai_gateway) async fn acquire(scope: String) -> WarmLease {
    acquire_in(global_store().clone(), scope).await
}

async fn acquire_in(store: Arc<Mutex<WarmStore>>, scope: String) -> WarmLease {
    let deadline = {
        let guard = lock(&store);
        Instant::now() + guard.wait_timeout
    };
    loop {
        let mut receiver = {
            let mut guard = lock(&store);
            let now = Instant::now();
            guard.prune(now);
            let entry = guard
                .entries
                .entry(scope.clone())
                .or_insert_with(|| Entry::new(now));
            entry.last_used = now;
            if entry.warm_until.is_some_and(|until| until > now) {
                return WarmLease::none();
            }
            if let Some(flight) = entry.flight.clone() {
                flight.signal.subscribe()
            } else {
                let flight = Arc::new(Flight::new());
                entry.flight = Some(flight.clone());
                let inner = Arc::new(LeaseInner {
                    store: Arc::clone(&store),
                    key: scope.clone(),
                    flight: Some(flight),
                    finished: AtomicBool::new(false),
                });
                return WarmLease {
                    inner: Some(inner),
                };
            }
        };
        if *receiver.borrow() {
            continue;
        }
        let sleep = tokio::time::sleep_until(deadline);
        tokio::select! {
            changed = receiver.changed() => {
                if changed.is_err() {
                    continue;
                }
            }
            _ = sleep => return WarmLease::none(),
        }
    }
}

#[cfg(test)]
pub(in crate::ai_gateway) fn reset_for_test() {
    let store = global_store();
    let mut guard = lock(store);
    guard.entries.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_store() -> Arc<Mutex<WarmStore>> {
        Arc::new(Mutex::new(WarmStore::new(
            Duration::from_secs(300),
            Duration::from_secs(120),
        )))
    }

    #[tokio::test]
    async fn leader_first_bytes_release_followers_and_mark_prefix_warm() {
        let store = test_store();
        let leader = acquire_in(store.clone(), "scope-a".to_string()).await;
        let follower_store = store.clone();
        let follower = tokio::spawn(async move {
            acquire_in(follower_store, "scope-a".to_string()).await
        });
        tokio::task::yield_now().await;
        assert!(!follower.is_finished(), "follower must wait for the leader");

        leader.mark_ready();
        let follower = follower.await.expect("follower task");
        assert!(follower.inner.is_none(), "followers proceed without leading");

        let next = acquire_in(store, "scope-a".to_string()).await;
        assert!(next.inner.is_none(), "a warm prefix needs no coordination");
    }

    #[tokio::test]
    async fn dropped_leader_releases_a_follower_to_take_over() {
        let store = test_store();
        let leader = acquire_in(store.clone(), "scope-b".to_string()).await;
        let follower_store = store.clone();
        let follower = tokio::spawn(async move {
            acquire_in(follower_store, "scope-b".to_string()).await
        });
        tokio::task::yield_now().await;
        assert!(!follower.is_finished());

        drop(leader);
        let follower = follower.await.expect("follower task");
        assert!(
            follower.inner.is_some(),
            "after a failed leader one waiter must become the new leader"
        );
        follower.mark_ready();
    }

    #[tokio::test(start_paused = true)]
    async fn warm_marker_expires_after_ttl() {
        let store = test_store();
        let leader = acquire_in(store.clone(), "scope-c".to_string()).await;
        leader.mark_ready();
        assert!(acquire_in(store.clone(), "scope-c".to_string()).await.inner.is_none());

        tokio::time::advance(Duration::from_secs(301)).await;
        let leader_again = acquire_in(store, "scope-c".to_string()).await;
        assert!(leader_again.inner.is_some(), "expired warm marker must lead again");
        leader_again.mark_ready();
    }
}
