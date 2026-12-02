# Agent Note: Gateway Request Logs Record and Display the Client and Upstream API Protocol

Status: implemented

[English](2026-12-02-gateway-request-log-protocol-tag.md) | 中文

## Problem

请求日志行只标识模型、服务商与尝试结果，却不暴露任何接口协议。运营商无法判断一个 Chat Completions 请求是以 Chat Completions 发往上游，还是被转换成 Responses，而唯一的协议证据只存在于模型池专属的原生推理 tooltip 中。普通请求与合成无尝试行都不携带池证据，因此日志无法回答某一行使用了哪种协议。

## Decision

每条新请求日志行记录一个入口协议——客户端请求所说的接口协议——以及，对已完成的上游尝试，该尝试实际发往上游的协议；没有上游尝试的合成终止行只记录入口协议。取值是既有的 `chat_completions` / `responses` / `anthropic_messages` 令牌，持久化在 `usage_logs` 的两个可空加性列（`ingress_protocol`、`upstream_protocol`）中，由幂等的 `PRAGMA table_info` 检查迁移加入，不升 schema 版本、不回填、不推断；记录 DTO 把二者暴露为 serde 默认的可选字段并以 present-null 形式序列化，因此历史行保持缺失，旧构建忽略新增列与字段。不分组请求日志行在推理强度徽章之后最多显示一个协议徽章，由两个记录值派生：相等时显示一个短标签，不同时显示以方向箭头连接的标签，例如 `Chat → Responses`；两个值都缺失的行不显示徽章。徽章是可聚焦按钮，其关联 tooltip 说明接口协议、客户端端点、直接转发或协议转换以及上游端点，只有入口协议时则说明未发起上游请求。分组行、用量统计与服务商历史不显示协议。

## Alternatives considered

- 在查询时从当前服务商与映射配置派生协议：拒绝，因为之后的服务商编辑、删除与映射变更会改写历史含义，而被删除的服务商不再留下可靠来源。
- 只显示上游协议：拒绝，因为运营商必须看到一次转换的两侧。
- 显示两个独立标签：拒绝，因为要求的展示是一个紧凑标签而非两个。
- 复用模型池专属的原生推理证据作为协议来源：拒绝，因为普通行与合成行都不携带该快照，网关不得从缺失的证据推断协议。

## Consequences

- 新行只存储两个短的规范令牌；存储增长可忽略，且未新增命令、索引、分组方式或筛选。
- 历史行读取时两个协议都缺失且不渲染徽章，因为没有任何值被回填或从当前配置推断。
- 每个尝试行保留自己的单个上游协议，因此同一请求的多个尝试可以显示不同的上游协议，而无上游的合成行不显示方向箭头。
- 徽章与 tooltip 位于 `src/components/AiGateway/usageLogs/LogRecordRow.tsx`，标签来自 `src/components/AiGateway/gatewayShared.ts` 的 `protocolShortLabel`；记录字段与令牌 helper 位于 `src-tauri/src/ai_gateway/usage_log/records.rs`，列定义位于 `src-tauri/src/ai_gateway/usage_log/schema.rs`，中英双语 `aiGatewayLogsProtocol*` 键同时存在于两个 locale 包与两个排序键表。