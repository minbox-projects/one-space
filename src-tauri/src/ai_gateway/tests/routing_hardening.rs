//! Step 2 failing behavior tests for REQ-001 (serialized configuration
//! read-modify-write) and REQ-002 (read caching and no-op write suppression).
//!
//! These tests observe only the public/module-private entry points — the relay
//! settlement path (`attempt_non_streaming`), the upsert command, the
//! configuration read/write boundary and the serialized write primitive — using
//! raw encrypted fixtures and mock upstreams. They must compile against the
//! current entry points and fail behaviorally: concurrent writers lose marks,
//! a no-op settlement rewrites the encrypted file, the legacy migration races
//! concurrent writes, and every attempt re-decrypts.
//!
//! All concurrency tests use the process-wide [`super::temp_home`] helper and
//! therefore run serially under the shared `HOME` lock, because the thread-local
//! `isolated_temp_home` guard does not cross spawned tasks/threads.

use super::{
    call_gateway, free_port, key_named, mapping, pool_key, pool_provider, spawn_mock_upstream,
    temp_home, upstream_provider, write_raw_gateway_config, MockReply,
};
use crate::ai_gateway::runtime_http::{attempt_non_streaming, start_server, stop_server};
use crate::ai_gateway::storage::{config_path, read_config, write_config};
use crate::ai_gateway::{
    ai_gateway_upsert_provider, ErrorStrategy, GatewayConfig, GatewayUpstreamProvider,
    KeyFailureKind, ProviderTemplate, ProviderTemplateState, GATEWAY_CONFIG_SCHEMA_VERSION,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

/// A one-row mapping value used by every provider fixture here.
fn mapping_value() -> Value {
    serde_json::to_value(mapping("local-model", "remote-model", None)).expect("mapping value")
}

/// A provider with an ordered key pool of `key_count` enabled keys and one
/// `local-model -> remote-model` mapping.
fn multi_key_provider(
    id: &str,
    base_url: &str,
    key_count: usize,
    mappings: Vec<Value>,
) -> GatewayUpstreamProvider {
    let keys: Vec<Value> = (1..=key_count)
        .map(|index| {
            pool_key(
                &format!("key-{index}"),
                &format!("Key {index}"),
                &format!("sk-{index}"),
                true,
            )
        })
        .collect();
    let mut provider: GatewayUpstreamProvider =
        serde_json::from_value(pool_provider(id, "Shared Provider", base_url, keys, mappings))
            .expect("multi-key provider fixture must deserialize");
    provider.default_model = Some("remote-model".to_string());
    provider
}

/// Enable exactly `index` of the provider's keys and clear all runtime state on
/// its clone, so a single relay attempt settles exactly that key. The persisted
/// configuration still carries the full pool, which is what each settlement
/// writes against.
fn snapshot_for_key(provider: &GatewayUpstreamProvider, index: usize) -> GatewayUpstreamProvider {
    let mut snapshot = provider.clone();
    for (position, key) in snapshot.keys.iter_mut().enumerate() {
        key.enabled = position == index;
        key.auto_marked = false;
        key.failure_kind = None;
        key.marked_at = None;
        key.reason = None;
    }
    snapshot
}

/// A mock upstream that answers every request with `status`/`value` after an
/// async delay, so concurrently launched attempts all read the persisted
/// configuration before any of their settlements writes it back.
async fn spawn_delayed_json_mock(status: u16, value: Value, delay_ms: u64) -> String {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind delayed mock");
    let addr = listener.local_addr().expect("delayed mock addr");
    tauri::async_runtime::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let value = value.clone();
            tauri::async_runtime::spawn(async move {
                let Ok(_request) =
                    crate::ai_gateway::runtime_http::read_http_request(&mut stream).await
                else {
                    return;
                };
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                let body = serde_json::to_vec(&value).unwrap_or_default();
                let header = format!(
                    "HTTP/1.1 {status} OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len(),
                );
                let _ = stream.write_all(header.as_bytes()).await;
                let _ = stream.write_all(&body).await;
            });
        }
    });
    format!("http://{}", addr)
}

/// Force a distinct modification time so any metadata-keyed read cache must
/// invalidate between rounds.
fn set_file_mtime(path: &Path, secs_since_epoch: u64) {
    let file = fs::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("open for mtime");
    file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs_since_epoch))
        .expect("set mtime");
}

/// Seed the process-wide temp home with one shared provider carrying the given
/// ordered key pool and a local relay key.
fn seed_shared_provider(provider: &GatewayUpstreamProvider) -> GatewayConfig {
    let mut config = GatewayConfig::default();
    config.keys.push(key_named("k1", "local-key"));
    config.providers.push(provider.clone());
    write_config(&config).expect("seed shared config");
    config
}

/// AC-001: eight threads concurrently mark a distinct key each of one provider
/// through the relay settlement path (a key-scoped 401). All eight marks must
/// persist with their own failure kind and marking time.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn ac001_eight_concurrent_key_marks_all_persist() {
    let _home = temp_home("ac001-concurrent-key-marks");
    let mock = spawn_delayed_json_mock(
        401,
        json!({"error": {"message": "invalid api key"}}),
        250,
    )
    .await;
    let key_count = 8;
    let base = multi_key_provider("shared", &mock, key_count, vec![mapping_value()]);
    let body = Arc::new(serde_json::to_vec(&json!({"model": "local-model"})).expect("body"));

    for round in 0..3 {
        seed_shared_provider(&base);
        set_file_mtime(&config_path().expect("config path"), 1_700_000_000 + round * 60);

        let barrier = Arc::new(tokio::sync::Barrier::new(key_count));
        let mut handles = Vec::new();
        for index in 0..key_count {
            let snapshot = Arc::new(snapshot_for_key(&base, index));
            let body = body.clone();
            let barrier = barrier.clone();
            handles.push(tokio::spawn(async move {
                barrier.wait().await;
                let mut attempts = Vec::new();
                let _ = attempt_non_streaming(
                    std::slice::from_ref(&*snapshot),
                    "/v1/chat/completions",
                    &body,
                    Some("local-model"),
                    &HashMap::new(),
                    false,
                    None,
                    &mut attempts,
                )
                .await;
            }));
        }
        for handle in handles {
            handle.await.expect("attempt task must not panic");
        }

        let stored = read_config().expect("configuration must stay readable");
        let provider = stored
            .providers
            .iter()
            .find(|provider| provider.id == "shared")
            .expect("shared provider must persist");
        let marks: Vec<String> = provider
            .keys
            .iter()
            .map(|key| format!("{}={}", key.id, key.auto_marked))
            .collect();
        for key in &provider.keys {
            assert!(
                key.auto_marked,
                "round {round}: every concurrently marked key must persist; got {marks:?}"
            );
            assert_eq!(
                key.failure_kind,
                Some(KeyFailureKind::Authentication),
                "round {round}: key {} must carry its own failure kind",
                key.id
            );
            assert!(
                key.marked_at.is_some(),
                "round {round}: key {} must carry its marking time",
                key.id
            );
        }
    }
}

