# Agent Note: Model Pools Fall Back to the Highest Bound Effort When a Concrete Default Is Undeclared

Status: implemented

[English](2026-12-07-model-pool-reasoning-default-fallback.md) | 中文

## Problem

模型池存储一个具体的默认推理偏好，而请求期分类器把未声明该偏好映射的候选视为不合格。于是 `high` 的池默认会排除每条只声明了 `low` 或 `medium` 的已选模型，一个省略推理控制的普通请求即使池内有健康来源也可能以 `unsupported_reasoning_effort` 失败。保存守卫强化了同一假设：具体默认必须由某个已配置候选声明，因此一个有效的池既无法由缺少该映射的模型服务，也无法以该默认保存。操作者需要让池默认表现为对每个候选已声明能力的偏好，而不是每个候选都必须满足的硬性要求，同时显式调用方 effort 与破损声明都必须保持精确且可见。

## Decision

- 请求期解析位于 `reasoning.rs`：`POSITIVE_EFFORTS_DESCENDING` 固定规范正向顺序 `max`、`xhigh`、`high`、`medium`、`low`；`highest_bound_positive_effort` 返回候选已存储的其中最高一项；`classify_pool_default_reasoning` 决定单个候选的控制。该链条只在调用方省略推理 effort 且池默认是具体偏好时生效，而 `auto` 仍保留全部候选且不注入任何东西。
- 未声明该具体默认映射的候选服务其最高的已绑定正向偏好。当它没有绑定任何正向偏好，或该绑定对本次请求未映射、无效、上限不兼容时，它使用服务商默认且不注入推理控制，且该绑定绝不降级到更低 effort。
- `none` 默认是禁用偏好，绝不变成正向 effort：没有声明禁用映射的候选解析为服务商默认，而不是被发送 `high`、`max` 或其他任何正向控制。
- 确实声明了池默认的候选保持严格分类，因此声明但无效或声明但与上限不兼容的映射仍被排除、绝不被回退替换，且不再可解析的声明仍产生既有 `502`。
- 显式调用方 effort 保持完全严格路径，包括有序的 `400 unsupported_reasoning_effort`、`502 all_providers_unavailable` 与 `400 reasoning_output_limit_incompatible` 分类，因此显式请求绝不会被静默地以另一个 effort 应答。
- 该回退覆盖常规候选、自动展开的有序后备来源与合格半开探测。每次尝试都通过 `resolved_reasoning_effort` 与原生快照记录它实际解析出的 effort，因此 `medium` 回退记 `medium`，服务商默认记 `auto` 且 mode 为 `provider_default`。
- 保存校验在 `validate_default_reasoning` 中拆开两个边界：没有任何已配置引用声明的具体默认被接受，而声明了但没有一个当前有效映射的具体默认在新建或改动默认时仍被拒绝。未改动的保留声明可在来源不可用后继续保留，删除最后一个声明也被接受，因为提交本身已不声明任何东西；未知默认或档位、协议不匹配、预算范围、重复映射与映射动作规则照旧拒绝。
- 编辑器镜像同一规则。`ModelPoolDialog` 从选中草稿加当前可展开的有序后备候选中派生 `defaultDeclared`，其中空或无法解析的后备列表不贡献任何声明，并把布尔值传给 `FallbackModelsSection`，由后者渲染带 `data-testid="model-pool-reasoning-default-fallback-notice"` 与双语键 `aiGatewayModelPoolReasoningDefaultFallbackNotice` 的非阻塞 `role="status"` 提示。仅当提交仍声明该默认而其中没有一个声明当前可解析时，编辑器才以 `model-pool-error` 阻断；提交对该默认不声明任何内容（含移除最后一条映射）时接受保存并显示该提示。
- 静态推理能力目录及其覆盖仍只统计直接映射。经回退服务的候选不计为映射了该默认，且存储配置 schema、池字段与普通服务商路由均不变。

## Alternatives considered

- 新增一个由操作者选择的逐池 `max`/`default` 策略字段：拒绝，因为它为可从每个候选已声明绑定自动判定的行为引入持久字段、编辑器界面与兼容负担。
- 在没有该具体默认映射时一律使用服务商默认：拒绝，因为它丢弃每个模型实际支持的最强推理，并使 `high` 池默认几乎形同虚设。
- 一律使用最高绑定 effort，包括默认是 `none` 时：拒绝，因为它把显式禁用变成最大推理，违背 `none` 的含义。
- 从来源 `reasoning_efforts` 元数据自动派生未绑定的来源 effort：拒绝，因为池映射保持操作者所有，推断出的控制会误述操作者从未声明的能力。
- 对声明但无效的默认也放宽守卫：拒绝，因为它会隐藏当前会产生运行时 `502` 的破损声明，让操作者保存一个无法服务的策略。
- 对没有任何候选声明的默认保留保存守卫：拒绝，因为运行期链条本可服务每个候选，池却无法以一个可用默认保存。

## Consequences

- 池默认不再排除未为其声明任何映射的模型。这类模型服务其最高已绑定正向偏好或服务商默认，声明但破损的映射仍然可见，显式请求保持精确语义。
- 当没有任何候选声明所选默认时，操作者会看到非阻塞的双语提示，因此保存仍然可行，而实际运行期回退会事先说明，而非只在日志中发现。
- 逐次尝试日志真实可信：解析出的 effort 与原生快照描述实际发送的控制，因此回退可与配置的默认以及服务商默认区分。
- 兼容性不变：不新增持久字段、schema 版本、迁移或普通路由行为，已存池保持其字节。旧二进制读取同一池但保持其严格行为，因此以零声明默认保存的池可能需要先修改默认才能在那里服务；回滚代码在已存配置不变的情况下恢复此前的严格分类。
- 已知覆盖限制仍然存在：捕获的模拟请求只证明确定性解析，不证明真实服务商会遵守所请求的 effort，且不宣称真实服务商合规或交互式截图证据。
