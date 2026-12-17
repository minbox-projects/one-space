//! Behavior tests for the version-gated one-time legacy migration.
//!
//! Every fixture is built from raw JSON (configuration) or raw SQL (usage
//! database) so this module compiles against both the current API and the
//! cleaned API, and fails behaviorally — never because a future symbol is
//! missing. The configuration is read through [`super::super::storage::read_config`],
//! the only public read boundary, and on-disk shapes are inspected as
//! `serde_json::Value` plus raw bytes.

use super::{config_path, isolated_temp_home, make_temp_dir};
use crate::ai_gateway::migration::USAGE_DB_VERSION;
use crate::ai_gateway::storage::read_config;
use crate::ai_gateway::{
    clear_usage_clock_for_test, set_usage_clock_for_test, Currency, LogFilter, ModelPrice,
    TimeRange, UsageLogStore,
};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Barrier;

const PROVIDER_RUNTIME_KEYS: [&str; 5] = [
    "auto_disabled",
    "disabled_reason",
    "disabled_at",
    "consecutive_failures",
    "last_error_at",
];

fn write_encrypted_config(value: &Value) {
    let password = crate::crypto::get_or_init_master_password().expect("master password");
    let encrypted = crate::crypto::encrypt(&value.to_string(), &password).expect("encrypt");
    fs::write(config_path().expect("config path"), encrypted).expect("write config");
}

fn raw_config_bytes() -> Vec<u8> {
    fs::read(config_path().expect("config path")).expect("read config bytes")
}

fn decrypted_config_json() -> Value {
    let password = crate::crypto::get_or_init_master_password().expect("master password");
    let raw = fs::read_to_string(config_path().expect("config path")).expect("read config");
    let decrypted = crate::crypto::decrypt(raw.trim(), &password).expect("decrypt");
    serde_json::from_str(&decrypted).expect("config json")
}

/// An encrypted configuration without a schema version that mixes an
/// unreachable global price row, a reachable global price row, a scoped
/// duplicate, a singular `off_peak` window and provider runtime fields.
fn legacy_config_fixture() -> Value {
    json!({
        "enabled": true,
        "providers": [
            {
                "id": "p",
                "name": "Provider P",
                "base_url": "https://p.example.com/v1",
                "api_key": "sk-p",
                "default_model": "remote-default",
                "protocol": "chat_completions",
                "auto_disabled": true,
                "disabled_reason": "legacy provider health",
                "disabled_at": 5,
                "consecutive_failures": 2,
                "last_error_at": 9,
                "mappings": [
                    {"local_model": "local-a", "upstream_model": "remote-a", "enabled": true}
                ]
            },
            {
                "id": "q",
                "name": "Provider Q",
                "base_url": "https://q.example.com/v1",
                "api_key": "sk-q",
                "protocol": "chat_completions",
                "mappings": [
                    {"local_model": "local-q", "upstream_model": "remote-q", "enabled": true}
                ]
            }
        ],
        "model_prices": [
            {"upstream_model": "remote-a", "input": 1.0},
            {"upstream_model": "remote-default", "input": 2.0},
            {"upstream_model": "unreachable-model", "input": 3.0},
            {"provider_id": "p", "upstream_model": "remote-a", "input": 9.0},
            {"provider_id": "ghost", "upstream_model": "remote-a", "input": 5.0},
            {"provider_id": "p", "upstream_model": "unreachable", "input": 5.0},
            {
                "provider_id": "q",
                "upstream_model": "remote-q",
                "input": 4.0,
                "off_peak": {
                    "start_time": "00:30",
                    "end_time": "08:30",
                    "input": 1.0,
                    "cache_read": 0.5,
                    "cache_write": 1.0,
                    "output": 2.0,
                    "days": [1, 2, 3]
                }
            },
            {"provider_id": "q", "upstream_model": "remote-q", "input": 5.0}
        ]
    })
}

/// The former per-read normalization result for price rows: global rows migrate
/// into every reaching provider, unmatched/orphan/unreachable rows are dropped
/// and scoped duplicates keep the first occurrence.
fn assert_price_scoping(config: &crate::ai_gateway::GatewayConfig) {
    assert!(
        config.model_prices.iter().all(|row| row.provider_id.is_some()),
        "every row must be provider-scoped: {:?}",
        config.model_prices
    );
    assert!(
        config
            .model_prices
            .iter()
            .all(|row| row.provider_id.as_deref() != Some("ghost")),
        "a row for a nonexistent provider must be dropped"
    );
    assert!(
        config
            .model_prices
            .iter()
            .all(|row| row.upstream_model != "unreachable-model"),
        "an unmatched global row must be deleted"
    );
    assert!(
        config.model_prices.iter().all(|row| {
            !(row.provider_id.as_deref() == Some("p") && row.upstream_model == "unreachable")
        }),
        "a row unreachable from its provider must be dropped"
    );

    let p_rows: Vec<&ModelPrice> = config
        .model_prices
        .iter()
        .filter(|row| row.provider_id.as_deref() == Some("p"))
        .collect();
    assert_eq!(
        p_rows.len(),
        2,
        "P must hold remote-a and the migrated remote-default: {p_rows:?}"
    );
    let p_remote_a = p_rows
        .iter()
        .find(|row| row.upstream_model == "remote-a")
        .expect("P keeps its scoped remote-a row");
    assert_eq!(
        p_remote_a.input, 9.0,
        "the pre-existing scoped row must not be overwritten or duplicated"
    );
    let p_default = p_rows
        .iter()
        .find(|row| row.upstream_model == "remote-default")
        .expect("the global default-model row must migrate to P");
    assert_eq!(p_default.input, 2.0);

    let q_rows: Vec<&ModelPrice> = config
        .model_prices
        .iter()
        .filter(|row| row.provider_id.as_deref() == Some("q"))
        .collect();
    assert_eq!(
        q_rows.len(),
        1,
        "Q's duplicate rows must collapse to one: {q_rows:?}"
    );
    let q_row = q_rows[0];
    assert_eq!(q_row.upstream_model, "remote-q");
    assert_eq!(q_row.input, 4.0, "deduplication keeps the first row");
}

/// The in-memory migration result also carries the singular `off_peak` window
/// forward as the first `off_peaks` entry.
fn assert_migrated_in_memory(config: &crate::ai_gateway::GatewayConfig) {
    assert_price_scoping(config);
    let q_row = config
        .model_prices
        .iter()
        .find(|row| row.provider_id.as_deref() == Some("q"))
        .expect("Q's scoped row");
    assert_eq!(
        q_row.off_peaks.len(),
        1,
        "a singular off_peak window must become the first off_peaks entry"
    );
    assert_eq!(q_row.off_peaks[0].start_time, "00:30");
    assert_eq!(q_row.off_peaks[0].end_time, "08:30");
    assert_eq!(q_row.off_peaks[0].days, Some(vec![1, 2, 3]));
}

fn assert_on_disk_migrated(on_disk: &Value) {
    let version = on_disk
        .get("schema_version")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| panic!("the migrated config must carry a schema_version: {on_disk}"));
    assert!(version >= 1, "the schema version must be a positive number");

    let rows = on_disk["model_prices"]
        .as_array()
        .unwrap_or_else(|| panic!("model_prices must be an array: {on_disk}"));
    assert!(!rows.is_empty(), "the migrated config must keep its price rows");
    for row in rows {
        assert!(
            row["provider_id"].as_str().is_some(),
            "every persisted row must be provider-scoped: {row}"
        );
        assert!(
            row.get("off_peak").is_none(),
            "the singular off_peak key must be gone: {row}"
        );
    }
    let q_row = rows
        .iter()
        .find(|row| row["provider_id"] == "q")
        .expect("Q's scoped row must be persisted");
    assert_eq!(
        q_row["off_peaks"].as_array().map(Vec::len),
        Some(1),
        "the singular window must be persisted as off_peaks: {q_row}"
    );

    for provider in on_disk["providers"].as_array().expect("providers array") {
        for key in PROVIDER_RUNTIME_KEYS {
            assert!(
                provider.get(key).is_none(),
                "provider-level key {key} must be gone: {provider}"
            );
        }
    }
}

/// AC-004: the in-memory value after reading a legacy configuration equals the
/// former per-read normalization result (provider-scoped rows, dedup, singular
/// window converted into `off_peaks`).
#[test]
fn legacy_config_read_migrates_in_memory_values() {
    let _home = isolated_temp_home("migration-legacy-in-memory");
    write_encrypted_config(&legacy_config_fixture());

    let migrated = read_config().expect("legacy config must stay readable");
    assert_migrated_in_memory(&migrated);

    let second = read_config().expect("second read");
    assert_eq!(
        serde_json::to_value(&second).expect("second config"),
        serde_json::to_value(&migrated).expect("first config"),
        "a second read must be value-equivalent"
    );
}

/// AC-001 / AC-002: the first read of a legacy configuration atomically
/// rewrites the file at the current schema version with provider-scoped
/// deduplicated rows, `off_peaks` and no singular field; a second read writes
/// nothing.
#[test]
fn legacy_config_read_persists_current_version() {
    let _home = isolated_temp_home("migration-legacy-persist");
    write_encrypted_config(&legacy_config_fixture());
    let legacy_bytes = raw_config_bytes();

    let _migrated = read_config().expect("legacy config must stay readable");

    let bytes_after_first_read = raw_config_bytes();
    assert_ne!(
        bytes_after_first_read, legacy_bytes,
        "the first read of a legacy config must persist the migrated bytes"
    );
    assert_on_disk_migrated(&decrypted_config_json());

    let stable_bytes = raw_config_bytes();
    let _second = read_config().expect("second read");
    assert_eq!(
        raw_config_bytes(),
        stable_bytes,
        "a second read must not write again"
    );
}

/// AC-008 / REQ-004: the rewritten on-disk configuration no longer carries any
/// provider-level runtime key.
#[test]
fn legacy_config_read_drops_provider_runtime_keys() {
    let _home = isolated_temp_home("migration-legacy-provider-keys");
    write_encrypted_config(&legacy_config_fixture());

    let _migrated = read_config().expect("legacy config must stay readable");

    let on_disk = decrypted_config_json();
    for provider in on_disk["providers"].as_array().expect("providers array") {
        for key in PROVIDER_RUNTIME_KEYS {
            assert!(
                provider.get(key).is_none(),
                "provider-level key {key} must be gone after the rewrite: {provider}"
            );
        }
    }
}

/// AC-002: a configuration already at the current schema version is read with
/// no migration write and unchanged bytes.
#[test]
fn current_version_config_read_is_side_effect_free() {
    let _home = isolated_temp_home("migration-current-version");
    let current = json!({
        "schema_version": crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION,
        "enabled": true,
        "providers": [{
            "id": "p",
            "name": "Provider P",
            "base_url": "https://p.example.com/v1",
            "api_key": "sk-p",
            "protocol": "chat_completions",
            "mappings": [
                {"local_model": "local-a", "upstream_model": "remote-a", "enabled": true}
            ]
        }],
        "model_prices": [
            {"provider_id": "p", "upstream_model": "remote-a", "input": 1.0}
        ]
    });
    write_encrypted_config(&current);
    let before = raw_config_bytes();

    let loaded = read_config().expect("current config must stay readable");
    assert_eq!(loaded.providers.len(), 1);
    assert_eq!(loaded.model_prices.len(), 1);
    assert_eq!(
        raw_config_bytes(),
        before,
        "reading a current-version config must not write"
    );
}

/// A read-only permissions guard that restores write access before the temp
/// home is removed, even when an assertion panics.
#[cfg(unix)]
struct RestoreDirPermissions(PathBuf);

#[cfg(unix)]
impl Drop for RestoreDirPermissions {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
    }
}

/// AC-003: when the configuration rewrite cannot complete (temporarily
/// read-only directory) the read still returns the migrated value, the on-disk
/// file keeps its previous bytes and a later read completes the migration.
#[cfg(unix)]
#[test]
fn failed_rewrite_is_retried_and_completed_by_a_later_read() {
    use std::os::unix::fs::PermissionsExt;

    let _home = isolated_temp_home("migration-readonly-retry");
    write_encrypted_config(&legacy_config_fixture());
    let legacy_bytes = raw_config_bytes();

    // The rewrite writes `ai_gateway.tmp` inside the application directory, not
    // the temp-home root: making the ancestor read-only would not block it.
    let dir = crate::config::get_app_dir().expect("app dir");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500))
        .expect("make the app directory read-only");
    let _restore = RestoreDirPermissions(dir.clone());

    let migrated = read_config().expect("the read must still return the migrated value");
    assert_price_scoping(&migrated);
    assert_eq!(
        raw_config_bytes(),
        legacy_bytes,
        "a failed rewrite must leave the previous complete bytes on disk"
    );

    // Restore write access; the next read must complete the migration.
    drop(_restore);
    let completed = read_config().expect("the retry read must succeed");
    assert_price_scoping(&completed);
    let on_disk = decrypted_config_json();
    assert!(
        on_disk.get("schema_version").and_then(Value::as_u64).is_some(),
        "the retried read must persist the migrated config: {on_disk}"
    );
    assert_on_disk_migrated(&on_disk);
}

/// An encrypted configuration without a schema version whose data is already in
/// the current shape: a provider with an enabled mapping and a provider-scoped
/// price row carrying a non-empty `off_peaks` list, with no singular `off_peak`
/// key and no provider-level runtime keys. Nothing here needs a transformation,
/// yet the read must still advance the version checkpoint once.
fn versionless_current_shape_fixture() -> Value {
    json!({
        "enabled": true,
        "providers": [
            {
                "id": "p",
                "name": "Provider P",
                "base_url": "https://p.example.com/v1",
                "api_key": "sk-p",
                "protocol": "chat_completions",
                "mappings": [
                    {"local_model": "local-a", "upstream_model": "remote-a", "enabled": true}
                ]
            }
        ],
        "model_prices": [
            {
                "provider_id": "p",
                "upstream_model": "remote-a",
                "currency": "USD",
                "input": 1.5,
                "cache_read": 0.25,
                "cache_write": 0.5,
                "output": 3.0,
                "off_peaks": [
                    {
                        "start_time": "00:00",
                        "end_time": "08:00",
                        "input": 0.75,
                        "cache_read": 0.1,
                        "cache_write": 0.2,
                        "output": 1.5,
                        "days": [1, 2, 3]
                    }
                ]
            }
        ]
    })
}

/// Boundary: a configuration without a schema version whose data is already in
/// the current shape migrates idempotently and changes no value. The first read
/// must stamp the current schema version on disk even though the migration had
/// nothing to rewrite, and the second read must write nothing.
#[test]
fn versionless_config_already_in_new_shape_is_stamped_once() {
    let _home = isolated_temp_home("migration-versionless-current-shape");
    let fixture = versionless_current_shape_fixture();
    write_encrypted_config(&fixture);

    let loaded = read_config().expect("the version-less config must stay readable");

    // The first read must persist the current schema version even though every
    // value already matches the new shape.
    let first_on_disk = decrypted_config_json();
    assert_eq!(
        first_on_disk.get("schema_version").and_then(Value::as_u64),
        Some(u64::from(crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION)),
        "the first read must stamp the version-less configuration: {first_on_disk}"
    );

    // In-memory value: the current version with unchanged providers and prices.
    assert_eq!(
        loaded.schema_version,
        crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION,
        "the in-memory config must carry the current schema version"
    );
    let loaded_ids: Vec<&str> = loaded.providers.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(loaded_ids, vec!["p"], "the provider set must be unchanged");
    assert!(
        loaded.providers[0].mappings[0].enabled,
        "the enabled mapping must be preserved"
    );
    let expected_prices: Vec<ModelPrice> =
        serde_json::from_value(fixture["model_prices"].clone()).expect("expected price rows");
    assert_eq!(
        loaded.model_prices, expected_prices,
        "the price rows must be unchanged by the stamping read"
    );

    // On-disk value: only the version checkpoint advanced; provider ids and
    // every price row (including `off_peaks`) are untouched.
    let fixture_ids: Vec<&str> = fixture["providers"]
        .as_array()
        .expect("fixture providers")
        .iter()
        .map(|provider| provider["id"].as_str().expect("fixture provider id"))
        .collect();
    let on_disk_ids: Vec<&str> = first_on_disk["providers"]
        .as_array()
        .expect("on-disk providers")
        .iter()
        .map(|provider| provider["id"].as_str().expect("on-disk provider id"))
        .collect();
    assert_eq!(on_disk_ids, fixture_ids, "the provider ids must be preserved");
    assert_eq!(
        first_on_disk["model_prices"], fixture["model_prices"],
        "the persisted price rows must be value-identical: {first_on_disk}"
    );
    for row in first_on_disk["model_prices"].as_array().expect("on-disk rows") {
        assert!(
            row.get("off_peak").is_none(),
            "no singular off_peak key may be introduced: {row}"
        );
        assert_eq!(
            row["off_peaks"].as_array().map(Vec::len),
            Some(1),
            "the off_peaks list must be preserved: {row}"
        );
    }

    // Idempotent: the second read writes nothing.
    let stable_bytes = raw_config_bytes();
    let _second = read_config().expect("the second read must succeed");
    assert_eq!(
        raw_config_bytes(),
        stable_bytes,
        "a second read must not write again"
    );
}

/// Counterexample (REQ-001 / AC-004): a single global price row whose upstream
/// model is reachable by two providers must be copied to BOTH providers — never
/// dropped, never assigned to only one — and the global row must disappear. The
/// two providers reach the same model through different rules: P through a
/// mapping, Q through its `default_model`. The expected values are independent
/// of each other so an "assigned to one provider only" regression fails both the
/// count and the per-provider assertions.
#[test]
fn legacy_global_row_reachable_by_two_providers_is_copied_to_both() {
    let _home = isolated_temp_home("migration-multi-provider-copy");
    let fixture = json!({
        "enabled": true,
        "providers": [
            {
                "id": "p",
                "name": "Provider P",
                "base_url": "https://p.example.com/v1",
                "api_key": "sk-p",
                "protocol": "chat_completions",
                "mappings": [
                    {"local_model": "local-shared", "upstream_model": "shared-model", "enabled": true}
                ]
            },
            {
                "id": "q",
                "name": "Provider Q",
                "base_url": "https://q.example.com/v1",
                "api_key": "sk-q",
                "protocol": "chat_completions",
                "default_model": "shared-model",
                "mappings": [
                    {"local_model": "local-other", "upstream_model": "other-model", "enabled": true}
                ]
            }
        ],
        "model_prices": [
            {"upstream_model": "shared-model", "input": 1.25, "output": 2.5}
        ]
    });
    write_encrypted_config(&fixture);

    let migrated = read_config().expect("the legacy config must stay readable");

    assert_eq!(
        migrated.model_prices.len(),
        2,
        "the global row must become exactly one scoped row per reaching provider: {:?}",
        migrated.model_prices
    );
    assert!(
        migrated
            .model_prices
            .iter()
            .all(|row| row.provider_id.is_some()),
        "the global row must be gone and every row provider-scoped: {:?}",
        migrated.model_prices
    );
    for provider_id in ["p", "q"] {
        let row = migrated
            .model_prices
            .iter()
            .find(|row| row.provider_id.as_deref() == Some(provider_id))
            .unwrap_or_else(|| panic!("provider {provider_id} must receive the migrated row"));
        assert_eq!(row.upstream_model, "shared-model");
        assert_eq!(row.input, 1.25, "the copied row keeps its input tier");
        assert_eq!(row.output, 2.5, "the copied row keeps its output tier");
    }

    // The rewrite must persist both scoped rows at the current version and no
    // global row.
    let on_disk = decrypted_config_json();
    assert_eq!(
        on_disk.get("schema_version").and_then(Value::as_u64),
        Some(u64::from(crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION)),
        "the migrated config must be persisted at the current version: {on_disk}"
    );
    let rows = on_disk["model_prices"]
        .as_array()
        .unwrap_or_else(|| panic!("on-disk model_prices must be an array: {on_disk}"));
    assert_eq!(rows.len(), 2, "both scoped rows must be persisted: {on_disk}");
    for row in rows {
        let provider_id = row["provider_id"]
            .as_str()
            .unwrap_or_else(|| panic!("every on-disk row must be provider-scoped: {row}"));
        assert!(
            provider_id == "p" || provider_id == "q",
            "unexpected provider id {provider_id}: {row}"
        );
        assert_eq!(row["upstream_model"], "shared-model");
        assert_eq!(row["input"], 1.25);
        assert_eq!(row["output"], 2.5);
    }
}

/// Counterexample (REQ-001 / AC-004): a legacy price row carrying an explicit
/// JSON `null` provider id must deserialize and migrate as a global row; the
/// whole parse must never fail. The reachable null row is scoped to its provider
/// and the unreachable null row is dropped by the normal reachability rule. A
/// regression that narrowed null-tolerance, or mistook `null` for a scoped
/// provider, would either error the read or leave P without its row.
#[test]
fn legacy_null_provider_id_deserializes_and_migrates_as_global() {
    let _home = isolated_temp_home("migration-null-provider-id");
    let fixture = json!({
        "enabled": true,
        "providers": [
            {
                "id": "p",
                "name": "Provider P",
                "base_url": "https://p.example.com/v1",
                "api_key": "sk-p",
                "protocol": "chat_completions",
                "mappings": [
                    {"local_model": "local-null", "upstream_model": "remote-null", "enabled": true}
                ]
            }
        ],
        "model_prices": [
            {"provider_id": null, "upstream_model": "remote-null", "input": 3.0},
            {"provider_id": null, "upstream_model": "remote-orphan", "input": 7.0}
        ]
    });
    write_encrypted_config(&fixture);

    let migrated = read_config().expect("a null provider_id must never fail the whole parse");

    assert_eq!(
        migrated.model_prices.len(),
        1,
        "only the reachable null row survives, scoped to P: {:?}",
        migrated.model_prices
    );
    let row = &migrated.model_prices[0];
    assert_eq!(row.provider_id.as_deref(), Some("p"));
    assert_eq!(row.upstream_model, "remote-null");
    assert_eq!(row.input, 3.0);

    // The reachable null row is persisted scoped; the unreachable one is gone.
    let on_disk = decrypted_config_json();
    let rows = on_disk["model_prices"]
        .as_array()
        .unwrap_or_else(|| panic!("on-disk model_prices must be an array: {on_disk}"));
    assert_eq!(rows.len(), 1, "only the scoped row may persist: {on_disk}");
    assert_eq!(rows[0]["provider_id"], "p");
    assert_eq!(rows[0]["upstream_model"], "remote-null");
    assert_eq!(rows[0]["input"], 3.0);
}