/// AC-002: a key mark and a mapping-health settlement running concurrently both
/// persist. One request settles a key-scoped 401 while another settles a
/// retryable 500 on the same provider.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn ac002_concurrent_key_mark_and_mapping_health_both_persist() {
    let _home = temp_home("ac002-key-mark-and-health");
    let body = Arc::new(serde_json::to_vec(&json!({"model": "local-model"})).expect("body"));

    for round in 0..3 {
        let auth_arrived = Arc::new(tokio::sync::Notify::new());
        let auth_release = Arc::new(tokio::sync::Notify::new());
        let fail_arrived = Arc::new(tokio::sync::Notify::new());
        let fail_release = Arc::new(tokio::sync::Notify::new());
        let (auth_url, _log) = {
            let arrived = auth_arrived.clone();
            let release = auth_release.clone();
            spawn_mock_upstream(move |_| {
                MockReply::Withhold(
                    arrived.clone(),
                    release.clone(),
                    401,
                    json!({"error": {"message": "denied"}}),
                )
            })
            .await
        };
        let (fail_url, _log) = {
            let arrived = fail_arrived.clone();
            let release = fail_release.clone();
            spawn_mock_upstream(move |_| {
                MockReply::Withhold(
                    arrived.clone(),
                    release.clone(),
                    500,
                    json!({"error": {"message": "server busy"}}),
                )
            })
            .await
        };
        let base = multi_key_provider("shared", &auth_url, 1, vec![mapping_value()]);
        seed_shared_provider(&base);
        set_file_mtime(&config_path().expect("config path"), 1_700_000_500 + round * 60);

        let mut auth_snapshot = base.clone();
        auth_snapshot.base_url = auth_url.clone();
        let mut fail_snapshot = base.clone();
        fail_snapshot.base_url = fail_url.clone();

        let auth_body = body.clone();
        let auth_task = tokio::spawn(async move {
            let mut attempts = Vec::new();
            let _ = attempt_non_streaming(
                std::slice::from_ref(&auth_snapshot),
                "/v1/chat/completions",
                &auth_body,
                Some("local-model"),
                &HashMap::new(),
                false,
                None,
                &mut attempts,
            )
            .await;
        });
        let fail_body = body.clone();
        let fail_task = tokio::spawn(async move {
            let mut attempts = Vec::new();
            let _ = attempt_non_streaming(
                std::slice::from_ref(&fail_snapshot),
                "/v1/chat/completions",
                &fail_body,
                Some("local-model"),
                &HashMap::new(),
                false,
                None,
                &mut attempts,
            )
            .await;
        });

        // Both settlements have read the persisted configuration and are held
        // at their upstreams; release them together so their read-modify-write
        // windows overlap.
        let _ = tokio::join!(auth_arrived.notified(), fail_arrived.notified());
        auth_release.notify_one();
        fail_release.notify_one();
        auth_task.await.expect("auth attempt task");
        fail_task.await.expect("failure attempt task");

        let stored = read_config().expect("configuration must stay readable");
        let provider = stored
            .providers
            .iter()
            .find(|provider| provider.id == "shared")
            .expect("shared provider must persist");
        assert!(
            provider.keys[0].auto_marked,
            "round {round}: the concurrent key mark must persist"
        );
        assert_eq!(
            provider.keys[0].failure_kind,
            Some(KeyFailureKind::Authentication),
            "round {round}: the key mark must keep its failure kind"
        );
        assert!(
            provider.mappings[0].consecutive_failures >= 1,
            "round {round}: the concurrent mapping-health settlement must persist"
        );
        assert!(
            provider.mappings[0].last_error_at.is_some(),
            "round {round}: the mapping-health settlement must persist its error time"
        );
    }
}

/// AC-003: several threads repeatedly write key marks for distinct keys; after
/// every writer finishes, every subsequent read must decrypt, parse and return a
/// complete configuration. The shared temp-path write path must never publish a
/// partial file.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn ac003_repeated_concurrent_key_writes_leave_a_readable_configuration() {
    let _home = temp_home("ac003-repeated-concurrent-writes");
    let mock = spawn_delayed_json_mock(
        401,
        json!({"error": {"message": "denied"}}),
        5,
    )
    .await;
    let key_count = 48;
    let filler_count = 64;
    let base = multi_key_provider("shared", &mock, key_count, vec![mapping_value()]);

    let mut seed = GatewayConfig::default();
    seed.keys.push(key_named("k1", "local-key"));
    seed.providers.push(base.clone());
    for filler in 0..filler_count {
        let mut provider = upstream_provider(
            &format!("filler-{filler}"),
            "Filler",
            "https://filler.example.invalid/v1",
            "sk",
            None,
        );
        provider.name = "F".repeat(16_000);
        seed.providers.push(provider);
    }
    write_config(&seed).expect("seed large config");
    set_file_mtime(&config_path().expect("config path"), 1_700_001_000);

    let tasks = 8;
    let per_task = key_count / tasks;
    let barrier = Arc::new(tokio::sync::Barrier::new(tasks));
    let mut handles = Vec::new();
    for task in 0..tasks {
        let barrier = barrier.clone();
        handles.push(tokio::spawn(async move {
            barrier.wait().await;
            for key_index in (task * per_task)..((task + 1) * per_task) {
                let latest = read_config().expect("read latest configuration before marking");
                let Some(provider) = latest
                    .providers
                    .iter()
                    .find(|provider| provider.id == "shared")
                    .cloned()
                else {
                    continue;
                };
                let snapshot = snapshot_for_key(&provider, key_index);
                let body = serde_json::to_vec(&json!({"model": "local-model"})).expect("body");
                let mut attempts = Vec::new();
                let _ = attempt_non_streaming(
                    std::slice::from_ref(&snapshot),
                    "/v1/chat/completions",
                    &body,
                    Some("local-model"),
                    &HashMap::new(),
                    false,
                    None,
                    &mut attempts,
                )
                .await;
            }
        }));
    }
    for handle in handles {
        handle.await.expect("key-mark writer task must not panic");
    }

    for read_index in 0..5 {
        let stored = read_config()
            .unwrap_or_else(|error| panic!("read {read_index} must decrypt and parse: {error}"));
        assert!(
            stored.providers.iter().any(|provider| provider.id == "shared"),
            "read {read_index}: the shared provider must be present"
        );
        let shared = stored
            .providers
            .iter()
            .find(|provider| provider.id == "shared")
            .expect("shared provider");
        assert_eq!(
            shared.keys.len(),
            key_count,
            "read {read_index}: the complete key pool must survive"
        );
        let unmarked: Vec<&str> = shared
            .keys
            .iter()
            .filter(|key| !key.auto_marked)
            .map(|key| key.id.as_str())
            .collect();
        assert!(
            unmarked.is_empty(),
            "read {read_index}: every writer's distinct key mark must survive repeated concurrent writes; unmarked: {unmarked:?}"
        );
        for filler in 0..filler_count {
            assert!(
                stored
                    .providers
                    .iter()
                    .any(|provider| provider.id == format!("filler-{filler}")),
                "read {read_index}: filler-{filler} must be present"
            );
        }
    }
}

