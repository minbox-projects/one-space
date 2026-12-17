//! Model-list source parsing and template model fetching.

use super::super::types_config::{
    ContextPriceTier, Currency, ProviderTemplate, ProviderTemplateModel, SyncStrategy,
    UpstreamProtocol,
};
use serde_json::Value;
use std::time::Duration;

fn resolve_source_pricing_rates(
    object: &serde_json::Map<String, Value>,
    previous: Option<&ProviderTemplateModel>,
) -> ((f64, f64, f64, f64), bool) {
    if let Some(pricing) = object.get("pricing").and_then(Value::as_object) {
        let input = pricing
            .get("inputCost")
            .or_else(|| pricing.get("input"))
            .and_then(Value::as_f64);
        let output = pricing
            .get("outputCost")
            .or_else(|| pricing.get("output"))
            .and_then(Value::as_f64);
        let cache_read = pricing
            .get("cacheReadCost")
            .or_else(|| pricing.get("cacheRead"))
            .or_else(|| pricing.get("cache_read"))
            .and_then(Value::as_f64);
        let cache_write = pricing
            .get("cacheWriteCost")
            .or_else(|| pricing.get("cacheWrite"))
            .or_else(|| pricing.get("cache_write"))
            .and_then(Value::as_f64);
        if input.is_some() || output.is_some() || cache_read.is_some() || cache_write.is_some() {
            return (
                (
                    input.unwrap_or(0.0),
                    cache_read.unwrap_or(0.0),
                    cache_write.unwrap_or(0.0),
                    output.unwrap_or(0.0),
                ),
                true,
            );
        }
    }
    (
        (
            previous.map(|model| model.input).unwrap_or(0.0),
            previous.map(|model| model.cache_read).unwrap_or(0.0),
            previous.map(|model| model.cache_write).unwrap_or(0.0),
            previous.map(|model| model.output).unwrap_or(0.0),
        ),
        false,
    )
}

