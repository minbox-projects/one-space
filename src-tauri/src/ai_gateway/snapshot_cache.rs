use super::current_proxy_generation;
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

/// TTL freshness of a cached snapshot: an entry stays fresh strictly before its
/// TTL boundary and expires at exactly the TTL.
pub(in crate::ai_gateway) fn is_snapshot_fresh(
    cached_at_ms: u64,
    now_ms: u64,
    ttl_ms: u64,
) -> bool {
    now_ms.saturating_sub(cached_at_ms) < ttl_ms
}

/// Exact source identity of one snapshot lookup. Concurrent lookups may share a
/// fetch only when the provider, pinned key, base URL, effective policy and
/// global proxy generation all match, so a rotated key, changed endpoint or
/// switched transport never receives another source's result.
#[derive(Clone, PartialEq, Eq, Hash)]
struct SourceIdentity {
    provider_id: String,
    api_key: String,
    base_url: String,
    policy: &'static str,
    generation: u64,
}

/// One cached snapshot together with the source it was fetched for and the
/// moment it was stored.
struct CachedSnapshot<S> {
    generation: u64,
    api_key: String,
    base_url: String,
    cached_at_ms: u64,
    snapshot: S,
}

/// One in-flight fetch. The watch channel publishes the settled result to every
/// follower. Its own keep-alive receiver keeps the channel open even when a
/// follower subscribes only after the owner settled, so the published result can
/// never be lost.
struct Flight<S> {
    tx: watch::Sender<Option<Result<S, String>>>,
    _keepalive: watch::Receiver<Option<Result<S, String>>>,
}

/// Ownership token of one in-flight fetch. Dropping it before completion (a
/// cancelled caller) settles the flight with the source's cancellation message
/// and removes only its own entry, so a replacement flight is never cleared.
struct FlightOwner<'a, S, const TTL_MS: u64> {
    cache: &'a Mutex<SnapshotCache<S, TTL_MS>>,
    identity: SourceIdentity,
    flight: Arc<Flight<S>>,
    cancelled: &'static str,
}

impl<S, const TTL_MS: u64> FlightOwner<'_, S, TTL_MS> {
    fn finish(self, result: Result<S, String>) {
        let _ = self.flight.tx.send(Some(result));
    }

    fn clear(&self) {
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if cache
            .flights
            .get(&self.identity)
            .is_some_and(|existing| Arc::ptr_eq(existing, &self.flight))
        {
            cache.flights.remove(&self.identity);
        }
    }
}

impl<S, const TTL_MS: u64> Drop for FlightOwner<'_, S, TTL_MS> {
    fn drop(&mut self) {
        let unfinished = self.flight.tx.borrow().is_none();
        if unfinished {
            let _ = self.flight.tx.send(Some(Err(self.cancelled.to_string())));
        }
        self.clear();
    }
}

/// Await and reuse the owner's in-flight result without another fetch.
async fn wait_for_flight<S: Clone>(
    flight: Arc<Flight<S>>,
    ended_without_result: &str,
) -> Result<S, String> {
    let mut rx = flight.tx.subscribe();
    if let Some(result) = rx.borrow().clone() {
        return result;
    }
    loop {
        if rx.changed().await.is_err() {
            return rx
                .borrow()
                .clone()
                .unwrap_or_else(|| Err(ended_without_result.to_string()));
        }
        if let Some(result) = rx.borrow().clone() {
            return result;
        }
    }
}

enum Start<'a, S, const TTL_MS: u64> {
    Cached(S),
    Join(Arc<Flight<S>>),
    Own(FlightOwner<'a, S, TTL_MS>),
}

/// Snapshots keyed by provider id, with one in-flight fetch per source identity.
/// `TTL_MS` is the freshness window of that source's snapshots.
pub(in crate::ai_gateway) struct SnapshotCache<S, const TTL_MS: u64> {
    entries: HashMap<String, CachedSnapshot<S>>,
    flights: HashMap<SourceIdentity, Arc<Flight<S>>>,
}

impl<S: Clone, const TTL_MS: u64> SnapshotCache<S, TTL_MS> {
    pub(in crate::ai_gateway) fn new() -> Self {
        Self {
            entries: HashMap::new(),
            flights: HashMap::new(),
        }
    }

    #[allow(dead_code)]
    pub(in crate::ai_gateway) fn get_fresh(
        &self,
        provider_id: &str,
        api_key: &str,
        base_url: &str,
        now_ms: u64,
        force_refresh: bool,
    ) -> Option<S> {
        self.get_fresh_at(
            current_proxy_generation(),
            provider_id,
            api_key,
            base_url,
            now_ms,
            force_refresh,
        )
    }

    fn get_fresh_at(
        &self,
        generation: u64,
        provider_id: &str,
        api_key: &str,
        base_url: &str,
        now_ms: u64,
        force_refresh: bool,
    ) -> Option<S> {
        if force_refresh {
            return None;
        }
        self.entries.get(provider_id).and_then(|entry| {
            (entry.generation == generation
                && entry.api_key == api_key
                && entry.base_url == base_url
                && is_snapshot_fresh(entry.cached_at_ms, now_ms, TTL_MS))
            .then(|| entry.snapshot.clone())
        })
    }

