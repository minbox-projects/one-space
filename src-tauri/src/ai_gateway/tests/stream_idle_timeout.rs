//! Behavior tests for the streaming idle budget and the bounded header wait.
//!
//! Every case drives a real loopback upstream with a two-second silence and
//! observes only the relayed client bytes and the recorded attempt rows.

use super::{isolated_temp_home, mapping, raw_http_status_and_body, upstream_provider};
use crate::ai_gateway::runtime_http::AttemptLog;
use crate::ai_gateway::{GatewayConfig, GatewaySettings, GatewayUpstreamProvider, UsageResult};
use serde_json::json;
use std::collections::HashMap;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const FIRST_EVENT: &str =
    "data: {\"id\":\"idle-first\",\"choices\":[{\"delta\":{\"content\":\"idle-first\"}}]}\n\n";
const TERMINAL_EVENTS: &str = "data: {\"id\":\"idle-second\",\"choices\":[{\"delta\":{\"content\":\"idle-second\"}}]}\n\ndata: [DONE]\n\n";
const UPSTREAM_SILENCE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy)]
enum UpstreamMode {
    SlowSse,
    DelayedJson,
    NoHeaders,
}

/// A minimal real TCP upstream. Each connection reads the request, then either
/// emits the first SSE event and pauses before the terminal events, pauses
/// before any response headers, or pauses and closes without headers.
async fn spawn_loopback_upstream(mode: UpstreamMode) -> String {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind loopback upstream");
    let addr = listener.local_addr().expect("loopback addr");
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mode = mode;
            tokio::spawn(async move {
                let _ = crate::ai_gateway::runtime_http::read_http_request(&mut stream).await;
                match mode {
                    UpstreamMode::SlowSse => {
                        if stream
                            .write_all(
                                b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n",
                            )
                            .await
                            .is_err()
                        {
                            return;
                        }
                        if stream.write_all(FIRST_EVENT.as_bytes()).await.is_err() {
                            return;
                        }
                        if stream.flush().await.is_err() {
                            return;
                        }
                        tokio::time::sleep(UPSTREAM_SILENCE).await;
                        let _ = stream.write_all(TERMINAL_EVENTS.as_bytes()).await;
                        let _ = stream.flush().await;
                    }
                    UpstreamMode::DelayedJson => {
                        tokio::time::sleep(UPSTREAM_SILENCE).await;
                        let body = b"{\"id\":\"delayed-ok\"}";
                        let header = format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(header.as_bytes()).await;
                        let _ = stream.write_all(body).await;
                        let _ = stream.flush().await;
                    }
                    UpstreamMode::NoHeaders => {
                        tokio::time::sleep(UPSTREAM_SILENCE).await;
                        // Close without writing any response headers.
                    }
                }
            });
        }
    });
    format!("http://{addr}")
}

fn settings(read_timeout_secs: u32, stream_idle_timeout_secs: u32) -> GatewaySettings {
    // One attempt per observation keeps each case focused on its own timeout;
    // the bounded retry schedule is covered by its own tests.
    serde_json::from_value(json!({
        "read_timeout_secs": read_timeout_secs,
        "stream_idle_timeout_secs": stream_idle_timeout_secs,
        "max_retries_per_provider": 0,
    }))
    .expect("settings must deserialize from JSON")
}

/// One mapped provider (`local-a` -> `remote-a`) with one enabled key, seeded
/// on disk so health settlement can find it.
fn seed_provider(upstream_url: &str) -> GatewayUpstreamProvider {
    let mut provider = upstream_provider(
        "p1",
        "Provider One",
        upstream_url,
        "sk-idle",
        Some("remote-a"),
    );
    provider.mappings = vec![mapping("local-a", "remote-a", None)];
    let mut config = GatewayConfig::default();
    config.providers.push(provider.clone());
    crate::ai_gateway::storage::write_config(&config).expect("seed gateway config");
    provider
}

