# Agent Note: Qianfan Token Plan Templates Sync Authenticated Plan Models and Classify Upstream Errors by Code

Status: implemented

[English](2026-12-01-qianfan-token-plan-integration.md) | 中文

## Problem

- AI 网关此前无法表达百度千帆 Token Plan（个人版），其模型因而无法经本地网关接入 Codex、OpenCode 或 Claude Code，且新发布的方案模型只能手工改 JSON。
- 既有模板同步不带凭据且按模板隔离，而方案模型清单与元数据端点需要操作者的方案 API Key，因此方案需要既认证又不会把模板变成密钥仓库、也不会让自定义 `models_url` 收到该密钥的同步。
- 千帆用与真实凭据失败相同的 HTTP 状态报告平台、订阅与账户问题，因此既有「状态加消息」分类器会为一次临时平台错误、订阅失效或方案本身不提供的模型永久标记可用密钥并禁用映射。

## Decision

- 内置目录内置两个 Token Plan 个人版模板：`qianfan-token-plan-openai`（base URL `https://qianfan.baidubce.com/v2/tokenplan/personal`、`protocol = chat_completions`）与 `qianfan-token-plan-anthropic`（base URL `https://qianfan.baidubce.com/anthropic/tokenplan/personal/v1`、`protocol = anthropic_messages`）。两者均声明 `sync_strategy = qianfan_token_plan`、`error_strategy = qianfan_token_plan`、`quota_strategy = none`，并以规范方案模型清单 URL `https://qianfan.baidubce.com/v2/tokenplan/personal/models` 同时充当 `source` 与 `models_url`，两者内置同一批十一个对话模型，携带整理后的显示名与已声明上下文窗口；`qianfan-token-plan-openai` 不写入 `local_model`，以上游模型 id 作为本地 id，而 `qianfan-token-plan-anthropic` 保留 `qianfan-tp-` 前缀的本地别名；OCR 模型不被内置。
- `templates::template_sync_key` 解析同步凭据：按配置顺序遍历绑定该模板的服务商，只保留启用的服务商，返回第一个启用且非空的 Key，跳过标记为 `Authentication` 的 Key，而合格的额度标记 Key 仍可提供这次只读目录读取。无可用 Key 时手动同步返回点名缺失 Key 的可操作错误且不写入任何内容，自动刷新则把该模板排除在批次之外而不记录失败。
- 该 Key 只作为恰好两个请求的 Bearer 令牌：规范方案模型清单 URL 与固定元数据目录 `https://qianfan.baidubce.com/v2/models`。`fetch_qianfan_token_plan_models_with` 在任何请求之前拒绝非规范方案 URL 的 `models_url`，因此自定义模板绝不可能收到该密钥；任何错误、日志、消息或返回视图都不携带该 Key。
- 方案响应以其 `data[].id` 决定成员与顺序，重复 id 保留首个，元数据目录按精确 id 连接以取 `context_length` 与 `architecture.input_modalities` 过滤。输入模态数组不含 `"text"` 的方案模型被丢弃，元数据目录中缺失的方案模型被保留并保持未声明上下文窗口与按标识派生的显示名，仅存在于元数据的模型绝不新增，`unlimited-ocr-2` 始终排除，过滤后有效集为空即同步失败。成功同步在源省略时保留每个既有模型的本地名、显示名、启用标志、推理档与上下文窗口，并按既有模板退役流程退役被移除的模型。
- `attempt_policy` 从绑定模板解析有效错误策略，并按结构化 `error.code` 优先于 HTTP 状态分类，因此已识别 code 绝不落入状态分类器：`internal_error` 可重试且不标记 Key；`subscription_expired` 与 `no_subscription` 把所尝试 Key 标记为额度作用域并切换，既不重试也不禁用映射；`token_plan_person_model_not_supported` 把上游错误返回客户端且不禁用映射；`token_quota_exceeded` 把 Key 标记为额度作用域且不在同一服务商重试；`token_plan_person_rate_limit_exceeded` 保持临时性并被重试；`invalid_iam_token`、`token_plan_person_api_key_required` 与 `token_plan_person_api_key_not_allowed` 把所尝试 Key 标记为鉴权作用域并切换，且不禁用映射。
- 缺失或未识别的 code 以及未绑定该策略的服务商保持既有「状态加消息」通用分类，模型池候选保留自身的池临时性而已识别 code 仍然生效。封闭策略值为加性且 serde 默认，因此不含它们的已存模板或服务商读取为 `generic`/`none`，无 schema 提升或迁移，删除模板或回退代码也不需要任何数据改写。

## Alternatives considered

- 只内置一份静态目录：未采纳，因为方案会发布并变更其模型成员，内置清单会漂移，新发布模型需等待发版。
- 新增服务商级同步命令：未采纳，出于范围考虑，模板级同步复用既有按钮、调度器、单飞守卫与传播管线，而无需新增命令、界面与状态。
- 在模板中保存专用同步 Key：未采纳，因为它会在服务商密钥池之外复制一份秘密，并在模板数据中形成密钥外泄面。
- 只从通用元数据端点派生目录：未采纳，因为该目录包含非方案与非对话模型，且缺少一个已内置的方案模型，因此成员必须来自方案清单。
- 纳入模型价格与额度监控：未采纳，因为约定的范围把计价与方案账务排除在本集成之外。

## Consequences

- 选择器中出现两个 Token Plan 模板，且仅当绑定该模板的启用服务商提供可用 Key 时才同步；规范 URL 守卫与固定元数据 URL 界定了密钥的去向，非规范 `models_url` 在第一次请求之前失败。
- 连接后的清单跟随方案当前的对话模型成员，而本地名、显示名、启用标志、推理档与上下文窗口在源省略时继续保留，被移除模型按其他模板同样的方式退役，OCR id 绝不导入。
- 临时平台错误、订阅失效、不受支持的模型或额度耗尽不再永久锁定可用 Key 或禁用映射，而真实凭据失败仍只标记所尝试的 Key。
- 策略值为加性：旧配置将其读取为 `generic`/`none`，并且仅删除模板或回退代码的回滚之后绑定千帆的服务商仍可路由。schema 版本已不再不变，因为 [Qianfan OpenAI Models Share Upstream Ids Through a Version-Gated Migration](../architecture/2026-12-02-qianfan-openai-shared-local-ids.md) 把它提升到 11 并在读取时改写 OpenAI 模板的旧 `qianfan-tp-*` 别名。
- `MEMORY.md` 在同一变更中记录两个模板及其端点、认证密钥规则、方案与元数据连接及其过滤和千帆错误映射；取代为部分取代，因为 [Provider Templates Own Closed Strategies and Bind Providers by Template Id](../architecture/2026-10-10-provider-template-bound-strategies.md) 与 [Provider Templates Drop Built-in Model Catalogs and Prices](../architecture/2026-09-19-provider-template-manual-model-sync.md) 保留其绑定、额度、命名、退役与手动定价决策，而上述千帆 OpenAI 记录只取代本记录的 OpenAI 种子别名陈述与 schema 不变声明，Anthropic 别名、认证同步密钥规则、方案与元数据连接以及千帆错误策略仍然现行。