/// AC-004: a user edit through `ai_gateway_upsert_provider` racing a request
/// settlement on the same provider persists both the edited fields and the key
/// mark.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ac004_user_edit_and_request_settlement_do_not_overwrite_each_other() {
    let _home = temp_home("ac004-upsert-racing-settlement");
    let body = Arc::new(serde_json::to_vec(&json!({"model": "local-model"})).expect("body"));

    for round in 0..3 {
        let arrived = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let (withhold_url, _log) = {
            let arrived = arrived.clone();
            let release = release.clone();
            spawn_mock_upstream(move |_| {
                MockReply::Withhold(
                    arrived.clone(),
                    release.clone(),
                    401,
                    json!({"error": {"message": "denied"}}),
                )
            })
            .await
        };
        let base = multi_key_provider("shared", &withhold_url, 1, vec![mapping_value()]);
        seed_shared_provider(&base);
        set_file_mtime(
            &config_path().expect("config path"),
            1_700_002_000 + round * 60,
        );

        let snapshot = base.clone();
        let settlement_body = body.clone();
        let settlement_task = tokio::spawn(async move {
            let mut attempts = Vec::new();
            let _ = attempt_non_streaming(
                std::slice::from_ref(&snapshot),
                "/v1/chat/completions",
                &settlement_body,
                Some("local-model"),
                &HashMap::new(),
                false,
                None,
                &mut attempts,
            )
            .await;
        });

        // The settlement has read the persisted configuration and is now held
        // at the upstream; release it together with the user edit so their
        // read-modify-write windows overlap.
        arrived.notified().await;
        let mut edited = base.clone();
        edited.name = "Edited Provider".to_string();
        let edit_task =
            tokio::task::spawn_blocking(move || ai_gateway_upsert_provider(edited, None));
        release.notify_one();
        let _ = edit_task.await.expect("upsert task must not panic");
        settlement_task.await.expect("settlement task must not panic");

        let stored = read_config().expect("configuration must stay readable");
        let provider = stored
            .providers
            .iter()
            .find(|provider| provider.id == "shared")
            .expect("shared provider must persist");
        assert_eq!(
            provider.name, "Edited Provider",
            "round {round}: the user edit must survive the concurrent settlement"
        );
        assert!(
            provider.keys[0].auto_marked,
            "round {round}: the key mark must survive the concurrent user edit"
        );
    }
}

/// AC-005: a legacy-schema configuration read while other configuration writes
/// run concurrently must end at the current schema version with readable
/// content, and a subsequent read must perform no further rewrite.
#[test]
fn ac005_legacy_migration_stays_atomic_and_one_shot_under_concurrent_writes() {
    let _home = temp_home("ac005-legacy-migration-concurrent");
    let readers = 12;
    let writers = 4;
    let filler_count = 40;

    for round in 0..6 {
        let mut providers = vec![json!({
            "id": "legacy",
            "name": "Legacy Provider",
            "base_url": "https://legacy.example.com/v1",
            "api_key": "sk-legacy",
            "protocol": "chat_completions",
            "mappings": [
                {"local_model": "local-model", "upstream_model": "remote-model", "enabled": true}
            ]
        })];
        for filler in 0..filler_count {
            providers.push(json!({
                "id": format!("legacy-filler-{filler}"),
                "name": "F".repeat(8_000),
                "base_url": "https://legacy-filler.example.invalid/v1",
                "api_key": "sk-legacy-filler",
                "protocol": "chat_completions",
                "mappings": [
                    {
                        "local_model": format!("local-{filler}"),
                        "upstream_model": format!("remote-{filler}"),
                        "enabled": true
                    }
                ]
            }));
        }
        let legacy = json!({ "enabled": true, "providers": providers });
        write_raw_gateway_config(&legacy);
        set_file_mtime(
            &config_path().expect("config path"),
            1_700_003_000 + round * 60,
        );

        let barrier = Arc::new(std::sync::Barrier::new(readers + writers));
        let mut handles = Vec::new();
        for _ in 0..readers {
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                for _ in 0..2 {
                    let _ = read_config();
                }
            }));
        }
        for writer in 0..writers {
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                let provider_id = format!("writer-{round}-{writer}");
                // A user command save is an unserialized read-modify-write on
                // the current code, so it races both the lazy migration and
                // the other saves.
                let _ = ai_gateway_upsert_provider(
                    upstream_provider(
                        &provider_id,
                        "Writer Provider",
                        "https://writer.example.invalid/v1",
                        "sk-writer",
                        None,
                    ),
                    None,
                );
            }));
        }
        for handle in handles {
            handle.join().expect("migration worker must not panic");
        }

        let stored = read_config().expect("migration must end readable");
        assert_eq!(
            stored.schema_version, GATEWAY_CONFIG_SCHEMA_VERSION,
            "round {round}: the legacy file must end at the current schema version"
        );
        let ids: Vec<String> = stored
            .providers
            .iter()
            .map(|provider| provider.id.clone())
            .collect();
        for writer in 0..writers {
            let provider_id = format!("writer-{round}-{writer}");
            assert!(
                stored.providers.iter().any(|p| p.id == provider_id),
                "round {round}: {provider_id} must survive the concurrent migration; got {ids:?}"
            );
        }
        for filler in 0..filler_count {
            assert!(
                stored
                    .providers
                    .iter()
                    .any(|p| p.id == format!("legacy-filler-{filler}")),
                "round {round}: legacy-filler-{filler} must survive the concurrent migration"
            );
        }

        let stable = fs::read(config_path().expect("config path")).expect("config bytes");
        let _ = read_config().expect("second read must succeed");
        assert_eq!(
            fs::read(config_path().expect("config path")).expect("config bytes after"),
            stable,
            "round {round}: a subsequent read must not rewrite the file"
        );
    }
}

/// AC-008: a warmed read cache serves two equal configurations without
/// decrypting again, and the next read observes content written directly on
/// disk once its metadata changes (no invalidation helper is called).
#[test]
fn ac008_warm_cache_is_metadata_driven_and_skips_redecryption() {
    let _home = temp_home("ac008-cache-coherence");
    let path = config_path().expect("config path");
    let initial = json!({
        "schema_version": GATEWAY_CONFIG_SCHEMA_VERSION,
        "enabled": true,
        "providers": [{
            "id": "cached",
            "name": "Original",
            "base_url": "https://cached.example.com/v1",
            "protocol": "chat_completions",
            "keys": [],
            "mappings": []
        }],
        "model_prices": []
    });
    write_raw_gateway_config(&initial);
    let original_mtime = fs::metadata(&path)
        .expect("config metadata")
        .modified()
        .expect("config mtime");

    let first = read_config().expect("first read must warm the cache");
    let second = read_config().expect("second read must succeed");
    assert_eq!(
        serde_json::to_value(&first).expect("first config"),
        serde_json::to_value(&second).expect("second config"),
        "two reads with no intervening write must return equal configurations"
    );

    // Prove the second read did not decrypt the configuration: replace the
    // master password on disk. A cached read still returns the value; a
    // re-decrypting read fails.
    let key_path = crate::crypto::get_local_key_path().expect("local key path");
    let original_password =
        crate::crypto::get_or_init_master_password().expect("master password");
    fs::write(&key_path, "ac008-different-password").expect("replace master password");
    let cached = read_config().expect(
        "a warm read must serve the cached configuration without decrypting the changed file",
    );
    assert_eq!(
        cached.providers[0].name, "Original",
        "a warm read must return the cached configuration"
    );
    fs::write(&key_path, &original_password).expect("restore master password");

    // Rewrite the file directly on disk with new content and a changed
    // modification time: the next read must return the new content.
    let mut rewritten = initial.clone();
    rewritten["providers"][0]["name"] = json!("Rewritten");
    let password = crate::crypto::get_or_init_master_password().expect("master password");
    let encrypted = crate::crypto::encrypt(&rewritten.to_string(), &password).expect("encrypt");
    fs::write(&path, encrypted).expect("rewrite raw config directly");
    let new_mtime = original_mtime + Duration::from_secs(7200);
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open rewritten config")
        .set_modified(new_mtime)
        .expect("change config mtime");

    let updated = read_config().expect("the metadata change must invalidate the cache");
    assert_eq!(
        updated.providers[0].name, "Rewritten",
        "the next read must return the directly rewritten content"
    );
}