async fn stream_text(
    provider: &GatewayUpstreamProvider,
    settings: &GatewaySettings,
) -> (String, Vec<AttemptLog>) {
    let body = serde_json::to_vec(&json!({"model": "local-a", "stream": true})).unwrap();
    let (mut client, mut server) = tokio::io::duplex(64 * 1024);
    let mut attempts = Vec::new();
    crate::ai_gateway::runtime_http::attempt_streaming_with_settings(
        &mut server,
        std::slice::from_ref(provider),
        "/v1/chat/completions",
        &body,
        Some("local-a"),
        &HashMap::new(),
        false,
        None,
        &mut attempts,
        settings,
    )
    .await
    .expect("the streaming attempt must complete without an internal error");
    drop(server);
    let mut out = Vec::new();
    client.read_to_end(&mut out).await.expect("read relayed stream");
    (String::from_utf8_lossy(&out).into_owned(), attempts)
}

/// AC-001: a two-second gap longer than the read timeout but shorter than the
/// stream budget must forward the complete stream and record one success.
#[tokio::test]
async fn stream_survives_silence_longer_than_read_timeout() {
    let _home = isolated_temp_home("stream-idle-survives");
    let upstream_url = spawn_loopback_upstream(UpstreamMode::SlowSse).await;
    let provider = seed_provider(&upstream_url);
    let settings = settings(1, 5);

    let (text, attempts) = stream_text(&provider, &settings).await;
    let (status_line, body) = raw_http_status_and_body(&text);

    assert!(
        status_line.starts_with("HTTP/1.1 200"),
        "a surviving stream must answer 200: {text}"
    );
    assert!(
        body.contains("idle-first"),
        "the first event must be forwarded: {text}"
    );
    assert!(
        body.contains("idle-second"),
        "the event after the pause must be forwarded: {text}"
    );
    assert!(
        body.contains("[DONE]"),
        "the terminal event must be forwarded: {text}"
    );
    assert_eq!(attempts.len(), 1, "exactly one attempt must be recorded");
    assert_eq!(attempts[0].status, 200);
    assert_eq!(attempts[0].result, UsageResult::Success);
}

/// AC-002: a two-second gap longer than the stream budget must end the stream
/// with the existing truncation contract instead of waiting for the read timeout.
#[tokio::test]
async fn stream_respects_a_shorter_idle_budget() {
    let _home = isolated_temp_home("stream-idle-budget");
    let upstream_url = spawn_loopback_upstream(UpstreamMode::SlowSse).await;
    let provider = seed_provider(&upstream_url);
    let settings = settings(5, 1);

    let (text, attempts) = stream_text(&provider, &settings).await;
    let (status_line, body) = raw_http_status_and_body(&text);

    assert!(
        status_line.starts_with("HTTP/1.1 200"),
        "the error fragment rides on the SSE response: {text}"
    );
    assert!(
        body.contains("idle-first"),
        "the first event must reach the client: {text}"
    );
    assert!(
        body.contains("upstream_stream_error"),
        "the idle budget must end with the existing fragment: {text}"
    );
    assert!(
        !body.contains("[DONE]"),
        "a failed stream must not send [DONE]: {text}"
    );
    assert_eq!(attempts.len(), 1, "a post-byte failure must not be retried");
    assert_eq!(attempts[0].status, 502);
    assert_eq!(attempts[0].result, UsageResult::Failure);
}

/// AC-003: a non-streaming request keeps the read timeout even when a larger
/// stream budget is configured.
#[tokio::test]
async fn non_streaming_keeps_the_read_timeout() {
    let _home = isolated_temp_home("stream-idle-non-streaming-control");
    let upstream_url = spawn_loopback_upstream(UpstreamMode::DelayedJson).await;
    let provider = seed_provider(&upstream_url);
    let settings = settings(1, 5);
    let body = serde_json::to_vec(&json!({"model": "local-a"})).unwrap();
    let mut attempts = Vec::new();

    let response = crate::ai_gateway::runtime_http::attempt_non_streaming_with_settings(
        std::slice::from_ref(&provider),
        "/v1/chat/completions",
        &body,
        Some("local-a"),
        &HashMap::new(),
        false,
        None,
        &mut attempts,
        &settings,
    )
    .await;

    assert_eq!(
        response.status, 502,
        "a two-second header delay must fail at the one-second read timeout"
    );
    assert!(
        !String::from_utf8_lossy(&response.body).contains("delayed-ok"),
        "the late success must not be served"
    );
    assert!(
        !attempts.is_empty(),
        "the read timeout must record a failed attempt"
    );
    assert!(
        attempts
            .iter()
            .all(|attempt| attempt.result == UsageResult::Failure),
        "no attempt may succeed on a delayed header wait"
    );
}

