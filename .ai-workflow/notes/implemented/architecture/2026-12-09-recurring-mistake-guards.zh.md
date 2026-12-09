# Agent Note: Recurring Agent Mistakes Are Removed or Guarded by a Check

Status: implemented

[English](2026-12-09-recurring-mistake-guards.md) | 中文

## Problem

有两类 agent 错误反复出现，因为只有散文记录了规则。i18n 键清单 `en_keys.txt` / `zh_keys.txt` 与语言 bundle 并列手工维护，各功能对它的追加并不一致：最终缺少 2,505 个 bundle 键，同时保留 62 个 bundle 已不存在的条目，其中还包括测试已断言必须移除的键。测试构建因 `cfg(test)` 下 `is_dev_build()` 为假而解析 release profile，忘记 `TestHomeGuard` 的测试会解析真实的 `~/.config/onespace`；此前已不得不把 SSL 测试与 release 数据隔离，而某个单元测试已经覆写过生产 OpenCode 配置。

## Decision

语言 bundle 是 i18n 键集合的唯一权威。`en_keys.txt` 与 `zh_keys.txt` 被删除，读取清单的测试与镜像一致性断言一并移除，`npm run check:agent-docs` 新增 `key-manifest` 规则，其消息直接给出修法：删除镜像，因为 `src/i18n/locales/{en,zh}` 是唯一权威。重新引入手工键清单现在会使检查失败，而不是静默漂移。

测试构建的路径解析绝不回落到真实 home。`config::test_home::resolve_home` 优先使用已激活的 `TestHomeGuard`，保留测试刻意指向操作系统临时目录的 `HOME` 作为显式夹具，否则返回同一临时目录下的每线程目录。因此 `get_app_dir()` 与 dev profile 播种路径只会解析到沙箱或测试自己的夹具，绝不落到 `~/.config/onespace`。回归测试 `unguarded_test_never_resolves_the_real_release_profile` 在无 guard 测试再次解析 release profile 时失败。

两个守卫遵循同一升级顺序：架构能消除重复或不安全路径时直接消除，不能时再加一条给出修法的检查。全局代理测试辅助函数现在持有共享 HOME 锁，其临时 home 不会泄漏到并行测试。这扩展了 [Agent-Facing Rules Have One Authority Enforced by a Local Check](2026-12-07-agent-text-authority.md) 记录的检查器，其规则清单已包含新规则。

## Alternatives considered

- 由 bundle 生成键清单而不是删除：拒绝，因为没有构建、测试或运行步骤读取该文件，生成器只会增加一个没有消费者的生成产物。
- 保留清单并在测试中断言相等：拒绝，因为第二个清单仍要由每个功能维护，而这正是要消除的错误。
- 无 guard 测试解析 release profile 时直接 panic：拒绝，因为这会让所有现存无 guard 测试失败，并迫使每个测试显式选择加入，而不是默认落入安全沙箱。
- 在 `cfg(test)` 下要求路径解析签名携带 guard 令牌：拒绝，因为测试构建编译的生产调用点也必须携带该令牌。

## Consequences

- 键集合只剩一份，新增键不会让第二份清单过期；镜像若回归，检查会给出删除修法并失败。
- 无 guard 测试不再读写开发者的真实 profile，回归测试让该边界保持可见。
- 沙箱 home 位于操作系统临时目录且不会自动删除，重复测试会留下少量空目录。
- 被删除的镜像仍保留在 Git 历史与更早的 note 中；当前标准不再引用它。
