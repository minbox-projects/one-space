# Agent Note: A Dedicated Streaming Idle Timeout and an Honest Stream Failure Cause

Status: implemented

English | [中文](2026-12-01-gateway-stream-idle-timeout.zh.md)

## Problem

Streaming gateway requests that used a direct upstream were cut off about sixty seconds after the last upstream byte even though the upstream was still healthy and later resumed the same turn. The shared upstream client applied `read_timeout_secs` to every response-body read, so an SSE read inherited the non-streaming wait and a queued chunk that arrived after that pause ended in a truncation error for a turn that would otherwise have completed. Tightening or loosening the single shared value could not separate the two behaviors: any value large enough for a stream also widened the wait for response headers and for non-streaming bodies.

The stored failure text made the cause harder to see. `reqwest::Error` displays only its outermost description, so a timed-out body read was recorded as `error decoding response body` with nothing that named the timeout, a reset connection or another deeper transport cause.

## Decision

`GatewaySettings` in `src-tauri/src/ai_gateway/types_config/settings.rs` gains `stream_idle_timeout_secs`, a Serde-defaulted, always-serialized field with `DEFAULT_STREAM_IDLE_TIMEOUT_SECS = 300`, `MIN_STREAM_IDLE_TIMEOUT_SECS = 10` and `MAX_STREAM_IDLE_TIMEOUT_SECS = 3600`. Save-time validation accepts 10 and 3600 inclusive and rejects 9 or 3601 with a message naming the range. The field is additive: the config schema version and every migration stay unchanged, a config without the key reads 300, and an older binary simply ignores the key.

`src-tauri/src/ai_gateway/forwarding.rs` keeps two fixed cached upstream transport slots, `ClientSlot::NonStreaming` and `ClientSlot::Streaming`. The non-streaming slot builds its shared client with `read_timeout_secs` (60 seconds by default) and the streaming slot with `stream_idle_timeout_secs`, so the stream budget bounds the gap between response-body reads only. Each slot caches one client keyed by connect timeout, effective read timeout and global proxy generation, so alternating stream and non-streaming traffic never rebuilds either transport while a proxy generation change still retires the old client. The 10-second connect timeout and the loopback sidecar client (10-second connect, 3600-second read, no proxy) are unchanged.

For the direct transport, `open_streaming_response_with_protocol` wraps the streaming `request.send()` in `tokio::time::timeout` at `read_timeout_secs`, so the wait for the first response headers stays bounded by the ordinary read timeout and never inherits the larger stream budget. That expiry produces a pre-first-byte reason, `upstream response headers timed out after <n>s`, which names the header wait instead of a generic network error. The sidecar transport keeps its own wait because its loopback relay sets its own timeout.

`format_transport_error` in `src-tauri/src/ai_gateway/runtime_http/errors.rs` renders the reqwest top-level description followed by each deeper cause that adds new text, skipping blank or already-rendered text, keeping at most six causes and bounding the result to 400 characters plus an ellipsis. Both body-read failure sites in `src-tauri/src/ai_gateway/runtime_http/streaming.rs` use it: the post-first-byte `stream failed after first byte` path and the pre-first-byte `stream failed before first byte` path, while converter-specific errors keep their own text. The rendered reason still passes the existing provider sanitizer and the request log's stored-text bounds.

The client contract is unchanged. A mid-stream failure still completes the SSE event boundary and appends exactly one `upstream_stream_error` fragment, never sends `[DONE]`, never retries and never switches candidates, records exactly one 502 attempt and keeps the accumulated usage. `src/lib/aiGateway/types.ts` carries the field in the TypeScript contract, `DEFAULT_GATEWAY_SETTINGS` and the normalizer in `src/lib/aiGateway/providers.ts` fall back to 300 for a missing or non-finite value so an older backend response still renders, and `AiGatewaySettingsPanel.tsx` exposes a 10-3600 input with bilingual copy. The read-timeout copy now states that it covers response headers and non-streaming bodies.

## Alternatives considered

- Raise the global `read_timeout_secs` default to 300: declined because it would also extend every non-streaming header and body wait and would leave the direct streaming header wait bounded only by the larger value instead of separating the two waits.
- Hardcode 300 seconds for streams without a setting: declined because the other gateway timeouts are operator-configurable and an operator needs to tune how long a dead upstream may hold a connection.
- Retry or switch candidates after a mid-stream stall: declined because bytes were already forwarded to the client, so a retry would duplicate output and violate the existing truncation contract.
- Change the OpenCode Zen sidecar relay timeout: declined because its CLI timeout also sets the connect timeout and the observed failure used the direct transport, so that loopback boundary stays untouched.

## Consequences

- A stream that stays silent between the 60-second read timeout and the 300-second stream budget now completes normally; a pause beyond the configured stream budget still ends with the existing bounded `upstream_stream_error` fragment.
- Non-streaming requests and the direct streaming header wait still fail at `read_timeout_secs`, so no `stream_idle_timeout_secs` value widens those waits, and an upstream that never sends headers still fails at the ordinary read timeout with the explicit header-wait reason.
- A body-read failure stores the top-level reqwest text plus its distinct source chain, so an operator sees `operation timed out` or a reset alongside `error decoding response body`; repeated text is dropped and the rendering is length bounded.
- The persisted field is additive and always serialized: the schema version and migrations are unchanged, an old config reads 300, an older binary ignores the key, and the frontend normalizes a missing value to 300 so a partial rollout still renders.
- A dead upstream can now hold a client connection for up to the stream budget after headers arrive, which is bounded by the 3600-second validation cap and still ends early on downstream cancellation.
- Rollback reverts the code only: streams return to the `read_timeout_secs` bound, the persisted key is ignored, and no data or schema rollback is required.
- Cross-link: [Gateway Single-Candidate Fast Fail and Standard Error Responses](../architecture/2026-09-18-gateway-fast-fail-and-standard-errors.md) still owns the mid-stream truncation contract and the `upstream_stream_error` fragment; this record only adds the separate idle budget and the richer stored cause, so that record stays active without supersession.