fn resolve_source_context_tiers(
    object: &serde_json::Map<String, Value>,
    previous: Option<&ProviderTemplateModel>,
) -> (Vec<ContextPriceTier>, bool) {
    let raw_tiers = object
        .get("pricing")
        .and_then(Value::as_object)
        .and_then(|p| p.get("contextTiers"))
        .or_else(|| object.get("contextTiers"))
        .and_then(Value::as_array);

    if let Some(tiers_arr) = raw_tiers {
        let mut tiers = Vec::new();
        for item in tiers_arr {
            let Some(item_obj) = item.as_object() else {
                continue;
            };
            let max_context = item_obj
                .get("maxContext")
                .or_else(|| item_obj.get("max_context"))
                .or_else(|| item_obj.get("context"))
                .or_else(|| item_obj.get("upTo"))
                .or_else(|| item_obj.get("up_to"))
                .and_then(Value::as_u64);
            let rates = item_obj
                .get("rates")
                .and_then(Value::as_object)
                .unwrap_or(item_obj);
            let input = rates
                .get("inputCost")
                .or_else(|| rates.get("input"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let output = rates
                .get("outputCost")
                .or_else(|| rates.get("output"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let cache_read = rates
                .get("cacheReadCost")
                .or_else(|| rates.get("cacheRead"))
                .or_else(|| rates.get("cache_read"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let cache_write = rates
                .get("cacheWriteCost")
                .or_else(|| rates.get("cacheWrite"))
                .or_else(|| rates.get("cache_write"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            tiers.push(ContextPriceTier {
                max_context,
                input,
                cache_read,
                cache_write,
                output,
                off_peaks: Vec::new(),
            });
        }
        if !tiers.is_empty() {
            return (tiers, true);
        }
    }
    (
        previous
            .map(|model| model.context_tiers.clone())
            .unwrap_or_default(),
        false,
    )
}
/// outside `[A-Za-z0-9.]` become single spaces, edge dots are trimmed, and a
/// leading lowercase ASCII letter of each word is upper-cased. Keeping `.`
/// inside words leaves version numbers such as `2.1` or `K2.7` intact.
fn transform_identifier_part(raw: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    for candidate in raw.chars() {
        if candidate.is_ascii_alphanumeric() || candidate == '.' {
            current.push(candidate);
        } else if !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    for word in words {
        let trimmed = word.trim_matches('.');
        if trimmed.is_empty() {
            continue;
        }
        let mut word = trimmed.to_string();
        if let Some(first) = word.chars().next() {
            if first.is_ascii_lowercase() {
                word.replace_range(..first.len_utf8(), &first.to_ascii_uppercase().to_string());
            }
        }
        out.push(word);
    }
    out.join(" ")
}

/// Complete a synced display name so it covers the upstream identifier.
///
/// The compared segment is the substring after the identifier's last `/` (or
/// the whole identifier when that substring is empty); the vendor prefix is
/// never appended. Coverage matches the segment's ASCII alphanumerics in
/// order against the base's, case-insensitively, and the raw remainder
/// starting right after the last consumed character is transformed and
/// appended. A missing or blank base transforms the whole segment; a base
/// that already covers the segment is returned trimmed and verbatim, so
/// applying the same response twice is byte-identical.
pub(super) fn complete_model_display_name(base: Option<&str>, identifier: &str) -> Option<String> {
    let segment = match identifier.rsplit('/').next() {
        Some(segment) if !segment.is_empty() => segment,
        _ => identifier,
    };
    let base = base.map(str::trim).filter(|base| !base.is_empty());
    let Some(base) = base else {
        let transformed = transform_identifier_part(segment);
        return if transformed.is_empty() {
            None
        } else {
            Some(transformed)
        };
    };
    let wanted: Vec<char> = segment
        .chars()
        .filter(|candidate| candidate.is_ascii_alphanumeric())
        .map(|candidate| candidate.to_ascii_lowercase())
        .collect();
    let mut available = base
        .chars()
        .filter(|candidate| candidate.is_ascii_alphanumeric())
        .map(|candidate| candidate.to_ascii_lowercase());
    let mut consumed = 0usize;
    for wanted in &wanted {
        if available.any(|candidate| candidate == *wanted) {
            consumed += 1;
        } else {
            break;
        }
    }
    if consumed == wanted.len() {
        return Some(base.to_string());
    }
    // Byte offset in the raw segment right after the last consumed
    // alphanumeric character (0 when nothing was consumed).
    let mut seen = 0usize;
    let mut offset = 0usize;
    for (index, candidate) in segment.char_indices() {
        if candidate.is_ascii_alphanumeric() {
            seen += 1;
            if seen > consumed {
                break;
            }
            offset = index + candidate.len_utf8();
        }
    }
    let transformed = transform_identifier_part(&segment[offset..]);
    if transformed.is_empty() {
        return Some(base.to_string());
    }
    Some(format!("{base} {transformed}"))
}

/// The two official CommandCode model views shared by the four plan templates:
/// the ordinary list stays authoritative for membership, names and endpoints,
/// while the client catalog declares reasoning efforts, pricing and each model's
/// `minimumPlan` subscription tier.
const COMMANDCODE_ORDINARY_URL: &str = "https://api.commandcode.ai/provider/v1/models";
const COMMANDCODE_CLIENT_URL: &str = "https://api.commandcode.ai/provider/v1/models?view=client";
const COMMANDCODE_GOAT_PLAN_URL: &str = "https://commandcode.ai/docs/plans/goat";

/// The CommandCode subscription tier a built-in plan template syncs for. Tiers
/// are cumulative: a plan keeps only the ordinary-list models whose client
/// `minimumPlan` is part of its tier, so every higher tier stays a superset.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CommandCodePlanTier {
    Go,
    Goat,
    Pro,
    Max,
}

impl CommandCodePlanTier {
    /// The tier a built-in template id syncs for; any other id is not
    /// plan-scoped and keeps the single-fetch sync.
    fn from_template_id(id: &str) -> Option<Self> {
        match id {
            "commandcode-go" => Some(Self::Go),
            "commandcode-goat" => Some(Self::Goat),
            "commandcode-pro" => Some(Self::Pro),
            "commandcode-max" => Some(Self::Max),
            _ => None,
        }
    }

    /// Whether a normalized `minimumPlan` belongs to this tier. `None` covers an
    /// absent, null or blank declaration. `Max` keeps every model, including one
    /// with an unrecognized or missing declaration; the lower tiers keep only an
    /// explicitly allowed plan.
    fn includes(self, minimum_plan: Option<&str>) -> bool {
        if self == Self::Max {
            return true;
        }
        match minimum_plan {
            Some("individual-go") => true,
            Some("individual-goat") => matches!(self, Self::Goat | Self::Pro),
            Some("individual-pro") => self == Self::Pro,
            _ => false,
        }
    }
}

/// Provider API reasoning-effort values CommandCode accepts; `off` is a CLI
/// control that must never be exported as an upstream effort.
const COMMANDCODE_PROVIDER_API_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

fn parse_context_str(ctx: &str) -> Option<u64> {
    let ctx = ctx.trim();
    if ctx.contains('>') {
        return None;
    }
    let mut num_str = String::new();
    for c in ctx.chars() {
        if c.is_ascii_digit() || c == '.' {
            num_str.push(c);
        } else if !num_str.is_empty() && (c == 'K' || c == 'k' || c == 'M' || c == 'm' || c.is_whitespace()) {
            break;
        }
    }
    let val: f64 = num_str.parse().ok()?;
    if ctx.contains('M') || ctx.contains('m') {
        Some((val * 1_000_000.0) as u64)
    } else if ctx.contains('K') || ctx.contains('k') {
        Some((val * 1_000.0) as u64)
    } else {
        Some(val as u64)
    }
}

/// Lenient scraper for context pricing tiers from the CommandCode GOAT documentation webpage.
pub(super) fn parse_goat_web_tiers(
    raw_html: &str,
) -> std::collections::HashMap<String, Vec<ContextPriceTier>> {
    let mut results = std::collections::HashMap::new();
    let mut pos = 0;
    while pos < raw_html.len() {
        let p_unescaped = raw_html[pos..].find("\"id\":\"").map(|p| (p, "\"id\":\"".len()));
        let p_escaped = raw_html[pos..].find(r#"\"id\":\""#).map(|p| (p, r#"\"id\":\""#.len()));
        let found = match (p_unescaped, p_escaped) {
            (Some((p1, len1)), Some((p2, len2))) => {
                if p1 <= p2 {
                    Some((pos + p1, len1))
                } else {
                    Some((pos + p2, len2))
                }
            }
            (Some((p1, len1)), None) => Some((pos + p1, len1)),
            (None, Some((p2, len2))) => Some((pos + p2, len2)),
            (None, None) => None,
        };
        let Some((id_match_start, prefix_len)) = found else {
            break;
        };
        let id_val_start = id_match_start + prefix_len;
        let Some(id_val_len) = raw_html[id_val_start..].find('"') else {
            break;
        };
        let model_id = raw_html[id_val_start..id_val_start + id_val_len].trim_end_matches('\\');
        let search_start = id_val_start + id_val_len;
        let search_window_end = std::cmp::min(raw_html.len(), search_start + 4000);
        let search_window = &raw_html[search_start..search_window_end];

        let t_unescaped = search_window.find("\"tiers\":[").map(|p| (p, "\"tiers\":".len(), false));
        let t_escaped = search_window.find(r#"\"tiers\":["#).map(|p| (p, r#"\"tiers\":"#.len(), true));
        let tiers_match = match (t_unescaped, t_escaped) {
            (Some((p1, len1, esc1)), Some((p2, len2, esc2))) => {
                if p1 <= p2 {
                    Some((search_start + p1 + len1, esc1))
                } else {
                    Some((search_start + p2 + len2, esc2))
                }
            }
            (Some((p1, len1, esc1)), None) => Some((search_start + p1 + len1, esc1)),
            (None, Some((p2, len2, esc2))) => Some((search_start + p2 + len2, esc2)),
            (None, None) => None,
        };

        if let Some((array_start, is_escaped)) = tiers_match {
            let mut depth = 0;
            let mut array_end = None;
            for (idx, b) in raw_html[array_start..search_window_end].bytes().enumerate() {
                if b == b'[' {
                    depth += 1;
                } else if b == b']' {
                    depth -= 1;
                    if depth == 0 {
                        array_end = Some(array_start + idx + 1);
                        break;
                    }
                }
            }
            if let Some(end) = array_end {
                let raw_json_slice = &raw_html[array_start..end];
                let json_str = if is_escaped {
                    raw_json_slice.replace(r#"\""#, "\"")
                } else {
                    raw_json_slice.to_string()
                };
                let cleaned = json_str.replace("$undefined", "null");
                if let Ok(Value::Array(items)) = serde_json::from_str(&cleaned) {
                    let mut tiers = Vec::new();
                    for item in items {
                        let Some(obj) = item.as_object() else {
                            continue;
                        };
                        let max_context = if let Some(s) = obj.get("context").and_then(Value::as_str) {
                            parse_context_str(s)
                        } else if let Some(n) = obj.get("context").and_then(Value::as_u64) {
                            Some(n)
                        } else {
                            obj.get("maxContext")
                                .or_else(|| obj.get("max_context"))
                                .or_else(|| obj.get("upTo"))
                                .and_then(Value::as_u64)
                        };

                        let rates = obj.get("rates").and_then(Value::as_object).unwrap_or(obj);
                        let input = rates
                            .get("input")
                            .or_else(|| rates.get("inputCost"))
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0);
                        let output = rates
                            .get("output")
                            .or_else(|| rates.get("outputCost"))
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0);
                        let cache_read = rates
                            .get("cacheRead")
                            .or_else(|| rates.get("cacheReadCost"))
                            .or_else(|| rates.get("cache_read"))
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0);
                        let cache_write = rates
                            .get("cacheWrite")
                            .or_else(|| rates.get("cacheWriteCost"))
                            .or_else(|| rates.get("cache_write"))
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0);
                        tiers.push(ContextPriceTier {
                            max_context,
                            input,
                            cache_read,
                            cache_write,
                            output,
                            off_peaks: Vec::new(),
                        });
                    }
                    if !tiers.is_empty() {
                        results.insert(model_id.to_string(), tiers);
                    }
                }
            }
        }
        pos = search_start + 1;
    }
    results
}

/// Canonical OpenCode Zen Free template id. Its model-list sync is the only one
/// that filters by upstream pricing, because a free provider must never import a
/// paid model just because it appears in the shared model list.
const OPENCODE_ZEN_FREE_TEMPLATE_ID: &str = "opencode-zen-free";

/// Whether a declared price field is present and exactly zero.
fn declared_price_is_zero(value: Option<&Value>) -> bool {
    matches!(value.and_then(Value::as_f64), Some(price) if price == 0.0)
}

/// Whether an optional cache price is absent or exactly zero.
fn declared_cache_price_is_free(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        value => declared_price_is_zero(value),
    }
}

/// Whether an object entry's real upstream `cost.text` shape proves the model is
/// free. Both input and output prices must be present and zero, and a present
/// `input.cache` must not declare a positive read or write price. Any missing or
/// malformed field, a non-object input/output/cache, or a positive price
/// excludes the entry.
fn zen_free_entry_is_free(object: &serde_json::Map<String, Value>) -> bool {
    let Some(text) = object.get("cost").and_then(|cost| cost.get("text")) else {
        return false;
    };
    let Some(input) = text.get("input").and_then(Value::as_object) else {
        return false;
    };
    let Some(output) = text.get("output").and_then(Value::as_object) else {
        return false;
    };
    if !declared_price_is_zero(input.get("price")) || !declared_price_is_zero(output.get("price")) {
        return false;
    }
    match input.get("cache") {
        None | Some(Value::Null) => true,
        Some(Value::Object(cache)) => {
            declared_cache_price_is_free(cache.get("read"))
                && declared_cache_price_is_free(cache.get("write"))
        }
        Some(_) => false,
    }
}

/// Derive the local alias of a newly imported free model: `zen-free-` followed
/// by the upstream id with a trailing `-free` removed.
fn zen_free_alias(identifier: &str) -> String {
    let base = identifier
        .strip_suffix("-free")
        .filter(|base| !base.is_empty())
        .unwrap_or(identifier);
    format!("zen-free-{base}")
}

/// Normalize an explicitly declared reasoning-effort value: `null` and an empty
/// array clear the set; an array of strings is trimmed, blank-dropped and
/// deduplicated in source order; any other shape is malformed.
fn normalize_declared_efforts(value: &Value) -> Result<Vec<String>, String> {
    match value {
        Value::Null => Ok(Vec::new()),
        Value::Array(items) => {
            let mut out: Vec<String> = Vec::with_capacity(items.len());
            for item in items {
                let text = item.as_str().ok_or_else(|| {
                    "a declared reasoning-effort field must be an array of strings".to_string()
                })?;
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if !out.iter().any(|existing| existing == trimmed) {
                    out.push(trimmed.to_string());
                }
            }
            Ok(out)
        }
        _ => Err(
            "a declared reasoning-effort field must be an array of strings or null".to_string(),
        ),
    }
}

/// The explicitly declared reasoning-effort set of an object entry, when the
/// entry carries one: `reasoningEfforts` wins over a coexisting
/// `reasoning_efforts`, and an absent field is `None` so the previous value is
/// preserved.
fn declared_reasoning_efforts(
    object: &serde_json::Map<String, Value>,
) -> Result<Option<Vec<String>>, String> {
    match object
        .get("reasoningEfforts")
        .or_else(|| object.get("reasoning_efforts"))
    {
        Some(value) => normalize_declared_efforts(value).map(Some),
        None => Ok(None),
    }
}

/// Parse one explicitly declared total-context field. `Ok(None)` is an explicit
/// JSON `null`, `Ok(Some(value))` a positive integer no larger than `u32::MAX`,
/// and any other JSON shape is malformed. The caller supplies the model id and
/// field name so the error names the exact declaration.
fn declared_context_value(
    value: &Value,
    identifier: &str,
    field: &str,
) -> Result<Option<u32>, String> {
    match value {
        Value::Null => Ok(None),
        Value::Number(number) => match number.as_u64() {
            Some(parsed) if parsed > 0 && parsed <= u32::MAX as u64 => Ok(Some(parsed as u32)),
            _ => Err(format!(
                "model '{identifier}' declares an invalid {field}: expected a positive integer no larger than {}",
                u32::MAX
            )),
        },
        _ => Err(format!(
            "model '{identifier}' declares an invalid {field}: expected a positive integer no larger than {} or null",
            u32::MAX
        )),
    }
}

/// The total-context declaration of one source entry, distinguishing absence
/// from an explicit `null`. Top-level `context_length` and nested `limit.context`
/// are both supported; when both are present they must agree, including `null`.
/// A missing/non-object `limit` parent, or an object without `context`, declares
/// nothing. Any declared malformed value or a disagreement is an error.
fn declared_context_window(
    object: &serde_json::Map<String, Value>,
    identifier: &str,
) -> Result<Option<Option<u32>>, String> {
    let top_level = object
        .get("context_length")
        .map(|value| declared_context_value(value, identifier, "context_length"))
        .transpose()?;
    let nested = match object.get("limit") {
        None | Some(Value::Null) => None,
        Some(Value::Object(limit)) => limit
            .get("context")
            .map(|value| declared_context_value(value, identifier, "limit.context"))
            .transpose()?,
        Some(_) => {
            return Err(format!(
                "model '{identifier}' declares an invalid limit: expected an object or null"
            ))
        }
    };
    match (top_level, nested) {
        (None, None) => Ok(None),
        (Some(value), None) | (None, Some(value)) => Ok(Some(value)),
        (Some(top), Some(nested)) if top == nested => Ok(Some(top)),
        (Some(top), Some(nested)) => Err(format!(
            "model '{identifier}' declares conflicting context windows: context_length is {} and limit.context is {}",
            top.map_or_else(|| "null".to_string(), |value| value.to_string()),
            nested.map_or_else(|| "null".to_string(), |value| value.to_string()),
        )),
    }
}

/// Whether a source object declares a total context window; called only after
/// the entry has passed the existing identifier, hidden, endpoint and duplicate
/// filters, so a rejected entry's malformed metadata never fails the sync.
fn resolve_source_context_window(
    object: &serde_json::Map<String, Value>,
    identifier: &str,
    previous: Option<&ProviderTemplateModel>,
) -> Result<Option<u32>, String> {
    Ok(match declared_context_window(object, identifier)? {
        Some(declared) => declared,
        None => previous.and_then(|model| model.context_window),
    })
}

/// The property of a source entry that marks it hidden from clients; only an
/// exact boolean `true` skips the entry.
fn source_entry_is_hidden(object: &serde_json::Map<String, Value>) -> bool {
    matches!(object.get("hidden"), Some(Value::Bool(true)))
}

/// Parse a model-list payload and merge it over the template's current models.
///
/// Accepted payload shapes are a `data` array, a `models` array, a root array
/// and string entries. An object entry's identifier is `id` (or `name` for the
/// `models` shape when `id` is absent) and its display name is the trimmed
/// source `name` completed with the identifier segment's uncovered remainder
/// (a blank source name falls back to the previously stored display name, and
/// a missing base transforms the identifier segment on its own). When
/// `supported_endpoints` is an array: Responses wins over Chat Completions,
/// which wins over Anthropic Messages; an array declaring none of those drops
/// the entry. A missing or non-array field keeps the entry with no protocol so
/// it inherits the template protocol. An object entry may also declare
/// `reasoningEfforts` (winning over `reasoning_efforts`): an array replaces the
/// set, `null`/`[]` clears it and an absent field preserves the previous value,
/// while any other declared shape is malformed. Existing models keep their local
/// `enabled` flag and any source-omitted display name/protocol; new models start
/// enabled. An entry whose `hidden` is exactly `true` is skipped.
/// Duplicate identifiers keep the first. A missing model array, an entry
/// without an identifier and an empty effective set are fatal.
pub(super) fn parse_model_list_source(
    raw: &str,
    previous: &ProviderTemplate,
) -> Result<Vec<ProviderTemplateModel>, String> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|error| format!("response is not valid JSON: {error}"))?;

    let (entries, allow_name_identifier) =
        if let Some(data) = value.get("data").and_then(Value::as_array) {
            (data, false)
        } else if let Some(models) = value.get("models").and_then(Value::as_array) {
            (models, true)
        } else if let Some(root) = value.as_array() {
            (root, false)
        } else {
            return Err("response is missing the model list".to_string());
        };

    let mut merged: Vec<ProviderTemplateModel> = Vec::with_capacity(entries.len());
    let restrict_to_free = previous.id == OPENCODE_ZEN_FREE_TEMPLATE_ID;
    for entry in entries {
        if let Some(raw_identifier) = entry.as_str() {
            if restrict_to_free {
                // A bare string carries no cost shape, so it can never prove the
                // model is free and is never imported.
                continue;
            }
            let identifier = raw_identifier.trim();
            if identifier.is_empty() {
                return Err(
                    "response contains a model entry without an identifier".to_string()
                );
            }
            if merged
                .iter()
                .any(|model| model.upstream_model == identifier)
            {
                continue;
            }
            let previous_model = previous
                .models
                .iter()
                .find(|model| model.upstream_model == identifier);
            let display_name =
                complete_model_display_name(previous_model.and_then(|model| model.display_name.as_deref()), identifier);
            merged.push(ProviderTemplateModel {
                upstream_model: identifier.to_string(),
                local_model: previous_model.and_then(|model| model.local_model.clone()),
                display_name,
                protocol: previous_model.and_then(|model| model.protocol),
                enabled: previous_model.map(|model| model.enabled).unwrap_or(true),
                currency: previous_model
                    .map(|model| model.currency)
                    .unwrap_or_default(),
                input: previous_model.map(|model| model.input).unwrap_or(0.0),
                cache_read: previous_model.map(|model| model.cache_read).unwrap_or(0.0),
                cache_write: previous_model.map(|model| model.cache_write).unwrap_or(0.0),
                output: previous_model.map(|model| model.output).unwrap_or(0.0),
                off_peaks: previous_model.map(|model| model.off_peaks.clone()).unwrap_or_default(),
                reasoning_efforts: previous_model.map(|model| model.reasoning_efforts.clone()).unwrap_or_default(),
                context_window: previous_model.and_then(|model| model.context_window),
                context_tiers: previous_model.map(|model| model.context_tiers.clone()).unwrap_or_default(),
            });
            continue;
        }

        let object = entry.as_object().ok_or_else(|| {
            "response contains a model entry without an identifier".to_string()
        })?;
        if source_entry_is_hidden(object) {
            continue;
        }
        if restrict_to_free && !zen_free_entry_is_free(object) {
            // Only an entry whose real upstream pricing proves it is free may
            // join the free template.
            continue;
        }
        let declared_efforts = declared_reasoning_efforts(object)?;
        let identifier = object
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .or_else(|| {
                if allow_name_identifier {
                    object
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                } else {
                    None
                }
            })
            .ok_or_else(|| "response contains a model entry without an identifier".to_string())?
            .to_string();

        let protocol = match object.get("supported_endpoints") {
            Some(Value::Array(endpoints)) => {
                let has = |needle: &str| {
                    endpoints
                        .iter()
                        .any(|endpoint| endpoint.as_str() == Some(needle))
                };
                if has("/responses") {
                    Some(UpstreamProtocol::Responses)
                } else if has("/chat/completions") {
                    Some(UpstreamProtocol::ChatCompletions)
                } else if has("/messages") || has("/v1/messages") {
                    Some(UpstreamProtocol::AnthropicMessages)
                } else {
                    continue;
                }
            }
            _ => None,
        };

        if merged
            .iter()
            .any(|model| model.upstream_model == identifier)
        {
            continue;
        }
        let previous_model = previous
            .models
            .iter()
            .find(|model| model.upstream_model == identifier);
        let local_model = match previous_model {
            Some(model) => model.local_model.clone(),
            None if restrict_to_free => {
                let candidate = zen_free_alias(&identifier);
                let collides = previous
                    .models
                    .iter()
                    .chain(merged.iter())
                    .any(|model| {
                        model.upstream_model != identifier
                            && model.local_model.as_deref() == Some(candidate.as_str())
                    });
                Some(if collides {
                    identifier.clone()
                } else {
                    candidate
                })
            }
            None => None,
        };
        let source_name = object
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty());
        let display_name = complete_model_display_name(
            source_name.or_else(|| previous_model.and_then(|model| model.display_name.as_deref())),
            &identifier,
        );
        let reasoning_efforts = match declared_efforts {
            Some(efforts) => efforts,
            None => previous_model
                .map(|model| model.reasoning_efforts.clone())
                .unwrap_or_default(),
        };
        let context_window =
            resolve_source_context_window(object, &identifier, previous_model)?;
        let ((input, cache_read, cache_write, output), source_declared_rates) =
            resolve_source_pricing_rates(object, previous_model);
        let (context_tiers, source_declared_tiers) =
            resolve_source_context_tiers(object, previous_model);
        let currency = if source_declared_rates || source_declared_tiers {
            Currency::Usd
        } else {
            previous_model
                .map(|model| model.currency)
                .unwrap_or_default()
        };
        merged.push(ProviderTemplateModel {
            upstream_model: identifier,
            local_model,
            display_name,
            protocol: protocol.or_else(|| previous_model.and_then(|model| model.protocol)),
            enabled: previous_model.map(|model| model.enabled).unwrap_or(true),
            currency,
            input,
            cache_read,
            cache_write,
            output,
            off_peaks: previous_model.map(|model| model.off_peaks.clone()).unwrap_or_default(),
            reasoning_efforts,
            context_window,
            context_tiers,
        });
    }

    if previous.sync_strategy == SyncStrategy::OpencodeGo {
        // A Go sync is declaration-aware: only an id the effective template
        // explicitly declares as Chat Completions, Responses or Anthropic
        // Messages — or one the source itself declares with a supported endpoint
        // — is compatible. An undeclared, metadata-less id is never guessed.
        let declared: Vec<(&str, UpstreamProtocol)> = previous
            .models
            .iter()
            .filter_map(|model| {
                model
                    .protocol
                    .map(|protocol| (model.upstream_model.as_str(), protocol))
            })
            .collect();
        let mut compatible: Vec<ProviderTemplateModel> = Vec::with_capacity(merged.len());
        for mut model in merged {
            if let Some((_, declared_protocol)) = declared
                .iter()
                .find(|(identifier, _)| *identifier == model.upstream_model)
            {
                model.protocol = Some(*declared_protocol);
                compatible.push(model);
            } else if model.protocol.is_some() {
                compatible.push(model);
            }
        }
        merged = compatible;
    }

    if merged.is_empty() {
        return Err("response carries an empty model set".to_string());
    }

    Ok(merged)
}

/// Canonical Qianfan Token Plan personal model-list URL. A Qianfan sync sends a
/// provider key only to this URL and the fixed metadata URL below.
const QIANFAN_TOKEN_PLAN_MODELS_URL: &str =
    "https://qianfan.baidubce.com/v2/tokenplan/personal/models";
/// Canonical Qianfan model metadata catalogue URL used for context and input
/// modalities, independent of the template's `models_url`.
const QIANFAN_MODEL_METADATA_URL: &str = "https://qianfan.baidubce.com/v2/models";
/// The only Qianfan model id always excluded from the synced plan membership,
/// even when its metadata is missing.
const QIANFAN_EXCLUDED_MODEL_ID: &str = "unlimited-ocr-2";

/// Whether a metadata entry may serve a plan model: an entry whose
/// `architecture.input_modalities` array exists must list `"text"`, while a
/// missing architecture or missing `input_modalities` keeps the model.
fn qianfan_metadata_accepts_text(entry: &Value) -> bool {
    match entry
        .get("architecture")
        .and_then(|architecture| architecture.get("input_modalities"))
        .and_then(Value::as_array)
    {
        Some(modalities) => modalities
            .iter()
            .any(|modality| modality.as_str() == Some("text")),
        None => true,
    }
}

/// Fetch a Qianfan Token Plan personal model list with a provider key and join
/// it against the fixed Qianfan metadata catalogue.
///
/// The template's `models_url` must equal the canonical plan URL, otherwise the
/// call fails before invoking `fetch` so the key is never sent elsewhere. The
/// closure is then called exactly twice — the plan URL and the metadata URL —
/// both with `Some(key)`. The plan list alone determines membership and order
/// (duplicate ids keep the first); metadata supplies `context_length` and the
/// text-input filter by exact id, never adding a model. `unlimited-ocr-2` is
/// always excluded and an empty effective list is an error. The returned body
/// is `{"data":[{"id":..., "context_length":...}]}` with `context_length`
/// omitted when undeclared. No error ever contains the key.
pub(in crate::ai_gateway) async fn fetch_qianfan_token_plan_models_with<F, Fut>(
    template: &ProviderTemplate,
    key: &str,
    mut fetch: F,
) -> Result<String, String>
where
    F: FnMut(String, Option<String>) -> Fut + Send,
    Fut: core::future::Future<Output = Result<String, String>> + Send,
{
    let declared_url = template.models_url.as_deref().map(str::trim).unwrap_or("");
    if declared_url != QIANFAN_TOKEN_PLAN_MODELS_URL {
        return Err(format!(
            "template '{}' must declare the canonical Qianfan Token Plan model-list URL {QIANFAN_TOKEN_PLAN_MODELS_URL} before a key can be sent",
            template.id
        ));
    }

    let plan_body = fetch(
        QIANFAN_TOKEN_PLAN_MODELS_URL.to_string(),
        Some(key.to_string()),
    )
    .await
    .map_err(|reason| format!("failed to fetch {QIANFAN_TOKEN_PLAN_MODELS_URL}: {reason}"))?;
    let metadata_body = fetch(
        QIANFAN_MODEL_METADATA_URL.to_string(),
        Some(key.to_string()),
    )
    .await
    .map_err(|reason| format!("failed to fetch {QIANFAN_MODEL_METADATA_URL}: {reason}"))?;

    let plan_value: Value = serde_json::from_str(&plan_body).map_err(|error| {
        format!("invalid payload from {QIANFAN_TOKEN_PLAN_MODELS_URL}: {error}")
    })?;
    let plan_entries = plan_value
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            format!("invalid payload from {QIANFAN_TOKEN_PLAN_MODELS_URL}: the data array is missing")
        })?;
    let mut plan_ids: Vec<String> = Vec::with_capacity(plan_entries.len());
    for entry in plan_entries {
        let identifier = entry
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|identifier| !identifier.is_empty())
            .ok_or_else(|| {
                format!(
                    "invalid payload from {QIANFAN_TOKEN_PLAN_MODELS_URL}: a model entry has no non-empty string id"
                )
            })?;
        if !plan_ids.iter().any(|existing| existing == identifier) {
            plan_ids.push(identifier.to_string());
        }
    }

    let metadata_value: Value = serde_json::from_str(&metadata_body)
        .map_err(|error| format!("invalid payload from {QIANFAN_MODEL_METADATA_URL}: {error}"))?;
    let metadata_entries = metadata_value
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            format!("invalid payload from {QIANFAN_MODEL_METADATA_URL}: the data array is missing")
        })?;

    let mut data: Vec<Value> = Vec::with_capacity(plan_ids.len());
    for identifier in plan_ids {
        if identifier == QIANFAN_EXCLUDED_MODEL_ID {
            continue;
        }
        let metadata = metadata_entries.iter().find(|entry| {
            entry.get("id").and_then(Value::as_str) == Some(identifier.as_str())
        });
        let mut context_length = None;
        if let Some(metadata) = metadata {
            if !qianfan_metadata_accepts_text(metadata) {
                continue;
            }
            context_length = metadata
                .get("context_length")
                .and_then(Value::as_u64)
                .filter(|value| *value > 0 && *value <= u32::MAX as u64);
        }
        let mut entry = serde_json::Map::new();
        entry.insert("id".to_string(), Value::String(identifier));
        if let Some(context_length) = context_length {
            entry.insert("context_length".to_string(), Value::from(context_length));
        }
        data.push(Value::Object(entry));
    }

    if data.is_empty() {
        return Err(format!(
            "the Qianfan Token Plan model list at {QIANFAN_TOKEN_PLAN_MODELS_URL} is empty after filtering"
        ));
    }

    serde_json::to_string(&serde_json::json!({ "data": data }))
        .map_err(|error| format!("failed to encode the Qianfan model list: {error}"))
}

