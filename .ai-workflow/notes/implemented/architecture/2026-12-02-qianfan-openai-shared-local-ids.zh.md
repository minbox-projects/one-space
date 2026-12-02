# Agent Note: Qianfan OpenAI Models Share Upstream Ids Through a Version-Gated Migration

Status: implemented

[English](2026-12-02-qianfan-openai-shared-local-ids.md) | 中文

## Problem

- 内置 `qianfan-token-plan-openai` 模板此前以 `qianfan-tp-*` 本地别名内置十一个对话模型，同一个上游模型因此以一个其他服务商都不暴露的本地 id 进入网关。模型池无法把千帆提供的模型与暴露同一上游模型的另一服务商视为同一可路由标识，终端配置也只能点名千帆专属 id。
- 只改内置种子会让所有已持久化的配置停留在旧别名上，因为已存模板快照、绑定服务商的映射、模型池候选与池回退项都保留写入时的值。
- 因此别名改写必须触及加密的持久化数据，而范围过宽的改写可能与用户自定义的本地 id 冲突、使可用映射失效、让池候选悬空，或重排并重复回退列表。
- 单向的标识变更还需要可恢复的降级来源，因为上一版本无法读取 id 已迁移的行。

## Decision

- 内置 `qianfan-token-plan-openai` 模板现在为十一个对话模型写入不含 `local_model` 的种子，上游模型 id 因而成为本地 id。由该模板创建或经其同步更新的服务商暴露这些上游 id，并可与暴露同一 id 的其他服务商共用一个网关模型 id。`qianfan-token-plan-anthropic` 保留其十一个 `qianfan-tp-*` 别名，否则同一上游模型在两种协议下会产生重复的本地 id，而路由并不需要如此。
- `GATEWAY_CONFIG_SCHEMA_VERSION` 为 11，一个按内置 OpenAI 模板 id 与恰好十一个旧 `(upstream_model, 别名)` 对索引的版本门控读取迁移只改写仍等于旧默认别名的值。它覆盖内嵌模板 id 恰为该模板的已持久化模板快照、绑定服务商的映射、仅在该服务商映射改写已应用时才改写的模型池候选，以及仅在已应用改写产生其目标 id 时才改写的池回退项。
- 当目标本地 id 已被该服务商另一映射占用时，该映射改写被跳过；被跳过映射的候选与回退保持旧别名；被本次修改的回退列表去重并保留首次出现的位置；显示名、协议、上下文窗口、推理档、启用与自动禁用状态、健康、绑定、权重与顺序均保留。自定义 id 与未列出的别名绝不改写，Anthropic 模板及其服务商不受影响。
- 成功读取 schema 11 之前的配置时，会先在原文件旁写一份一次性的原始字节 `ai_gateway.json.bak-pre-schema11` 副本：仅属主可读、绝不覆盖、尽力而为，并且即使没有千帆行需要改写也会创建。schema 11 及更新的文件绝不迁移或改写，门控阶梯按存储版本保持幂等。

## Alternatives considered

- 保留别名并增加一层把某个 id 映射到另一个 id 的路由别名：未采纳，因为它会在选择、模型清单与用量分组中复制标识，且每个未来消费方都必须解析该别名。
- 把两个内置模板都改为共享上游 id：未采纳，因为同一模型随后会在两种协议下以相同的本地 id 并存，而路由并无此需要，等于制造可避免的跨协议冲突。
- 只改种子而不做迁移：未采纳，因为既有安装永远无法达到共享 id 的结果，旧别名会恰好对已经在用该模板的用户成为永久重复项。

## Consequences

- 一个网关模型 id 现在既可路由到千帆 OpenAI 提供的模型，也可路由到暴露同一上游 id 的任何其他服务商，模型池或终端配置因而可把它们视为同一标识。
- 既有的 OpenAI 模板配置在首次读取时收敛：模板快照、映射以及与已应用改写相关联的候选与回退一并移动，而发生冲突或自定义的行继续以其当前 id 工作。
- 迁移后的行不再响应旧 `qianfan-tp-*` id，因此以这些 id 配置的终端工具需要重新同步；用量历史、价格、忽略模型与上游 `default_model` 均不变。
- 回退时用上一版本还原 schema 11 之前的备份，Anthropic 模板的服务商既不受种子变更影响，也不受迁移影响。
- `MEMORY.md` 在同一变更中记录种子拆分、schema 11 门控与备份；取代为部分取代，因为 [Qianfan Token Plan Templates Sync Authenticated Plan Models and Classify Upstream Errors by Code](../feature/2026-12-01-qianfan-token-plan-integration.md) 保留其 Anthropic 别名、认证同步密钥规则、方案与元数据连接以及千帆错误策略，而其 OpenAI 种子别名陈述与 schema 不变兼容性声明已不再成立。
