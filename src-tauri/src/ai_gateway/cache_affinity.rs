use serde_json::Value;
use sha2::{Digest, Sha256};

/// Minimum serialized prefix size for a request to take part in prefix-aware
/// routing or cold-prefix coordination. Upstream implicit caches require at
/// least roughly one thousand tokens of common prefix, so tiny prompts have
/// nothing to gain and keep the ordinary scheduler.
pub(in crate::ai_gateway) const MIN_PREFIX_BYTES: usize = 1024;

/// The stable, cache-visible prefix of one request: its leading system/developer
/// messages and ordered tool definitions. Appending conversation turns does not
/// change this value, while different agents, tool sets or projects do.
pub(in crate::ai_gateway) struct CachePrefix {
    /// SHA-256 hex digest of the canonical serialized prefix; process memory
    /// only, never logged, persisted or returned.
    pub(in crate::ai_gateway) key: String,
    /// Serialized byte length of the hashed prefix.
    pub(in crate::ai_gateway) bytes: usize,
}

/// Whether a request targets DeepSeek. The cache optimizations are scoped to
/// DeepSeek first; other models keep their existing routing unchanged.
pub(in crate::ai_gateway) fn is_deepseek_model(model: Option<&str>) -> bool {
    model
        .map(str::trim)
        .is_some_and(|value| value.to_ascii_lowercase().contains("deepseek"))
}

/// Extract the static cache prefix for one parsed request body.
///
/// For Chat Completions the prefix is the ordered `tools` value plus every
/// leading `system`/`developer` message. For Responses it is `tools` plus the
/// top-level `instructions` plus leading `system`/`developer` input items. When
/// no system/instruction content exists, the first conversation item stands in
/// so header-less multi-turn requests still keep one account.
pub(in crate::ai_gateway) fn cache_prefix(path: &str, body: &Value) -> Option<CachePrefix> {
    let path = path.split('?').next().unwrap_or(path);
    let responses = path == "/v1/responses";
    let mut selected = serde_json::Map::new();
    if let Some(tools) = body.get("tools").filter(|value| !value.is_null()) {
        selected.insert("tools".to_string(), tools.clone());
    }
    if responses {
        if let Some(instructions) = body.get("instructions").filter(|value| !value.is_null()) {
            selected.insert("instructions".to_string(), instructions.clone());
        }
        let mut leading = leading_items(body.get("input").and_then(Value::as_array));
        if leading.is_empty() {
            if let Some(first) = body
                .get("input")
                .and_then(Value::as_array)
                .and_then(|items| items.first())
            {
                leading.push(first.clone());
            }
        }
        if !leading.is_empty() {
            selected.insert("leading".to_string(), Value::Array(leading));
        }
    } else {
        let messages = body.get("messages").and_then(Value::as_array);
        let mut leading = leading_items(messages);
        if leading.is_empty() {
            if let Some(first) = messages.and_then(|items| items.first()) {
                leading.push(first.clone());
            }
        }
        if !leading.is_empty() {
            selected.insert("leading".to_string(), Value::Array(leading));
        }
    }
    if selected.is_empty() {
        return None;
    }
    let serialized = serde_json::to_vec(&Value::Object(selected)).ok()?;
    if serialized.len() < MIN_PREFIX_BYTES {
        return None;
    }
    let digest = Sha256::digest(&serialized);
    let mut key = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(key, "{byte:02x}");
    }
    Some(CachePrefix {
        key,
        bytes: serialized.len(),
    })
}

fn leading_items(items: Option<&Vec<Value>>) -> Vec<Value> {
    let mut leading = Vec::new();
    for item in items.into_iter().flatten() {
        let role = item.get("role").and_then(Value::as_str);
        if matches!(role, Some("system" | "developer")) {
            leading.push(item.clone());
        } else {
            break;
        }
    }
    leading
}