/// AC-009: a successful request resolving through a mapping row with zero
/// consecutive failures and no recorded last error settles health, and the
/// encrypted configuration file bytes stay unchanged because the settlement
/// produces no actual state change.
#[tokio::test]
async fn ac009_noop_success_settlement_does_not_rewrite_the_file() {
    let _home = temp_home("ac009-noop-settlement");
    let (upstream_url, _log) =
        spawn_mock_upstream(|_| MockReply::Json(200, json!({"id": "ok", "choices": []}))).await;
    let mut provider = upstream_provider(
        "shared",
        "Shared Provider",
        &upstream_url,
        "sk",
        Some("remote-model"),
    );
    provider.mappings = vec![mapping("local-model", "remote-model", None)];
    let mut config = GatewayConfig::default();
    config.keys.push(key_named("k1", "local-key"));
    config.providers.push(provider.clone());
    write_config(&config).expect("seed config");
    let before = fs::read(config_path().expect("config path")).expect("config bytes before");

    let body = serde_json::to_vec(&json!({"model": "local-model"})).expect("body");
    let mut attempts = Vec::new();
    let response = attempt_non_streaming(
        std::slice::from_ref(&provider),
        "/v1/chat/completions",
        &body,
        Some("local-model"),
        &HashMap::new(),
        false,
        None,
        &mut attempts,
    )
    .await;
    assert_eq!(response.status, 200, "the mapped request must succeed");

    let after = fs::read(config_path().expect("config path")).expect("config bytes after");
    assert!(
        before == after,
        "a settlement that changes nothing must not rewrite the encrypted file (before {} bytes, after {} bytes)",
        before.len(),
        after.len()
    );
    let stored = read_config().expect("configuration must stay readable");
    let row = &stored
        .providers
        .iter()
        .find(|provider| provider.id == "shared")
        .expect("shared provider")
        .mappings[0];
    assert_eq!(row.consecutive_failures, 0);
    assert_eq!(row.last_error_at, None);
}

/// F2 / REQ-001 / REQ-002 / AC-008: a reader that parses the pre-write bytes
/// while a writer publishes new bytes must not pin the stale configuration
/// under the new file identity. The next read must observe the published
/// content and a later serialized mutation must persist on top of it.
#[test]
fn read_while_a_publish_races_never_pins_a_stale_configuration() {
    let _home = temp_home("f2-read-write-cache-pinning");
    let path = config_path().expect("config path");

    let rounds = 150usize;
    // Encrypt the pre-write and published configurations once: the writer's
    // atomic publish is then far faster than the reader's decrypt + parse of the
    // large fixture, so the publish reliably lands inside the reader's parse
    // window and a stale pin becomes overwhelmingly likely on the defect.
    let put = |include_victim: bool| -> String {
        let password = crate::crypto::get_or_init_master_password().expect("master password");
        let json = serde_json::to_string(&f2_large_config(include_victim)).expect("serialize config");
        crate::crypto::encrypt(&json, &password).expect("encrypt config")
    };
    let old_bytes = put(true);
    let new_bytes = Arc::new(put(false));
    let tmp = path.with_file_name("ai_gateway.f2.tmp");

    for round in 0..rounds {
        fs::write(&path, &old_bytes).expect("seed pre-write bytes");
        set_file_mtime(&path, 1_900_000_000 + round as u64);

        let barrier = Arc::new(std::sync::Barrier::new(2));
        let reader_barrier = barrier.clone();
        let reader = std::thread::spawn(move || {
            reader_barrier.wait();
            let _ = read_config();
        });
        let writer_barrier = barrier.clone();
        let writer_path = path.clone();
        let writer_tmp = tmp.clone();
        let writer_bytes = new_bytes.clone();
        let writer = std::thread::spawn(move || {
            writer_barrier.wait();
            // A short delay lets the reader read the pre-write bytes and start
            // its (large) decrypt + parse before the atomic rename lands.
            std::thread::sleep(Duration::from_millis(1));
            fs::write(&writer_tmp, writer_bytes.as_bytes()).expect("write published bytes");
            fs::rename(&writer_tmp, &writer_path).expect("publish atomically");
        });
        reader.join().expect("reader thread must not panic");
        writer.join().expect("writer thread must not panic");

        let observed = read_config()
            .unwrap_or_else(|error| panic!("round {round}: config must stay readable: {error}"));
        let victim_present = observed.providers.iter().any(|provider| provider.id == "victim");
        let marker_present = observed
            .providers
            .iter()
            .any(|provider| provider.id == "published-marker");
        assert!(
            !victim_present && marker_present,
            "round {round}: a reader racing a publish must not pin the pre-write configuration \
             under the post-write identity (victim={victim_present}, marker={marker_present})"
        );

        // A later serialized mutation must persist on the published state.
        crate::ai_gateway::storage::modify_config::<()>(|config| {
            config
                .keys
                .push(key_named(&format!("f2-probe-{round}"), "probe"));
            Ok((true, ()))
        })
        .unwrap_or_else(|error| panic!("round {round}: later write must persist: {error}"));
        let after = read_config().expect("config must stay readable after the later write");
        assert!(
            !after.providers.iter().any(|provider| provider.id == "victim"),
            "round {round}: a stale pre-write configuration must not resurface after a later write"
        );
        assert!(
            after
                .keys
                .iter()
                .any(|item| item.id == format!("f2-probe-{round}")),
            "round {round}: the later write must persist"
        );
    }
}