/// Boundary: a configuration at a future/unknown schema version (here `99`) is
/// read as-is. There is no downgrade, no rewrite and no deletion: values are
/// preserved in memory — including a global price row the current migration
/// would otherwise scope — and the raw file bytes stay byte-identical after the
/// read. A regression that treated any non-current version as migratable would
/// rewrite the bytes and scope the row.
#[test]
fn future_schema_version_config_is_read_without_downgrade_or_rewrite() {
    let _home = isolated_temp_home("migration-future-version");
    let fixture = json!({
        "schema_version": 99,
        "enabled": true,
        "providers": [
            {
                "id": "p",
                "name": "Provider P",
                "base_url": "https://p.example.com/v1",
                "api_key": "sk-p",
                "protocol": "chat_completions",
                "mappings": [
                    {"local_model": "local-a", "upstream_model": "remote-a", "enabled": true}
                ]
            }
        ],
        "model_prices": [
            {"upstream_model": "remote-a", "input": 4.0}
        ],
        "future_only_field": {"kept": true}
    });
    write_encrypted_config(&fixture);
    let before = raw_config_bytes();

    let loaded = read_config().expect("a future-version config must stay readable");

    assert_eq!(
        loaded.schema_version, 99,
        "the future version must be preserved, not downgraded"
    );
    assert_eq!(loaded.providers.len(), 1, "providers must be preserved");
    assert_eq!(
        loaded.model_prices.len(),
        1,
        "the global price row must be preserved untouched"
    );
    assert_eq!(
        loaded.model_prices[0].provider_id, None,
        "no migration may scope a future-version config's rows"
    );
    assert_eq!(loaded.model_prices[0].upstream_model, "remote-a");
    assert_eq!(loaded.model_prices[0].input, 4.0);

    assert_eq!(
        raw_config_bytes(),
        before,
        "reading a future-version config must not rewrite or delete anything"
    );
}

// ---------------------------------------------------------------------------
// Usage-database migration
// ---------------------------------------------------------------------------

fn create_prev_version_usage_db(path: &Path) {
    let connection = Connection::open(path).expect("open raw usage db");
    connection
        .execute_batch(
            "CREATE TABLE usage_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp_ms INTEGER NOT NULL,
                local_model TEXT NOT NULL,
                upstream_model TEXT NOT NULL,
                provider_id TEXT NOT NULL,
                provider_name TEXT NOT NULL,
                result TEXT NOT NULL,
                status INTEGER NOT NULL,
                input_tokens INTEGER NOT NULL,
                cache_read_tokens INTEGER NOT NULL,
                cache_write_tokens INTEGER NOT NULL,
                output_tokens INTEGER NOT NULL,
                total_tokens INTEGER NOT NULL,
                amount REAL,
                duration_ms INTEGER NOT NULL,
                error_message TEXT,
                terminal INTEGER NOT NULL DEFAULT 1,
                reasoning_effort TEXT,
                usage_semantics TEXT NOT NULL DEFAULT 'legacy',
                usage_present INTEGER NOT NULL DEFAULT 0,
                cache_accounting_valid INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX idx_usage_logs_timestamp ON usage_logs(timestamp_ms);
            CREATE INDEX idx_usage_logs_local_model ON usage_logs(local_model);",
        )
        .expect("create raw usage schema");
}

fn insert_raw_usage_row(
    path: &Path,
    timestamp_ms: i64,
    local_model: &str,
    upstream_model: &str,
    provider_id: &str,
    provider_name: &str,
    result: &str,
    amount: Option<f64>,
) {
    let connection = Connection::open(path).expect("open raw usage db");
    connection
        .execute(
            "INSERT INTO usage_logs (
                timestamp_ms, local_model, upstream_model, provider_id, provider_name,
                result, status, input_tokens, cache_read_tokens, cache_write_tokens,
                output_tokens, total_tokens, amount, duration_ms, error_message, terminal,
                reasoning_effort, usage_semantics, usage_present, cache_accounting_valid
            ) VALUES (?, ?, ?, ?, ?, ?, 200, 10, 0, 0, 5, 15, ?, 1, NULL, 1, NULL, 'canonical_v1', 1, 1)",
            rusqlite::params![
                timestamp_ms,
                local_model,
                upstream_model,
                provider_id,
                provider_name,
                result,
                amount,
            ],
        )
        .expect("insert raw usage row");
}

fn count_cancelled(path: &Path) -> i64 {
    let connection = Connection::open(path).expect("open raw usage db");
    connection
        .query_row(
            "SELECT COUNT(*) FROM usage_logs WHERE result = 'cancelled'",
            [],
            |row| row.get(0),
        )
        .expect("count cancelled rows")
}

/// AC-005 / REQ-002: the first open physically deletes cancelled rows while the
/// visible statistics and log pages keep their values; a second open deletes
/// nothing.
#[test]
fn usage_store_first_open_deletes_legacy_cancelled_once() {
    let dir = std::env::temp_dir().join(format!(
        "onespace-ai-gateway-migration-usage-{}",
        uuid::Uuid::new_v4()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("ai_gateway_usage.db");
    create_prev_version_usage_db(&path);
    insert_raw_usage_row(&path, 1_000, "local-a", "remote-a", "p1", "Provider One", "success", Some(0.5));
    insert_raw_usage_row(&path, 2_000, "local-b", "remote-b", "p2", "Provider Two", "failure", None);
    insert_raw_usage_row(&path, 3_000, "local-cancelled", "remote-c", "p1", "Provider One", "cancelled", None);
    assert_eq!(count_cancelled(&path), 1, "the fixture must carry a cancelled row");

    let store = UsageLogStore::at(path.clone());

    // First open (triggered by a query): visible results are unchanged.
    let stats = store
        .usage_stats(&TimeRange::default(), false)
        .expect("usage stats");
    assert_eq!(stats.totals.request_count, 2, "success + failure stay visible");
    assert_eq!(stats.totals.total_tokens, 30, "the visible token total is unchanged");
    let page = store
        .query_logs(&TimeRange::default(), &LogFilter::default(), 1)
        .expect("request logs");
    assert_eq!(page.total, 2, "the visible request-log page is unchanged");
    assert_eq!(page.records.len(), 2);
    assert!(
        !page.models.iter().any(|model| model == "local-cancelled"),
        "a cancelled row must not surface in the model facet: {:?}",
        page.models
    );
    assert_eq!(
        count_cancelled(&path),
        0,
        "the first open must physically delete every cancelled row"
    );

    // A row inserted after the migration marker advanced must survive the next
    // open: later opens delete nothing.
    insert_raw_usage_row(&path, 4_000, "local-late-cancelled", "remote-c", "p1", "Provider One", "cancelled", None);
    assert_eq!(count_cancelled(&path), 1);
    let _ = store
        .usage_stats(&TimeRange::default(), false)
        .expect("second open usage stats");
    assert_eq!(
        count_cancelled(&path),
        1,
        "a second open must not delete cancelled rows again"
    );

    let _ = fs::remove_dir_all(&dir);
}

/// AC-004/AC-005: a query connection bound to a path must reopen a replaced
/// legacy database and run the one-time version migration on that actual file.
/// The fresh file's visible rows replace the old file's rows, its own cancelled
/// row is removed exactly once, and `user_version` advances to 2. A later open
/// must not delete newly inserted cancelled rows again.
#[test]
fn replaced_legacy_usage_database_is_reopened_and_migrated_by_queries() {
    let dir = make_temp_dir("migration-query-reopen");
    fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("ai_gateway_usage.db");
    create_prev_version_usage_db(&path);
    insert_raw_usage_row(
        &path,
        1_000,
        "old-model",
        "old-upstream",
        "p-old",
        "Old Provider",
        "success",
        Some(0.5),
    );
    insert_raw_usage_row(
        &path,
        2_000,
        "old-cancelled",
        "old-upstream",
        "p-old",
        "Old Provider",
        "cancelled",
        None,
    );

    let store = UsageLogStore::at(path.clone());
    let first = store
        .usage_stats(&TimeRange::default(), false)
        .expect("first query migrates the original database");
    assert_eq!(first.totals.request_count, 1);
    assert_eq!(count_cancelled(&path), 0);

    let replacement_dir = make_temp_dir("migration-query-reopen-replacement");
    fs::create_dir_all(&replacement_dir).expect("create replacement dir");
    let replacement_path = replacement_dir.join("ai_gateway_usage.db");
    create_prev_version_usage_db(&replacement_path);
    insert_raw_usage_row(
        &replacement_path,
        3_000,
        "new-model",
        "new-upstream",
        "p-new",
        "New Provider",
        "success",
        Some(0.75),
    );
    insert_raw_usage_row(
        &replacement_path,
        4_000,
        "new-cancelled",
        "new-upstream",
        "p-new",
        "New Provider",
        "cancelled",
        None,
    );

    fs::rename(&replacement_path, &path).expect("replace the usage database");
    let second = store
        .usage_stats(&TimeRange::default(), false)
        .expect("query after replacement");
    assert_eq!(second.totals.request_count, 1, "old rows must not survive");
    assert_eq!(second.totals.total_tokens, 15, "the replacement rows must be read");
    let page = store
        .query_logs(&TimeRange::default(), &LogFilter::default(), 1)
        .expect("log page after replacement");
    assert_eq!(page.total, 1);
    assert_eq!(page.records[0].local_model, "new-model");
    assert_eq!(count_cancelled(&path), 0, "the replacement must be migrated");

    let version: i64 = Connection::open(&path)
        .expect("open replaced database")
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("read user_version");
    assert_eq!(
        version, USAGE_DB_VERSION as i64,
        "the replaced database must reach the current usage schema"
    );

    // The marker is already current for this file: a later cancelled row is not
    // removed by a subsequent query.
    insert_raw_usage_row(
        &path,
        5_000,
        "late-cancelled",
        "new-upstream",
        "p-new",
        "New Provider",
        "cancelled",
        None,
    );
    let _ = store
        .usage_stats(&TimeRange::default(), false)
        .expect("query after the one-time migration");
    assert_eq!(
        count_cancelled(&path),
        1,
        "a later open must not repeat the version-0 cancellation cleanup"
    );

    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&replacement_dir);
}

// ---------------------------------------------------------------------------
// Ordered named key pool migration (REQ-002 / AC-002)
//
// The key-pool fields are not on the typed provider yet, so the migrated shape
// is asserted on the decrypted raw JSON. The fixtures carry the legacy
// `api_key` field; the expected post-migration shape is schema version 2 with a
// `keys` array and no `api_key`.
// ---------------------------------------------------------------------------

/// Encoded current key-pool schema version.
const KEY_POOL_SCHEMA_VERSION: u32 = crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION;

/// One migrated `Default` key entry for `value`.
fn expected_default_key(value: &str) -> Value {
    json!({
        "id": "default",
        "name": "Default",
        "value": value,
        "enabled": true,
        "auto_marked": false,
        "failure_kind": null,
        "marked_at": null,
        "reason": null,
    })
}

/// A version-less configuration whose first provider holds a legacy single
/// credential and whose second provider holds a blank one.
fn legacy_single_key_fixture() -> Value {
    json!({
        "enabled": true,
        "providers": [
            {
                "id": "p",
                "name": "Provider P",
                "base_url": "https://p.example.com/v1",
                "api_key": "sk-legacy-secret",
                "protocol": "chat_completions",
                "mappings": [
                    {"local_model": "local-a", "upstream_model": "remote-a", "enabled": true}
                ]
            },
            {
                "id": "q",
                "name": "Provider Q",
                "base_url": "https://q.example.com/v1",
                "api_key": "   ",
                "protocol": "chat_completions",
                "mappings": [
                    {"local_model": "local-q", "upstream_model": "remote-q", "enabled": true}
                ]
            }
        ]
    })
}

/// AC-002 / REQ-002: the first read of a legacy single-key configuration
/// converts it once into a one-entry pool named `Default`, removes the old
/// credential field, stamps schema version 2 and writes atomically; the second
/// read leaves the bytes identical and a blank legacy value yields an empty
/// pool.
#[test]
fn legacy_single_key_migrates_to_default_named_pool_once() {
    let _home = isolated_temp_home("keypool-legacy-single");
    write_encrypted_config(&legacy_single_key_fixture());

    let first = read_config().expect("the legacy key configuration must stay readable");
    assert_eq!(
        first.schema_version, KEY_POOL_SCHEMA_VERSION,
        "the in-memory config must carry the key-pool schema version"
    );

    let on_disk = decrypted_config_json();
    assert_eq!(
        on_disk.get("schema_version").and_then(Value::as_u64),
        Some(u64::from(KEY_POOL_SCHEMA_VERSION)),
        "the rewrite must persist schema version 2: {on_disk}"
    );
    let providers = on_disk["providers"].as_array().expect("providers array");
    let p = providers
        .iter()
        .find(|provider| provider["id"] == "p")
        .expect("provider p must be persisted");
    assert!(
        p.get("api_key").is_none(),
        "the old single credential field must be removed: {p}"
    );
    let keys = p["keys"]
        .as_array()
        .unwrap_or_else(|| panic!("provider p must carry a migrated keys array: {p}"));
    assert_eq!(keys.len(), 1, "the legacy key must become exactly one entry");
    assert_eq!(keys[0]["name"], "Default");
    assert_eq!(keys[0]["value"], "sk-legacy-secret");
    assert_eq!(keys[0]["enabled"], true);
    assert!(
        keys[0]["id"].as_str().is_some_and(|id| !id.trim().is_empty()),
        "the migrated Default key must carry a stable non-empty id: {keys:?}"
    );
    assert_eq!(
        keys[0]["auto_marked"], false,
        "a migrated legacy key starts healthy: {keys:?}"
    );

    let q = providers
        .iter()
        .find(|provider| provider["id"] == "q")
        .expect("provider q must be persisted");
    assert!(q.get("api_key").is_none());
    assert_eq!(
        q["keys"].as_array().map(Vec::len),
        Some(0),
        "a blank legacy value must yield an empty pool: {q}"
    );

    let raw = fs::read(config_path().expect("config path")).expect("read raw config");
    assert!(
        !String::from_utf8_lossy(&raw).contains("sk-legacy-secret"),
        "the migrated key value must never be stored in plaintext"
    );

    let stable = raw_config_bytes();
    let _second = read_config().expect("the second read must succeed");
    assert_eq!(
        raw_config_bytes(),
        stable,
        "the second read of an already-migrated config must not write again"
    );
}

/// AC-002 / REQ-002: a current-version configuration that already carries a key
/// pool is read without any rewrite; the keys survive untouched.
#[test]
fn current_version_key_pool_file_is_not_rewritten() {
    let _home = isolated_temp_home("keypool-current-version");
    let fixture = json!({
        "schema_version": KEY_POOL_SCHEMA_VERSION,
        "enabled": true,
        "providers": [{
            "id": "p",
            "name": "Provider P",
            "base_url": "https://p.example.com/v1",
            "protocol": "chat_completions",
            "keys": [
                expected_default_key("sk-current-secret"),
                {
                    "id": "key-b",
                    "name": "B",
                    "value": "sk-b",
                    "enabled": false,
                    "auto_marked": false,
                    "failure_kind": null,
                    "marked_at": null,
                    "reason": null,
                }
            ],
            "mappings": [
                {"local_model": "local-a", "upstream_model": "remote-a", "enabled": true}
            ]
        }]
    });
    write_encrypted_config(&fixture);
    let before = raw_config_bytes();

    let loaded = read_config().expect("the current-version pool must stay readable");
    assert_eq!(loaded.schema_version, KEY_POOL_SCHEMA_VERSION);
    assert_eq!(
        raw_config_bytes(),
        before,
        "reading a current-version key-pool file must not write"
    );

    let on_disk = decrypted_config_json();
    let keys = on_disk["providers"][0]["keys"]
        .as_array()
        .unwrap_or_else(|| panic!("the keys array must be preserved: {on_disk}"));
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[0]["value"], "sk-current-secret");
    assert_eq!(keys[1]["enabled"], false);
}

/// AC-002 / REQ-002 counterexample: a future/unknown version is read as-is
/// without a downgrade, a rewrite or any field deletion.
#[test]
fn future_version_key_pool_file_is_left_untouched() {
    let _home = isolated_temp_home("keypool-future-version");
    let fixture = json!({
        "schema_version": 99,
        "enabled": true,
        "providers": [{
            "id": "p",
            "name": "Provider P",
            "base_url": "https://p.example.com/v1",
            "api_key": "sk-legacy-untouched",
            "protocol": "chat_completions",
            "mappings": []
        }],
        "future_only_field": {"kept": true}
    });
    write_encrypted_config(&fixture);
    let before = raw_config_bytes();

    let loaded = read_config().expect("a future-version config must stay readable");
    assert_eq!(loaded.schema_version, 99, "the future version must be preserved");
    assert_eq!(
        raw_config_bytes(),
        before,
        "a future-version file must never be rewritten or downgraded"
    );

    let on_disk = decrypted_config_json();
    assert_eq!(on_disk["future_only_field"], json!({"kept": true}));
    assert_eq!(
        on_disk["providers"][0]["api_key"], "sk-legacy-untouched",
        "no future-version field may be mutated"
    );
}

/// AC-002: when the migration rewrite cannot complete the read still returns
/// the migrated value, the on-disk file keeps its previous complete bytes and a
/// later read completes the same migration.
#[cfg(unix)]
#[test]
fn failed_key_pool_rewrite_keeps_previous_bytes_and_retries() {
    use std::os::unix::fs::PermissionsExt;

    let _home = isolated_temp_home("keypool-readonly-retry");
    write_encrypted_config(&legacy_single_key_fixture());
    let legacy_bytes = raw_config_bytes();

    let dir = crate::config::get_app_dir().expect("app dir");
    // The rewrite writes `ai_gateway.tmp` inside the application directory.
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500))
        .expect("make the app directory read-only");
    let _restore = RestoreDirPermissions(dir.clone());

    let migrated = read_config().expect("the read must still return the migrated value");
    assert_eq!(
        migrated.schema_version, KEY_POOL_SCHEMA_VERSION,
        "the in-memory value must be migrated even when the rewrite fails"
    );
    assert_eq!(
        raw_config_bytes(),
        legacy_bytes,
        "a failed rewrite must keep the previous complete bytes"
    );

    drop(_restore);
    let completed = read_config().expect("the retry read must succeed");
    assert_eq!(completed.schema_version, KEY_POOL_SCHEMA_VERSION);

    let on_disk = decrypted_config_json();
    assert_eq!(
        on_disk.get("schema_version").and_then(Value::as_u64),
        Some(u64::from(KEY_POOL_SCHEMA_VERSION)),
        "the retried read must persist the migration: {on_disk}"
    );
    let provider = &on_disk["providers"][0];
    assert!(provider.get("api_key").is_none(), "the old field must be gone: {provider}");
    let keys = provider["keys"]
        .as_array()
        .unwrap_or_else(|| panic!("the retried migration must persist keys: {provider}"));
    assert_eq!(keys[0]["name"], "Default");
    assert_eq!(keys[0]["value"], "sk-legacy-secret");
}

// ===========================================================================
// 20261010-provider-template-bound-strategies — REQ-007 (AC-018..AC-022):
// the version-gated v2-to-v3 OpenCode Zen -> OpenCode Go migration.
//
// Fixtures are raw JSON so this module keeps compiling against the current API
// and fails behaviorally. Go baseline ids are read from the shipped built-in at
// runtime, so the fixtures never hard-code a model list.
// ===========================================================================

/// The schema version the Zen-to-Go migration advances to.
const ZEN_TO_GO_SCHEMA_VERSION: u32 = crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION;

/// The schema version the ordered fallback model list advances to. The
/// legacy single provider-specific fallback migrates into a one-entry
/// gateway-model list under this version gate.
const ORDERED_FALLBACK_SCHEMA_VERSION: u32 = crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION;

/// One declared Chat Completions and one declared Responses id from the shipped
/// Go baseline. Reading them at runtime keeps the fixtures independent of the
/// exact documented model ids.
struct GoBaselineIds {
    chat: String,
    responses: String,
}

fn go_baseline_ids() -> GoBaselineIds {
    let go = crate::ai_gateway::templates::find_builtin_template("opencode-go")
        .expect("the OpenCode Go built-in must exist");
    let chat = go
        .models
        .iter()
        .find(|model| model.protocol == Some(crate::ai_gateway::UpstreamProtocol::ChatCompletions))
        .expect("the Go baseline must declare a Chat Completions model")
        .upstream_model
        .clone();
    let responses = go
        .models
        .iter()
        .find(|model| model.protocol == Some(crate::ai_gateway::UpstreamProtocol::Responses))
        .expect("the Go baseline must declare a Responses model")
        .upstream_model
        .clone();
    GoBaselineIds { chat, responses }
}

const LEGACY_IMPLICIT_MODEL: &str = "legacy-model-not-in-go-baseline";
const LEGACY_EXPLICIT_MODEL: &str = "legacy-explicit-not-in-go-baseline";

/// A schema-2 configuration with an `opencode-zen` template snapshot, one bound
/// provider carrying account/user fields, legacy and supported mappings, price
/// rows and an unsupported default model, and one URL-only unbound provider.
fn zen_schema2_fixture(ids: &GoBaselineIds) -> Value {
    let chat = ids.chat.as_str();
    let responses = ids.responses.as_str();
    json!({
        "schema_version": 2,
        "enabled": true,
        "providers": [
            {
                "id": "zen-bound",
                "name": "My Zen",
                "base_url": "https://opencode.ai/zen/v1",
                "keys": [super::pool_key("key-default", "Default", "sk-zen-secret", true)],
                "default_model": "legacy-zen-default",
                "protocol": "chat_completions",
                "template_id": "opencode-zen",
                "weight": 7,
                "enabled": true,
                "tags": ["prod"],
                "icon": "custom-icon",
                "mappings": [
                    {"local_model": chat, "upstream_model": chat, "enabled": true},
                    {"local_model": "legacy-implicit", "upstream_model": LEGACY_IMPLICIT_MODEL, "enabled": true},
                    {"local_model": responses, "upstream_model": responses, "enabled": true},
                    {"local_model": "legacy-explicit", "upstream_model": LEGACY_EXPLICIT_MODEL, "enabled": true, "protocol": "responses"}
                ]
            },
            {
                "id": "url-only",
                "name": "URL Only",
                "base_url": "https://opencode.ai/zen/v1",
                "keys": [super::pool_key("key-default", "Default", "sk-url-secret", true)],
                "protocol": "chat_completions",
                "mappings": []
            }
        ],
        "model_prices": [
            {"provider_id": "zen-bound", "upstream_model": chat, "input": 1.0},
            {"provider_id": "zen-bound", "upstream_model": LEGACY_IMPLICIT_MODEL, "input": 2.0}
        ],
        "provider_templates": [
            {
                "template_id": "opencode-zen",
                "template": {
                    "id": "opencode-zen",
                    "name": "OpenCode Zen",
                    "base_url": "https://opencode.ai/zen/v1",
                    "protocol": "chat_completions",
                    "source": "https://opencode.ai/zen/v1/models",
                    "models_url": "https://opencode.ai/zen/v1/models",
                    "models": []
                },
                "synced_at": 123456789,
                "source": "https://opencode.ai/zen/v1/models"
            }
        ]
    })
}

