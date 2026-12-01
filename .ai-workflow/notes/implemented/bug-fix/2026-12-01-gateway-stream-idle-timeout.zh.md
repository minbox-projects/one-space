# Agent Note: A Dedicated Streaming Idle Timeout and an Honest Stream Failure Cause

Status: implemented

[English](2026-12-01-gateway-stream-idle-timeout.md) | 中文

## Problem

走直连上游的网关流式请求会在上游最后一个字节之后约六十秒被中断，而该上游仍然健康并稍后继续了同一轮对话。共享上游客户端把 `read_timeout_secs` 应用于每次响应体读取，因此 SSE 读取继承了非流式等待，停顿之后才到达的分块让本轮以截断错误结束。收紧或放宽这个共享值都无法区分两种行为：任何足以容纳流式的取值也会同时放宽响应头与非流式响应体的等待。

保存的失败文本让原因更难看清。`reqwest::Error` 只显示最外层描述，因此读取超时被记为 `error decoding response body`，既没有点明超时，也没有提到连接重置或其他更深的传输原因。

## Decision

`src-tauri/src/ai_gateway/types_config/settings.rs` 的 `GatewaySettings` 新增 `stream_idle_timeout_secs`：一个带 Serde 默认值、始终序列化的字段，`DEFAULT_STREAM_IDLE_TIMEOUT_SECS = 300`、`MIN_STREAM_IDLE_TIMEOUT_SECS = 10`、`MAX_STREAM_IDLE_TIMEOUT_SECS = 3600`。保存时校验接受 10 与 3600（含边界），拒绝 9 或 3601 并返回点明范围的错误。该字段是加性的：配置 schema 版本与全部迁移保持不变，缺少该键的配置读为 300，更旧的二进制直接忽略该键。

`src-tauri/src/ai_gateway/forwarding.rs` 保留两个固定的上游传输缓存槽，`ClientSlot::NonStreaming` 与 `ClientSlot::Streaming`。非流式槽用 `read_timeout_secs`（默认 60 秒）构建共享客户端，流式槽用 `stream_idle_timeout_secs`，因此流式预算只约束响应体读取之间的间隔。每个槽按连接超时、生效读取超时与全局代理 generation 缓存一个客户端，所以流式与非流式交替流量绝不重建任一传输，而代理 generation 变化仍会淘汰旧客户端。10 秒连接超时与回环 sidecar 客户端（10 秒连接、3600 秒读取、不走代理）不变。

对直连传输，`open_streaming_response_with_protocol` 用 `tokio::time::timeout` 以 `read_timeout_secs` 包裹流式 `request.send()`，因此等待首个响应头仍受常规读取超时约束，绝不继承更大的流式预算。该到期产生首字节前原因 `upstream response headers timed out after <n>s`，点明响应头等待而不是泛化的网络错误。sidecar 传输保持自己的等待，因为其回环中继设置自身超时。

`src-tauri/src/ai_gateway/runtime_http/errors.rs` 的 `format_transport_error` 依次渲染 reqwest 顶层描述与每个带来新文本的更深原因，跳过空白或已渲染文本，最多保留六个原因，并把结果限制在 400 个字符加省略号。`src-tauri/src/ai_gateway/runtime_http/streaming.rs` 的两个响应体读取失败点都使用它：首字节后的 `stream failed after first byte` 路径与首字节前的 `stream failed before first byte` 路径，而转换器专属错误保留自己的文本。渲染后的原因仍经过既有服务商脱敏器与请求日志的已存文本长度约束。

客户端契约不变。首字节后的失败仍先补全 SSE 事件边界、再追加恰好一个 `upstream_stream_error` 分片，绝不发送 `[DONE]`、绝不重试、绝不切换候选，记录恰好一次 502 尝试并保留已累积 usage。`src/lib/aiGateway/types.ts` 在 TypeScript 契约中携带该字段，`src/lib/aiGateway/providers.ts` 的 `DEFAULT_GATEWAY_SETTINGS` 与归一化函数对缺失或非有限值回退 300，使旧后端响应仍可渲染，`AiGatewaySettingsPanel.tsx` 提供 10-3600 输入与中英双语文案。读取超时文案现说明它覆盖响应头与非流式响应体。

## Alternatives considered

- 把全局 `read_timeout_secs` 默认值提高到 300：拒绝，因为这会同时延长每个非流式响应头与响应体等待，并让直连流式响应头等待只能以更大取值上界，而不是把两种等待分开。
- 为流式硬编码 300 秒而不提供设置：拒绝，因为其他网关超时都可由运维配置，运维需要调节死上游可以占用连接的时长。
- 在首字节后停顿时重试或切换候选：拒绝，因为字节已经转发给客户端，重试会重复输出并违反既有截断契约。
- 改动 OpenCode Zen sidecar 中继超时：拒绝，因为它的 CLI 超时同时设置连接超时，且观测到的失败走的是直连传输，因此该回环边界保持不变。

## Consequences

- 在 60 秒读取超时与 300 秒流式预算之间保持沉默的流式请求现在正常完成；超过配置流式预算的停顿仍以既有有界 `upstream_stream_error` 分片结束。
- 非流式请求与直连流式响应头等待仍在 `read_timeout_secs` 失败，因此任何 `stream_idle_timeout_secs` 取值都不会放宽这些等待，从不发送响应头的上游仍以常规读取超时失败并带明确响应头等待原因。
- 响应体读取失败会保存 reqwest 顶层文本及其不同的 source 链，运维因此能在 `error decoding response body` 之外看到 `operation timed out` 或连接重置；重复文本被丢弃，渲染结果受长度约束。
- 持久化字段是加性的且始终序列化：schema 版本与迁移不变，旧配置读为 300，更旧二进制忽略该键，前端把缺失值归一化为 300，因此部分滚动升级仍可渲染。
- 死上游现在可在响应头到达后占用客户端连接直至流式预算，该预算受 3600 秒校验上限约束，且下游取消仍会提前结束。
- 回退只需还原代码：流式回到 `read_timeout_secs` 边界，持久化键被忽略，无需数据或 schema 回滚。
- 交叉引用：[Gateway Single-Candidate Fast Fail and Standard Error Responses](../architecture/2026-09-18-gateway-fast-fail-and-standard-errors.md) 仍拥有首字节后截断契约与 `upstream_stream_error` 分片；本记录只新增独立的空闲预算与更完整的已存原因，因此该记录保持 active、不构成取代。
