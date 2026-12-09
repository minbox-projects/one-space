# Agent Note: 工具身份唯一权威统一 CLI 名称与能力

Status: implemented

[English](2026-12-09-tool-identity-authority.md) | 中文

## Problem

四个受支持的 CLI 身份在仓库里反复以字符串字面量出现：几十处分支把持久化的 `tool` 值与名称比较，十四处清单枚举全部四个身份，AI 会话用量命中率还维护了独立的 `tool == "codex"` 分支。新增或退役一个 CLI 因此要记住每一处分散位置，缓存记账也出现了第二个语义所有者。新增位置不会引起任何失败，重复只会继续增长。

## Decision

`src-tauri/src/tool.rs` 是唯一身份权威。`Tool` 包含 `Codex`、`Claude`、`OpenCode`、`Antigravity` 与 `Unknown(String)`；`Tool::parse` 是持久化工具字符串的边界解析，`Tool::id` 输出规范值，`Unknown` 按字节原样保留其他值，因此 `gemini` 这类已退役或未来出现的值仍能加载并往返。四个已知 ID 在那里枚举；检查器为自身扫描保留一份守卫副本，但它不是身份权威。

能力集承载行为所需的线上语义。`ToolCapabilities.input_tokens_include_cache` 仅对 Codex 为真，因为它的缓存输入已经计入上报输入；Claude、OpenCode、Antigravity 与任何未知值都为假。未处理的新变体会在穷尽匹配处编译报错，未知值则刻意回退到“输入不含缓存”的默认语义，这一默认对当前所有非 codex 来源都正确。

`src-tauri/src/ai_sessions/usage/aggregation.rs` 的 `aggregate_tool_usage` 在入口解析一次，用能力集决定每日与按模型命中率的分母，并把规范 ID 写回响应。算术、字段结构与上报总量均不变。

`npm run check:agent-docs` 新增 `tool-literal` 规则。它不经过 Git，扫描 `src/` 下的 TypeScript 与 `src-tauri/src/` 下的 Rust，跳过 `*.test.*`、`tests.rs`、`tests/` 目录内的文件与 `src-tauri/src/tool.rs`，统计两种重复形态：与已知 ID 的比较，以及列出全部四个 ID 的数组字面量。`tools/agent-docs-baseline.json` 记录实测的按文件站点数，因此已有文件在记录值内通过、新增站点即失败、干净文件不消耗条目。每条违规都给出路径、规则名与 `Tool::parse` 这一修法。

把其余已记录站点迁移到能力集是单独的后续工作；基线只对其棘轮，使新字面量立刻失败。

## Alternatives considered

- 由 Rust 生成 TypeScript 工具类型：否决，因为共享类型名包含刻意的视图模型差异，生成会改变前端契约。
- 把所有持久化 DTO 字段从 `String` 改为枚举：否决，因为牵涉大量持久化形状与 `gemini` 之类的历史值；边界解析即可获得同样的穷尽性而不需要格式迁移。
- 在解析时把 codex 输入归一化为不含缓存：否决，因为会改变展示的输入列；能力标志在不改变数字的前提下移除了名称分支。
- 在一次改动中迁移全部按工具分支与清单：否决，因为这种规模的跨模块改动无法作为一个结果被审阅和验证；检查规则对其余部分做棘轮。

## Consequences

- 新增 CLI 是一个 `Tool` 变体加上编译器报出的能力站点；退役的 CLI 作为 `Unknown` 继续加载，而不会被重映射为已知工具。
- 尚未成为变体的新 CLI 会静默继承不含缓存的输入语义；该默认对当前来源正确，穷尽匹配是刻意的强制手段。
- 能力读取前后，用量总量、输入 token 与命中率完全一致，表征测试同时断言 codex 与 claude 在每日和按模型两条路径上的比率。
- 只有给出可见理由才可抬高 `tool-literal` 基线；已记录文件新增站点时检查测试会失败。
- `MEMORY.md` 记录身份权威、能力读取与棘轮规则；缓存命中记账记录因服务商归一化行为未变而保持有效，不构成取代关系。