/// AC-018 / AC-019: the first schema-3 read rewrites the Zen identity and bound
/// provider to Go, replaces the snapshot with the Go baseline, clears the sync
/// freshness, and preserves/quarantines provider data exactly as specified.
#[test]
fn zen_schema2_binding_migrates_to_go_and_preserves_user_data() {
    let _home = isolated_temp_home("migration-zen-to-go");
    let ids = go_baseline_ids();
    write_encrypted_config(&zen_schema2_fixture(&ids));

    let loaded = read_config().expect("the v2 configuration must migrate and read");

    // Template identity + snapshot replacement.
    assert!(
        !loaded
            .provider_templates
            .iter()
            .any(|state| state.template_id == "opencode-zen"),
        "the old Zen template identity must not survive"
    );
    let go_state = loaded
        .provider_templates
        .iter()
        .find(|state| state.template_id == "opencode-go")
        .expect("the migrated template state must be keyed opencode-go");
    assert_eq!(
        go_state.synced_at, None,
        "the Zen sync freshness must be cleared"
    );
    let go_template = go_state
        .template
        .as_ref()
        .expect("the Go baseline snapshot must replace the Zen snapshot");
    assert_eq!(go_template.id, "opencode-go");
    assert_eq!(
        go_template.models_url.as_deref(),
        Some("https://opencode.ai/zen/go/v1/models")
    );
    assert_eq!(go_template.base_url, "https://opencode.ai/zen/go/v1");
    assert!(go_template
        .models
        .iter()
        .any(|model| model.upstream_model == ids.chat));
    assert!(go_template
        .models
        .iter()
        .any(|model| model.upstream_model == ids.responses));

    // Provider binding + base URL.
    let provider = loaded
        .providers
        .iter()
        .find(|provider| provider.id == "zen-bound")
        .expect("the bound provider must be preserved");
    assert_eq!(provider.template_id.as_deref(), Some("opencode-go"));
    assert_eq!(provider.base_url, "https://opencode.ai/zen/go/v1");

    // Account/user-maintained fields preserved.
    assert_eq!(provider.name, "My Zen");
    assert_eq!(provider.weight, 7);
    assert_eq!(provider.tags, vec!["prod".to_string()]);
    assert_eq!(provider.icon.as_deref(), Some("custom-icon"));
    assert!(
        provider.enabled,
        "the provider's enabled intent must survive"
    );
    assert_eq!(provider.keys.len(), 1);
    assert_eq!(provider.keys[0].value, "sk-zen-secret");
    assert_eq!(
        provider.default_model, None,
        "an unsupported default model must be cleared"
    );

    // Supported mappings stay enabled with their declared protocol; legacy
    // mappings stay as disabled data and are recorded in ignored_models.
    let chat_mapping = provider
        .mappings
        .iter()
        .find(|mapping| mapping.upstream_model == ids.chat)
        .expect("the supported Chat mapping must be preserved");
    assert!(chat_mapping.enabled);
    let responses_mapping = provider
        .mappings
        .iter()
        .find(|mapping| mapping.upstream_model == ids.responses)
        .expect("the supported Responses mapping must be preserved");
    assert!(responses_mapping.enabled);
    assert_eq!(
        responses_mapping.protocol,
        Some(crate::ai_gateway::UpstreamProtocol::Responses),
        "a supported Responses mapping that inherited the old default must gain an explicit Responses protocol"
    );

    let legacy_implicit = provider
        .mappings
        .iter()
        .find(|mapping| mapping.upstream_model == LEGACY_IMPLICIT_MODEL)
        .expect("a legacy mapping outside the Go declarations must remain as disabled data");
    assert!(
        !legacy_implicit.enabled,
        "a legacy mapping outside the Go declarations must be disabled"
    );
    assert!(
        provider
            .ignored_models
            .iter()
            .any(|model| model == LEGACY_IMPLICIT_MODEL),
        "a quarantined legacy mapping must be recorded in ignored_models"
    );
    let legacy_explicit = provider
        .mappings
        .iter()
        .find(|mapping| mapping.upstream_model == LEGACY_EXPLICIT_MODEL)
        .expect("the explicit legacy mapping must be preserved as disabled data");
    assert!(!legacy_explicit.enabled);
    assert_eq!(
        legacy_explicit.protocol,
        Some(crate::ai_gateway::UpstreamProtocol::Responses),
        "an explicit mapping protocol must be preserved"
    );

    // Price rows preserved.
    assert!(loaded
        .model_prices
        .iter()
        .any(|row| row.upstream_model == ids.chat));
    assert!(loaded
        .model_prices
        .iter()
        .any(|row| row.upstream_model == LEGACY_IMPLICIT_MODEL));

    // URL-only unbound provider untouched.
    let url_only = loaded
        .providers
        .iter()
        .find(|provider| provider.id == "url-only")
        .expect("the URL-only provider must be preserved");
    assert_eq!(
        url_only.template_id, None,
        "a URL-only unbound provider must not be migrated"
    );
    assert_eq!(url_only.base_url, "https://opencode.ai/zen/v1");
}

/// AC-020: the second read is byte-stable, and the on-disk state carries the
/// migrated identity and the current schema version.
#[test]
fn zen_schema2_migration_is_idempotent_and_byte_stable() {
    let _home = isolated_temp_home("migration-zen-idempotent");
    let ids = go_baseline_ids();
    write_encrypted_config(&zen_schema2_fixture(&ids));

    let _first = read_config().expect("the first read must migrate");
    let bytes_after_first = raw_config_bytes();
    let on_disk = decrypted_config_json();
    assert_eq!(
        on_disk.get("schema_version").and_then(Value::as_u64),
        Some(u64::from(ZEN_TO_GO_SCHEMA_VERSION)),
        "the migration must stamp schema version 3: {on_disk}"
    );
    assert!(
        !on_disk["provider_templates"]
            .as_array()
            .expect("provider_templates array")
            .iter()
            .any(|state| state["template_id"] == json!("opencode-zen")),
        "the persisted Zen template must be replaced"
    );

    let second = read_config().expect("the second read must succeed");
    assert!(
        second
            .provider_templates
            .iter()
            .any(|state| state.template_id == "opencode-go"),
        "the second read must keep the Go identity"
    );
    assert_eq!(
        raw_config_bytes(),
        bytes_after_first,
        "the second read must not rewrite the migrated bytes"
    );
}

/// AC-020: a deleted old Zen template id maps deterministically to Go.
#[test]
fn deleted_zen_template_state_maps_deterministically_to_go() {
    let _home = isolated_temp_home("migration-zen-deleted");
    write_encrypted_config(&json!({
        "schema_version": 2,
        "deleted_template_ids": ["opencode-zen"],
        "providers": [{
            "id": "p",
            "name": "P",
            "base_url": "https://opencode.ai/zen/v1",
            "keys": [super::pool_key("key-default", "Default", "sk-p", true)],
            "protocol": "chat_completions",
            "template_id": "opencode-zen",
            "mappings": []
        }]
    }));

    let loaded = read_config().expect("the deleted-template config must migrate");
    assert!(
        !loaded
            .deleted_template_ids
            .iter()
            .any(|id| id == "opencode-zen"),
        "the deleted Zen identity must not survive"
    );
    assert!(
        loaded
            .deleted_template_ids
            .iter()
            .any(|id| id == "opencode-go"),
        "the deleted Zen identity must map to Go: {:?}",
        loaded.deleted_template_ids
    );
    let provider = loaded
        .providers
        .iter()
        .find(|provider| provider.id == "p")
        .expect("the provider must be preserved");
    assert_eq!(provider.template_id.as_deref(), Some("opencode-go"));
}

/// A schema-2 configuration that already carries both an `opencode-zen` and an
/// `opencode-go` template state, with one provider bound to `opencode-zen`.
fn zen_and_go_duplicate_state_fixture() -> Value {
    json!({
        "schema_version": 2,
        "enabled": true,
        "providers": [{
            "id": "zen-bound",
            "name": "Dual Bound",
            "base_url": "https://opencode.ai/zen/v1",
            "keys": [super::pool_key("key-default", "Default", "sk-dual", true)],
            "protocol": "chat_completions",
            "template_id": "opencode-zen",
            "mappings": []
        }],
        "provider_templates": [
            {
                "template_id": "opencode-zen",
                "synced_at": 111,
                "source": "https://opencode.ai/zen/v1/models",
                "template": {
                    "id": "opencode-zen",
                    "name": "OpenCode Zen",
                    "base_url": "https://opencode.ai/zen/v1",
                    "protocol": "chat_completions",
                    "source": "https://opencode.ai/zen/v1/models",
                    "models_url": "https://opencode.ai/zen/v1/models",
                    "models": []
                }
            },
            {
                "template_id": "opencode-go",
                "synced_at": 222,
                "source": "https://opencode.ai/zen/go/v1/models",
                "template": {
                    "id": "opencode-go",
                    "name": "OpenCode Go",
                    "base_url": "https://opencode.ai/zen/go/v1",
                    "protocol": "chat_completions",
                    "source": "https://opencode.ai/zen/go/v1/models",
                    "models_url": "https://opencode.ai/zen/go/v1/models",
                    "models": []
                }
            }
        ]
    })
}

/// AC-020: when a schema-2 config already carries an `opencode-go` state, the
/// migration drops the stale `opencode-zen` duplicate instead of producing two
/// Go identities, rebinds the Zen-bound provider to Go with the Go base URL, and
/// a second read is byte-stable.
#[test]
fn existing_go_state_drops_stale_zen_duplicate_and_rebinds_provider() {
    let _home = isolated_temp_home("migration-zen-duplicate-go");
    write_encrypted_config(&zen_and_go_duplicate_state_fixture());

    let loaded = read_config().expect("the schema-2 duplicate-state config must migrate and read");

    let go_state_count = loaded
        .provider_templates
        .iter()
        .filter(|state| state.template_id == "opencode-go")
        .count();
    assert_eq!(
        go_state_count, 1,
        "exactly one opencode-go state must remain after the migration"
    );
    assert!(
        !loaded
            .provider_templates
            .iter()
            .any(|state| state.template_id == "opencode-zen"),
        "the stale Zen duplicate must be dropped"
    );

    let provider = loaded
        .providers
        .iter()
        .find(|provider| provider.id == "zen-bound")
        .expect("the bound provider must be preserved");
    assert_eq!(
        provider.template_id.as_deref(),
        Some("opencode-go"),
        "the Zen-bound provider must be rebound to Go"
    );
    assert_eq!(
        provider.base_url, "https://opencode.ai/zen/go/v1",
        "the rebound provider must use the Go base URL"
    );

    // The rewrite persists the current version with exactly one Go state.
    let on_disk = decrypted_config_json();
    assert_eq!(
        on_disk.get("schema_version").and_then(Value::as_u64),
        Some(u64::from(ZEN_TO_GO_SCHEMA_VERSION)),
        "the migration must stamp schema version 3: {on_disk}"
    );
    let on_disk_go_states = on_disk["provider_templates"]
        .as_array()
        .expect("provider_templates array")
        .iter()
        .filter(|state| state["template_id"] == json!("opencode-go"))
        .count();
    assert_eq!(
        on_disk_go_states, 1,
        "the persisted configuration must carry exactly one Go state: {on_disk}"
    );

    // Idempotent: the second read writes nothing.
    let bytes_after_first = raw_config_bytes();
    let _second = read_config().expect("the second read must succeed");
    assert_eq!(
        raw_config_bytes(),
        bytes_after_first,
        "a second read must not rewrite the migrated bytes"
    );
}

/// AC-021: a failed migration rewrite returns the migrated in-memory view, keeps
/// the previous complete bytes on disk and completes on a later read.
#[cfg(unix)]
#[test]
fn zen_migration_failed_rewrite_keeps_old_bytes_and_retries() {
    use std::os::unix::fs::PermissionsExt;

    let _home = isolated_temp_home("migration-zen-readonly");
    let ids = go_baseline_ids();
    write_encrypted_config(&zen_schema2_fixture(&ids));
    let legacy_bytes = raw_config_bytes();

    let dir = crate::config::get_app_dir().expect("app dir");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500))
        .expect("make the app directory read-only");
    let _restore = RestoreDirPermissions(dir.clone());

    let migrated = read_config().expect("the read must still return the migrated view");
    assert!(
        migrated
            .provider_templates
            .iter()
            .any(|state| state.template_id == "opencode-go"),
        "the failed rewrite must still return the migrated in-memory view"
    );
    assert_eq!(
        raw_config_bytes(),
        legacy_bytes,
        "a failed rewrite must keep the previous complete bytes on disk"
    );

    drop(_restore);
    let completed = read_config().expect("the retry read must succeed");
    assert!(
        completed
            .provider_templates
            .iter()
            .any(|state| state.template_id == "opencode-go"),
        "the retry must complete the migration"
    );
    assert_eq!(
        decrypted_config_json()
            .get("schema_version")
            .and_then(Value::as_u64),
        Some(u64::from(ZEN_TO_GO_SCHEMA_VERSION)),
        "the retry must persist schema version 3"
    );
}

/// AC-021: a schema version greater than 3 is read without downgrade, rewrite or
/// Zen-to-Go transformation.
#[test]
fn future_schema_version_is_neither_downgraded_nor_migrated() {
    let _home = isolated_temp_home("migration-future-v4");
    write_encrypted_config(&json!({
        "schema_version": crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION + 1,
        "provider_templates": [{
            "template_id": "opencode-zen",
            "template": {
                "id": "opencode-zen",
                "name": "OpenCode Zen",
                "base_url": "https://opencode.ai/zen/v1",
                "protocol": "chat_completions",
                "source": "https://opencode.ai/zen/v1/models",
                "models_url": "https://opencode.ai/zen/v1/models",
                "models": []
            },
            "synced_at": 5
        }],
        "providers": [{
            "id": "p",
            "name": "P",
            "base_url": "https://opencode.ai/zen/v1",
            "keys": [],
            "template_id": "opencode-zen",
            "mappings": []
        }],
        "future_only_field": {"kept": true}
    }));
    let before = raw_config_bytes();

    let loaded = read_config().expect("a future version must stay readable");
    assert_eq!(
        loaded.schema_version,
        crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION + 1,
        "the future version must be preserved"
    );
    assert!(
        loaded
            .provider_templates
            .iter()
            .any(|state| state.template_id == "opencode-zen"),
        "a future version must not run the Zen-to-Go migration"
    );
    assert_eq!(
        raw_config_bytes(),
        before,
        "a future version must never be rewritten or downgraded"
    );
}

/// AC-022: an older configuration whose template predates the policy fields
/// reads with the generic defaults and keeps unrelated data readable.
#[test]
fn older_config_missing_policy_fields_reads_with_generic_defaults() {
    let _home = isolated_temp_home("migration-missing-policy");
    write_encrypted_config(&json!({
        "schema_version": 2,
        "providers": [{
            "id": "p",
            "name": "P",
            "base_url": "https://p.example.com/v1",
            "keys": [super::pool_key("key-default", "Default", "sk-p", true)],
            "protocol": "chat_completions",
            "mappings": [{"local_model": "m", "upstream_model": "m", "enabled": true}]
        }],
        "provider_templates": [{
            "template_id": "custom-old",
            "template": {
                "id": "custom-old",
                "name": "Old",
                "base_url": "https://old.example.com/v1",
                "protocol": "chat_completions",
                "source": "",
                "models_url": null,
                "models": []
            },
            "synced_at": 9
        }],
        "unrelated_unknown_field": {"kept": true}
    }));

    let loaded = read_config().expect("an older config must stay readable");
    let state = loaded
        .provider_templates
        .iter()
        .find(|state| state.template_id == "custom-old")
        .expect("the custom template must survive");
    let template = state
        .template
        .as_ref()
        .expect("the snapshot must be present");
    let value = serde_json::to_value(template).expect("the template must serialize");
    assert_eq!(value["sync_strategy"], json!("generic"));
    assert_eq!(value["quota_strategy"], json!("none"));
    assert_eq!(value["error_strategy"], json!("generic"));
    assert!(
        loaded.providers.iter().any(|provider| provider.id == "p"),
        "unrelated supported data must remain readable"
    );
}

/// A schema-3 configuration whose `provider_templates` mixes one template with
/// unknown strategy values and one with valid values, plus unrelated provider
/// and price data that must all survive the tolerant read.
fn unknown_strategy_config_fixture() -> Value {
    json!({
        "schema_version": 3,
        "enabled": true,
        "providers": [{
            "id": "p-keep",
            "name": "Keep Provider",
            "base_url": "https://keep.example.com/v1",
            "keys": [super::pool_key("key-default", "Default", "sk-keep", true)],
            "protocol": "chat_completions",
            "mappings": [{"local_model": "m", "upstream_model": "m", "enabled": true}]
        }],
        "model_prices": [{"provider_id": "p-keep", "upstream_model": "m", "input": 1.0}],
        "provider_templates": [
            {
                "template_id": "future-policy",
                "synced_at": null,
                "template": {
                    "id": "future-policy",
                    "name": "Future Policy",
                    "base_url": "https://future.example.com/v1",
                    "protocol": "chat_completions",
                    "sync_strategy": "future_mode",
                    "quota_strategy": "future_monitor",
                    "error_strategy": "future_policy",
                    "source": "",
                    "models_url": null,
                    "models": []
                }
            },
            {
                "template_id": "valid-policy",
                "synced_at": null,
                "template": {
                    "id": "valid-policy",
                    "name": "Valid Policy",
                    "base_url": "https://valid.example.com/v1",
                    "protocol": "chat_completions",
                    "sync_strategy": "opencode_go",
                    "quota_strategy": "commandcode",
                    "error_strategy": "generic",
                    "source": "",
                    "models_url": null,
                    "models": []
                }
            }
        ]
    })
}

/// REQ-001 / AC-001: a persisted configuration whose template carries unknown
/// strategy values must still read as a whole; the unknown values resolve to
/// `generic`/`none`/`generic` while a sibling template's valid values survive
/// and unrelated configuration data is untouched.
#[test]
fn persisted_config_with_unknown_strategy_values_reads_with_generic_defaults() {
    let _home = isolated_temp_home("migration-unknown-strategy");
    write_encrypted_config(&unknown_strategy_config_fixture());

    let loaded = read_config().expect(
        "a persisted config whose template carries unknown strategy values must still read",
    );

    let template_for = |id: &str| {
        loaded
            .provider_templates
            .iter()
            .find(|state| state.template_id == id)
            .and_then(|state| state.template.clone())
            .unwrap_or_else(|| panic!("the {id} template state must survive"))
    };

    let unknown = template_for("future-policy");
    assert_eq!(
        unknown.sync_strategy,
        crate::ai_gateway::SyncStrategy::Generic,
        "an unknown sync strategy must resolve to generic"
    );
    assert_eq!(
        unknown.quota_strategy,
        crate::ai_gateway::QuotaStrategy::NoQuota,
        "an unknown quota strategy must resolve to none"
    );
    assert_eq!(
        unknown.error_strategy,
        crate::ai_gateway::ErrorStrategy::Generic,
        "an unknown error strategy must resolve to generic"
    );

    let valid = template_for("valid-policy");
    assert_eq!(
        valid.sync_strategy,
        crate::ai_gateway::SyncStrategy::OpencodeGo,
        "a valid sync strategy must survive the tolerant read"
    );
    assert_eq!(
        valid.quota_strategy,
        crate::ai_gateway::QuotaStrategy::Commandcode,
        "a valid quota strategy must survive the tolerant read"
    );
    assert_eq!(
        valid.error_strategy,
        crate::ai_gateway::ErrorStrategy::Generic,
        "a valid error strategy must survive the tolerant read"
    );

    let provider = loaded
        .providers
        .iter()
        .find(|provider| provider.id == "p-keep")
        .expect("unrelated provider data must survive the tolerant read");
    assert_eq!(provider.name, "Keep Provider");
    assert_eq!(provider.base_url, "https://keep.example.com/v1");
    assert!(
        loaded.model_prices.iter().any(|row| {
            row.provider_id.as_deref() == Some("p-keep") && row.upstream_model == "m"
        }),
        "unrelated price rows must survive the tolerant read"
    );
    assert_eq!(
        loaded.schema_version,
        crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION,
        "the stored current schema version must be preserved"
    );
}

/// The current configuration schema is pinned to 12 for the currency default
/// stamping gate.
#[test]
fn gateway_config_schema_version_advances_to_twelve() {
    assert_eq!(
        crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION,
        12,
        "the currency migration must be gated by schema version 12"
    );
}

// ---------------------------------------------------------------------------
// Usage-database version 2: one-shot backfill, coverage and downgrade safety
// (plan Step 1, REQ-004 / AC-004 / AC-005)
// ---------------------------------------------------------------------------

/// Create a raw usage database at an explicit `PRAGMA user_version` carrying
/// every current column plus the additive accounting columns; the permanent
/// migration itself adds any table or column it still needs.
fn create_versioned_usage_db(path: &Path, user_version: i64) {
    let connection = Connection::open(path).expect("open raw usage db");
    connection
        .execute_batch(
            "CREATE TABLE usage_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp_ms INTEGER NOT NULL,
                local_model TEXT NOT NULL,
                upstream_model TEXT NOT NULL,
                provider_id TEXT NOT NULL,
                provider_name TEXT NOT NULL,
                result TEXT NOT NULL,
                status INTEGER NOT NULL,
                input_tokens INTEGER NOT NULL,
                cache_read_tokens INTEGER NOT NULL,
                cache_write_tokens INTEGER NOT NULL,
                output_tokens INTEGER NOT NULL,
                total_tokens INTEGER NOT NULL,
                amount REAL,
                duration_ms INTEGER NOT NULL,
                error_message TEXT,
                terminal INTEGER NOT NULL DEFAULT 1,
                reasoning_effort TEXT,
                usage_semantics TEXT NOT NULL DEFAULT 'legacy',
                usage_present INTEGER NOT NULL DEFAULT 0,
                cache_accounting_valid INTEGER NOT NULL DEFAULT 0,
                cost_breakdown TEXT,
                currency TEXT NOT NULL DEFAULT 'USD'
            );
            CREATE INDEX idx_usage_logs_timestamp ON usage_logs(timestamp_ms);
            CREATE INDEX idx_usage_logs_local_model ON usage_logs(local_model);",
        )
        .expect("create raw usage schema");
    connection
        .pragma_update(None, "user_version", user_version)
        .expect("set usage db version");
}

/// A raw detail row used to construct pre-upgrade fixtures.
struct RawUsageRow {
    timestamp_ms: i64,
    local_model: String,
    upstream_model: String,
    provider_id: String,
    provider_name: String,
    result: String,
    terminal: bool,
    amount: Option<f64>,
    input_tokens: i64,
    output_tokens: i64,
    semantics: String,
    present: i64,
    valid: i64,
    currency: String,
}

fn usage_row(
    timestamp_ms: i64,
    provider_id: &str,
    result: &str,
    terminal: bool,
    amount: Option<f64>,
    input_tokens: i64,
    output_tokens: i64,
) -> RawUsageRow {
    RawUsageRow {
        timestamp_ms,
        local_model: "local-raw".to_string(),
        upstream_model: "remote-raw".to_string(),
        provider_id: provider_id.to_string(),
        provider_name: if provider_id.is_empty() {
            String::new()
        } else {
            format!("Provider {provider_id}")
        },
        result: result.to_string(),
        terminal,
        amount,
        input_tokens,
        output_tokens,
        semantics: "canonical_v1".to_string(),
        present: 1,
        valid: 1,
        currency: "USD".to_string(),
    }
}