/// Fetch a template's model list through an injectable request seam and, for the
/// built-in CommandCode plan templates, keep only the ordinary-list entries their
/// plan tier allows while enriching them from the official client catalog.
///
/// The ordinary list stays authoritative for membership, names and endpoints: a
/// second credential-free request reads the client view and only joins matching
/// declared efforts and pricing by exact upstream id, so a client-only entry never
/// adds a model. A plan template drops every ordinary entry that is absent from the
/// client catalog or declares a `minimumPlan` outside its cumulative tier, while
/// `Max` keeps them all. The seam returns the final ordinary-list JSON body. Any
/// client failure (request, unsupported `schemaVersion`, invalid `data`, missing or
/// duplicate id, malformed declared effort or a non-string `minimumPlan`) fails the
/// whole operation naming the client URL. Every other URL or template id is fetched
/// once as configured, without the client view or plan filtering.
pub(in crate::ai_gateway) async fn fetch_template_models_with<F, Fut>(
    template: &ProviderTemplate,
    mut fetch: F,
) -> Result<String, String>
where
    F: FnMut(String) -> Fut + Send,
    Fut: core::future::Future<Output = Result<String, String>> + Send,
{
    let url = template
        .models_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .ok_or_else(|| "template has no model-list URL configured".to_string())?
        .to_string();

    let Some(tier) = CommandCodePlanTier::from_template_id(template.id.trim())
        .filter(|_| url == COMMANDCODE_ORDINARY_URL)
    else {
        return fetch(url.clone())
            .await
            .map_err(|reason| format!("failed to fetch {url}: {reason}"));
    };

    let ordinary = fetch(COMMANDCODE_ORDINARY_URL.to_string())
        .await
        .map_err(|reason| format!("failed to fetch {COMMANDCODE_ORDINARY_URL}: {reason}"))?;
    let client = fetch(COMMANDCODE_CLIENT_URL.to_string())
        .await
        .map_err(|reason| format!("failed to fetch {COMMANDCODE_CLIENT_URL}: {reason}"))?;

    let has_context_tiers = client.contains("contextTiers");
    let needs_web_fallback = !has_context_tiers && client.contains("\"pricing\"");
    let web_tiers = if needs_web_fallback {
        match fetch(COMMANDCODE_GOAT_PLAN_URL.to_string()).await {
            Ok(html) => parse_goat_web_tiers(&html),
            Err(_) => std::collections::HashMap::new(),
        }
    } else {
        std::collections::HashMap::new()
    };

    join_commandcode_client_capabilities_with_web_fallback(&ordinary, &client, &web_tiers, tier)
}