/// AC-009: the first response-header wait stays bounded by `read_timeout_secs`
/// and names the header wait, never inheriting the larger stream budget.
#[tokio::test]
async fn streaming_header_wait_is_bounded_by_the_read_timeout() {
    let _home = isolated_temp_home("stream-idle-header-wait");
    let upstream_url = spawn_loopback_upstream(UpstreamMode::NoHeaders).await;
    let provider = seed_provider(&upstream_url);
    let settings = settings(1, 60);

    let (text, attempts) = tokio::time::timeout(Duration::from_secs(10), stream_text(&provider, &settings))
        .await
        .expect("the stalled header wait must finish well inside the stream budget");

    let (status_line, _) = raw_http_status_and_body(&text);
    assert!(
        status_line.starts_with("HTTP/1.1 502"),
        "a pre-first-byte timeout must answer 502: {text}"
    );
    assert_eq!(
        attempts.len(),
        1,
        "the stalled header wait records one failed attempt"
    );
    assert_eq!(attempts[0].result, UsageResult::Failure);
    let reason = attempts[0].error_message.as_deref().unwrap_or("");
    assert!(
        reason.contains("upstream response headers timed out"),
        "the stored failure reason must name the header wait: {reason}"
    );
}

/// AC-007: a genuine mid-stream transport failure stores the underlying
/// reqwest cause together with its generic body-read message. The assertion
/// targets the recorded attempt, not the relayed client bytes.
#[tokio::test]
async fn mid_stream_failure_records_the_transport_cause() {
    let _home = isolated_temp_home("stream-idle-cause");
    let upstream_url = spawn_loopback_upstream(UpstreamMode::SlowSse).await;
    let provider = seed_provider(&upstream_url);
    let settings = settings(5, 1);

    let (_text, attempts) = stream_text(&provider, &settings).await;

    assert_eq!(
        attempts.len(),
        1,
        "the mid-stream failure must record exactly one attempt"
    );
    assert_eq!(
        attempts[0].result,
        UsageResult::Failure,
        "the silent upstream must fail the attempt"
    );
    let recorded = attempts[0].error_message.as_deref().unwrap_or("");
    assert!(
        recorded.contains("error decoding response body"),
        "the stored reason must keep the reqwest top-level text: {recorded}"
    );
    assert!(
        recorded.contains("operation timed out"),
        "the stored reason must carry the underlying transport cause: {recorded}"
    );
}

/// AC-008: a mid-stream failure keeps the unchanged client contract: exactly
/// one upstream_stream_error fragment, no [DONE] and one 502 failure attempt.
#[tokio::test]
async fn mid_stream_failure_keeps_the_client_error_contract() {
    let _home = isolated_temp_home("stream-idle-client-contract");
    let upstream_url = spawn_loopback_upstream(UpstreamMode::SlowSse).await;
    let provider = seed_provider(&upstream_url);
    let settings = settings(5, 1);

    let (text, attempts) = stream_text(&provider, &settings).await;
    let (_status_line, body) = raw_http_status_and_body(&text);

    assert_eq!(
        body.matches("upstream_stream_error").count(),
        1,
        "the client must receive exactly one upstream_stream_error fragment: {body}"
    );
    assert!(
        !body.contains("[DONE]"),
        "a failed stream must not send [DONE]: {body}"
    );
    assert_eq!(
        attempts.len(),
        1,
        "a post-byte failure must not be retried"
    );
    assert_eq!(attempts[0].status, 502);
    assert_eq!(attempts[0].result, UsageResult::Failure);
}