fn insert_usage_row(path: &Path, row: &RawUsageRow) {
    let connection = Connection::open(path).expect("open raw usage db");
    let total_tokens = row.input_tokens + row.output_tokens;
    connection
        .execute(
            "INSERT INTO usage_logs (
                timestamp_ms, local_model, upstream_model, provider_id, provider_name,
                result, status, input_tokens, cache_read_tokens, cache_write_tokens,
                output_tokens, total_tokens, amount, duration_ms, error_message, terminal,
                reasoning_effort, usage_semantics, usage_present, cache_accounting_valid,
                cost_breakdown, currency
            ) VALUES (?, ?, ?, ?, ?, ?, 200, ?, 0, 0, ?, ?, ?, 1, NULL, ?, NULL, ?, ?, ?, NULL, ?)",
            rusqlite::params![
                row.timestamp_ms,
                row.local_model,
                row.upstream_model,
                row.provider_id,
                row.provider_name,
                row.result,
                row.input_tokens,
                row.output_tokens,
                total_tokens,
                row.amount,
                if row.terminal { 1i64 } else { 0i64 },
                row.semantics,
                row.present,
                row.valid,
                row.currency,
            ],
        )
        .expect("insert raw usage row");
}

fn raw_user_version(path: &Path) -> i64 {
    let connection = Connection::open(path).expect("open raw usage db");
    connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("read user_version")
}

fn has_table(path: &Path, name: &str) -> bool {
    let connection = Connection::open(path).expect("open raw usage db");
    connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?",
            [name],
            |row| row.get::<_, i64>(0),
        )
        .map(|count| count > 0)
        .unwrap_or(false)
}

/// Every distinct persisted summary provider ID, ascending.
fn summary_provider_ids(path: &Path) -> Vec<String> {
    let connection = Connection::open(path).expect("open raw usage db");
    let mut statement = connection
        .prepare("SELECT DISTINCT provider_id FROM provider_daily_usage ORDER BY provider_id ASC")
        .expect("prepare summary ids");
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .expect("query summary ids");
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .expect("collect summary ids")
}

/// Count of persisted summary rows for one provider ID.
fn summary_row_count(path: &Path, provider_id: &str) -> i64 {
    let connection = Connection::open(path).expect("open raw usage db");
    connection
        .query_row(
            "SELECT COUNT(*) FROM provider_daily_usage WHERE provider_id = ?",
            [provider_id],
            |row| row.get(0),
        )
        .expect("count summary rows")
}

/// Count of retained detail rows, read without re-running the migration.
fn raw_usage_log_count(path: &Path) -> i64 {
    let connection = Connection::open(path).expect("open raw usage db");
    connection
        .query_row("SELECT COUNT(*) FROM usage_logs", [], |row| row.get(0))
        .expect("count usage rows")
}

/// AC-005/AC-004: a version-0 database containing legacy and canonical terminal
/// rows, superseded attempts, an empty-provider failure and a cancelled row is
/// backfilled exactly once. Only retained terminal, valid-result, nonblank
/// provider rows contribute; original fields are never rewritten; the version-0
/// cancelled cleanup still runs; and the earliest available day and the
/// continuity boundary become visible.
#[test]
fn usage_database_v0_backfills_once_and_preserves_original_fields() {
    set_usage_clock_for_test(super::rfc3339_millis("2026-09-20T10:00:00+08:00"));
    let dir = super::make_temp_dir("migration-v0-backfill");
    fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("ai_gateway_usage.db");
    create_versioned_usage_db(&path, 0);

    let legacy_at = super::rfc3339_millis("2026-09-09T12:00:00+08:00");
    let canonical_at = super::rfc3339_millis("2026-09-10T12:00:00+08:00");
    let attempt_at = super::rfc3339_millis("2026-09-10T13:00:00+08:00");
    let cancelled_at = super::rfc3339_millis("2026-09-10T14:00:00+08:00");
    let failure_at = super::rfc3339_millis("2026-09-11T12:00:00+08:00");

    let mut legacy = usage_row(legacy_at, "p1", "success", true, None, 4, 1);
    legacy.semantics = "legacy".to_string();
    legacy.present = 0;
    legacy.valid = 0;
    insert_usage_row(&path, &legacy);
    insert_usage_row(
        &path,
        &usage_row(canonical_at, "p1", "success", true, Some(0.5), 10, 5),
    );
    insert_usage_row(&path, &usage_row(failure_at, "p1", "failure", true, None, 5, 0));
    insert_usage_row(
        &path,
        &usage_row(attempt_at, "p1", "success", false, Some(9.9), 50, 50),
    );
    insert_usage_row(
        &path,
        &usage_row(
            super::rfc3339_millis("2026-09-12T12:00:00+08:00"),
            "",
            "failure",
            true,
            None,
            0,
            0,
        ),
    );
    // A whitespace-only provider id is not a real identity either: the backfill
    // must skip it exactly like an empty id, never key a summary on it.
    insert_usage_row(
        &path,
        &usage_row(
            super::rfc3339_millis("2026-09-13T12:00:00+08:00"),
            "   ",
            "success",
            true,
            Some(0.5),
            10,
            5,
        ),
    );
    insert_usage_row(
        &path,
        &usage_row(cancelled_at, "p1", "cancelled", true, None, 0, 0),
    );
    assert_eq!(count_cancelled(&path), 1, "the fixture carries a cancelled row");

    assert_eq!(
        USAGE_DB_VERSION, 3,
        "the per-currency summary key advances the usage database to version 3"
    );

    let store = UsageLogStore::at(&path);
    let now = super::rfc3339_millis("2026-09-20T12:00:00+08:00");
    let history = store
        .provider_usage_history("p1", now)
        .expect("backfilled provider history");

    assert_eq!(raw_user_version(&path), 3, "the marker advances with the backfill");
    assert_eq!(count_cancelled(&path), 0, "version 0 still runs the cancelled cleanup");
    assert!(
        has_table(&path, "provider_usage_metadata"),
        "the migration records coverage metadata"
    );
    assert_eq!(
        summary_provider_ids(&path),
        vec!["p1".to_string()],
        "a whitespace-only historical provider id must never be backfilled"
    );

    assert_eq!(history.earliest_available_day.as_deref(), Some("2026-09-09"));
    assert_eq!(
        history.continuity_start_day.as_deref(),
        Some("2026-09-20"),
        "the migration day is the continuous-recording boundary"
    );
    assert_eq!(history.end_day.as_deref(), Some("2026-09-20"));

    let cumulative = history.cumulative.expect("cumulative");
    assert_eq!(
        cumulative.request_count, 3,
        "legacy + canonical successes and the failure contribute; the attempt and the empty provider do not"
    );
    assert_eq!(cumulative.input_tokens, 19);
    assert_eq!(cumulative.output_tokens, 6);
    assert_eq!(cumulative.total_tokens, 25);
    assert_eq!(cumulative.unpriced_count, 2);
    assert_eq!(
        cumulative.cache_eligible_tokens, 10,
        "only the canonical valid row is cache eligible"
    );
    assert_eq!(cumulative.cache_hit_tokens, 0);
    assert_eq!(cumulative.cache_hit_rate_percent, Some(0.0));

    // Original detail fields are preserved untouched.
    let detail = store.all_records().expect("detail rows");
    assert_eq!(detail.len(), 6, "six rows survive the cancelled-row cleanup");
    assert!(
        detail.iter().any(|row| row.provider_id == "   "),
        "the whitespace-only detail row must be preserved untouched"
    );
    let canonical = detail
        .iter()
        .find(|row| row.timestamp_ms == canonical_at)
        .expect("canonical row");
    assert_eq!(canonical.amount, Some(0.5));
    assert_eq!(canonical.total_tokens, 15);
    assert_eq!(canonical.provider_name, "Provider p1");
    assert!(canonical.terminal);
    assert!(detail.iter().any(|row| !row.terminal), "the attempt stays detail-only");

    // A second open re-reads without backfilling twice.
    let reopened = UsageLogStore::at(&path)
        .provider_usage_history("p1", now)
        .expect("reopened history");
    assert_eq!(
        reopened.cumulative.expect("cumulative").request_count,
        3,
        "the backfill is one-shot"
    );

    clear_usage_clock_for_test();
    let _ = fs::remove_dir_all(&dir);
}

/// AC-005: a version-1 database already ran the cancelled cleanup, so its
/// cancelled rows survive while the version-2 backfill still runs once.
#[test]
fn usage_database_v1_skips_cancelled_cleanup_and_backfills() {
    set_usage_clock_for_test(super::rfc3339_millis("2026-09-20T10:00:00+08:00"));
    let dir = super::make_temp_dir("migration-v1-backfill");
    fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("ai_gateway_usage.db");
    create_versioned_usage_db(&path, 1);
    insert_usage_row(
        &path,
        &usage_row(
            super::rfc3339_millis("2026-09-10T12:00:00+08:00"),
            "p1",
            "success",
            true,
            Some(0.5),
            10,
            5,
        ),
    );
    insert_usage_row(
        &path,
        &usage_row(
            super::rfc3339_millis("2026-09-10T14:00:00+08:00"),
            "p1",
            "cancelled",
            true,
            None,
            0,
            0,
        ),
    );

    let store = UsageLogStore::at(&path);
    let now = super::rfc3339_millis("2026-09-20T12:00:00+08:00");
    let history = store
        .provider_usage_history("p1", now)
        .expect("backfilled history");

    assert_eq!(raw_user_version(&path), 3);
    assert_eq!(
        count_cancelled(&path),
        1,
        "the version-0 cancelled cleanup must not rerun for version 1"
    );
    assert_eq!(history.earliest_available_day.as_deref(), Some("2026-09-10"));
    assert_eq!(
        history.cumulative.expect("cumulative").request_count,
        1,
        "only the retained terminal success counts"
    );

    clear_usage_clock_for_test();
    let _ = fs::remove_dir_all(&dir);
}

/// AC-005: a controlled migration failure (read-only directory) leaves the
/// version marker unadvanced and no summary table behind; restoring write
/// access lets a later open complete the migration.
#[cfg(unix)]
#[test]
fn failed_usage_migration_leaves_no_partial_summary_and_retries() {
    use std::os::unix::fs::PermissionsExt;

    set_usage_clock_for_test(super::rfc3339_millis("2026-09-20T10:00:00+08:00"));
    let dir = super::make_temp_dir("migration-failed-retry");
    fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("ai_gateway_usage.db");
    create_versioned_usage_db(&path, 0);
    insert_usage_row(
        &path,
        &usage_row(
            super::rfc3339_millis("2026-09-10T12:00:00+08:00"),
            "p1",
            "success",
            true,
            Some(0.5),
            10,
            5,
        ),
    );

    let store = UsageLogStore::at(&path);
    let now = super::rfc3339_millis("2026-09-20T12:00:00+08:00");

    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500))
        .expect("make the temp directory read-only");
    let restore = RestoreDirPermissions(dir.clone());
    let failed = store
        .provider_usage_history("p1", now)
        .expect_err("a read-only database cannot complete the migration");
    assert!(!failed.is_empty(), "the failure must carry a message");
    assert_eq!(
        raw_user_version(&path),
        0,
        "a failed migration must not advance the marker"
    );
    assert!(
        !has_table(&path, "provider_daily_usage"),
        "a failed migration must leave no summary table"
    );

    drop(restore);
    let history = store
        .provider_usage_history("p1", now)
        .expect("the retried migration must succeed");
    assert_eq!(raw_user_version(&path), 3);
    assert_eq!(history.earliest_available_day.as_deref(), Some("2026-09-10"));
    assert_eq!(history.cumulative.expect("cumulative").request_count, 1);

    clear_usage_clock_for_test();
    let _ = fs::remove_dir_all(&dir);
}

/// AC-005: a future database version is never downgraded and is not backfilled.
#[test]
fn future_usage_database_version_is_not_downgraded() {
    set_usage_clock_for_test(super::rfc3339_millis("2026-09-20T10:00:00+08:00"));
    let dir = super::make_temp_dir("migration-future-version");
    fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("ai_gateway_usage.db");
    create_versioned_usage_db(&path, 99);
    let row_at = super::rfc3339_millis("2026-09-10T12:00:00+08:00");
    insert_usage_row(&path, &usage_row(row_at, "p1", "success", true, Some(0.5), 10, 5));

    let store = UsageLogStore::at(&path);
    let now = super::rfc3339_millis("2026-09-20T12:00:00+08:00");
    let history = store
        .provider_usage_history("p1", now)
        .expect("a future-version database stays readable");

    assert_eq!(
        raw_user_version(&path),
        99,
        "a future version must be preserved, never downgraded"
    );
    assert!(
        history.days.is_empty(),
        "a future-version database must not be backfilled: {history:?}"
    );
    assert!(
        store
            .all_records()
            .expect("future-version detail rows")
            .iter()
            .any(|row| row.timestamp_ms == row_at),
        "the future-version detail rows must be preserved"
    );

    clear_usage_clock_for_test();
    let _ = fs::remove_dir_all(&dir);
}

/// AC-004/AC-005: concurrent first opens of the same version-0 database
/// backfill once; the marker and the summary are never duplicated.
#[test]
fn concurrent_usage_backfill_is_idempotent() {
    set_usage_clock_for_test(super::rfc3339_millis("2026-09-20T10:00:00+08:00"));
    let dir = super::make_temp_dir("migration-concurrent-backfill");
    fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("ai_gateway_usage.db");
    create_versioned_usage_db(&path, 0);
    insert_usage_row(
        &path,
        &usage_row(
            super::rfc3339_millis("2026-09-10T12:00:00+08:00"),
            "p1",
            "success",
            true,
            Some(0.5),
            10,
            5,
        ),
    );

    let now = super::rfc3339_millis("2026-09-20T12:00:00+08:00");
    let barrier = Barrier::new(3);
    let counts: Vec<Result<u32, String>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..3)
            .map(|_| {
                scope.spawn(|| -> Result<u32, String> {
                    let store = UsageLogStore::at(&path);
                    barrier.wait();
                    store.provider_usage_history("p1", now).map(|history| {
                        history
                            .cumulative
                            .map(|metrics| metrics.request_count)
                            .unwrap_or(0)
                    })
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("a concurrent open must not panic"))
            .collect()
    });

    for count in &counts {
        assert_eq!(
            *count.as_ref().expect("a concurrent open must succeed"),
            1,
            "every concurrent opener sees the single backfilled contribution"
        );
    }
    assert_eq!(raw_user_version(&path), 3);
    let final_history = UsageLogStore::at(&path)
        .provider_usage_history("p1", now)
        .expect("final history");
    assert_eq!(
        final_history.cumulative.expect("cumulative").request_count,
        1,
        "concurrent opens must not duplicate the backfill"
    );

    clear_usage_clock_for_test();
    let _ = fs::remove_dir_all(&dir);
}

/// AC-005: a fault *during* the version-2 backfill — after one grouped
/// contribution has already been inserted inside the migration transaction —
/// rolls the whole transaction back: the version marker stays unadvanced and no
/// partial summary row survives. Dropping the fault lets a later open backfill
/// both providers exactly once.
#[test]
fn failed_backfill_after_partial_contributions_rolls_back_and_retries() {
    set_usage_clock_for_test(super::rfc3339_millis("2026-09-20T10:00:00+08:00"));
    let dir = super::make_temp_dir("migration-backfill-partial-abort");
    fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("ai_gateway_usage.db");
    create_versioned_usage_db(&path, 0);
    insert_usage_row(
        &path,
        &usage_row(
            super::rfc3339_millis("2026-09-10T12:00:00+08:00"),
            "p1",
            "success",
            true,
            Some(0.5),
            10,
            5,
        ),
    );
    insert_usage_row(
        &path,
        &usage_row(
            super::rfc3339_millis("2026-09-11T12:00:00+08:00"),
            "p2",
            "success",
            true,
            Some(0.5),
            10,
            5,
        ),
    );

    // An already-initialized summary table (the state an interrupted attempt
    // leaves) plus a trigger that aborts the second grouped contribution, so
    // the fault lands after the first insert has already been applied.
    let trigger = Connection::open(&path).expect("open raw usage db");
    trigger
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS provider_daily_usage (
                provider_id TEXT NOT NULL,
                day TEXT NOT NULL,
                currency TEXT NOT NULL DEFAULT 'USD',
                provider_name TEXT NOT NULL,
                request_count INTEGER NOT NULL DEFAULT 0,
                successful_request_count INTEGER NOT NULL DEFAULT 0,
                input_tokens INTEGER NOT NULL DEFAULT 0,
                cache_read_tokens INTEGER NOT NULL DEFAULT 0,
                cache_write_tokens INTEGER NOT NULL DEFAULT 0,
                output_tokens INTEGER NOT NULL DEFAULT 0,
                total_tokens INTEGER NOT NULL DEFAULT 0,
                amount REAL NOT NULL DEFAULT 0,
                unpriced_count INTEGER NOT NULL DEFAULT 0,
                cache_hit_tokens INTEGER NOT NULL DEFAULT 0,
                cache_eligible_tokens INTEGER NOT NULL DEFAULT 0,
                cache_rate_eligible_count INTEGER NOT NULL DEFAULT 0,
                first_request_at_ms INTEGER NOT NULL,
                last_request_at_ms INTEGER NOT NULL,
                PRIMARY KEY (provider_id, day, currency)
            );
            CREATE TRIGGER abort_second_backfill_summary
            AFTER INSERT ON provider_daily_usage
            WHEN (SELECT COUNT(*) FROM provider_daily_usage) >= 2
            BEGIN SELECT RAISE(ABORT, 'injected backfill abort'); END;",
        )
        .expect("arm the partial-backfill abort");
    drop(trigger);

    let store = UsageLogStore::at(&path);
    let now = super::rfc3339_millis("2026-09-20T12:00:00+08:00");
    let failed = store
        .provider_usage_history("p1", now)
        .expect_err("the injected backfill abort must fail the open");
    assert!(!failed.is_empty(), "the failure must carry a message");
    assert_eq!(
        raw_user_version(&path),
        0,
        "a failed backfill must not advance the version marker"
    );
    assert_eq!(
        summary_row_count(&path, "p1"),
        0,
        "the contribution applied before the abort must be rolled back"
    );
    assert_eq!(
        summary_row_count(&path, "p2"),
        0,
        "the aborted contribution must not be stored"
    );
    assert_eq!(
        raw_usage_log_count(&path),
        2,
        "the failed migration must leave the retained detail rows unchanged"
    );

    // Dropping the fault lets a later open backfill both providers once.
    let clear = Connection::open(&path).expect("open raw usage db to drop the trigger");
    clear
        .execute_batch("DROP TRIGGER abort_second_backfill_summary")
        .expect("drop the partial-backfill abort");
    drop(clear);

    let retried = store
        .provider_usage_history("p1", now)
        .expect("the retried migration must succeed");
    assert_eq!(raw_user_version(&path), 3, "the retry advances the marker");
    assert_eq!(summary_row_count(&path, "p1"), 1);
    assert_eq!(summary_row_count(&path, "p2"), 1);
    assert_eq!(
        retried.cumulative.expect("p1 cumulative").request_count,
        1,
        "each provider is backfilled exactly once"
    );
    assert_eq!(
        store
            .provider_usage_history("p2", now)
            .expect("p2 history")
            .cumulative
            .expect("p2 cumulative")
            .request_count,
        1
    );

    clear_usage_clock_for_test();
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Ordered fallback models: the one-time migration of the legacy single
// provider-specific fallback into a gateway-model list (REQ-001 / REQ-005;
// AC-001 and the migration half of AC-007).
//
// Every fixture below is raw JSON, so the assertions observe the persisted
// shape instead of a typed member that does not exist yet. A RED is therefore
// an observable mismatch (the legacy key survives, the list is missing, the
// version is not stamped) and never a compilation failure.
// ---------------------------------------------------------------------------

/// The legacy single provider-specific fallback of the fixture below: a full
/// candidate reference carrying its own reasoning declaration and weight, both
/// of which a model-level list has no place for.
fn legacy_pool_fallback_candidate() -> Value {
    json!({
        "provider_id": "p-b",
        "local_model": "local-fallback",
        "upstream_model": "remote-fallback",
        "protocol": "chat_completions",
        "weight": 3,
        "reasoning": {
            "profile": "openai_effort",
            "values": ["high"],
            "supports_disable": false,
            "mappings": [{"effort": "high", "action": {"kind": "enum", "value": "high"}}]
        }
    })
}

/// A schema-3 configuration whose main pool carries the legacy single
/// provider-specific fallback, a regular candidate with its own reasoning
/// declaration and weight, a pool default reasoning preference, a sibling pool
/// without any fallback, two providers with their own credentials and one
/// price row.
fn legacy_pool_fallback_config() -> Value {
    json!({
        "schema_version": 3,
        "enabled": true,
        "port": 17688,
        "keys": [{
            "id": "k-local",
            "label": "k-local",
            "value": "local-key",
            "enabled": true,
            "created_at": 1
        }],
        "providers": [
            {
                "id": "p-a",
                "name": "Provider A",
                "base_url": "https://a.example.invalid/v1",
                "protocol": "chat_completions",
                "enabled": true,
                "keys": [{
                    "id": "key-a",
                    "name": "Key A",
                    "value": "sk-secret-a",
                    "enabled": true,
                    "auto_marked": false,
                    "failure_kind": null,
                    "marked_at": null,
                    "reason": null
                }],
                "mappings": [
                    {
                        "local_model": "local-regular",
                        "upstream_model": "remote-regular",
                        "protocol": "chat_completions",
                        "enabled": true
                    },
                    {
                        "local_model": "local-sibling",
                        "upstream_model": "remote-sibling",
                        "protocol": "chat_completions",
                        "enabled": true
                    }
                ]
            },
            {
                "id": "p-b",
                "name": "Provider B",
                "base_url": "https://b.example.invalid/v1",
                "protocol": "chat_completions",
                "enabled": true,
                "keys": [{
                    "id": "key-b",
                    "name": "Key B",
                    "value": "sk-secret-b",
                    "enabled": true,
                    "auto_marked": false,
                    "failure_kind": null,
                    "marked_at": null,
                    "reason": null
                }],
                "mappings": [{
                    "local_model": "local-fallback",
                    "upstream_model": "remote-fallback",
                    "protocol": "chat_completions",
                    "enabled": true
                }]
            }
        ],
        "model_prices": [{
            "provider_id": "p-a",
            "upstream_model": "remote-regular",
            "input": 1.5
        }],
        "model_pools": [
            {
                "id": "pool-main",
                "name": "Main Pool",
                "model": "main-model",
                "enabled": true,
                "default_reasoning_effort": "high",
                "candidates": [{
                    "provider_id": "p-a",
                    "local_model": "local-regular",
                    "upstream_model": "remote-regular",
                    "protocol": "chat_completions",
                    "weight": 7,
                    "reasoning": {
                        "profile": "openai_effort",
                        "values": ["high"],
                        "supports_disable": false,
                        "mappings": [{"effort": "high", "action": {"kind": "enum", "value": "high"}}]
                    }
                }],
                "fallback": legacy_pool_fallback_candidate()
            },
            {
                "id": "pool-sibling",
                "name": "Sibling Pool",
                "model": "sibling-model",
                "enabled": true,
                "candidates": [{
                    "provider_id": "p-a",
                    "local_model": "local-sibling",
                    "upstream_model": "remote-sibling",
                    "protocol": "chat_completions",
                    "weight": 2
                }]
            }
        ],
        "model_pool_reserved_models": ["retired-model"]
    })
}

