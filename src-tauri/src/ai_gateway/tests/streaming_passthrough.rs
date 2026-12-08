//! Behavior contract for the plain SSE passthrough branch of `attempt_streaming`:
//! upstream bytes reach the caller unchanged, in order and with the upstream's
//! own fragmentation. Every fixture below is a raw wire body; no converter or
//! usage logic is involved.

use super::{pool_key, provider, temp_home};
use crate::ai_gateway::runtime_http::attempt_streaming;
use crate::ai_gateway::{GatewayUpstreamProvider, UpstreamKey};
use serde_json::json;
use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

const UPSTREAM_KEY: &str = "SAFE_FIXTURE_passthrough_upstream_key";

/// Records each downstream `write_all` as one fragment and acknowledges only
/// body writes, so the upstream mock can release one fragment at a time and the
/// observed boundaries are the relay's real write boundaries.
struct RecordingWriter {
    writes: Vec<Vec<u8>>,
    body_acks: Option<mpsc::UnboundedSender<()>>,
}

impl AsyncWrite for RecordingWriter {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let is_header = this.writes.is_empty() && buf.starts_with(b"HTTP/1.1");
        this.writes.push(buf.to_vec());
        if !is_header {
            if let Some(acks) = &this.body_acks {
                let _ = acks.send(());
            }
        }
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// Writes exactly the requested wire fragments, one at a time, waiting for the
/// caller's downstream write before releasing the next one.
async fn spawn_lockstep_mock(fragments: Vec<Vec<u8>>, mut ack_rx: mpsc::UnboundedReceiver<()>) -> String {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind lockstep mock");
    let addr = listener.local_addr().expect("lockstep mock addr");
    let total = fragments.iter().map(Vec::len).sum::<usize>();
    let fragments = Arc::new(fragments);
    tauri::async_runtime::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let _ = crate::ai_gateway::runtime_http::read_http_request(&mut stream).await;
        let header = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {total}\r\nconnection: close\r\n\r\n"
        );
        if stream.write_all(header.as_bytes()).await.is_err() {
            return;
        }
        for (index, fragment) in fragments.iter().enumerate() {
            if stream.write_all(fragment).await.is_err() || stream.flush().await.is_err() {
                return;
            }
            if index + 1 < fragments.len() && ack_rx.recv().await.is_none() {
                return;
            }
        }
    });
    format!("http://{addr}")
}

fn passthrough_provider(base_url: &str) -> GatewayUpstreamProvider {
    let mut value: GatewayUpstreamProvider = provider("passthrough");
    value.base_url = base_url.to_string();
    value.keys = vec![serde_json::from_value::<UpstreamKey>(pool_key(
        "key-default",
        "Default",
        UPSTREAM_KEY,
        true,
    ))
    .expect("upstream key fixture")];
    value.mappings = vec![super::mapping("local-shared", "remote-shared", None)];
    value
}

fn chat_event(index: usize) -> String {
    let value = json!({
        "id": "chatcmpl-passthrough",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {"content": (index % 10).to_string()},
            "finish_reason": null,
        }],
    });
    format!("data: {value}\n\n")
}

/// Drives the public test seam once and compares the caller's bytes and write
/// boundaries with the fragment list that was handed to the mock.
async fn assert_passthrough_preserves_fragments(fragments: Vec<Vec<u8>>) {
    let expected: Vec<u8> = fragments.iter().flat_map(|item| item.iter().copied()).collect();
    let expected_writes = fragments.len();
    let (ack_tx, ack_rx) = mpsc::unbounded_channel();
    let upstream_url = spawn_lockstep_mock(fragments.clone(), ack_rx).await;
    let provider = passthrough_provider(&upstream_url);
    let body = serde_json::to_vec(&json!({
        "model": "local-shared",
        "stream": true,
        "messages": [{"role": "user", "content": "hello"}],
    }))
    .expect("request body");

    let mut writer = RecordingWriter {
        writes: Vec::new(),
        body_acks: Some(ack_tx),
    };
    let mut attempts = Vec::new();
    let capture = attempt_streaming(
        &mut writer,
        std::slice::from_ref(&provider),
        "/v1/chat/completions",
        &body,
        Some("local-shared"),
        &HashMap::new(),
        false,
        None,
        &mut attempts,
    )
    .await
    .expect("plain passthrough stream must complete");
    assert_eq!(capture.status, 200);
    assert!(!writer.writes.is_empty(), "caller must receive the header");
    assert!(
        writer.writes[0].starts_with(b"HTTP/1.1 200"),
        "first downstream write must be the SSE response header"
    );
    let body_writes = &writer.writes[1..];
    assert!(!body_writes.is_empty(), "caller must receive stream bytes");
    assert_eq!(
        body_writes.iter().map(Vec::len).sum::<usize>(),
        expected.len(),
        "exact downstream byte count"
    );
    assert_eq!(body_writes.concat(), expected, "exact byte sequence and order");
    assert_eq!(
        body_writes.len(),
        expected_writes,
        "one downstream write per upstream fragment"
    );
    for (observed, wanted) in body_writes.iter().zip(&fragments) {
        assert_eq!(observed, wanted, "fragment boundary changed in passthrough");
    }
}

#[tokio::test]
async fn plain_sse_passthrough_preserves_every_upstream_byte_and_fragment() {
    let _home = temp_home("streaming-passthrough");

    // Shape 1: a 1000-event stream cut into 64-byte upstream fragments.
    let text: String = (0..1000).map(chat_event).collect();
    let uniform: Vec<Vec<u8>> = text
        .as_bytes()
        .chunks(64)
        .map(<[u8]>::to_vec)
        .collect();
    assert!(uniform.len() > 1, "the fixture really is fragmented");
    assert_passthrough_preserves_fragments(uniform).await;

    // Shape 2: an event boundary `\n\n` deliberately split across two chunks.
    let split: Vec<Vec<u8>> = vec![
        b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n".to_vec(),
        b"\ndata: {\"choices\":[{\"delta\":{\"content\":\"b\"}}]}\n\n".to_vec(),
    ];
    assert_passthrough_preserves_fragments(split).await;
}