/// A large raw configuration `Value`: always the filler providers, and the
/// `victim` + `published-marker` provider chosen by `include_victim`.
fn f2_large_config(include_victim: bool) -> Value {
    let mut providers = Vec::new();
    if include_victim {
        providers.push(json!({
            "id": "victim",
            "name": "V".repeat(8_000),
            "base_url": "https://victim.example.invalid/v1",
            "protocol": "chat_completions",
            "keys": [pool_key("key-default", "Default", "sk-victim", true)],
            "mappings": [],
        }));
    } else {
        providers.push(json!({
            "id": "published-marker",
            "name": "P".repeat(8_000),
            "base_url": "https://published.example.invalid/v1",
            "protocol": "chat_completions",
            "keys": [pool_key("key-default", "Default", "sk-published", true)],
            "mappings": [],
        }));
    }
    for index in 0..48 {
        providers.push(json!({
            "id": format!("filler-{index}"),
            "name": format!("{}{index}", "F".repeat(8_000)),
            "base_url": format!("https://filler-{index}.example.invalid/v1"),
            "protocol": "chat_completions",
            "keys": [pool_key("key-default", "Default", "sk-filler", true)],
            "mappings": [],
        }));
    }
    json!({
        "schema_version": GATEWAY_CONFIG_SCHEMA_VERSION,
        "enabled": true,
        "providers": providers,
        "keys": [{
            "id": "k1",
            "label": "k1",
            "value": "local-key",
            "enabled": true,
            "created_at": 1,
        }],
    })
}

// ===========================================================================
// 20261010-provider-template-bound-strategies — REQ-006 (AC-017): the effective
// template policy/protocol reaches terminal projection, while the existing
// generic error/retry/failover/streaming semantics stay untouched.
// ===========================================================================

/// AC-017: after a Go sync, the opencode terminal projection carries exactly the
/// declared Chat/Responses models: an undeclared id never reaches the terminal
/// model set.
#[test]
fn go_bound_provider_terminal_projection_excludes_undeclared_models() {
    let snapshot = json!([{
        "id": "opencode-go",
        "name": "OpenCode Go",
        "base_url": "https://opencode.ai/zen/go/v1",
        "protocol": "chat_completions",
        "source": "https://opencode.ai/zen/go/v1/models",
        "models_url": "https://opencode.ai/zen/go/v1/models",
        "sync_strategy": "opencode_go",
        "quota_strategy": "opencode_go",
        "error_strategy": "generic",
        "models": [{"upstream_model": "go-chat", "protocol": "chat_completions", "enabled": true}]
    }]);
    let template = crate::ai_gateway::templates::parse_template_snapshot(&snapshot.to_string())
        .expect("the Go template fixture must parse")
        .remove(0);

    let mut config = GatewayConfig::default();
    config
        .provider_templates
        .push(crate::ai_gateway::ProviderTemplateState {
            template_id: "opencode-go".to_string(),
            template: Some(template),
            synced_at: Some(1),
            source: Some("https://opencode.ai/zen/go/v1/models".to_string()),
        });
    let provider = GatewayUpstreamProvider {
        id: "sync-provider".to_string(),
        name: "Go Provider".to_string(),
        base_url: "https://opencode.ai/zen/go/v1".to_string(),
        template_id: Some("opencode-go".to_string()),
        protocol: crate::ai_gateway::UpstreamProtocol::ChatCompletions,
        enabled: true,
        ..GatewayUpstreamProvider::default()
    };
    config.providers.push(provider);

    let body = json!({"data": [
        {"id": "go-chat", "name": "Go Chat"},
        {"id": "go-undeclared", "name": "Undeclared"}
    ]});
    crate::ai_gateway::templates::apply_template_sync_from_body(
        &mut config,
        "opencode-go",
        &body.to_string(),
    )
    .expect("the Go sync must succeed");

    let record = crate::ai_gateway::build_gateway_provider(
        "sync-provider",
        "opencode",
        "https://opencode.ai/zen/go/v1",
        "sk-local",
        &config.providers,
        crate::ai_gateway::TerminalSyncProfile::RELEASE,
    )
    .expect("the terminal projection must build");
    let models = record
        .pointer("/tool_config/models")
        .and_then(Value::as_object)
        .expect("the opencode projection must carry a models object");
    assert!(
        models.contains_key("go-chat"),
        "a declared Chat model must reach terminal projection"
    );
    assert!(
        !models.contains_key("go-undeclared"),
        "an undeclared model must never reach terminal projection"
    );
}

// ===========================================================================
// Review-repair round: R3 (probe bypass) and R13 (mixed candidates + cooled
// Anthropic probe). These drive the real loopback listener and observe the
// captured upstream attempt plus the persisted configuration.
// ===========================================================================

/// A single-row native Anthropic provider whose only mapping is auto-disabled
/// and past its probe cooldown, so it is eligible only as a half-open probe.
fn cooled_anthropic_probe_provider(
    id: &str,
    base_url: &str,
    local_model: &str,
    upstream_model: &str,
) -> GatewayUpstreamProvider {
    let mut provider = upstream_provider(id, "Probe Provider", base_url, "sk-probe", None);
    provider.protocol = crate::ai_gateway::UpstreamProtocol::AnthropicMessages;
    let mut row = mapping(local_model, upstream_model, Some("Anthropic"));
    row.protocol = Some(crate::ai_gateway::UpstreamProtocol::AnthropicMessages);
    row.auto_disabled = true;
    row.consecutive_failures = 3;
    row.disabled_reason = Some("HTTP 500 upstream".to_string());
    row.disabled_at = Some(1);
    provider.mappings = vec![row];
    provider
}

/// R3 / REQ-003 / AC-007: a probe-only Anthropic candidate must not bypass the
/// conversion validation. A Chat request with an unsupported `response_format`
/// is a field-specific 400 before any upstream attempt, and no probe/key
/// settlement side effect is produced.
#[tokio::test]
async fn probe_only_anthropic_candidate_rejects_unsupported_conversion_before_any_attempt() {
    let _home = temp_home("probe-only-conversion-validation");
    let port = free_port().await;
    let (upstream_url, log) =
        spawn_mock_upstream(|_| MockReply::Json(200, json!({"id": "ok"}))).await;

    let provider = cooled_anthropic_probe_provider(
        "p-probe",
        &upstream_url,
        "claude-sonnet-5-5",
        "commandcode/sonnet-5-5",
    );
    let mut config = GatewayConfig::default();
    config.port = port;
    config.keys.push(key_named("k1", "local-key"));
    config.providers.push(provider);
    write_config(&config).expect("seed the probe config");
    start_server(None).await.expect("start the listener");

    let (status, _ct, text) = call_gateway(
        port,
        "POST",
        "/v1/chat/completions",
        &[("authorization", "Bearer local-key")],
        Some(json!({
            "model": "claude-sonnet-5-5",
            "messages": [{"role": "user", "content": "hi"}],
            "response_format": {"type": "json_schema", "json_schema": {"name": "x", "schema": {"type": "object"}}}
        })),
    )
    .await;
    assert_eq!(
        status, 400,
        "a probe-only Anthropic candidate must still reject unsupported conversion with a field-specific 400: {status} {text}"
    );
    assert!(
        text.contains("response_format"),
        "the 400 must identify response_format: {text}"
    );
    assert_eq!(
        log.lock().expect("mock log").len(),
        0,
        "no request may reach the probed upstream"
    );

    // No probe/key settlement side effect: the cooldown, counters and key marks
    // are exactly as persisted before the rejected request.
    let stored = read_config().expect("the config must stay readable");
    let probe_provider = stored
        .providers
        .iter()
        .find(|provider| provider.id == "p-probe")
        .expect("the probe provider must persist");
    let row = &probe_provider.mappings[0];
    assert!(row.auto_disabled, "the probe row stays auto-disabled");
    assert_eq!(
        row.consecutive_failures, 3,
        "the rejected request must not settle the probe failure counter"
    );
    assert_eq!(
        row.disabled_at,
        Some(1),
        "the rejected request must not re-arm the probe cooldown"
    );
    assert!(
        probe_provider
            .keys
            .iter()
            .all(|key| !key.auto_marked),
        "the rejected request must not mark the probed provider's key"
    );

    stop_server().await.expect("stop the listener");
}