/// The persisted pool row with the given id.
fn persisted_pool<'a>(on_disk: &'a Value, pool_id: &str) -> &'a Value {
    on_disk
        .get("model_pools")
        .and_then(Value::as_array)
        .and_then(|pools| {
            pools
                .iter()
                .find(|pool| pool.get("id").and_then(Value::as_str) == Some(pool_id))
        })
        .unwrap_or_else(|| panic!("missing the persisted pool '{pool_id}': {on_disk}"))
}

/// The persisted fallback model list of one pool. A pool without any stored
/// fallback model reads as an empty list.
fn persisted_fallback_models(on_disk: &Value, pool_id: &str) -> Vec<String> {
    persisted_pool(on_disk, pool_id)
        .get("fallback_models")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| entry.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// REQ-001 / REQ-005 / AC-001: a schema-3 pool with one provider-specific
/// fallback migrates exactly once into a one-entry gateway-model list, stamps
/// schema 4 and keeps every unrelated pool value: the regular candidates, their
/// reasoning declarations and weights, the pool default reasoning preference,
/// the sibling pool, the retired alias list, the providers with their
/// credentials and the price table.
#[test]
fn legacy_pool_fallback_object_migrates_to_an_ordered_fallback_model_list() {
    let _home = isolated_temp_home("migration-legacy-pool-fallback");
    write_encrypted_config(&legacy_pool_fallback_config());

    let migrated = read_config().expect("the legacy configuration must stay readable");
    assert_eq!(
        migrated.schema_version, ORDERED_FALLBACK_SCHEMA_VERSION,
        "the migrated configuration must carry schema version 4"
    );

    let on_disk = decrypted_config_json();
    assert_eq!(
        on_disk.get("schema_version").and_then(Value::as_u64),
        Some(u64::from(ORDERED_FALLBACK_SCHEMA_VERSION)),
        "the migrated file must be stamped with schema version 4: {on_disk}"
    );

    let pool = persisted_pool(&on_disk, "pool-main");
    assert_eq!(
        pool.get("fallback_models"),
        Some(&json!(["local-fallback"])),
        "the legacy fallback must migrate to a one-entry gateway-model list: {pool}"
    );
    assert!(
        pool.get("fallback").is_none(),
        "the legacy fallback key must be removed by the migration: {pool}"
    );

    // The regular candidate keeps its identity, weight and reasoning
    // declaration, and the pool default preference stays untouched.
    let candidates = pool
        .get("candidates")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("the migrated pool must keep its candidates: {pool}"));
    assert_eq!(
        candidates.len(),
        1,
        "the regular candidates must survive the migration: {pool}"
    );
    let regular = &candidates[0];
    assert_eq!(regular.get("provider_id"), Some(&json!("p-a")));
    assert_eq!(regular.get("local_model"), Some(&json!("local-regular")));
    assert_eq!(regular.get("upstream_model"), Some(&json!("remote-regular")));
    assert_eq!(regular.get("protocol"), Some(&json!("chat_completions")));
    assert_eq!(
        regular.get("weight"),
        Some(&json!(7)),
        "the regular candidate's weight must be unchanged: {regular}"
    );
    assert_eq!(
        regular.get("reasoning").and_then(|reasoning| reasoning.get("profile")),
        Some(&json!("openai_effort")),
        "the regular candidate's reasoning declaration must be unchanged: {regular}"
    );
    assert_eq!(
        regular
            .get("reasoning")
            .and_then(|reasoning| reasoning.get("mappings"))
            .and_then(Value::as_array)
            .map(|mappings| mappings.len()),
        Some(1),
        "the regular candidate's reasoning mappings must be unchanged: {regular}"
    );
    assert_eq!(
        pool.get("default_reasoning_effort"),
        Some(&json!("high")),
        "the pool default reasoning preference must be unchanged: {pool}"
    );

    // A pool without a legacy fallback migrates to an empty list.
    assert!(
        persisted_fallback_models(&on_disk, "pool-sibling").is_empty(),
        "a pool without a legacy fallback must migrate to an empty list: {on_disk}"
    );

    // The unrelated pool, alias, provider and price values stay unchanged.
    let sibling = persisted_pool(&on_disk, "pool-sibling");
    assert_eq!(sibling.get("model"), Some(&json!("sibling-model")));
    assert_eq!(sibling.get("name"), Some(&json!("Sibling Pool")));
    assert_eq!(
        sibling
            .get("candidates")
            .and_then(Value::as_array)
            .map(|candidates| candidates[0].get("local_model").cloned()),
        Some(Some(json!("local-sibling"))),
        "the sibling pool's candidates must be unchanged: {sibling}"
    );
    assert_eq!(
        on_disk.get("model_pool_reserved_models"),
        Some(&json!(["retired-model"])),
        "the retired alias list must be unchanged: {on_disk}"
    );
    let providers = on_disk
        .get("providers")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("the migrated configuration must keep its providers: {on_disk}"));
    assert_eq!(providers.len(), 2, "both providers must survive: {on_disk}");
    assert_eq!(
        providers[1]
            .get("keys")
            .and_then(Value::as_array)
            .map(|keys| keys[0].get("value").cloned()),
        Some(Some(json!("sk-secret-b"))),
        "the provider credentials must be unchanged: {on_disk}"
    );
    assert_eq!(
        on_disk
            .get("model_prices")
            .and_then(Value::as_array)
            .map(|rows| rows[0].get("input").cloned()),
        Some(Some(json!(1.5))),
        "the price table must be unchanged: {on_disk}"
    );
}

/// REQ-005 / AC-007: the migration runs exactly once. A second read of the
/// migrated file neither rewrites it nor changes the migrated list.
#[test]
fn legacy_pool_fallback_migration_is_stamped_once_and_a_second_read_does_not_rewrite() {
    let _home = isolated_temp_home("migration-legacy-pool-fallback-once");
    write_encrypted_config(&legacy_pool_fallback_config());

    read_config().expect("the first read must migrate the legacy configuration");
    let bytes_after_migration = raw_config_bytes();
    let migrated_once = decrypted_config_json();
    assert_eq!(
        persisted_fallback_models(&migrated_once, "pool-main"),
        vec!["local-fallback".to_string()],
        "the first read must migrate the legacy fallback: {migrated_once}"
    );

    read_config().expect("the second read must stay readable");
    assert_eq!(
        raw_config_bytes(),
        bytes_after_migration,
        "a second read must not rewrite the migrated configuration"
    );
    let migrated_twice = decrypted_config_json();
    assert_eq!(
        persisted_fallback_models(&migrated_twice, "pool-main"),
        vec!["local-fallback".to_string()],
        "a second read must keep the migrated list: {migrated_twice}"
    );
    assert_eq!(
        migrated_twice.get("schema_version").and_then(Value::as_u64),
        Some(u64::from(ORDERED_FALLBACK_SCHEMA_VERSION)),
        "the migrated file must stay stamped with schema version 4: {migrated_twice}"
    );
}

/// REQ-001 / AC-007: a current-version configuration with a missing or null
/// fallback value reads as an empty list and is never rewritten, so a
/// current-schema file keeps its exact bytes.
#[test]
fn current_version_pool_without_a_fallback_value_is_not_rewritten() {
    let _home = isolated_temp_home("migration-current-version-pool");
    let mut config = legacy_pool_fallback_config();
    config["schema_version"] =
        json!(crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION);
    // The current-version file carries no legacy fallback at all, and its
    // sibling pool carries an explicit null.
    let pools = config["model_pools"].as_array_mut().expect("model pools");
    let main = pools
        .iter_mut()
        .find(|pool| pool["id"] == "pool-main")
        .expect("the main pool");
    main.as_object_mut()
        .expect("the main pool object")
        .remove("fallback");
    let sibling = pools
        .iter_mut()
        .find(|pool| pool["id"] == "pool-sibling")
        .expect("the sibling pool");
    sibling["fallback"] = json!(null);
    write_encrypted_config(&config);
    let bytes_before = raw_config_bytes();

    let read = read_config().expect("the current-version configuration must stay readable");
    assert_eq!(
        read.schema_version,
        crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION,
        "a current-version configuration must keep its version"
    );
    assert_eq!(
        raw_config_bytes(),
        bytes_before,
        "a current-version configuration must never be rewritten"
    );
}