    #[allow(dead_code)]
    pub(in crate::ai_gateway) fn store(
        &mut self,
        provider_id: &str,
        api_key: &str,
        base_url: &str,
        now_ms: u64,
        snapshot: S,
    ) {
        self.store_at(
            current_proxy_generation(),
            provider_id,
            api_key,
            base_url,
            now_ms,
            snapshot,
        );
    }

    fn store_at(
        &mut self,
        generation: u64,
        provider_id: &str,
        api_key: &str,
        base_url: &str,
        now_ms: u64,
        snapshot: S,
    ) {
        self.entries.insert(
            provider_id.to_string(),
            CachedSnapshot {
                generation,
                api_key: api_key.to_string(),
                base_url: base_url.to_string(),
                cached_at_ms: now_ms,
                snapshot,
            },
        );
    }
}

/// The parts of a lookup that identify its source: who to query, where, under
/// which effective policy and proxy generation, and whether a fresh entry is
/// bypassed.
pub(in crate::ai_gateway) struct SnapshotLookup {
    pub(in crate::ai_gateway) provider_id: String,
    pub(in crate::ai_gateway) api_key: String,
    pub(in crate::ai_gateway) base_url: String,
    pub(in crate::ai_gateway) url: String,
    pub(in crate::ai_gateway) policy: &'static str,
    pub(in crate::ai_gateway) generation: u64,
    pub(in crate::ai_gateway) force_refresh: bool,
}

/// The error texts a snapshot source reports for cache poisoning, cancellation
/// and a lost flight result; each source keeps its own wording.
pub(in crate::ai_gateway) struct SnapshotErrors {
    pub(in crate::ai_gateway) cache_unavailable: &'static str,
    pub(in crate::ai_gateway) cancelled: &'static str,
    pub(in crate::ai_gateway) ended_without_result: &'static str,
}

/// Return a fresh cached snapshot, join a matching in-flight fetch, or run one
/// fetch of its own and cache the parsed result. `parse` turns the fetched body
/// into the source's snapshot and `fetch` performs the network read.
pub(in crate::ai_gateway) async fn fetch_snapshot<F, Fut, P, S, const TTL_MS: u64>(
    cache: &Mutex<SnapshotCache<S, TTL_MS>>,
    lookup: SnapshotLookup,
    errors: SnapshotErrors,
    now_ms: u64,
    fetch: F,
    parse: P,
) -> Result<S, String>
where
    S: Clone + Send + 'static,
    F: FnOnce(String, String) -> Fut,
    Fut: Future<Output = Result<String, String>>,
    P: FnOnce(&str) -> Result<S, String>,
{
    let SnapshotLookup {
        provider_id,
        api_key,
        base_url,
        url,
        policy,
        generation,
        force_refresh,
    } = lookup;
    let identity = SourceIdentity {
        provider_id: provider_id.clone(),
        api_key: api_key.clone(),
        base_url: base_url.clone(),
        policy,
        generation,
    };

    let start = {
        let mut guard = cache
            .lock()
            .map_err(|_| errors.cache_unavailable.to_string())?;
        if let Some(snapshot) = guard.get_fresh_at(
            generation,
            &provider_id,
            &api_key,
            &base_url,
            now_ms,
            force_refresh,
        ) {
            Start::Cached(snapshot)
        } else if let Some(flight) = guard.flights.get(&identity) {
            Start::Join(Arc::clone(flight))
        } else {
            let (tx, keepalive) = watch::channel(None);
            let flight = Arc::new(Flight {
                tx,
                _keepalive: keepalive,
            });
            guard.flights.insert(identity.clone(), Arc::clone(&flight));
            Start::Own(FlightOwner {
                cache,
                identity: identity.clone(),
                flight,
                cancelled: errors.cancelled,
            })
        }
    };

    let owner = match start {
        Start::Cached(snapshot) => return Ok(snapshot),
        Start::Join(flight) => return wait_for_flight(flight, errors.ended_without_result).await,
        Start::Own(owner) => owner,
    };

    let result = match fetch(url, api_key.clone()).await {
        Ok(body) => parse(&body),
        Err(error) => Err(error),
    };
    let result = match result {
        Ok(snapshot) => {
            let stored = cache
                .lock()
                .map_err(|_| errors.cache_unavailable.to_string())
                .map(|mut cache| {
                    // A late result may settle its own callers, but it must
                    // never replace a newer generation's cache entry.
                    if current_proxy_generation() == generation {
                        cache.store_at(
                            generation,
                            &provider_id,
                            &api_key,
                            &base_url,
                            now_ms,
                            snapshot.clone(),
                        );
                    }
                });
            match stored {
                Ok(()) => Ok(snapshot),
                Err(error) => Err(error),
            }
        }
        Err(error) => Err(error),
    };

    owner.finish(result.clone());
    result
}