/// R13 / REQ-005 / AC-010: when one provider serves the same local model over
/// both Chat and Anthropic rows, the Chat entry selects the enabled Chat row
/// instead of the auto-disabled Anthropic row.
#[tokio::test]
async fn chat_entry_selects_the_enabled_row_when_an_anthropic_row_is_disabled() {
    let _home = temp_home("mixed-candidate-chat-selection");
    let port = free_port().await;
    let (upstream_url, log) = spawn_mock_upstream(|_| {
        MockReply::Json(
            200,
            json!({"id": "chat", "choices": [{"message": {"role": "assistant", "content": "ok"}}]}),
        )
    })
    .await;

    let mut provider = upstream_provider("p-mixed", "Mixed Provider", &upstream_url, "sk-mixed", None);
    provider.protocol = crate::ai_gateway::UpstreamProtocol::ChatCompletions;
    let mut chat_row = mapping("local-mixed", "remote-chat", Some("Chat"));
    chat_row.protocol = Some(crate::ai_gateway::UpstreamProtocol::ChatCompletions);
    let mut anthropic_row = mapping("local-mixed", "remote-anthropic", Some("Anthropic"));
    anthropic_row.protocol = Some(crate::ai_gateway::UpstreamProtocol::AnthropicMessages);
    anthropic_row.auto_disabled = true;
    anthropic_row.consecutive_failures = 3;
    anthropic_row.disabled_reason = Some("HTTP 500 upstream".to_string());
    anthropic_row.disabled_at = Some(1);
    provider.mappings = vec![chat_row, anthropic_row];

    let mut config = GatewayConfig::default();
    config.port = port;
    config.keys.push(key_named("k1", "local-key"));
    config.providers.push(provider);
    write_config(&config).expect("seed the mixed config");
    start_server(None).await.expect("start the listener");

    let (status, _ct, text) = call_gateway(
        port,
        "POST",
        "/v1/chat/completions",
        &[("authorization", "Bearer local-key")],
        Some(json!({"model": "local-mixed", "messages": [{"role": "user", "content": "hi"}]})),
    )
    .await;
    assert_eq!(status, 200, "the enabled Chat row must serve the request: {text}");

    let captured = log.lock().expect("mock log").clone();
    assert_eq!(captured.len(), 1, "exactly one upstream attempt");
    assert_eq!(
        captured[0].path.matches("/v1/chat/completions").count(),
        1,
        "the enabled same-protocol row must forward to the Chat endpoint: {}",
        captured[0].path
    );
    let sent: Value = serde_json::from_slice(&captured[0].body).expect("upstream JSON");
    assert_eq!(
        sent["model"], "remote-chat",
        "the enabled Chat row's upstream model must be used: {sent}"
    );

    stop_server().await.expect("stop the listener");
}

/// R13 / REQ-005 / AC-010: a cooled Anthropic probe reached through the Chat
/// entry converts the request and reaches the upstream `/v1/messages` exactly
/// once.
#[tokio::test]
async fn cooled_anthropic_probe_reaches_upstream_once_with_a_converted_body() {
    let _home = temp_home("cooled-anthropic-probe-converted");
    let port = free_port().await;
    let (upstream_url, log) = spawn_mock_upstream(|_| {
        MockReply::Json(
            200,
            json!({
                "id": "msg_1",
                "type": "message",
                "role": "assistant",
                "content": [{"type": "text", "text": "ok"}],
                "stop_reason": "end_turn",
                "usage": {"input_tokens": 1, "output_tokens": 1}
            }),
        )
    })
    .await;

    let provider =
        cooled_anthropic_probe_provider("p-probe-conv", &upstream_url, "local-probe", "remote-anthropic");
    let mut config = GatewayConfig::default();
    config.port = port;
    config.keys.push(key_named("k1", "local-key"));
    config.providers.push(provider);
    write_config(&config).expect("seed the probe config");
    start_server(None).await.expect("start the listener");

    let (status, _ct, text) = call_gateway(
        port,
        "POST",
        "/v1/chat/completions",
        &[("authorization", "Bearer local-key")],
        Some(json!({"model": "local-probe", "messages": [{"role": "user", "content": "hi"}]})),
    )
    .await;
    assert_eq!(status, 200, "the cooled probe must serve the converted request: {text}");

    let captured = log.lock().expect("mock log").clone();
    assert_eq!(captured.len(), 1, "the probe must reach the upstream exactly once");
    assert_eq!(
        captured[0].path.matches("/v1/messages").count(),
        1,
        "the converted probe must hit /v1/messages once: {}",
        captured[0].path
    );
    let sent: Value = serde_json::from_slice(&captured[0].body).expect("upstream JSON");
    assert_eq!(sent["model"], "remote-anthropic", "the mapped upstream model: {sent}");
    assert!(
        sent["messages"].is_array(),
        "the probe body must be a converted Anthropic request: {sent}"
    );
    assert!(
        sent["max_tokens"].is_number(),
        "the converted probe must carry the output cap: {sent}"
    );

    stop_server().await.expect("stop the listener");
}

// ===========================================================================
// Hot-read copy work and attempt-boundary freshness
// ===========================================================================

/// A warm fixed-size configuration with four providers, twenty mappings each
/// and two keys per provider, matching the documented configuration/discovery
/// workload shape without adding a benchmark case.
fn hot_read_config(port: u16) -> Value {
    let providers: Vec<Value> = (0..4)
        .map(|provider_index| {
            let mappings: Vec<Value> = (0..20)
                .map(|mapping_index| {
                    serde_json::to_value(mapping(
                        &format!("local-{provider_index}-{mapping_index}"),
                        &format!("remote-{provider_index}-{mapping_index}"),
                        None,
                    ))
                    .expect("hot-read mapping value")
                })
                .collect();
            json!({
                "id": format!("hot-provider-{provider_index}"),
                "name": format!("Hot Provider {provider_index}"),
                "base_url": format!("https://hot-{provider_index}.example.invalid/v1"),
                "protocol": "chat_completions",
                "enabled": true,
                "keys": [
                    pool_key(
                        &format!("hot-key-{provider_index}-a"),
                        "Key A",
                        &format!("sk-hot-{provider_index}-a"),
                        true,
                    ),
                    pool_key(
                        &format!("hot-key-{provider_index}-b"),
                        "Key B",
                        &format!("sk-hot-{provider_index}-b"),
                        true,
                    ),
                ],
                "mappings": mappings,
            })
        })
        .collect();
    json!({
        "schema_version": GATEWAY_CONFIG_SCHEMA_VERSION,
        "port": port,
        "enabled": true,
        "keys": [{
            "id": "k-local",
            "label": "Local",
            "value": "local-key",
            "enabled": true,
            "created_at": 1,
        }],
        "providers": providers,
        "model_prices": [],
    })
}