#[test]
fn opencode_zen_sidecar_schema5_migration_red() {
    let _home = isolated_temp_home("migration-schema5-opencode-zen");
    let cfg = json!({
        "schema_version": 4,
        "enabled": true,
        "providers": [
            {
                "id": "target",
                "name": "OpenCode Zen Free",
                "base_url": "https://opencode.ai/zen/v1",
                "api_key": "sk-target",
                "protocol": "chat_completions",
                "mappings": [{"local_model": "zen-free-glm", "upstream_model": "glm-5.3-flash-free", "enabled": true}],
                "keys": [{"id": "k", "name": "Default", "value": "sk-target"}]
            },
            {
                "id": "other",
                "name": "Other",
                "base_url": "https://other.example.com/v1",
                "api_key": "sk-other",
                "protocol": "chat_completions",
                "mappings": []
            }
        ]
    });
    write_encrypted_config(&cfg);
    let pre_bytes = raw_config_bytes();
    let backup_path = config_path().unwrap().parent().unwrap().join("ai_gateway.json.bak-pre-schema5");
    let _ = fs::remove_file(&backup_path);

    read_config().expect("first read must migrate");
    let on_disk = decrypted_config_json();
    let providers = on_disk["providers"].as_array().expect("providers");
    let target = providers.iter().find(|p| p["id"] == "target").expect("target");
    assert_eq!(target["template_id"], "opencode-zen-free");
    assert_eq!(target["mappings"].as_array().unwrap().len(), 1);
    let other = providers.iter().find(|p| p["id"] == "other").expect("other");
    assert!(other.get("template_id").is_none() || other["template_id"].is_null());
    assert_eq!(on_disk["schema_version"], crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION);

    let bytes_after = raw_config_bytes();
    read_config().expect("second read");
    assert_eq!(raw_config_bytes(), bytes_after);

    assert!(backup_path.exists());
    let backup_bytes = fs::read(&backup_path).expect("backup bytes");
    assert_eq!(backup_bytes, pre_bytes);
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(&backup_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    // second read does not overwrite backup
    assert_eq!(fs::read(&backup_path).unwrap(), pre_bytes);
}

#[test]
fn opencode_zen_sidecar_schema5_counterexamples_red() {
    let cases = [
        ("Other Name", "https://opencode.ai/zen/v1", None),
        ("OpenCode Zen Free", "https://example.com/zen/v1", None),
        ("OpenCode Zen Free", "https://opencode.ai/zen/v1", Some("existing-template")),
    ];
    for (name, url, tid) in cases {
        let _home = isolated_temp_home("migration-schema5-counterexample");
        let mut provider = json!({
            "id": "target",
            "name": name,
            "base_url": url,
            "api_key": "sk-target",
            "protocol": "chat_completions",
            "mappings": []
        });
        if let Some(t) = tid {
            provider["template_id"] = json!(t);
        }
        let cfg = json!({
            "schema_version": 4,
            "enabled": true,
            "providers": [provider]
        });
        write_encrypted_config(&cfg);
        read_config().expect("read");
        let on_disk = decrypted_config_json();
        let target = &on_disk["providers"][0];
        if tid.is_some() {
            assert_eq!(target["template_id"], tid.unwrap());
        } else {
            assert!(target.get("template_id").is_none() || target["template_id"].is_null());
        }
    }
}

/// A saved built-in OpenCode Zen Free template snapshot that still carries the
/// legacy direct transport must be repaired to the sidecar transport on read,
/// while unrelated custom templates stay direct.
#[test]
fn zen_free_template_transport_repaired_on_read() {
    for (schema, transport) in [(4u32, None), (5u32, Some("direct")), (6u32, Some("direct"))] {
        let _home = isolated_temp_home(&format!("migration-zen-free-transport-{schema}"));
        let mut template = json!({
            "id": "opencode-zen-free",
            "name": "OpenCode Zen Free",
            "base_url": "https://opencode.ai/zen/v1",
            "protocol": "chat_completions",
            "source": "https://opencode.ai/zen/v1/models",
            "models_url": "https://opencode.ai/zen/v1/models",
            "models": [{"upstream_model": "glm-5.3-flash-free", "protocol": "chat_completions"}]
        });
        if let Some(value) = transport {
            template["transport_strategy"] = json!(value);
        }
        let cfg = json!({
            "schema_version": schema,
            "enabled": true,
            "providers": [
                {
                    "id": "bound",
                    "name": "OpenCode Zen Free",
                    "base_url": "https://opencode.ai/zen/v1",
                    "protocol": "chat_completions",
                    "template_id": "opencode-zen-free",
                    "enabled": true,
                    "keys": [{"id": "k", "name": "Default", "value": "SAFE_FIXTURE_sk-bound", "enabled": true, "auto_marked": false, "failure_kind": null, "marked_at": null, "reason": null}],
                    "mappings": [{"local_model": "zen-free-glm", "upstream_model": "glm-5.3-flash-free", "enabled": true}]
                },
                {
                    "id": "unrelated",
                    "name": "Custom Direct",
                    "base_url": "https://opencode.ai/zen/v1",
                    "protocol": "chat_completions",
                    "template_id": "custom-direct",
                    "mappings": []
                }
            ],
            "model_prices": [
                {"provider_id": "bound", "upstream_model": "glm-5.3-flash-free", "input": 1.0}
            ],
            "provider_templates": [
                {
                    "template_id": "opencode-zen-free",
                    "template": template,
                    "synced_at": 123,
                    "source": "https://opencode.ai/zen/v1/models"
                },
                {
                    "template_id": "custom-direct",
                    "template": {
                        "id": "custom-direct",
                        "name": "Custom Direct",
                        "base_url": "https://opencode.ai/zen/v1",
                        "protocol": "chat_completions",
                        "transport_strategy": "direct",
                        "models": []
                    },
                    "synced_at": 456,
                    "source": "https://example.com/models"
                }
            ]
        });
        write_encrypted_config(&cfg);
        let before = raw_config_bytes();

        let loaded = read_config().expect("older config must migrate and read");
        assert_eq!(
            loaded.schema_version,
            crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION,
            "migrated config must reach the current schema"
        );

        let zen_state = loaded
            .provider_templates
            .iter()
            .find(|state| state.template_id == "opencode-zen-free")
            .expect("the Zen Free template state must survive");
        let zen_template = zen_state.template.as_ref().expect("Zen Free snapshot");
        let zen_json = serde_json::to_value(zen_template).expect("serialize template");
        assert_eq!(
            zen_json["transport_strategy"], "opencode_zen_sidecar",
            "the repaired Zen Free snapshot must use the sidecar transport"
        );
        assert_eq!(
            zen_json["models_url"], "https://opencode.ai/zen/v1/models",
            "the existing canonical models_url on the Zen Free snapshot must survive"
        );

        let custom_state = loaded
            .provider_templates
            .iter()
            .find(|state| state.template_id == "custom-direct")
            .expect("the unrelated custom template must survive");
        let custom_json = serde_json::to_value(custom_state.template.as_ref().unwrap()).expect("serialize custom");
        assert_eq!(
            custom_json["transport_strategy"], "direct",
            "an unrelated custom template must stay direct even on the same URL"
        );

        // Provider, mappings, keys and prices survive.
        let bound = loaded.providers.iter().find(|p| p.id == "bound").expect("bound provider");
        assert_eq!(bound.transport, crate::ai_gateway::TransportStrategy::OpencodeZenSidecar);
        assert_eq!(bound.mappings.len(), 1);
        assert_eq!(bound.mappings[0].local_model, "zen-free-glm");
        assert_eq!(bound.keys.len(), 1);
        assert_eq!(bound.keys[0].value, "SAFE_FIXTURE_sk-bound");
        assert!(bound.enabled);
        assert_eq!(loaded.model_prices.len(), 1);

        let custom = loaded
            .providers
            .iter()
            .find(|p| p.id == "unrelated")
            .expect("custom-direct bound provider");
        assert_eq!(custom.transport, crate::ai_gateway::TransportStrategy::Direct);

        let after = raw_config_bytes();
        assert_ne!(after, before, "an older config must persist repaired bytes");

        // Second read is side-effect free.
        let stable = raw_config_bytes();
        let _second = read_config().expect("second read");
        assert_eq!(raw_config_bytes(), stable, "a second read must not rewrite");
    }

    // Current and future versions must not rerun the migration or rewrite bytes.
    for schema in [
        crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION,
        99u32,
    ] {
        let _home = isolated_temp_home(&format!("migration-zen-free-transport-current-{schema}"));
        let cfg = json!({
            "schema_version": schema,
            "enabled": true,
            "providers": [],
            "provider_templates": [
                {
                    "template_id": "opencode-zen-free",
                    "template": {
                        "id": "opencode-zen-free",
                        "name": "OpenCode Zen Free",
                        "base_url": "https://opencode.ai/zen/v1",
                        "protocol": "chat_completions",
                        "transport_strategy": "direct",
                        "models": []
                    },
                    "synced_at": 123,
                    "source": "https://opencode.ai/zen/v1/models"
                }
            ]
        });
        write_encrypted_config(&cfg);
        let before = raw_config_bytes();
        let _loaded = read_config().expect("current/future config must stay readable");
        assert_eq!(
            raw_config_bytes(),
            before,
            "a current or future version must not be rewritten"
        );
        let on_disk = decrypted_config_json();
        let state = on_disk["provider_templates"][0]["template"].clone();
        assert_eq!(
            state["transport_strategy"], "direct",
            "a current or future version must not rerun the transport migration"
        );
    }
}

#[test]
fn zen_free_model_list_schema8_repairs_models_url() {
    // Older schemas repair transport + models_url as applicable; custom template untouched.
    for (schema, transport) in [(5u32, Some("direct")), (6u32, Some("direct")), (7u32, Some("opencode_zen_sidecar"))] {
        let _home = isolated_temp_home(&format!("migration-zen-free-models-url-{schema}"));
        let mut template = json!({
            "id": "opencode-zen-free",
            "name": "OpenCode Zen Free",
            "base_url": "https://opencode.ai/zen/v1",
            "protocol": "chat_completions",
            "source": "https://opencode.ai/zen/v1/models",
            "models": [{"upstream_model": "glm-5.3-flash-free", "protocol": "chat_completions"}]
        });
        if let Some(value) = transport {
            template["transport_strategy"] = json!(value);
        }
        // models_url intentionally omitted (null/blank repair case)
        let cfg = json!({
            "schema_version": schema,
            "enabled": true,
            "providers": [
                {
                    "id": "bound",
                    "name": "OpenCode Zen Free",
                    "base_url": "https://opencode.ai/zen/v1",
                    "protocol": "chat_completions",
                    "template_id": "opencode-zen-free",
                    "enabled": true,
                    "keys": [{"id": "k", "name": "Default", "value": "SAFE_FIXTURE_sk-bound", "enabled": true, "auto_marked": false, "failure_kind": null, "marked_at": null, "reason": null}],
                    "mappings": [{"local_model": "zen-free-glm", "upstream_model": "glm-5.3-flash-free", "enabled": true}]
                },
                {
                    "id": "unrelated",
                    "name": "Custom Direct",
                    "base_url": "https://opencode.ai/zen/v1",
                    "protocol": "chat_completions",
                    "template_id": "custom-direct",
                    "mappings": []
                }
            ],
            "model_prices": [
                {"provider_id": "bound", "upstream_model": "glm-5.3-flash-free", "input": 1.0}
            ],
            "provider_templates": [
                {
                    "template_id": "opencode-zen-free",
                    "template": template,
                    "synced_at": 123,
                    "source": "https://opencode.ai/zen/v1/models"
                },
                {
                    "template_id": "custom-direct",
                    "template": {
                        "id": "custom-direct",
                        "name": "Custom Direct",
                        "base_url": "https://opencode.ai/zen/v1",
                        "protocol": "chat_completions",
                        "transport_strategy": "direct",
                        "models_url": "https://custom.example.com/models",
                        "models": []
                    },
                    "synced_at": 456,
                    "source": "https://example.com/models"
                }
            ]
        });
        write_encrypted_config(&cfg);
        let before = raw_config_bytes();

        let loaded = read_config().expect("older config must migrate and read");
        assert_eq!(
            loaded.schema_version,
            crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION,
            "migrated config must reach the current schema"
        );

        let zen_state = loaded
            .provider_templates
            .iter()
            .find(|state| state.template_id == "opencode-zen-free")
            .expect("the Zen Free template state must survive");
        let zen_template = zen_state.template.as_ref().expect("Zen Free snapshot");
        let zen_json = serde_json::to_value(zen_template).expect("serialize template");
        assert_eq!(
            zen_json["models_url"], "https://opencode.ai/zen/v1/models",
            "repaired Zen Free snapshot must carry canonical models_url"
        );

        let custom_state = loaded
            .provider_templates
            .iter()
            .find(|state| state.template_id == "custom-direct")
            .expect("the unrelated custom template must survive");
        let custom_json = serde_json::to_value(custom_state.template.as_ref().unwrap()).expect("serialize custom");
        assert_eq!(
            custom_json["models_url"], "https://custom.example.com/models",
            "an unrelated custom template models_url must stay unchanged"
        );

        // data preserved
        let bound = loaded.providers.iter().find(|p| p.id == "bound").expect("bound provider");
        assert_eq!(bound.mappings.len(), 1);
        assert_eq!(bound.mappings[0].local_model, "zen-free-glm");
        assert_eq!(bound.keys.len(), 1);
        assert_eq!(bound.keys[0].value, "SAFE_FIXTURE_sk-bound");
        assert!(bound.enabled);
        assert_eq!(loaded.model_prices.len(), 1);

        let after = raw_config_bytes();
        assert_ne!(after, before, "an older config must persist repaired bytes");

        // second read no rewrite
        let stable = raw_config_bytes();
        let _second = read_config().expect("second read");
        assert_eq!(raw_config_bytes(), stable, "a second read must not rewrite");
    }

    // Current and future versions untouched.
    for schema in [crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION, 99u32] {
        let _home = isolated_temp_home(&format!("migration-zen-free-models-url-current-{schema}"));
        let cfg = json!({
            "schema_version": schema,
            "enabled": true,
            "providers": [],
            "provider_templates": [
                {
                    "template_id": "opencode-zen-free",
                    "template": {
                        "id": "opencode-zen-free",
                        "name": "OpenCode Zen Free",
                        "base_url": "https://opencode.ai/zen/v1",
                        "protocol": "chat_completions",
                        "transport_strategy": "direct",
                        "models": []
                    },
                    "synced_at": 123,
                    "source": "https://opencode.ai/zen/v1/models"
                }
            ]
        });
        write_encrypted_config(&cfg);
        let before = raw_config_bytes();
        let _loaded = read_config().expect("current/future config must stay readable");
        assert_eq!(raw_config_bytes(), before, "a current or future version must not be rewritten");
        let on_disk = decrypted_config_json();
        let state = on_disk["provider_templates"][0]["template"].clone();
        assert!(state.get("models_url").is_none() || state["models_url"].is_null(),
            "a current or future version must not repair models_url");
    }
}

#[test]
fn zen_free_inference_endpoint_schema9_migrates_base_url() {
    for schema in [5u32, 6, 7, 8] {
        let _home = isolated_temp_home(&format!("migration-zen-free-inference-{schema}"));
        let cfg = json!({
            "schema_version": schema,
            "enabled": true,
            "providers": [
                {
                    "id": "bound",
                    "name": "OpenCode Zen Free",
                    "base_url": "https://opencode.ai/zen/v1",
                    "protocol": "chat_completions",
                    "template_id": "opencode-zen-free",
                    "enabled": true,
                    "keys": [{"id": "k", "name": "Default", "value": "SAFE_FIXTURE_sk-bound", "enabled": true, "auto_marked": false, "failure_kind": null, "marked_at": null, "reason": null}],
                    "mappings": [{"local_model": "zen-free-glm", "upstream_model": "glm-5.3-flash-free", "enabled": true}],
                    "transport": "opencode_zen_sidecar"
                },
                {
                    "id": "custom",
                    "name": "Custom Direct",
                    "base_url": "https://custom.example.com/v1",
                    "protocol": "chat_completions",
                    "template_id": "custom-direct",
                    "mappings": []
                }
            ],
            "model_prices": [
                {"provider_id": "bound", "upstream_model": "glm-5.3-flash-free", "input": 1.0}
            ],
            "provider_templates": [
                {
                    "template_id": "opencode-zen-free",
                    "template": {
                        "id": "opencode-zen-free",
                        "name": "OpenCode Zen Free",
                        "base_url": "https://opencode.ai/zen/v1",
                        "protocol": "chat_completions",
                        "source": "https://opencode.ai/zen/v1/models",
                        "models_url": "https://opencode.ai/zen/v1/models",
                        "transport_strategy": "opencode_zen_sidecar",
                        "models": [{"upstream_model": "glm-5.3-flash-free", "protocol": "chat_completions"}]
                    },
                    "synced_at": 123,
                    "source": "https://opencode.ai/zen/v1/models"
                },
                {
                    "template_id": "custom-direct",
                    "template": {
                        "id": "custom-direct",
                        "name": "Custom Direct",
                        "base_url": "https://custom.example.com/v1",
                        "protocol": "chat_completions",
                        "transport_strategy": "direct",
                        "models_url": "https://custom.example.com/v1/models",
                        "models": []
                    },
                    "synced_at": 456,
                    "source": "https://custom.example.com/v1/models"
                }
            ]
        });
        write_encrypted_config(&cfg);
        let before = raw_config_bytes();

        let loaded = read_config().expect("older config must migrate and read");
        assert_eq!(
            loaded.schema_version,
            crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION,
            "migrated config must reach the current schema"
        );

        let zen_state = loaded
            .provider_templates
            .iter()
            .find(|state| state.template_id == "opencode-zen-free")
            .expect("the Zen Free template state must survive");
        let zen_template = zen_state.template.as_ref().expect("Zen Free snapshot");
        let zen_json = serde_json::to_value(zen_template).expect("serialize template");
        assert_eq!(
            zen_json["base_url"], "https://opencode.ai/inference/openai/v1",
            "the migrated Zen Free template base_url must use the inference endpoint"
        );
        assert_eq!(
            zen_json["models_url"], "https://opencode.ai/zen/v1/models",
            "the existing canonical models_url on the Zen Free snapshot must survive"
        );

        let bound = loaded.providers.iter().find(|p| p.id == "bound").expect("bound provider");
        assert_eq!(bound.base_url, "https://opencode.ai/inference/openai/v1");
        assert_eq!(bound.mappings.len(), 1);
        assert_eq!(bound.keys.len(), 1);
        assert_eq!(bound.keys[0].value, "SAFE_FIXTURE_sk-bound");

        let custom = loaded
            .providers
            .iter()
            .find(|p| p.id == "custom")
            .expect("custom provider");
        assert_eq!(custom.base_url, "https://custom.example.com/v1");

        let custom_state = loaded
            .provider_templates
            .iter()
            .find(|state| state.template_id == "custom-direct")
            .expect("the unrelated custom template must survive");
        let custom_json = serde_json::to_value(custom_state.template.as_ref().unwrap()).expect("serialize custom");
        assert_eq!(custom_json["base_url"], "https://custom.example.com/v1");

        let after = raw_config_bytes();
        assert_ne!(after, before, "an older config must persist migrated bytes");

        // Second read is side-effect free.
        let stable = raw_config_bytes();
        let _second = read_config().expect("second read");
        assert_eq!(raw_config_bytes(), stable, "a second read must not rewrite");
    }

    // Current and future versions must not rerun the migration or rewrite bytes.
    for schema in [
        crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION,
        99u32,
    ] {
        let _home = isolated_temp_home(&format!("migration-zen-free-inference-current-{schema}"));
        let cfg = json!({
            "schema_version": schema,
            "enabled": true,
            "providers": [
                {
                    "id": "bound",
                    "name": "OpenCode Zen Free",
                    "base_url": "https://opencode.ai/zen/v1",
                    "protocol": "chat_completions",
                    "template_id": "opencode-zen-free",
                    "mappings": []
                }
            ],
            "provider_templates": [
                {
                    "template_id": "opencode-zen-free",
                    "template": {
                        "id": "opencode-zen-free",
                        "name": "OpenCode Zen Free",
                        "base_url": "https://opencode.ai/zen/v1",
                        "protocol": "chat_completions",
                        "transport_strategy": "opencode_zen_sidecar",
                        "models": []
                    },
                    "synced_at": 123,
                    "source": "https://opencode.ai/zen/v1/models"
                }
            ]
        });
        write_encrypted_config(&cfg);
        let before = raw_config_bytes();
        let _loaded = read_config().expect("current/future config must stay readable");
        assert_eq!(
            raw_config_bytes(),
            before,
            "a current or future version must not be rewritten"
        );
        let on_disk = decrypted_config_json();
        let state = on_disk["provider_templates"][0]["template"].clone();
        assert_eq!(
            state["base_url"], "https://opencode.ai/zen/v1",
            "a current or future version must not rerun the base_url migration"
        );
    }
}

// ---------------------------------------------------------------------------
// Schema-10 CommandCode plan-template migration (REQ-003 / AC-004 / AC-005)
//
// Every fixture is raw JSON and every assertion observes either the in-memory
// config returned by `read_config()` or the decrypted on-disk JSON, so a red is
// an observable mismatch (schema stays 9, binding stays `commandcode`, template
// state never moves) rather than a compile error from a missing internal symbol.
// ---------------------------------------------------------------------------

const COMMANDCODE_BASE_URL: &str = "https://api.commandcode.ai/provider/v1";
const COMMANDCODE_MODELS_URL: &str = "https://api.commandcode.ai/provider/v1/models";

/// A schema-9 fixture with one `commandcode`-bound provider carrying every
/// user-maintained field, one `commandcode` template snapshot whose name is
/// supplied by the caller, and a deleted legacy template id alongside an
/// unrelated id that must survive.
fn commandcode_schema9_fixture(template_name: &str) -> Value {
    json!({
        "schema_version": 9,
        "enabled": true,
        "providers": [{
            "id": "cc-bound",
            "name": "My CommandCode",
            "base_url": COMMANDCODE_BASE_URL,
            "protocol": "chat_completions",
            "template_id": "commandcode",
            "enabled": true,
            "keys": [super::pool_key("key-cc", "Default", "SAFE_FIXTURE_sk-cc", true)],
            "default_model": "cc-default-model",
            "weight": 6,
            "tags": ["prod", "cc"],
            "icon": "commandcode-custom-icon",
            "mappings": [
                {"local_model": "local-cc", "upstream_model": "remote-cc", "enabled": true}
            ],
            "ignored_models": ["retired-cc-model"]
        }],
        "model_prices": [
            {"provider_id": "cc-bound", "upstream_model": "remote-cc", "input": 1.25, "output": 2.5}
        ],
        "provider_templates": [{
            "template_id": "commandcode",
            "synced_at": 123456789,
            "source": COMMANDCODE_MODELS_URL,
            "template": {
                "id": "commandcode",
                "name": template_name,
                "base_url": COMMANDCODE_BASE_URL,
                "protocol": "chat_completions",
                "sync_strategy": "generic",
                "quota_strategy": "commandcode",
                "error_strategy": "generic",
                "source": COMMANDCODE_MODELS_URL,
                "models_url": COMMANDCODE_MODELS_URL,
                "models": [
                    {"upstream_model": "remote-cc", "protocol": "chat_completions"}
                ],
                "icon": "commandcode"
            }
        }],
        "deleted_template_ids": ["commandcode", "unrelated-deleted"]
    })
}

/// AC-004: the first read of a schema-9 config rebinds a `commandcode` provider
/// and its persisted template state to `commandcode-max`, stamps schema 12,
/// renames the default template name and removes the deleted legacy id while
/// every user-maintained field survives unchanged.
#[test]
fn commandcode_schema9_binding_migrates_to_max_and_preserves_user_data() {
    let _home = isolated_temp_home("migration-commandcode-schema10");
    write_encrypted_config(&commandcode_schema9_fixture("CommandCode"));

    let loaded = read_config().expect("the schema-9 config must stay readable");
    assert_eq!(
        loaded.schema_version, 12,
        "the read must advance the persisted config to schema 12"
    );

    let provider = loaded
        .providers
        .iter()
        .find(|provider| provider.id == "cc-bound")
        .expect("the bound provider must be preserved");
    assert_eq!(
        provider.template_id.as_deref(),
        Some("commandcode-max"),
        "a commandcode-bound provider must be rebound to commandcode-max"
    );
    assert_eq!(provider.name, "My CommandCode");
    assert_eq!(provider.base_url, COMMANDCODE_BASE_URL);
    assert!(provider.enabled);
    assert_eq!(provider.keys.len(), 1);
    assert_eq!(provider.keys[0].id, "key-cc");
    assert_eq!(provider.keys[0].name, "Default");
    assert_eq!(provider.keys[0].value, "SAFE_FIXTURE_sk-cc");
    assert!(provider.keys[0].enabled);
    assert_eq!(provider.default_model.as_deref(), Some("cc-default-model"));
    assert_eq!(provider.weight, 6);
    assert_eq!(provider.tags, vec!["prod".to_string(), "cc".to_string()]);
    assert_eq!(provider.icon.as_deref(), Some("commandcode-custom-icon"));
    assert_eq!(provider.mappings.len(), 1);
    assert_eq!(provider.mappings[0].local_model, "local-cc");
    assert_eq!(provider.mappings[0].upstream_model, "remote-cc");
    assert!(provider.mappings[0].enabled);
    assert_eq!(provider.ignored_models, vec!["retired-cc-model".to_string()]);
    assert_eq!(loaded.model_prices.len(), 1);
    assert_eq!(loaded.model_prices[0].provider_id.as_deref(), Some("cc-bound"));
    assert_eq!(loaded.model_prices[0].upstream_model, "remote-cc");
    assert_eq!(loaded.model_prices[0].input, 1.25);

    assert!(
        !loaded
            .provider_templates
            .iter()
            .any(|state| state.template_id == "commandcode"),
        "the stale commandcode template state must not survive"
    );
    let max_states: Vec<_> = loaded
        .provider_templates
        .iter()
        .filter(|state| state.template_id == "commandcode-max")
        .collect();
    assert_eq!(max_states.len(), 1, "exactly one commandcode-max state must exist");
    let state = max_states[0];
    assert_eq!(state.synced_at, Some(123456789));
    assert_eq!(state.source.as_deref(), Some(COMMANDCODE_MODELS_URL));
    let template = state.template.as_ref().expect("the migrated snapshot");
    assert_eq!(template.id, "commandcode-max");
    assert_eq!(template.name, "CommandCode Max");
    assert_eq!(template.base_url, COMMANDCODE_BASE_URL);
    assert_eq!(template.models_url.as_deref(), Some(COMMANDCODE_MODELS_URL));
    assert_eq!(template.models.len(), 1);
    assert_eq!(template.models[0].upstream_model, "remote-cc");

    assert!(
        !loaded.deleted_template_ids.iter().any(|id| id == "commandcode"),
        "the deleted commandcode id must be removed"
    );
    for new_id in [
        "commandcode-go",
        "commandcode-goat",
        "commandcode-pro",
        "commandcode-max",
    ] {
        assert!(
            !loaded.deleted_template_ids.iter().any(|id| id == new_id),
            "migration must not add {new_id} to deleted_template_ids"
        );
    }
    assert!(
        loaded.deleted_template_ids.iter().any(|id| id == "unrelated-deleted"),
        "an unrelated deleted id must be preserved"
    );

    let on_disk = decrypted_config_json();
    assert_eq!(on_disk["schema_version"], json!(12));
    let disk_provider = on_disk["providers"]
        .as_array()
        .expect("providers")
        .iter()
        .find(|provider| provider["id"] == "cc-bound")
        .expect("persisted provider");
    assert_eq!(disk_provider["template_id"], json!("commandcode-max"));
    assert_eq!(disk_provider["name"], json!("My CommandCode"));
    assert_eq!(disk_provider["default_model"], json!("cc-default-model"));
    assert_eq!(disk_provider["weight"], json!(6));
    assert_eq!(disk_provider["icon"], json!("commandcode-custom-icon"));
    assert_eq!(disk_provider["tags"], json!(["prod", "cc"]));
    assert_eq!(disk_provider["ignored_models"], json!(["retired-cc-model"]));
    assert_eq!(disk_provider["keys"][0]["value"], json!("SAFE_FIXTURE_sk-cc"));
    let disk_states = on_disk["provider_templates"]
        .as_array()
        .expect("provider_templates");
    assert!(!disk_states.iter().any(|state| state["template_id"] == json!("commandcode")));
    let disk_max = disk_states
        .iter()
        .find(|state| state["template_id"] == json!("commandcode-max"))
        .expect("persisted commandcode-max state");
    assert_eq!(disk_max["template"]["id"], json!("commandcode-max"));
    assert_eq!(disk_max["template"]["name"], json!("CommandCode Max"));
    let disk_deleted = on_disk["deleted_template_ids"]
        .as_array()
        .expect("deleted_template_ids");
    assert!(!disk_deleted.iter().any(|id| id == &json!("commandcode")));
}

/// AC-004: a customized persisted template name is preserved when the state
/// moves to `commandcode-max`; only the exact default name is renamed.
#[test]
fn commandcode_schema9_custom_template_name_is_preserved() {
    let _home = isolated_temp_home("migration-commandcode-custom-name");
    write_encrypted_config(&commandcode_schema9_fixture("My CC"));

    let loaded = read_config().expect("the schema-9 config must stay readable");
    assert_eq!(loaded.schema_version, 12, "the read must stamp schema 12");
    let state = loaded
        .provider_templates
        .iter()
        .find(|state| state.template_id == "commandcode-max")
        .expect("the template state must move to commandcode-max");
    let template = state.template.as_ref().expect("the migrated snapshot");
    assert_eq!(template.id, "commandcode-max");
    assert_eq!(template.name, "My CC", "a customized template name must not be overwritten");

    let on_disk = decrypted_config_json();
    let disk_max = on_disk["provider_templates"]
        .as_array()
        .expect("provider_templates")
        .iter()
        .find(|state| state["template_id"] == json!("commandcode-max"))
        .expect("persisted commandcode-max state");
    assert_eq!(disk_max["template"]["name"], json!("My CC"));
}

/// AC-004 / Error boundary: when a schema-9 config already carries both a
/// `commandcode` and a `commandcode-max` template state, migration keeps the
/// existing `commandcode-max` entry and drops the stale `commandcode` entry
/// deterministically.
#[test]
fn commandcode_schema9_duplicate_max_state_keeps_existing_and_drops_stale() {
    let _home = isolated_temp_home("migration-commandcode-duplicate-max");
    let mut fixture = commandcode_schema9_fixture("CommandCode");
    fixture["provider_templates"]
        .as_array_mut()
        .expect("provider_templates")
        .push(json!({
            "template_id": "commandcode-max",
            "synced_at": 987654321,
            "source": COMMANDCODE_MODELS_URL,
            "template": {
                "id": "commandcode-max",
                "name": "My Max",
                "base_url": COMMANDCODE_BASE_URL,
                "protocol": "chat_completions",
                "source": COMMANDCODE_MODELS_URL,
                "models_url": COMMANDCODE_MODELS_URL,
                "models": [],
                "icon": "commandcode"
            }
        }));
    write_encrypted_config(&fixture);

    let loaded = read_config().expect("the duplicate-state config must migrate and read");
    assert_eq!(loaded.schema_version, 12, "the read must stamp schema 12");
    let max_states: Vec<_> = loaded
        .provider_templates
        .iter()
        .filter(|state| state.template_id == "commandcode-max")
        .collect();
    assert_eq!(max_states.len(), 1, "exactly one commandcode-max state must remain");
    assert!(
        !loaded.provider_templates.iter().any(|state| state.template_id == "commandcode"),
        "the stale commandcode state must be dropped"
    );
    let kept = max_states[0];
    assert_eq!(
        kept.synced_at, Some(987654321),
        "the pre-existing commandcode-max state must be kept deterministically"
    );
    assert_eq!(kept.template.as_ref().expect("snapshot").name, "My Max");
    let provider = loaded
        .providers
        .iter()
        .find(|provider| provider.id == "cc-bound")
        .expect("bound provider");
    assert_eq!(provider.template_id.as_deref(), Some("commandcode-max"));
}

/// AC-005 counterexample: an unbound provider and a provider bound to another
/// template are never migrated even when their base URL is the CommandCode URL.
/// The schema-9 read still has to stamp schema 12, so this fails until the
/// version-gated migration exists.
#[test]
fn commandcode_schema9_url_only_and_other_template_providers_are_not_migrated() {
    let _home = isolated_temp_home("migration-commandcode-counterexamples");
    let fixture = json!({
        "schema_version": 9,
        "enabled": true,
        "providers": [
            {
                "id": "url-only",
                "name": "URL Only",
                "base_url": COMMANDCODE_BASE_URL,
                "protocol": "chat_completions",
                "keys": [super::pool_key("key-url", "Default", "SAFE_FIXTURE_sk-url", true)],
                "enabled": false,
                "mappings": [{"local_model": "local-url", "upstream_model": "remote-url", "enabled": true}]
            },
            {
                "id": "other-bound",
                "name": "Other Bound",
                "base_url": COMMANDCODE_BASE_URL,
                "protocol": "chat_completions",
                "template_id": "other-template",
                "keys": [super::pool_key("key-other", "Default", "SAFE_FIXTURE_sk-other", true)],
                "default_model": "other-default",
                "weight": 3,
                "tags": ["keep"],
                "icon": "other-icon",
                "mappings": [{"local_model": "local-other", "upstream_model": "remote-other", "enabled": true}]
            }
        ]
    });
    write_encrypted_config(&fixture);

    let loaded = read_config().expect("the schema-9 config must stay readable");
    assert_eq!(loaded.schema_version, 12, "a schema-9 read must stamp schema 12");

    let url_only = loaded
        .providers
        .iter()
        .find(|provider| provider.id == "url-only")
        .expect("url-only provider");
    assert_eq!(url_only.template_id, None, "an unbound provider must never be migrated");
    assert_eq!(url_only.base_url, COMMANDCODE_BASE_URL);
    assert_eq!(url_only.name, "URL Only");
    assert!(!url_only.enabled);
    assert_eq!(url_only.keys[0].value, "SAFE_FIXTURE_sk-url");
    assert_eq!(url_only.mappings.len(), 1);
    assert_eq!(url_only.mappings[0].upstream_model, "remote-url");

    let other = loaded
        .providers
        .iter()
        .find(|provider| provider.id == "other-bound")
        .expect("other-template provider");
    assert_eq!(
        other.template_id.as_deref(),
        Some("other-template"),
        "a different-template provider must never be migrated"
    );
    assert_eq!(other.base_url, COMMANDCODE_BASE_URL);
    assert_eq!(other.name, "Other Bound");
    assert_eq!(other.default_model.as_deref(), Some("other-default"));
    assert_eq!(other.weight, 3);
    assert_eq!(other.tags, vec!["keep".to_string()]);
    assert_eq!(other.icon.as_deref(), Some("other-icon"));
    assert_eq!(other.keys[0].value, "SAFE_FIXTURE_sk-other");
    assert_eq!(other.mappings[0].upstream_model, "remote-other");

    let on_disk = decrypted_config_json();
    let disk_providers = on_disk["providers"].as_array().expect("providers");
    let url_disk = disk_providers
        .iter()
        .find(|provider| provider["id"] == "url-only")
        .expect("persisted url-only provider");
    assert!(
        url_disk.get("template_id").is_none() || url_disk["template_id"].is_null(),
        "an unbound provider must stay unbound on disk: {url_disk}"
    );
    let other_disk = disk_providers
        .iter()
        .find(|provider| provider["id"] == "other-bound")
        .expect("persisted other provider");
    assert_eq!(other_disk["template_id"], json!("other-template"));
}

/// AC-005: once migrated, a second read of the schema-12 file is byte-stable
/// and keeps the rebound identity.
#[test]
fn commandcode_schema10_migration_second_read_is_byte_stable() {
    let _home = isolated_temp_home("migration-commandcode-idempotent");
    write_encrypted_config(&commandcode_schema9_fixture("CommandCode"));
    let legacy_bytes = raw_config_bytes();

    let first = read_config().expect("the first read must migrate");
    assert_eq!(first.schema_version, 12, "the first read must stamp schema 12");
    let bytes_after_first = raw_config_bytes();
    assert_ne!(
        bytes_after_first, legacy_bytes,
        "the first read must persist the migrated bytes"
    );
    let on_disk = decrypted_config_json();
    assert_eq!(on_disk["schema_version"], json!(12));
    assert_eq!(
        on_disk["providers"][0]["template_id"], json!("commandcode-max"),
        "the first read must persist the rebound provider"
    );

    let second = read_config().expect("the second read must succeed");
    assert_eq!(second.schema_version, 12);
    assert_eq!(
        raw_config_bytes(),
        bytes_after_first,
        "a second read must not rewrite the migrated bytes"
    );
}

/// AC-005: a future schema file is read without downgrade, rewrite or a
/// Qianfan OpenAI migration, even when it carries a legacy `commandcode` binding.
#[test]
fn commandcode_future_schema_file_is_not_downgraded_or_rewritten() {
    let _home = isolated_temp_home("migration-commandcode-future-schema12");
    let mut fixture = commandcode_schema9_fixture("CommandCode");
    // A version beyond the current gate must stay untouched.
    fixture["schema_version"] = json!(crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION + 1);
    write_encrypted_config(&fixture);
    let before = raw_config_bytes();

    let loaded = read_config().expect("a future-version config must stay readable");
    assert_eq!(
        loaded.schema_version,
        crate::ai_gateway::GATEWAY_CONFIG_SCHEMA_VERSION + 1,
        "a future-version file must not be downgraded"
    );
    let provider = loaded
        .providers
        .iter()
        .find(|provider| provider.id == "cc-bound")
        .expect("provider");
    assert_eq!(
        provider.template_id.as_deref(),
        Some("commandcode"),
        "a future version must not run the CommandCode migration"
    );
    let state = loaded
        .provider_templates
        .iter()
        .find(|state| state.template_id == "commandcode")
        .expect("the untouched template state");
    assert_eq!(state.template.as_ref().expect("snapshot").name, "CommandCode");
    assert_eq!(
        raw_config_bytes(),
        before,
        "a future-version file must not be rewritten"
    );
}

/// AC-005: a write failure during the schema-12 migration preserves the
/// original encrypted bytes for retry on a later read.
#[cfg(unix)]
#[test]
fn commandcode_migration_failed_rewrite_preserves_bytes_and_retries() {
    use std::os::unix::fs::PermissionsExt;

    let _home = isolated_temp_home("migration-commandcode-readonly-retry");
    write_encrypted_config(&commandcode_schema9_fixture("CommandCode"));
    let legacy_bytes = raw_config_bytes();

    let dir = crate::config::get_app_dir().expect("app dir");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500))
        .expect("make the app directory read-only");
    let _restore = RestoreDirPermissions(dir.clone());

    let migrated = read_config().expect("the read must still return the migrated value");
    assert_eq!(
        migrated.schema_version, 12,
        "the in-memory value must be migrated even when the rewrite fails"
    );
    let provider = migrated
        .providers
        .iter()
        .find(|provider| provider.id == "cc-bound")
        .expect("provider");
    assert_eq!(provider.template_id.as_deref(), Some("commandcode-max"));
    assert_eq!(
        raw_config_bytes(),
        legacy_bytes,
        "a failed rewrite must keep the previous complete bytes on disk"
    );

    drop(_restore);
    let completed = read_config().expect("the retry read must succeed");
    assert_eq!(completed.schema_version, 12);
    let on_disk = decrypted_config_json();
    assert_eq!(
        on_disk["schema_version"],
        json!(12),
        "the retry must persist the migration"
    );
    let disk_provider = on_disk["providers"]
        .as_array()
        .expect("providers")
        .iter()
        .find(|provider| provider["id"] == "cc-bound")
        .expect("provider");
    assert_eq!(disk_provider["template_id"], json!("commandcode-max"));
}