/// The client-catalog failure message, always naming the client URL.
fn commandcode_client_error(reason: impl std::fmt::Display) -> String {
    format!("failed to parse {COMMANDCODE_CLIENT_URL}: {reason}")
}

/// A mutable reference to the model-entry array of an accepted source shape:
/// `data`, `models`, or the root array.
fn model_entries_mut(value: &mut Value) -> Option<&mut Vec<Value>> {
    match value {
        Value::Array(entries) => Some(entries),
        Value::Object(map) => {
            if map.get("data").is_some_and(Value::is_array) {
                map.get_mut("data").and_then(Value::as_array_mut)
            } else if map.get("models").is_some_and(Value::is_array) {
                map.get_mut("models").and_then(Value::as_array_mut)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Enrich an unfiltered ordinary CommandCode model list with the official client
/// catalog's declared reasoning efforts and pricing, joined by exact upstream id.
#[allow(dead_code)]
fn join_commandcode_client_capabilities(
    ordinary: &str,
    client: &str,
) -> Result<String, String> {
    join_commandcode_client_capabilities_with_web_fallback(
        ordinary,
        client,
        &std::collections::HashMap::new(),
        CommandCodePlanTier::Max,
    )
}

fn join_commandcode_client_capabilities_with_web_fallback(
    ordinary: &str,
    client: &str,
    web_tiers: &std::collections::HashMap<String, Vec<ContextPriceTier>>,
    tier: CommandCodePlanTier,
) -> Result<String, String> {
    let client_value: Value = serde_json::from_str(client)
        .map_err(|error| commandcode_client_error(format!("not valid JSON: {error}")))?;
    if client_value.get("schemaVersion").and_then(Value::as_u64) != Some(1) {
        return Err(commandcode_client_error("unsupported catalog schemaVersion"));
    }
    let client_entries = client_value
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| commandcode_client_error("the catalog is missing its model data array"))?;

    let mut declared: Vec<(String, Option<Vec<String>>, Option<Value>, Option<String>)> =
        Vec::with_capacity(client_entries.len());
    for entry in client_entries {
        let object = entry
            .as_object()
            .ok_or_else(|| commandcode_client_error("the catalog contains a non-object entry"))?;
        let id = object
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| commandcode_client_error("the catalog contains an entry without an id"))?
            .to_string();
        if declared.iter().any(|(existing, ..)| existing == &id) {
            return Err(commandcode_client_error(format!(
                "the catalog declares the duplicate id {id}"
            )));
        }
        let efforts = declared_reasoning_efforts(object)
            .map_err(commandcode_client_error)?
            .map(|efforts| {
                efforts
                    .into_iter()
                    .filter(|effort| COMMANDCODE_PROVIDER_API_EFFORTS.contains(&effort.as_str()))
                    .collect::<Vec<String>>()
            });
        let pricing = object.get("pricing").cloned();
        let minimum_plan = match object.get("minimumPlan") {
            None | Some(Value::Null) => None,
            Some(Value::String(plan)) => Some(plan.trim())
                .filter(|plan| !plan.is_empty())
                .map(str::to_string),
            Some(_) => {
                return Err(commandcode_client_error(format!(
                    "the catalog entry {id} declares a non-string minimumPlan"
                )))
            }
        };
        declared.push((id, efforts, pricing, minimum_plan));
    }

    let mut ordinary_value: Value = serde_json::from_str(ordinary)
        .map_err(|error| format!("response is not valid JSON: {error}"))?;
    let entries = model_entries_mut(&mut ordinary_value)
        .ok_or_else(|| "response is missing the model list".to_string())?;

    let mut kept: Vec<Value> = Vec::with_capacity(entries.len());
    for mut entry in entries.drain(..) {
        let Some(object) = entry.as_object_mut() else {
            // A non-object entry carries no id to join or tier-filter on, so only
            // the unfiltered plan keeps it.
            if tier == CommandCodePlanTier::Max {
                kept.push(entry);
            }
            continue;
        };
        let identifier = object
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .or_else(|| {
                object
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
            })
            .map(str::to_string);
        let matched = identifier
            .as_deref()
            .and_then(|identifier| declared.iter().find(|(id, ..)| id == identifier));
        if !tier.includes(matched.and_then(|(.., minimum_plan)| minimum_plan.as_deref())) {
            continue;
        }
        let Some(identifier) = identifier else {
            kept.push(entry);
            continue;
        };
        let mut entry_pricing = None;
        if let Some((_, efforts, pricing, _)) = matched {
            if let Some(efforts) = efforts {
                object.insert(
                    "reasoningEfforts".to_string(),
                    Value::Array(efforts.iter().cloned().map(Value::String).collect()),
                );
            }
            if let Some(pricing) = pricing {
                entry_pricing = Some(pricing.clone());
            }
        }
        if let Some(web_tiers_for_model) = web_tiers.get(&identifier) {
            let needs_fallback = match &entry_pricing {
                None => true,
                Some(p) => !p
                    .get("contextTiers")
                    .and_then(Value::as_array)
                    .map_or(false, |arr| !arr.is_empty()),
            };
            if needs_fallback {
                let serialized_tiers =
                    serde_json::to_value(web_tiers_for_model).unwrap_or(Value::Null);
                if let Some(Value::Object(ref mut p_map)) = entry_pricing {
                    p_map.insert("contextTiers".to_string(), serialized_tiers);
                } else {
                    let mut p_map = serde_json::Map::new();
                    p_map.insert("contextTiers".to_string(), serialized_tiers);
                    entry_pricing = Some(Value::Object(p_map));
                }
            }
        }
        if let Some(pricing) = entry_pricing {
            object.insert("pricing".to_string(), pricing);
        }
        kept.push(entry);
    }
    *entries = kept;

    serde_json::to_string(&ordinary_value)
        .map_err(|error| format!("failed to encode the enriched model list: {error}"))
}

/// Build a template model-list client for the current global proxy generation.
/// The policy stays the existing 15-second timeout with the default redirect
/// handling; transport is resolved anew for every model-list operation.
pub(in crate::ai_gateway) fn template_models_client() -> Result<reqwest::Client, String> {
    let builder = reqwest::Client::builder().timeout(Duration::from_secs(15));
    crate::proxy::apply_current_proxy_to_builder(builder)?
        .build()
        .map_err(|error| format!("failed to prepare a model-list request: {error}"))
}

/// Fetch one template model-list URL through `client`, attaching an
/// `Authorization: Bearer <token>` header only when a token is supplied. A
/// non-2xx status, timeout and network error return an actionable error naming
/// the URL and reason; the token never appears in an error.
pub(in crate::ai_gateway) async fn fetch_template_models_url(
    client: &reqwest::Client,
    url: &str,
    token: Option<&str>,
) -> Result<String, String> {
    let mut request = client.get(url);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request
        .send()
        .await
        .map_err(|error| error.to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("HTTP {status}"));
    }
    response.text().await.map_err(|error| error.to_string())
}

/// Fetch a template's model list from its configured `models_url` through
/// `reqwest` with a 15-second timeout and no credentials, delegating the
/// CommandCode client-catalog join to [`fetch_template_models_with`]. A blank
/// URL, non-2xx status, timeout and network error return an actionable error
/// naming the URL and the reason.
pub(in crate::ai_gateway) async fn fetch_template_models(
    template: &ProviderTemplate,
) -> Result<String, String> {
    let client = template_models_client()?;
    fetch_template_models_with(template, move |url| {
        let client = client.clone();
        async move { fetch_template_models_url(&client, &url, None).await }
    })
    .await
}

#[cfg(test)]
mod proxy_switch_named {
    #[tokio::test]
    async fn gateway_template_models_proxy_switch() {
        use crate::ai_gateway::types_config::ProviderTemplate;
        use crate::proxy::test_support::{HttpProxyRecorder, SERIAL_GUARD};
        let _g = SERIAL_GUARD.lock().unwrap_or_else(|e| e.into_inner());
        let proxy_a = HttpProxyRecorder::new("[]").await;
        let proxy_b = HttpProxyRecorder::new("[]").await;
        fn port_of(url: &str) -> u16 {
            url.trim_start_matches("http://").split(':').nth(1).unwrap().parse().unwrap()
        }
        let manager = crate::proxy::PROXY_MANAGER.get_or_init(|| std::sync::Arc::new(crate::proxy::ProxyManager::new()));
        manager.publish(manager.prepare(Some(crate::config::ProxyConfig {
            proxy_enabled: true,
            proxy_type: "http".to_string(),
            proxy_host: "127.0.0.1".to_string(),
            proxy_port: port_of(&proxy_a.url()),
            proxy_username: None,
            proxy_password: None,
            check_interval: 15,
        })).unwrap());

        let template = ProviderTemplate {
            id: "t".to_string(),
            name: "T".to_string(),
            description: String::new(),
            base_url: String::new(),
            protocol: crate::ai_gateway::UpstreamProtocol::ChatCompletions,
            sync_strategy: Default::default(),
            quota_strategy: Default::default(),
            error_strategy: Default::default(),
            transport_strategy: Default::default(),
            icon: None,
            source: String::new(),
            models_url: Some("http://template.example.test/models".to_string()),
            models: vec![],
        };
        let _ = super::fetch_template_models(&template).await;
        assert_eq!(proxy_a.targets(), vec!["http://template.example.test/models".to_string()]);

        manager.publish(manager.prepare(Some(crate::config::ProxyConfig {
            proxy_enabled: true,
            proxy_type: "http".to_string(),
            proxy_host: "127.0.0.1".to_string(),
            proxy_port: port_of(&proxy_b.url()),
            proxy_username: None,
            proxy_password: None,
            check_interval: 15,
        })).unwrap());

        let _ = super::fetch_template_models(&template).await;
        assert_eq!(proxy_b.targets(), vec!["http://template.example.test/models".to_string()]);
    }
}
