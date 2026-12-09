# Agent Note: Agent-Facing Rules Have One Authority Enforced by a Local Check

Status: implemented

[English](2026-12-07-agent-text-authority.md) | 中文

## Problem

面向 agent 的规则被重复陈述。根 `AGENTS.md` 复述了同样存在于 `.ai-workflow/AGENTS.md` 的工作流规则，一个多余的根指令文件重复了契约，`MEMORY.md` 则叙述交付历史并转录冗长的标识符清单。每一份副本都可能与其他副本漂移，而且没有机制发现漂移，因为其余约定——不写交付叙述、相对链接可用、记忆文件有上限、标识符条目简短、模块根与导航索引一致、不新增裸 `<select>`、不新增超大源文件——都只是每位作者必须自己记住的散文。审阅者只能靠阅读来比对文档，而发布技能已安装的副本仍是需手动维护的宿主副本，没有安装器会刷新它。

## Decision

根 `AGENTS.md` 只记录契约未定义的项目本地增量：包含 `npm run check:agent-docs` 在内的检查命令、由 `src/i18n.test.ts` 断言的中英键一致性约定，以及工具箱注册表约定。它把所有工作流规则指向 `.ai-workflow/AGENTS.md`，涵盖上下文加载、编码委派、worktree、阶段、按任务提交以及哪些评审轴运行。多余的根指令文件已不存在；`AGENTS.md` 与 `MEMORY.md` 不再引用它，而各宿主本身已把 agent 指向项目契约。

`MEMORY.md` 只记录当前标准：没有交付叙述、没有提交引用、没有需求标识符，也不转录冗长的符号清单。原本存放标识符清单的位置，条目改为写明所属模块路径与检索命令。它只陈述一次：`src-tauri/src` 下的 Rust 源码不被导航定位器做符号索引，需要定位时用 `rg`。它是模块根的唯一记录权威，其四条模块根行必须与 `.ai-workflow/index/navigation.json` 双向一致，包括 `owner_role`。

`npm run check:agent-docs` 运行一个只用 Node 内置模块的脚本 `tools/check-agent-docs.mjs`，行为测试位于 `tools/check-agent-docs.test.mjs`。它执行八条规则，并为每条规则打印一行：`AGENTS.md` 与 `MEMORY.md` 中的叙述性模式；这两个文件中的失效相对 Markdown 链接；`MEMORY.md` 不超过 80,000 字节；`MEMORY.md` 中没有任何条目携带十个或更多反引号标识符；`MEMORY.md` 模块根与导航索引双向相等；不得重新引入 `en_keys.txt`/`zh_keys.txt` 键清单镜像，因为语言 bundle 是唯一键权威；`src` 下不得新增超出已记录 30 文件基线的裸 `<select>` 文件，共享的 `CustomSelect` 组件与测试文件除外；也不得新增超出已记录 9 文件基线的超过 1,200 行源文件，测试除外。违规时它以非零状态退出，并点名违规路径与规则。

这两条棘轮之所以存在，是因为约定真实但尚未完成：仍有 30 个文件渲染裸 `<select>`，9 个源文件超过 1,200 行。记录实测基线使每条约定由机器校验，而不是默默为假；修好一处后下调记录值是刻意动作。两份基线都存放在 `tools/agent-docs-baseline.json`。

文档边界止于面向 agent 的文本：`docs/` 未做改动，因为其设计报告是历史交付证据，其余文件是面向用户的手册。`~/.agents/skills/` 下已安装的 `onespace-release` 技能副本是 `skills/onespace-release/` 的手动宿主副本，不由安装器管理，因此未来对仓库中该技能的编辑需要同步这份手动副本才能保持准确。

## Alternatives considered

- 删除 `MEMORY.md` 并只依赖 Agent Notes：未采纳，因为 Note 记录的是原因，每个角色都得从归档决定里重新拼装当前标准。
- 从源码生成标识符清单而不是写明所属模块：未采纳，因为它保留了每次阅读的成本，还额外引入生成器与生成段落边界，却没有减少内容。
- 在同一次变更中修好全部 30 处裸 `<select>` 与全部 9 个超大文件：未采纳，因为那会把一次文档权威变更变成数十个无法作为单一单元评审的产品重构。
- 把清扫扩展到 `docs/`：未采纳，因为那些文件是历史交付证据与用户手册，位于 agent 文本边界之外。

## Consequences

- 需要核对的规则集只有一套而不是两套：工作流规则只存在于项目契约中，`MEMORY.md` 只承载契约未复述的当前标准。
- 漂移在引入它的那次变更中被发现，因为 `npm run check:agent-docs` 会失败并点名违规路径与规则，而不是把比对留给读者。
- 新增工具或新增 Note 不再需要编辑第二份清单：工具箱注册表与 Note 树是其约定所指向的唯一来源。
- 棘轮使未完成的约定可见且可计算，因此那 30 个裸 `<select>` 文件与 9 个超大源文件只能被刻意减少。
- `~/.agents/skills/` 下已安装的发布技能副本会静默漂移，直到下一次手动复制恢复它。
- 本记录保留并交叉链接由 [Source Modules Use Facades over Responsibility Submodules](2026-10-27-source-module-split.zh.md) 拥有的门面覆盖模块约定；该三件套保持活动且未被改动。