// ---------------------------------------------------------------------------
// Schema-11 Qianfan OpenAI shared-local-id migration (REQ-002 / AC-002, AC-003,
// AC-006). Every fixture is raw JSON and every observation goes through
// `read_config()` plus the decrypted on-disk value, so a red is an observable
// alias/version mismatch and never a compile error from a missing symbol.
// ---------------------------------------------------------------------------

/// The eleven `(upstream_model, old_alias)` pairs seeded by the pre-change
/// built-in `qianfan-token-plan-openai` template.
const QIANFAN_OPENAI_OLD_ALIASES: [(&str, &str); 11] = [
    ("glm-5.1", "qianfan-tp-glm-5-1"),
    ("glm-5.2", "qianfan-tp-glm-5-2"),
    ("glm-5.3", "qianfan-tp-glm-5-3"),
    ("glm-5.3-flash", "qianfan-tp-glm-5-3-flash"),
    ("deepseek-v4-pro", "qianfan-tp-deepseek-v4-pro"),
    (
        "deepseek-v4-flash-0731",
        "qianfan-tp-deepseek-v4-flash-0731",
    ),
    ("deepseek-v4-pro-0813", "qianfan-tp-deepseek-v4-pro-0813"),
    ("deepseek-v4.1-flash", "qianfan-tp-deepseek-v4-1-flash"),
    (
        "deepseek-v4.1-flash-1017",
        "qianfan-tp-deepseek-v4-1-flash-1017",
    ),
    (
        "ernie-5.5-flash-preview",
        "qianfan-tp-ernie-5-5-flash-preview",
    ),
    ("ernie-light-dt-1.0", "qianfan-tp-ernie-light-dt-1-0"),
];

/// The eleven template models with their caller-selected local id. Display name,
/// context window and enabled intent are declared so the migration must keep
/// them instead of rebuilding the model from the built-in baseline.
fn qianfan_alias_models(local_for: impl Fn(&str, &str) -> String) -> Value {
    Value::Array(
        QIANFAN_OPENAI_OLD_ALIASES
            .iter()
            .map(|(upstream, alias)| {
                json!({
                    "upstream_model": *upstream,
                    "local_model": local_for(*upstream, *alias),
                    "display_name": format!("Display {upstream}"),
                    "context_window": 32768,
                    "enabled": true,
                })
            })
            .collect(),
    )
}

/// A schema-10 configuration with an OpenAI snapshot carrying all default
/// aliases, an Anthropic snapshot carrying the same aliases, one bound provider
/// with a full-health mapping and a disabled mapping, and a pool whose fallback
/// list contains both an old alias and the target id.
fn schema10_qianfan_default_aliases_fixture() -> Value {
    json!({
        "schema_version": 10,
        "enabled": true,
        "provider_templates": [
            {
                "template_id": "qianfan-token-plan-openai",
                "synced_at": 123456789,
                "source": "https://qianfan.example/models",
                "template": {
                    "id": "qianfan-token-plan-openai",
                    "name": "Qianfan Token Plan (OpenAI)",
                    "base_url": "https://qianfan.example/v1",
                    "protocol": "chat_completions",
                    "source": "https://qianfan.example/models",
                    "models_url": "https://qianfan.example/models",
                    "models": qianfan_alias_models(|_, alias| alias.to_string()),
                }
            },
            {
                "template_id": "qianfan-token-plan-anthropic",
                "synced_at": 987654321,
                "source": "https://qianfan.example/anthropic/models",
                "template": {
                    "id": "qianfan-token-plan-anthropic",
                    "name": "Qianfan Token Plan (Anthropic)",
                    "base_url": "https://qianfan.example/anthropic",
                    "protocol": "anthropic_messages",
                    "source": "https://qianfan.example/anthropic/models",
                    "models_url": "https://qianfan.example/anthropic/models",
                    "models": qianfan_alias_models(|_, alias| alias.to_string()),
                }
            }
        ],
        "providers": [{
            "id": "qf-openai",
            "name": "Qianfan OpenAI",
            "base_url": "https://qianfan.example/v1",
            "protocol": "chat_completions",
            "template_id": "qianfan-token-plan-openai",
            "keys": [super::pool_key("key-qf", "Default", "SAFE_FIXTURE_sk-qf", true)],
            "mappings": [
                {
                    "local_model": "qianfan-tp-glm-5-3",
                    "upstream_model": "glm-5.3",
                    "protocol": "chat_completions",
                    "display_name": "GLM 5.3 Custom Display",
                    "context_window": 131072,
                    "reasoning_efforts": ["low", "high"],
                    "enabled": true,
                    "auto_disabled": true,
                    "disabled_reason": "upstream 429",
                    "disabled_at": 1700000000,
                    "consecutive_failures": 2,
                    "last_error_at": 1700000060,
                },
                {
                    "local_model": "qianfan-tp-deepseek-v4-1-flash",
                    "upstream_model": "deepseek-v4.1-flash",
                    "protocol": "chat_completions",
                    "enabled": false,
                }
            ]
        }],
        "model_pools": [{
            "id": "pool-qf",
            "name": "Qianfan Pool",
            "model": "shared-glm",
            "enabled": true,
            "candidates": [
                {
                    "provider_id": "qf-openai",
                    "local_model": "qianfan-tp-glm-5-3",
                    "upstream_model": "glm-5.3",
                    "protocol": "chat_completions",
                    "weight": 7,
                },
                {
                    "provider_id": "other-provider",
                    "local_model": "unrelated-local",
                    "upstream_model": "unrelated-upstream",
                    "protocol": "chat_completions",
                    "weight": 3,
                }
            ],
            "fallback_models": ["qianfan-tp-glm-5-3", "glm-5.3"],
        }],
    })
}

/// AC-002: a schema-10 read rewrites every default alias in the OpenAI template
/// state, bound mappings, pool candidate and fallback to the shared upstream id,
/// preserves all declared fields and the Anthropic aliases, stamps schema 12 and
/// becomes byte-stable on the next read.
#[test]
fn schema10_qianfan_openai_default_aliases_migrate_to_shared_ids() {
    let _home = isolated_temp_home("migration-qianfan-default-aliases");
    write_encrypted_config(&schema10_qianfan_default_aliases_fixture());

    let loaded = read_config().expect("the schema-10 config must stay readable");
    assert_eq!(
        loaded.schema_version, 12,
        "the Qianfan read must stamp schema 12"
    );

    let openai = loaded
        .provider_templates
        .iter()
        .find(|state| state.template_id == "qianfan-token-plan-openai")
        .expect("the OpenAI template state");
    let template = openai.template.as_ref().expect("the OpenAI snapshot");
    assert_eq!(template.id, "qianfan-token-plan-openai");
    assert_eq!(template.models.len(), QIANFAN_OPENAI_OLD_ALIASES.len());
    for (model, (upstream, _)) in template
        .models
        .iter()
        .zip(QIANFAN_OPENAI_OLD_ALIASES.iter())
    {
        assert_eq!(model.upstream_model, *upstream);
        assert_eq!(
            model.local_model.as_deref(),
            Some(*upstream),
            "the default alias of {upstream} must become its upstream id"
        );
        assert_eq!(model.display_name, Some(format!("Display {upstream}")));
        assert_eq!(model.context_window, Some(32768));
        assert!(model.enabled);
    }

    let anthropic = loaded
        .provider_templates
        .iter()
        .find(|state| state.template_id == "qianfan-token-plan-anthropic")
        .expect("the Anthropic template state");
    let anthropic_template = anthropic.template.as_ref().expect("the Anthropic snapshot");
    assert_eq!(
        anthropic_template.models.len(),
        QIANFAN_OPENAI_OLD_ALIASES.len()
    );
    for (model, (upstream, alias)) in anthropic_template
        .models
        .iter()
        .zip(QIANFAN_OPENAI_OLD_ALIASES.iter())
    {
        assert_eq!(model.upstream_model, *upstream);
        assert_eq!(
            model.local_model.as_deref(),
            Some(*alias),
            "the Anthropic alias of {upstream} must not be rewritten"
        );
    }

    let provider = loaded
        .providers
        .iter()
        .find(|provider| provider.id == "qf-openai")
        .expect("the bound provider");
    assert_eq!(
        provider.template_id.as_deref(),
        Some("qianfan-token-plan-openai")
    );
    assert_eq!(provider.mappings.len(), 2);
    let glm = provider
        .mappings
        .iter()
        .find(|mapping| mapping.upstream_model == "glm-5.3")
        .expect("the glm-5.3 mapping");
    assert_eq!(glm.local_model, "glm-5.3");
    assert_eq!(glm.display_name.as_deref(), Some("GLM 5.3 Custom Display"));
    assert_eq!(
        glm.protocol,
        Some(crate::ai_gateway::UpstreamProtocol::ChatCompletions)
    );
    assert_eq!(glm.context_window, Some(131072));
    assert_eq!(glm.reasoning_efforts, vec!["low", "high"]);
    assert!(glm.enabled);
    assert!(glm.auto_disabled);
    assert_eq!(glm.disabled_reason.as_deref(), Some("upstream 429"));
    assert_eq!(glm.disabled_at, Some(1700000000));
    assert_eq!(glm.consecutive_failures, 2);
    assert_eq!(glm.last_error_at, Some(1700000060));
    let deepseek = provider
        .mappings
        .iter()
        .find(|mapping| mapping.upstream_model == "deepseek-v4.1-flash")
        .expect("the deepseek mapping");
    assert_eq!(deepseek.local_model, "deepseek-v4.1-flash");
    assert!(!deepseek.enabled);

    let pool = loaded
        .model_pools
        .iter()
        .find(|pool| pool.id == "pool-qf")
        .expect("the model pool");
    assert_eq!(pool.candidates.len(), 2);
    let candidate = &pool.candidates[0];
    assert_eq!(candidate.provider_id, "qf-openai");
    assert_eq!(candidate.local_model, "glm-5.3");
    assert_eq!(candidate.upstream_model, "glm-5.3");
    assert_eq!(
        candidate.protocol,
        crate::ai_gateway::UpstreamProtocol::ChatCompletions
    );
    assert_eq!(candidate.weight, 7);
    assert_eq!(pool.candidates[1].provider_id, "other-provider");
    assert_eq!(pool.candidates[1].local_model, "unrelated-local");
    assert_eq!(pool.fallback_models, vec!["glm-5.3"]);

    let on_disk = decrypted_config_json();
    assert_eq!(on_disk["schema_version"], json!(12));
    let disk_states = on_disk["provider_templates"]
        .as_array()
        .expect("provider_templates");
    let disk_openai = disk_states
        .iter()
        .find(|state| state["template_id"] == json!("qianfan-token-plan-openai"))
        .expect("persisted OpenAI state");
    let disk_models = disk_openai["template"]["models"]
        .as_array()
        .expect("persisted OpenAI models");
    for (model, (upstream, _)) in disk_models.iter().zip(QIANFAN_OPENAI_OLD_ALIASES.iter()) {
        assert_eq!(model["local_model"], json!(upstream));
    }
    let disk_anthropic = disk_states
        .iter()
        .find(|state| state["template_id"] == json!("qianfan-token-plan-anthropic"))
        .expect("persisted Anthropic state");
    let disk_anthropic_models = disk_anthropic["template"]["models"]
        .as_array()
        .expect("persisted Anthropic models");
    for (model, (upstream, alias)) in disk_anthropic_models
        .iter()
        .zip(QIANFAN_OPENAI_OLD_ALIASES.iter())
    {
        assert_eq!(model["upstream_model"], json!(upstream));
        assert_eq!(model["local_model"], json!(alias));
    }
    let disk_provider = on_disk["providers"]
        .as_array()
        .expect("providers")
        .iter()
        .find(|provider| provider["id"] == "qf-openai")
        .expect("persisted provider");
    assert_eq!(
        disk_provider["mappings"][0]["local_model"],
        json!("glm-5.3")
    );
    assert_eq!(
        disk_provider["mappings"][0]["disabled_reason"],
        json!("upstream 429")
    );
    assert_eq!(
        disk_provider["mappings"][1]["local_model"],
        json!("deepseek-v4.1-flash")
    );
    let disk_pool = on_disk["model_pools"]
        .as_array()
        .expect("model_pools")
        .iter()
        .find(|pool| pool["id"] == "pool-qf")
        .expect("persisted pool");
    assert_eq!(disk_pool["candidates"][0]["local_model"], json!("glm-5.3"));
    assert_eq!(
        disk_pool["candidates"][1]["local_model"],
        json!("unrelated-local")
    );
    assert_eq!(disk_pool["fallback_models"], json!(["glm-5.3"]));

    let stable = raw_config_bytes();
    let _second = read_config().expect("the second read must succeed");
    assert_eq!(
        raw_config_bytes(),
        stable,
        "a second read must not rewrite the migrated bytes"
    );
}

/// Four mappings: a custom id, an unlisted alias, a target id already owned by
/// another upstream, and an old alias whose rename would collide.
fn qianfan_collision_mappings() -> Value {
    json!([
        {
            "local_model": "my-glm",
            "upstream_model": "glm-5.1",
            "protocol": "chat_completions",
            "enabled": true,
        },
        {
            "local_model": "qianfan-tp-custom",
            "upstream_model": "glm-5.2",
            "protocol": "chat_completions",
            "enabled": true,
        },
        {
            "local_model": "glm-5.3",
            "upstream_model": "glm-5.2",
            "protocol": "chat_completions",
            "enabled": true,
        },
        {
            "local_model": "qianfan-tp-glm-5-3",
            "upstream_model": "glm-5.3",
            "protocol": "chat_completions",
            "enabled": true,
        }
    ])
}

/// A schema-10 collision fixture. A persisted template with the OpenAI id keeps
/// a custom local id for glm-5.3. `with_pool` adds a candidate and fallback that
/// reference the colliding old alias.
fn schema10_qianfan_collision_fixture(with_pool: bool) -> Value {
    let mut fixture = json!({
        "schema_version": 10,
        "enabled": true,
        "provider_templates": [{
            "template_id": "qianfan-token-plan-openai",
            "synced_at": 111,
            "source": "https://qianfan.example/models",
            "template": {
                "id": "qianfan-token-plan-openai",
                "name": "My Qianfan OpenAI",
                "base_url": "https://qianfan.example/v1",
                "protocol": "chat_completions",
                "source": "https://qianfan.example/models",
                "models_url": "https://qianfan.example/models",
                "models": qianfan_alias_models(|upstream, alias| {
                    if upstream == "glm-5.3" {
                        "custom-glm".to_string()
                    } else {
                        alias.to_string()
                    }
                }),
            }
        }],
        "providers": [{
            "id": "qf-openai",
            "name": "Qianfan OpenAI",
            "base_url": "https://qianfan.example/v1",
            "protocol": "chat_completions",
            "template_id": "qianfan-token-plan-openai",
            "keys": [super::pool_key("key-qf", "Default", "SAFE_FIXTURE_sk-qf", true)],
            "mappings": qianfan_collision_mappings(),
        }],
    });
    if with_pool {
        fixture["model_pools"] = json!([{
            "id": "pool-collision",
            "name": "Collision Pool",
            "model": "qf-shared",
            "enabled": true,
            "candidates": [{
                "provider_id": "qf-openai",
                "local_model": "qianfan-tp-glm-5-3",
                "upstream_model": "glm-5.3",
                "protocol": "chat_completions",
                "weight": 7,
            }],
            "fallback_models": ["qianfan-tp-glm-5-3"],
        }]);
    }
    fixture
}

/// AC-003: custom ids, unlisted aliases, an already-used target id and a custom
/// template alias are preserved; a colliding rename is skipped so the provider
/// gains no duplicate local ids. The read still advances to schema 12.
#[test]
fn schema10_qianfan_openai_custom_and_colliding_ids_are_preserved() {
    let _home = isolated_temp_home("migration-qianfan-collisions");
    write_encrypted_config(&schema10_qianfan_collision_fixture(false));

    let loaded = read_config().expect("the schema-10 config must stay readable");
    assert_eq!(
        loaded.schema_version, 12,
        "the collision config must still be stamped schema 12"
    );

    let provider = loaded
        .providers
        .iter()
        .find(|provider| provider.id == "qf-openai")
        .expect("the bound provider");
    assert_eq!(provider.mappings.len(), 4);
    let custom = provider
        .mappings
        .iter()
        .find(|mapping| mapping.upstream_model == "glm-5.1")
        .expect("the custom-id mapping");
    assert_eq!(custom.local_model, "my-glm");
    let unlisted = provider
        .mappings
        .iter()
        .find(|mapping| mapping.local_model == "qianfan-tp-custom")
        .expect("the unlisted-alias mapping");
    assert_eq!(unlisted.upstream_model, "glm-5.2");
    let target_taken = provider
        .mappings
        .iter()
        .find(|mapping| mapping.local_model == "glm-5.3")
        .expect("the target-id mapping");
    assert_eq!(target_taken.upstream_model, "glm-5.2");
    let colliding = provider
        .mappings
        .iter()
        .find(|mapping| mapping.upstream_model == "glm-5.3")
        .expect("the colliding mapping");
    assert_eq!(
        colliding.local_model, "qianfan-tp-glm-5-3",
        "a rename to an already-used local id must be skipped"
    );
    let mut local_ids: Vec<&str> = provider
        .mappings
        .iter()
        .map(|mapping| mapping.local_model.as_str())
        .collect();
    local_ids.sort_unstable();
    let before_dedup = local_ids.len();
    local_ids.dedup();
    assert_eq!(
        local_ids.len(),
        before_dedup,
        "no duplicate local ids may exist"
    );

    let state = loaded
        .provider_templates
        .iter()
        .find(|state| state.template_id == "qianfan-token-plan-openai")
        .expect("the persisted template state");
    let template = state.template.as_ref().expect("the template snapshot");
    let glm = template
        .models
        .iter()
        .find(|model| model.upstream_model == "glm-5.3")
        .expect("the glm-5.3 template model");
    assert_eq!(
        glm.local_model.as_deref(),
        Some("custom-glm"),
        "a non-enumerated template alias must be preserved"
    );

    let on_disk = decrypted_config_json();
    assert_eq!(on_disk["schema_version"], json!(12));
    let disk_mappings = on_disk["providers"][0]["mappings"]
        .as_array()
        .expect("persisted mappings");
    assert_eq!(disk_mappings[0]["local_model"], json!("my-glm"));
    assert_eq!(disk_mappings[1]["local_model"], json!("qianfan-tp-custom"));
    assert_eq!(disk_mappings[2]["local_model"], json!("glm-5.3"));
    assert_eq!(disk_mappings[3]["local_model"], json!("qianfan-tp-glm-5-3"));
    let disk_models = on_disk["provider_templates"][0]["template"]["models"]
        .as_array()
        .expect("persisted template models");
    let disk_glm = disk_models
        .iter()
        .find(|model| model["upstream_model"] == json!("glm-5.3"))
        .expect("persisted glm-5.3 template model");
    assert_eq!(disk_glm["local_model"], json!("custom-glm"));
}

