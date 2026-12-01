//! Process-wide one-job-per-key guard shared by the skills, subagents and
//! mcp_servers domains.
//!
//! Each domain keeps its own key space and its own state-write mutex; only the
//! running-key registry is shared here. Keys are stored namespace-prefixed, so
//! identical key strings in different domains never collide.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

static RUNNING_JOB_KEYS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

fn running_job_keys() -> &'static Mutex<HashSet<String>> {
    RUNNING_JOB_KEYS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Holds one running job key; dropping it releases the key.
pub(crate) struct JobKeyGuard {
    key: String,
}

impl Drop for JobKeyGuard {
    fn drop(&mut self) {
        if let Ok(mut running) = running_job_keys().lock() {
            running.remove(&self.key);
        }
    }
}

/// Claims `key` within `namespace`, returning `None` when that job is already
/// running. The caller owns the returned guard for the job's lifetime.
pub(crate) fn acquire_job_key(
    namespace: &str,
    key: impl Into<String>,
) -> Result<Option<JobKeyGuard>, String> {
    let key = format!("{namespace}:{}", key.into());
    let mut running = running_job_keys().lock().map_err(|e| e.to_string())?;
    if running.contains(&key) {
        return Ok(None);
    }
    running.insert(key.clone());
    Ok(Some(JobKeyGuard { key }))
}