/// AC-002: repeated warm read-only hot requests share the cached configuration
/// instead of deep-cloning the whole value per request. The counter increments
/// only for an owned `GatewayConfig` copy handed out by the read cache; an
/// `Arc`/shared handoff must not increment it.
#[tokio::test]
async fn warm_hot_requests_do_not_deep_clone_the_cached_configuration() {
    let _home = temp_home("step2-hot-config-no-deep-clone");
    let port = free_port().await;
    write_raw_gateway_config(&hot_read_config(port));
    start_server(None).await.expect("start the listener");
    let headers = [("authorization", "Bearer local-key")];

    // Warm the read cache and the model discovery path once, then measure only
    // repeated hot reads with unchanged file identity.
    let (status, _content_type, text) =
        call_gateway(port, "GET", "/v1/models", &headers, None).await;
    assert_eq!(status, 200, "the warm-up model read must succeed: {text}");
    crate::ai_gateway::storage::reset_config_cache_deep_clone_count();

    let requests = 8usize;
    for index in 0..requests {
        let (status, _content_type, text) =
            call_gateway(port, "GET", "/v1/models", &headers, None).await;
        assert_eq!(status, 200, "hot read {index} must succeed: {text}");
    }

    let copies = crate::ai_gateway::storage::config_cache_deep_clone_count();
    assert_eq!(
        copies, 0,
        "a warm hot read must share the cached configuration, not deep-clone it \
         ({copies} owned copies across {requests} requests)"
    );

    stop_server().await.expect("stop the listener");
}