/// AC-006: when the colliding rename is skipped, the pool candidate and fallback
/// that reference its old alias are left unchanged and still resolve to the
/// original upstream model through that mapping.
#[test]
fn schema10_qianfan_openai_skipped_mapping_keeps_pool_references() {
    let _home = isolated_temp_home("migration-qianfan-skipped-pool");
    write_encrypted_config(&schema10_qianfan_collision_fixture(true));

    let loaded = read_config().expect("the schema-10 config must stay readable");
    assert_eq!(
        loaded.schema_version, 12,
        "the skipped-mapping config must still be stamped schema 12"
    );

    let provider = loaded
        .providers
        .iter()
        .find(|provider| provider.id == "qf-openai")
        .expect("the bound provider");
    let serving = provider
        .mappings
        .iter()
        .find(|mapping| mapping.local_model == "qianfan-tp-glm-5-3")
        .expect("the kept-alias mapping");
    assert_eq!(serving.upstream_model, "glm-5.3");

    let pool = loaded
        .model_pools
        .iter()
        .find(|pool| pool.id == "pool-collision")
        .expect("the model pool");
    assert_eq!(pool.candidates.len(), 1);
    let candidate = &pool.candidates[0];
    assert_eq!(candidate.provider_id, "qf-openai");
    assert_eq!(candidate.local_model, "qianfan-tp-glm-5-3");
    assert_eq!(candidate.upstream_model, "glm-5.3");
    assert_eq!(
        candidate.protocol,
        crate::ai_gateway::UpstreamProtocol::ChatCompletions
    );
    assert_eq!(candidate.weight, 7);
    assert_eq!(pool.fallback_models, vec!["qianfan-tp-glm-5-3"]);
    assert_eq!(
        serving.local_model, candidate.local_model,
        "the pool candidate must still resolve through the kept mapping"
    );
    assert_eq!(serving.upstream_model, candidate.upstream_model);

    let on_disk = decrypted_config_json();
    assert_eq!(on_disk["schema_version"], json!(12));
    let disk_pool = on_disk["model_pools"]
        .as_array()
        .expect("model_pools")
        .iter()
        .find(|pool| pool["id"] == "pool-collision")
        .expect("persisted pool");
    assert_eq!(
        disk_pool["candidates"][0]["local_model"],
        json!("qianfan-tp-glm-5-3")
    );
    assert_eq!(
        disk_pool["candidates"][0]["upstream_model"],
        json!("glm-5.3")
    );
    assert_eq!(disk_pool["fallback_models"], json!(["qianfan-tp-glm-5-3"]));
}

/// REQ-002 / AC-002: the first read of a schema-10 configuration with no
/// Qianfan OpenAI data still takes a one-time, owner-only raw-byte backup next
/// to the config before its version-gated rewrite. The backup holds the exact
/// pre-migration encrypted bytes and later reads never replace it.
#[test]
fn schema10_config_read_creates_one_time_pre_schema11_backup() {
    let _home = isolated_temp_home("migration-pre-schema11-backup");
    write_encrypted_config(&json!({
        "schema_version": 10,
        "enabled": true,
        "providers": [{
            "id": "p-unrelated",
            "name": "Unrelated Provider",
            "base_url": "https://unrelated.example.com/v1",
            "keys": [super::pool_key("k", "Default", "sk-unrelated", true)],
            "protocol": "chat_completions",
            "mappings": [
                {"local_model": "local-a", "upstream_model": "remote-a", "enabled": true}
            ]
        }],
        "model_prices": [
            {"provider_id": "p-unrelated", "upstream_model": "remote-a", "input": 1.0}
        ]
    }));
    let pre_bytes = raw_config_bytes();

    let backup_path = config_path()
        .expect("config path")
        .parent()
        .expect("config parent")
        .join("ai_gateway.json.bak-pre-schema11");
    let _ = fs::remove_file(&backup_path);

    // First read migrates the schema-10 shape to schema 12.
    let loaded = read_config().expect("the schema-10 config must stay readable");
    assert_eq!(
        loaded.schema_version, 12,
        "the migrated config must carry schema version 12"
    );
    let on_disk = decrypted_config_json();
    assert_eq!(
        on_disk.get("schema_version").and_then(Value::as_u64),
        Some(12),
        "the decrypted on-disk config must be stamped schema 12: {on_disk}"
    );

    // The one-time backup holds exactly the pre-migration encrypted bytes.
    assert!(
        backup_path.exists(),
        "a schema-10 read must create the pre-schema11 backup"
    );
    let backup_bytes = fs::read(&backup_path).expect("backup bytes");
    assert_eq!(
        backup_bytes, pre_bytes,
        "the backup must hold the exact pre-migration encrypted bytes"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&backup_path)
            .expect("backup metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the backup must be owner-readable only");
    }

    // Once written, later reads never replace the backup.
    let sentinel = b"pre-schema11-backup-sentinel".to_vec();
    fs::write(&backup_path, &sentinel).expect("overwrite the backup with a sentinel");
    let bytes_after_first = raw_config_bytes();
    let _second = read_config().expect("the second read must succeed");
    assert_eq!(
        fs::read(&backup_path).expect("backup after the second read"),
        sentinel,
        "a second read must never replace the backup"
    );
    assert_eq!(
        decrypted_config_json()
            .get("schema_version")
            .and_then(Value::as_u64),
        Some(12),
        "the on-disk config must stay at schema 12"
    );
    assert_eq!(
        raw_config_bytes(),
        bytes_after_first,
        "a second read must not rewrite the config bytes"
    );
}

/// Schema 11 → 12: every persisted `model_prices` row and every persisted
/// `provider_templates[].template.models[]` entry missing `currency` receives
/// `USD`; an existing `CNY` value and the numeric rates are preserved;
/// malformed entries are tolerated and a second pass is a no-op. Older
/// versions also run this gate after their own migrations.
#[test]
fn currency_schema11_migration_stamps_usd_on_price_rows_and_template_models() {
    let mut config = json!({
        "schema_version": 11,
        "model_prices": [
            {"provider_id": "p", "upstream_model": "remote-a", "input": 1.5},
            {"provider_id": "p", "upstream_model": "remote-b", "input": 2.5, "currency": "CNY"},
            "malformed-row"
        ],
        "provider_templates": [
            {
                "template_id": "tpl",
                "template": {
                    "id": "tpl",
                    "models": [
                        {"upstream_model": "remote-a", "input": 1.5},
                        {"upstream_model": "remote-b", "currency": "CNY"},
                        "malformed-model"
                    ]
                }
            },
            {"template_id": "no-template"},
            {"template_id": "bad-models", "template": {"id": "bad", "models": "not-an-array"}}
        ]
    });
    assert!(
        crate::ai_gateway::migration::migrate_legacy_config(&mut config, 11),
        "a schema-11 config must be changed by the currency gate"
    );
    assert_eq!(config["model_prices"][0]["currency"], json!("USD"));
    assert_eq!(config["model_prices"][0]["input"], json!(1.5));
    assert_eq!(config["model_prices"][1]["currency"], json!("CNY"));
    assert_eq!(config["model_prices"][1]["input"], json!(2.5));
    assert_eq!(config["provider_templates"][0]["template"]["models"][0]["currency"], json!("USD"));
    assert_eq!(config["provider_templates"][0]["template"]["models"][1]["currency"], json!("CNY"));
    assert!(
        !crate::ai_gateway::migration::migrate_legacy_config(&mut config, 11),
        "a second pass over the stamped config must be a no-op"
    );

    // An older version runs the same currency gate after its earlier gates.
    let mut older = json!({
        "providers": [{
            "id": "p",
            "name": "P",
            "base_url": "https://p.example.com/v1",
            "api_key": "sk-p",
            "protocol": "chat_completions",
            "mappings": [{"local_model": "remote-a", "upstream_model": "remote-a", "enabled": true}]
        }],
        "model_prices": [{"provider_id": "p", "upstream_model": "remote-a"}],
        "provider_templates": [{
            "template_id": "tpl",
            "template": {"id": "tpl", "models": [{"upstream_model": "remote-a"}]}
        }]
    });
    assert!(crate::ai_gateway::migration::migrate_legacy_config(&mut older, 4));
    assert_eq!(older["model_prices"][0]["currency"], json!("USD"));
    assert_eq!(older["provider_templates"][0]["template"]["models"][0]["currency"], json!("USD"));
}

/// Schema 11 → 12 through the encrypted read boundary: the migrated config is
/// stamped at schema 12, the missing currency becomes USD and an explicit CNY
/// row survives both the read and the serialized on-disk shape.
#[test]
fn currency_schema11_config_read_stamps_usd_and_preserves_cny() {
    let _home = isolated_temp_home("migration-currency-schema11");
    write_encrypted_config(&json!({
        "schema_version": 11,
        "enabled": true,
        "providers": [{
            "id": "p-currency",
            "name": "Provider P",
            "base_url": "https://p.example.com/v1",
            "keys": [super::pool_key("k", "Default", "sk-currency", true)],
            "protocol": "chat_completions",
            "mappings": [
                {"local_model": "local-a", "upstream_model": "remote-a", "enabled": true},
                {"local_model": "local-b", "upstream_model": "remote-b", "enabled": true}
            ]
        }],
        "model_prices": [
            {"provider_id": "p-currency", "upstream_model": "remote-a", "input": 1.5},
            {"provider_id": "p-currency", "upstream_model": "remote-b", "input": 2.5, "currency": "CNY"}
        ],
        "provider_templates": [{
            "template_id": "tpl",
            "template": {
                "id": "tpl",
                "name": "T",
                "base_url": "https://tpl.example.com/v1",
                "protocol": "chat_completions",
                "models": [
                    {"upstream_model": "remote-a", "input": 1.5},
                    {"upstream_model": "remote-b", "currency": "CNY"}
                ]
            }
        }]
    }));

    let loaded = read_config().expect("the schema-11 config must stay readable");
    assert_eq!(loaded.schema_version, 12, "the read must stamp schema 12");

    let row_a = loaded
        .model_prices
        .iter()
        .find(|row| row.upstream_model == "remote-a")
        .expect("remote-a row");
    assert_eq!(row_a.currency, Currency::Usd);
    assert_eq!(row_a.input, 1.5, "the numeric rate must not be converted");
    let row_b = loaded
        .model_prices
        .iter()
        .find(|row| row.upstream_model == "remote-b")
        .expect("remote-b row");
    assert_eq!(row_b.currency, Currency::Cny);
    assert_eq!(row_b.input, 2.5);

    let state = loaded
        .provider_templates
        .iter()
        .find(|state| state.template_id == "tpl")
        .expect("persisted template state");
    let models = &state.template.as_ref().expect("template").models;
    let model_a = models
        .iter()
        .find(|model| model.upstream_model == "remote-a")
        .expect("remote-a template model");
    assert_eq!(model_a.currency, Currency::Usd);
    let model_b = models
        .iter()
        .find(|model| model.upstream_model == "remote-b")
        .expect("remote-b template model");
    assert_eq!(model_b.currency, Currency::Cny);

    let on_disk = decrypted_config_json();
    assert_eq!(on_disk["schema_version"], json!(12));
    let disk_price_a = on_disk["model_prices"]
        .as_array()
        .expect("model_prices")
        .iter()
        .find(|row| row["upstream_model"] == "remote-a")
        .expect("on-disk remote-a row");
    assert_eq!(disk_price_a["currency"], json!("USD"));
    let disk_price_b = on_disk["model_prices"]
        .as_array()
        .expect("model_prices")
        .iter()
        .find(|row| row["upstream_model"] == "remote-b")
        .expect("on-disk remote-b row");
    assert_eq!(disk_price_b["currency"], json!("CNY"));
    let disk_model_a = on_disk["provider_templates"][0]["template"]["models"]
        .as_array()
        .expect("template models")
        .iter()
        .find(|model| model["upstream_model"] == "remote-a")
        .expect("on-disk remote-a template model");
    assert_eq!(disk_model_a["currency"], json!("USD"));
    let disk_model_b = on_disk["provider_templates"][0]["template"]["models"]
        .as_array()
        .expect("template models")
        .iter()
        .find(|model| model["upstream_model"] == "remote-b")
        .expect("on-disk remote-b template model");
    assert_eq!(disk_model_b["currency"], json!("CNY"));
}

/// A schema-12 or newer config is untouched by the currency gate: no currency
/// field is injected and the migration reports no change.
#[test]
fn currency_migration_leaves_schema12_and_future_configs_untouched() {
    for version in [12u32, 13u32] {
        let mut config = json!({
            "schema_version": version,
            "model_prices": [{"provider_id": "p", "upstream_model": "remote-a"}],
            "provider_templates": [{
                "template_id": "tpl",
                "template": {"id": "tpl", "models": [{"upstream_model": "remote-a"}]}
            }]
        });
        assert!(
            !crate::ai_gateway::migration::migrate_legacy_config(&mut config, version),
            "schema {version} must not run the currency migration"
        );
        assert!(
            config["model_prices"][0].get("currency").is_none(),
            "schema {version} must not gain a currency field on price rows"
        );
        assert!(
            config["provider_templates"][0]["template"]["models"][0]
                .get("currency")
                .is_none(),
            "schema {version} must not gain a currency field on template models"
        );
    }
}

// ---------------------------------------------------------------------------
// Multi-currency provider summary migration (version 3)
// ---------------------------------------------------------------------------

/// The version-2 backfill groups retained detail rows by
/// `(provider_id, day, currency)` and writes each currency's own summary row.
#[test]
fn usage_database_backfill_groups_provider_summaries_by_currency() {
    set_usage_clock_for_test(super::rfc3339_millis("2026-09-20T10:00:00+08:00"));
    let dir = make_temp_dir("migration-mixed-currency-backfill");
    fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("ai_gateway_usage.db");
    create_versioned_usage_db(&path, 1);

    let day_one = super::rfc3339_millis("2026-09-10T12:00:00+08:00");
    insert_usage_row(
        &path,
        &usage_row(day_one, "p1", "success", true, Some(0.5), 10, 5),
    );
    let mut cny = usage_row(day_one + 1_000, "p1", "success", true, Some(2.0), 4, 1);
    cny.currency = "CNY".to_string();
    insert_usage_row(&path, &cny);
    insert_usage_row(
        &path,
        &usage_row(
            super::rfc3339_millis("2026-09-11T12:00:00+08:00"),
            "p1",
            "success",
            true,
            Some(0.25),
            2,
            1,
        ),
    );

    let store = UsageLogStore::at(&path);
    let now = super::rfc3339_millis("2026-09-20T12:00:00+08:00");
    let history = store
        .provider_usage_history("p1", now)
        .expect("backfilled mixed-currency history");
    assert_eq!(raw_user_version(&path), 3);

    let first = history
        .days
        .iter()
        .find(|entry| entry.day == "2026-09-10")
        .and_then(|entry| entry.metrics)
        .expect("day one metrics");
    assert_eq!(first.request_count, 2, "both currency rows merge into one day");
    assert_eq!(first.total_tokens, 20);
    assert!((first.amounts.usd - 0.5).abs() < 1e-9);
    assert!((first.amounts.cny - 2.0).abs() < 1e-9);

    let second = history
        .days
        .iter()
        .find(|entry| entry.day == "2026-09-11")
        .and_then(|entry| entry.metrics)
        .expect("day two metrics");
    assert_eq!(second.request_count, 1);
    assert!((second.amounts.usd - 0.25).abs() < 1e-9);
    assert_eq!(second.amounts.cny, 0.0);

    let cumulative = history.cumulative.expect("cumulative");
    assert_eq!(cumulative.request_count, 3);
    assert!((cumulative.amounts.usd - 0.75).abs() < 1e-9);
    assert!((cumulative.amounts.cny - 2.0).abs() < 1e-9);

    let connection = Connection::open(&path).expect("open raw summary db");
    let mut statement = connection
        .prepare(
            "SELECT day, currency, amount FROM provider_daily_usage \
             WHERE provider_id = 'p1' ORDER BY day ASC, currency ASC",
        )
        .expect("prepare summary query");
    let rows: Vec<(String, String, f64)> = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .expect("query summaries")
        .collect::<rusqlite::Result<Vec<_>>>()
        .expect("collect summaries");
    assert_eq!(rows.len(), 3, "one summary row per currency and day");
    assert_eq!(rows[0], ("2026-09-10".to_string(), "CNY".to_string(), 2.0));
    assert_eq!(rows[1], ("2026-09-10".to_string(), "USD".to_string(), 0.5));
    assert_eq!(rows[2], ("2026-09-11".to_string(), "USD".to_string(), 0.25));

    clear_usage_clock_for_test();
    let _ = fs::remove_dir_all(&dir);
}

/// A synthetic version-2 database carrying the old `(provider_id, day)` summary
/// primary key upgrades to version 3 inside the migration transaction: every
/// legacy summary row is preserved verbatim as USD, the one-shot backfill does
/// not rerun (no double counting), and a later CNY append lands beside it.
#[test]
fn usage_database_v2_upgrades_provider_summaries_to_currency_key_without_rebackfill() {
    set_usage_clock_for_test(super::rfc3339_millis("2026-09-20T10:00:00+08:00"));
    let dir = make_temp_dir("migration-v2-currency-upgrade");
    fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("ai_gateway_usage.db");
    create_versioned_usage_db(&path, 2);

    let day_ms = super::rfc3339_millis("2026-09-10T12:00:00+08:00");
    // A retained detail row that a rerun backfill would double count against.
    insert_usage_row(
        &path,
        &usage_row(day_ms, "alpha", "success", true, Some(0.5), 10, 5),
    );
    {
        let connection = Connection::open(&path).expect("open raw version-2 db");
        connection
            .execute_batch(
                "CREATE TABLE provider_daily_usage (
                    provider_id TEXT NOT NULL,
                    day TEXT NOT NULL,
                    provider_name TEXT NOT NULL,
                    request_count INTEGER NOT NULL DEFAULT 0,
                    successful_request_count INTEGER NOT NULL DEFAULT 0,
                    input_tokens INTEGER NOT NULL DEFAULT 0,
                    cache_read_tokens INTEGER NOT NULL DEFAULT 0,
                    cache_write_tokens INTEGER NOT NULL DEFAULT 0,
                    output_tokens INTEGER NOT NULL DEFAULT 0,
                    total_tokens INTEGER NOT NULL DEFAULT 0,
                    amount REAL NOT NULL DEFAULT 0,
                    unpriced_count INTEGER NOT NULL DEFAULT 0,
                    cache_hit_tokens INTEGER NOT NULL DEFAULT 0,
                    cache_eligible_tokens INTEGER NOT NULL DEFAULT 0,
                    cache_rate_eligible_count INTEGER NOT NULL DEFAULT 0,
                    first_request_at_ms INTEGER NOT NULL,
                    last_request_at_ms INTEGER NOT NULL,
                    PRIMARY KEY (provider_id, day)
                );
                CREATE TABLE provider_usage_metadata (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                );
                INSERT INTO provider_usage_metadata (key, value)
                    VALUES ('continuity_start_day', '2026-09-01');
                INSERT INTO provider_daily_usage (
                    provider_id, day, provider_name, request_count, successful_request_count,
                    input_tokens, cache_read_tokens, cache_write_tokens, output_tokens, total_tokens,
                    amount, unpriced_count, cache_hit_tokens, cache_eligible_tokens,
                    cache_rate_eligible_count, first_request_at_ms, last_request_at_ms
                ) VALUES ('alpha', '2026-09-10', 'Alpha Legacy', 3, 2, 30, 4, 2, 8, 44,
                    1.25, 1, 7, 9, 2, 1000, 2000);",
            )
            .expect("seed the version-2 summary schema");
    }

    let store = UsageLogStore::at(&path);
    let now = super::rfc3339_millis("2026-09-20T12:00:00+08:00");
    let history = store
        .provider_usage_history("alpha", now)
        .expect("upgraded version-2 history");
    assert_eq!(raw_user_version(&path), 3, "the marker advances to version 3");

    let before = history
        .days
        .iter()
        .find(|entry| entry.day == "2026-09-10")
        .and_then(|entry| entry.metrics)
        .expect("upgraded day metrics");
    assert_eq!(before.request_count, 3, "the one-shot backfill must not rerun");
    assert_eq!(before.successful_request_count, 2);
    assert_eq!(before.input_tokens, 30);
    assert_eq!(before.cache_read_tokens, 4);
    assert_eq!(before.cache_write_tokens, 2);
    assert_eq!(before.output_tokens, 8);
    assert_eq!(before.total_tokens, 44);
    assert!((before.amounts.usd - 1.25).abs() < 1e-9, "legacy amount stays USD");
    assert_eq!(before.amounts.cny, 0.0);
    assert_eq!(before.unpriced_count, 1);
    assert_eq!(before.cache_hit_tokens, 7);
    assert_eq!(before.cache_eligible_tokens, 9);
    assert_eq!(before.cache_rate_eligible_count, 2);
    assert!(
        (before.cache_hit_rate_percent.expect("rate") - (7.0 / 9.0 * 100.0)).abs() < 1e-9
    );

    // Raw legacy row values are preserved verbatim with currency = USD.
    {
        let connection = Connection::open(&path).expect("open upgraded summary table");
        let row: (String, String, i64, f64) = connection
            .query_row(
                "SELECT currency, provider_name, request_count, amount \
                 FROM provider_daily_usage WHERE provider_id = 'alpha' AND day = '2026-09-10'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .expect("read upgraded legacy row");
        assert_eq!(row.0, "USD");
        assert_eq!(row.1, "Alpha Legacy");
        assert_eq!(row.2, 3);
        assert!((row.3 - 1.25).abs() < 1e-9);
    }

    // Appending a CNY row lands beside the preserved USD row.
    let mut cny = super::sample_record(
        day_ms + 1_000,
        "local-raw",
        "remote-raw",
        "alpha",
        "Alpha Legacy",
        crate::ai_gateway::UsageResult::Success,
        Some(0.75),
        super::tokens(2, 0, 0, 1),
    );
    cny.currency = Currency::Cny;
    store.append(&cny, 365).expect("append a CNY row after upgrade");

    let after = store
        .provider_usage_history("alpha", now)
        .expect("history after CNY append");
    let merged = after
        .days
        .iter()
        .find(|entry| entry.day == "2026-09-10")
        .and_then(|entry| entry.metrics)
        .expect("merged day metrics");
    assert_eq!(merged.request_count, 4, "USD summary plus the new CNY summary");
    assert_eq!(merged.successful_request_count, 3);
    assert_eq!(merged.input_tokens, 32);
    assert_eq!(merged.output_tokens, 9);
    assert_eq!(merged.total_tokens, 47);
    assert!((merged.amounts.usd - 1.25).abs() < 1e-9, "the legacy USD amount is untouched");
    assert!((merged.amounts.cny - 0.75).abs() < 1e-9, "the new amount lands in CNY");

    {
        let connection = Connection::open(&path).expect("open summary table after append");
        let mut statement = connection
            .prepare(
                "SELECT currency, amount FROM provider_daily_usage \
                 WHERE provider_id = 'alpha' AND day = '2026-09-10' ORDER BY currency ASC",
            )
            .expect("prepare summary query");
        let rows: Vec<(String, f64)> = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("query summaries")
            .collect::<rusqlite::Result<Vec<_>>>()
            .expect("collect summaries");
        assert_eq!(
            rows,
            vec![("CNY".to_string(), 0.75), ("USD".to_string(), 1.25)],
            "USD and CNY rows coexist for the same provider/day"
        );
    }

    // Reopening is idempotent: no further migration or double count.
    let reopened = UsageLogStore::at(&path);
    assert_eq!(raw_user_version(&path), 3);
    let reopened_history = reopened
        .provider_usage_history("alpha", now)
        .expect("reopened history");
    assert_eq!(
        reopened_history
            .cumulative
            .expect("cumulative")
            .request_count,
        4
    );

    clear_usage_clock_for_test();
    let _ = fs::remove_dir_all(&dir);
}
