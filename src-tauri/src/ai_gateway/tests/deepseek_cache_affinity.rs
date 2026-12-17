//! DeepSeek prompt-cache affinity: static prefix extraction, prefix-group
//! routing and cold-prefix coordination.

use super::{
    call_gateway, free_port, mapping, spawn_mock_upstream, temp_home, upstream_provider, MockReply,
};
use crate::ai_gateway::{cache_affinity, cache_warm};
use crate::ai_gateway::{GatewayConfig, GatewayUpstreamProvider};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

fn provider(id: &str) -> GatewayUpstreamProvider {
    let mut provider = GatewayUpstreamProvider::default();
    provider.id = id.to_string();
    provider
}

fn long_system(seed: &str) -> String {
    format!("You are a deterministic assistant for {seed}. {}", "rule ".repeat(4000))
}

#[test]
fn cache_prefix_stays_stable_as_a_conversation_appends_turns() {
    let first = json!({
        "model": "deepseek-v4.1-flash",
        "tools": [{"type": "function", "function": {"name": "read", "parameters": {"type": "object"}}}],
        "messages": [
            {"role": "system", "content": long_system("stable")},
            {"role": "user", "content": "turn one"}
        ]
    });
    let second = json!({
        "model": "deepseek-v4.1-flash",
        "tools": [{"type": "function", "function": {"name": "read", "parameters": {"type": "object"}}}],
        "messages": [
            {"role": "system", "content": long_system("stable")},
            {"role": "user", "content": "turn one"},
            {"role": "assistant", "content": "ok"},
            {"role": "user", "content": "turn two"}
        ]
    });
    let first_prefix = cache_affinity::cache_prefix("/v1/chat/completions", &first)
        .expect("long static prefix must be extracted");
    let second_prefix = cache_affinity::cache_prefix("/v1/chat/completions", &second)
        .expect("appended conversation shares the prefix");
    assert_eq!(first_prefix.key, second_prefix.key);
    assert_eq!(first_prefix.bytes, second_prefix.bytes);

    let changed_tools = json!({
        "model": "deepseek-v4.1-flash",
        "tools": [{"type": "function", "function": {"name": "write", "parameters": {"type": "object"}}}],
        "messages": [{"role": "system", "content": long_system("stable")}]
    });
    let changed = cache_affinity::cache_prefix("/v1/chat/completions", &changed_tools)
        .expect("changed prefix is still long");
    assert_ne!(first_prefix.key, changed.key);

    assert!(cache_affinity::cache_prefix(
        "/v1/chat/completions",
        &json!({"model": "deepseek-v4.1-flash", "messages": [{"role": "system", "content": "short"}]})
    )
    .is_none());
    assert!(cache_affinity::is_deepseek_model(Some("deepseek-v4.1-flash")));
    assert!(!cache_affinity::is_deepseek_model(Some("gpt-4o")));
}

#[test]
fn new_sessions_with_the_same_prefix_converge_on_one_provider() {
    let mut store = super::super::selection::SessionAffinityStore::new();
    let model = Some("deepseek-v4.1-flash");
    let prefix = Some("pfx-deepseek");

    let first = store.resolve_order_with_prefix(
        Some("session-1"),
        model,
        prefix,
        || vec![provider("a"), provider("b")],
    );
    assert_eq!(first.bound_provider_id.as_deref(), Some("a"));
    assert_eq!(first.prefix_bound_provider_id.as_deref(), Some("a"));
    assert_eq!(
        first.ordered.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        vec!["a", "b"]
    );

    // A different session with the same static prefix adopts account A even
    // though the weighted primary order starts with B.
    let second = store.resolve_order_with_prefix(
        Some("session-2"),
        model,
        prefix,
        || vec![provider("b"), provider("a")],
    );
    assert_eq!(second.bound_provider_id.as_deref(), Some("a"));
    assert_eq!(
        second.ordered.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        vec!["a", "b"]
    );

    // A different prefix binds independently.
    let other = store.resolve_order_with_prefix(
        Some("session-3"),
        model,
        Some("pfx-other"),
        || vec![provider("b"), provider("a")],
    );
    assert_eq!(other.bound_provider_id.as_deref(), Some("b"));

    // A header-less request still reuses the prefix binding.
    let anonymous = store.resolve_order_with_prefix(
        None,
        model,
        prefix,
        || vec![provider("b"), provider("a")],
    );
    assert_eq!(anonymous.bound_provider_id.as_deref(), Some("a"));
    assert_eq!(
        anonymous
            .ordered
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "b"]
    );
    assert_eq!(store.prefix_live_len(), 2);

    // A prefix binding whose provider is no longer eligible rebinds to the
    // serving provider immediately when that eligibility is reported false.
    store.settle_with_prefix("session-1", "deepseek-v4.1-flash", prefix, true, false, Some("b"));
    let rebound = store
        .lookup_prefix("pfx-deepseek", "deepseek-v4.1-flash")
        .expect("prefix binding exists");
    assert_eq!(rebound.provider_id.as_str(), "b");
}

#[tokio::test]
async fn concurrent_cold_requests_for_one_prefix_reach_upstream_one_at_a_time() {
    let home = temp_home("deepseek-prefix-barrier");
    let port = free_port().await;
    super::super::selection::reset_session_affinity_for_test();
    cache_warm::reset_for_test();

    let received = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let release_for_reply = Arc::clone(&release);
    let received_for_reply = Arc::clone(&received);
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls_for_reply = Arc::clone(&calls);
    let (upstream_url, log) = spawn_mock_upstream(move |_| {
        let index = calls_for_reply.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if index == 0 {
            MockReply::Withhold(
                Arc::clone(&received_for_reply),
                Arc::clone(&release_for_reply),
                200,
                json!({"id": "first", "choices": [{"message": {"role": "assistant", "content": "ok"}}]}),
            )
        } else {
            MockReply::Json(
                200,
                json!({"id": "second", "choices": [{"message": {"role": "assistant", "content": "ok"}}]}),
            )
        }
    })
    .await;

    let mut config = GatewayConfig::default();
    config.port = port;
    config.keys.push(super::key_named("k1", "local-key"));
    let mut upstream = upstream_provider("p1", "Provider One", &upstream_url, "sk-up", None);
    upstream.mappings = vec![mapping("deepseek-test", "remote-deepseek", None)];
    config.providers.push(upstream);
    super::super::storage::write_config(&config).unwrap();
    super::super::runtime_http::start_server(None).await.unwrap();

    let body = json!({
        "model": "deepseek-test",
        "messages": [
            {"role": "system", "content": long_system("barrier")},
            {"role": "user", "content": "hello"}
        ],
        "stream": false
    });
    let headers = [("authorization", "Bearer local-key")];
    let first_body = body.clone();
    let first = tokio::spawn(async move {
        call_gateway(port, "POST", "/v1/chat/completions", &headers, Some(first_body)).await
    });
    received.notified().await;

    let second_body = body.clone();
    let second = tokio::spawn(async move {
        call_gateway(port, "POST", "/v1/chat/completions", &headers, Some(second_body)).await
    });
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        log.lock().unwrap().len(),
        1,
        "the sibling must wait while the leader is still cold"
    );

    release.notify_one();
    let (status_first, _, _) = first.await.expect("first request");
    let (status_second, _, _) = second.await.expect("second request");
    assert_eq!(status_first, 200);
    assert_eq!(status_second, 200);
    assert_eq!(
        log.lock().unwrap().len(),
        2,
        "the sibling proceeds after the leader warms the prefix"
    );
    drop(home);
}