/// AC-002: a direct on-disk configuration rewrite with a changed file identity
/// must be observed by the next hot request even when an earlier request warmed
/// the shared read cache.
#[tokio::test]
async fn hot_reads_observe_direct_configuration_file_identity_changes() {
    let _home = temp_home("step2-hot-config-identity");
    let port = free_port().await;
    let path = config_path().expect("config path");
    let config_with = |local_model: &str| {
        json!({
            "schema_version": GATEWAY_CONFIG_SCHEMA_VERSION,
            "port": port,
            "enabled": true,
            "keys": [{
                "id": "k-local",
                "label": "Local",
                "value": "local-key",
                "enabled": true,
                "created_at": 1,
            }],
            "providers": [{
                "id": "identity-provider",
                "name": "Identity Provider",
                "base_url": "https://identity.example.invalid/v1",
                "protocol": "chat_completions",
                "enabled": true,
                "keys": [pool_key(
                    "identity-key",
                    "Identity Key",
                    "sk-identity",
                    true,
                )],
                "mappings": [serde_json::to_value(mapping(local_model, "remote", None))
                    .expect("identity mapping value")],
            }],
            "model_prices": [],
        })
    };
    write_raw_gateway_config(&config_with("local-original"));
    let original_mtime = fs::metadata(&path)
        .expect("config metadata")
        .modified()
        .expect("config mtime");
    start_server(None).await.expect("start the listener");
    let headers = [("authorization", "Bearer local-key")];

    let (status, _content_type, text) =
        call_gateway(port, "GET", "/v1/models", &headers, None).await;
    assert_eq!(status, 200, "the first model read must succeed: {text}");
    let advertised: Value = serde_json::from_str(&text).expect("model discovery JSON");
    let advertised_ids = |value: &Value| -> Vec<String> {
        value["data"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| row["id"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    assert!(
        advertised_ids(&advertised).contains(&"local-original".to_string()),
        "the first read must advertise the original model: {advertised}"
    );

    write_raw_gateway_config(&config_with("local-rewritten"));
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open rewritten config")
        .set_modified(original_mtime + Duration::from_secs(7200))
        .expect("change config mtime");

    let (status, _content_type, text) =
        call_gateway(port, "GET", "/v1/models", &headers, None).await;
    assert_eq!(status, 200, "the next model read must succeed: {text}");
    let advertised: Value = serde_json::from_str(&text).expect("model discovery JSON");
    let ids = advertised_ids(&advertised);
    assert!(
        ids.contains(&"local-rewritten".to_string()),
        "the next hot read must observe the directly rewritten configuration: {advertised}"
    );
    assert!(
        !ids.contains(&"local-original".to_string()),
        "the next hot read must not serve the pre-rewrite configuration: {advertised}"
    );

    stop_server().await.expect("stop the listener");
}

/// AC-002: a key-state publication that lands while one provider attempt is in
/// flight must be observed by the request's next provider attempt. The first
/// provider is held at the upstream; the test then marks the second provider's
/// key authentication-failed, releases the first attempt with a 401, and
/// requires the next attempt to skip that now-marked provider. A request-start
/// snapshot frozen across attempts would reach the second upstream.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn key_state_published_during_a_request_is_observed_by_the_next_attempt() {
    let _home = temp_home("step2-key-state-between-attempts");
    let arrived = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let (first_url, first_log) = {
        let arrived = arrived.clone();
        let release = release.clone();
        spawn_mock_upstream(move |_| {
            MockReply::Withhold(
                arrived.clone(),
                release.clone(),
                401,
                json!({"error": {"message": "invalid credential"}}),
            )
        })
        .await
    };
    let (second_url, second_log) = spawn_mock_upstream(|_| {
        MockReply::Json(200, json!({"id": "second-provider-served", "choices": []}))
    })
    .await;
    let first = multi_key_provider("shared-first", &first_url, 1, vec![mapping_value()]);
    let second = multi_key_provider("shared-second", &second_url, 1, vec![mapping_value()]);
    let mut config = GatewayConfig::default();
    config.keys.push(key_named("k1", "local-key"));
    config.providers.push(first.clone());
    config.providers.push(second.clone());
    write_config(&config).expect("seed two-provider config");
    let body = Arc::new(serde_json::to_vec(&json!({"model": "local-model"})).expect("body"));

    let ordered = vec![first, second];
    let attempt_body = body.clone();
    let attempt = tokio::spawn(async move {
        let mut attempts = Vec::new();
        let response = attempt_non_streaming(
            &ordered,
            "/v1/chat/completions",
            &attempt_body,
            Some("local-model"),
            &HashMap::new(),
            false,
            None,
            &mut attempts,
        )
        .await;
        (response, attempts.len())
    });

    arrived.notified().await;
    crate::ai_gateway::attempt_policy::persist_key_runtime_state("shared-second", "key-1", |key| {
        key.auto_marked = true;
        key.failure_kind = Some(KeyFailureKind::Authentication);
        key.marked_at = Some(crate::ai_gateway::now_ts());
        key.reason = Some("published while the first attempt was in flight".to_string());
    });
    release.notify_one();

    let (response, attempt_count) = attempt.await.expect("attempt task must not panic");
    assert_eq!(
        response.status, 502,
        "the request must stop after the first provider fails because the second became marked"
    );
    assert_eq!(
        attempt_count, 1,
        "the next attempt must observe the published mark and not attempt the second provider"
    );
    assert_eq!(
        first_log.lock().expect("first mock log").len(),
        1,
        "the first provider must be attempted exactly once"
    );
    assert_eq!(
        second_log.lock().expect("second mock log").len(),
        0,
        "the newly marked second provider must not reach its upstream"
    );

    let stored = read_config().expect("configuration must stay readable");
    let stored_provider = stored
        .providers
        .iter()
        .find(|provider| provider.id == "shared-second")
        .expect("the externally marked provider must persist");
    let marked = &stored_provider.keys[0];
    assert!(marked.auto_marked, "the published mark must persist");
    assert_eq!(
        marked.failure_kind,
        Some(KeyFailureKind::Authentication),
        "the published mark must keep its kind"
    );
}

// ===========================================================================
// Qianfan code-aware error strategy through a mock upstream (REQ-005)
// ===========================================================================

/// A single-key provider bound to the `qianfan-qf` template, with one mapping.
fn qianfan_provider(base_url: &str) -> GatewayUpstreamProvider {
    let mut provider = upstream_provider(
        "qianfan-provider",
        "Qianfan Provider",
        base_url,
        "sk-qianfan",
        Some("remote-model"),
    );
    provider.template_id = Some("qianfan-qf".to_string());
    provider.mappings = vec![mapping("local-model", "remote-model", None)];
    provider
}

/// Persist the bound provider together with a template state declaring the
/// code-aware error strategy, so the relay resolves it at the failure site.
fn seed_qianfan_provider(provider: &GatewayUpstreamProvider) {
    let template = ProviderTemplate {
        id: "qianfan-qf".to_string(),
        error_strategy: ErrorStrategy::QianfanTokenPlan,
        ..ProviderTemplate::default()
    };
    let mut config = GatewayConfig::default();
    config.keys.push(key_named("k1", "local-key"));
    config.provider_templates.push(ProviderTemplateState {
        template_id: "qianfan-qf".to_string(),
        template: Some(template),
        synced_at: Some(1),
        source: None,
    });
    config.providers.push(provider.clone());
    write_config(&config).expect("seed qianfan config");
}

/// The persisted Qianfan provider, read back through the encrypted config path.
fn stored_qianfan_provider() -> GatewayUpstreamProvider {
    read_config()
        .expect("configuration must stay readable")
        .providers
        .into_iter()
        .find(|provider| provider.id == "qianfan-provider")
        .expect("the Qianfan provider must persist")
}

#[tokio::test]
async fn qianfan_subscription_error_keeps_the_mapping_enabled() {
    let _home = temp_home("qianfan-subscription-error");
    let (upstream_url, log) = spawn_mock_upstream(|_| {
        MockReply::Json(
            403,
            json!({"error": {"code": "no_subscription", "message": "no active subscription"}}),
        )
    })
    .await;
    let provider = qianfan_provider(&upstream_url);
    seed_qianfan_provider(&provider);
    let body = serde_json::to_vec(
        &json!({"model":"local-model","messages":[{"role":"user","content":"hi"}]}),
    )
    .expect("request body");

    let mut attempts = Vec::new();
    let _ = attempt_non_streaming(
        std::slice::from_ref(&provider),
        "/v1/chat/completions",
        &body,
        Some("local-model"),
        &HashMap::new(),
        false,
        None,
        &mut attempts,
    )
    .await;

    assert_eq!(attempts.len(), 1, "a subscription error switches without retry");
    assert_eq!(log.lock().expect("mock log").len(), 1, "one upstream request");
    let stored = stored_qianfan_provider();
    let key = &stored.keys[0];
    assert!(key.auto_marked, "the key must be marked quota-scoped");
    assert_eq!(key.failure_kind, Some(KeyFailureKind::Quota));
    assert!(!stored.mappings[0].auto_disabled, "the mapping stays enabled");
}

#[tokio::test]
async fn qianfan_unsupported_model_returns_the_upstream_error() {
    let _home = temp_home("qianfan-unsupported-model");
    let (upstream_url, log) = spawn_mock_upstream(|_| {
        MockReply::Json(
            403,
            json!({"error": {
                "code": "token_plan_person_model_not_supported",
                "message": "model not supported"
            }}),
        )
    })
    .await;
    let provider = qianfan_provider(&upstream_url);
    seed_qianfan_provider(&provider);
    let body = serde_json::to_vec(
        &json!({"model":"local-model","messages":[{"role":"user","content":"hi"}]}),
    )
    .expect("request body");

    let mut attempts = Vec::new();
    let response = attempt_non_streaming(
        std::slice::from_ref(&provider),
        "/v1/chat/completions",
        &body,
        Some("local-model"),
        &HashMap::new(),
        false,
        None,
        &mut attempts,
    )
    .await;

    let text = String::from_utf8_lossy(&response.body);
    assert_eq!(response.status, 403, "the upstream error reaches the client: {text}");
    assert!(
        text.contains("token_plan_person_model_not_supported") || text.contains("model not supported"),
        "the upstream error text must survive: {text}"
    );
    assert_eq!(attempts.len(), 1, "an unsupported model is request-scoped");
    assert_eq!(log.lock().expect("mock log").len(), 1, "one upstream request");
    let stored = stored_qianfan_provider();
    let key = &stored.keys[0];
    assert!(!key.auto_marked, "the key must not be marked");
    assert_eq!(key.failure_kind, None);
    assert!(!stored.mappings[0].auto_disabled, "the mapping stays enabled");
}

#[tokio::test]
async fn qianfan_invalid_iam_token_marks_only_the_key() {
    let _home = temp_home("qianfan-invalid-iam-token");
    let (upstream_url, log) = spawn_mock_upstream(|_| {
        MockReply::Json(
            401,
            json!({"error": {"code": "invalid_iam_token", "message": "invalid token"}}),
        )
    })
    .await;
    let provider = qianfan_provider(&upstream_url);
    seed_qianfan_provider(&provider);
    let body = serde_json::to_vec(
        &json!({"model":"local-model","messages":[{"role":"user","content":"hi"}]}),
    )
    .expect("request body");

    let mut attempts = Vec::new();
    let _ = attempt_non_streaming(
        std::slice::from_ref(&provider),
        "/v1/chat/completions",
        &body,
        Some("local-model"),
        &HashMap::new(),
        false,
        None,
        &mut attempts,
    )
    .await;

    assert_eq!(attempts.len(), 1, "an authentication error switches without retry");
    assert_eq!(log.lock().expect("mock log").len(), 1, "one upstream request");
    let stored = stored_qianfan_provider();
    let key = &stored.keys[0];
    assert!(key.auto_marked, "the key must be marked authentication-scoped");
    assert_eq!(key.failure_kind, Some(KeyFailureKind::Authentication));
    assert!(!stored.mappings[0].auto_disabled, "the mapping stays enabled");
}
