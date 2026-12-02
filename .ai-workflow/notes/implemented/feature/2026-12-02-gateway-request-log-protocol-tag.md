# Agent Note: Gateway Request Logs Record and Display the Client and Upstream API Protocol

Status: implemented

English | [中文](2026-12-02-gateway-request-log-protocol-tag.zh.md)

## Problem

Request-log rows identified the model, provider and attempt outcome but exposed no API protocol. An operator could not tell whether a Chat Completions request went upstream as Chat Completions or was converted to Responses, and the only protocol evidence lived inside the pool-only native-reasoning tooltip. Ordinary requests and synthetic no-attempt rows carry no pool evidence, so the logs could not answer which protocol a row used.

## Decision

Every new request-log row records one ingress protocol — the API protocol the client request spoke — and, for a completed upstream attempt, the protocol that attempt actually sent upstream; a synthetic terminal row with no upstream attempt records only the ingress. Values are the existing `chat_completions` / `responses` / `anthropic_messages` tokens persisted in two additive nullable `usage_logs` columns (`ingress_protocol`, `upstream_protocol`) added through the idempotent `PRAGMA table_info` inspection migration, with no schema version bump, backfill or inference; the record DTO exposes both as serde-default optional fields that serialize present-null, so historical rows stay absent and a previous build ignores the extra columns and fields. The ungrouped request-log row shows at most one protocol badge after the reasoning-effort badge, derived from the two recorded values: one short label when they agree, and labels joined by a direction arrow such as `Chat → Responses` when they differ; a row with neither value renders no badge. The badge is a focusable button whose associated tooltip states the API protocol, the client endpoint, direct forwarding or protocol conversion and the upstream endpoint, or states that no upstream attempt occurred when only the ingress is recorded. Grouped rows, usage statistics and provider history show no protocol.

## Alternatives considered

- Derive the protocol at query time from the current provider and mapping configuration: declined because later provider edits, deletions and mapping changes would rewrite the meaning of history, and a deleted provider leaves no reliable source.
- Show only the upstream protocol: declined because an operator must see both sides of a conversion.
- Show two separate tags: declined because the requested display is one compact tag, not two.
- Reuse the pool-only native-reasoning evidence as the protocol source: declined because ordinary and synthetic rows carry no such snapshot, and the gateway must not infer a protocol from absent evidence.

## Consequences

- New rows store two short canonical tokens; the storage growth is negligible and no command, index, grouping mode or filter was added.
- Historical rows read back with both protocols absent and render no badge, because nothing is backfilled or inferred from current configuration.
- Each attempt row keeps its own single upstream protocol, so the attempts of one request can show different upstream protocols, and a synthetic no-upstream row shows no direction arrow.
- The badge and tooltip live in `src/components/AiGateway/usageLogs/LogRecordRow.tsx` with labels from `protocolShortLabel` in `src/components/AiGateway/gatewayShared.ts`; the recorded fields and token helpers live in `src-tauri/src/ai_gateway/usage_log/records.rs` and the columns in `src-tauri/src/ai_gateway/usage_log/schema.rs`, with bilingual `aiGatewayLogsProtocol*` keys in both locale bundles and both sorted key lists.