# Project memory

OneSpace 是面向开发者的 macOS 桌面工作台（Tauri 2 + React 19 + TypeScript），把 AI CLI 环境、原生终端会话、MCP、Skills/Subagents 与常用生产力工具收拢到一个窗口。本文件只记录当前标准（怎么做）；为什么这么做由 Agent Notes 承担，导航权威索引永远是 `.ai-workflow/index/navigation.json`，`.ai-workflow/index/navigation.md` 由它生成。

## 技术栈与构建

- 前端 React 19 + TypeScript + Vite 7 + Tailwind 3 + Radix UI + i18next；后端 Rust + Tauri 2（`src-tauri/`），插件保留 dialog / shell / process / updater / global-shortcut，updater 只留 Rust 插件注册与端点，前端经原生命令门面调用。前端命令封装集中在 `src/lib/*`，UI 组件不直接拼装命令字符串。
- 构建：`npm run dev`、`npm run build`（`tsc -b && vite build`）、`npm run tauri dev`、`npm run tauri build`。
- 检查：`npm run lint`（eslint）、`npm test`（vitest run）、`npm run check:cli-matrix`、`npm run check:agent-docs`；后端在 `src-tauri/` 下 `cargo test`。后端构建与测试默认 4 个 job、4 个测试线程，由 `.cargo/config.toml` 提供且可独立覆盖。
- 工具链基线 Node 26（`package.json` 的 `engines.node >= 26.0.0`、根 `.nvmrc` 与发布工作流一致）：Node 26 内置返回 `undefined` 的全局 `localStorage`/`sessionStorage` 访问器，jsdom 无法覆盖已存在的全局键，故 `src/test/setup.ts` 显式把 `globalThis.jsdom.window` 的 storage 装回全局；不支持更低版本。
- macOS 本地开发签名：`src-tauri/.cargo/config.toml` 为两个 darwin target 配置 `scripts/dev-codesign-runner.sh`，只用本机自签名身份 `OneSpace Dev Signing`（`ONESPACE_DEV_SIGNING_IDENTITY` 可覆盖）以 identifier `com.onespace.desktop.dev` 重签 debug 二进制，使指定要求锚定证书而非每次构建的 cdhash，钥匙串授权因此跨重建保留；一次性初始化执行 `bash src-tauri/scripts/setup-dev-codesign.sh`，行为测试为 `dev_codesign.test.sh`。遇到授权提示绝不重新生成证书，新签名者会让已保存的授权全部失效。
- profile 隔离：`config::is_dev_build()` 仅对 debug 非 test 构建为真；`config::app_dir_for` 让 dev 落 `~/.config/onespace-dev`，release 构建落 `~/.config/onespace`，单测编译默认落每线程临时沙箱，应用商店、网关配置与主密码、用量库、备份、消息、MCP 状态与 skills/subagents 缓存随 profile 落位。debug 启动在 CLI 前经 `config::seed_dev_gateway_files_on_start()` 播种：仅当 release 源存在且 dev 目标缺失时先复制 `.local_key`，再仅当 `ai_gateway.json` 缺失且两端 key 字节一致时复制；绝不覆盖、不复制用量库、不写 release 目录。每次启动（debug 与 release）都经 `app_runtime::run_app::cleanup_removed_ai_workspace_files()` 对已删除助手的两个功能自有文件做 best-effort 清理，not-found 忽略、其余失败记日志并在下次重试，绝不阻塞启动或触碰共享 MCP 列表。dev 无 config.json 时默认 local 存储，release 保持 macOS iCloud 默认。范围外仍共享 AI Environments 与 MCP 投影、`~/.agents/skills` 内容、显式选择的 iCloud/自定义路径以及 OS 级快捷键与托盘冲突。
- 后端测试约定：不得改写进程级 PATH 或 HOME 之外的环境；替身可执行文件用绝对路径注入既有接缝。加密配置测试必须隔离主密码来源，`ServerMonitorStore::master_password` 在 `#[cfg(test)]` 下把 key 限定到 store 自己的 root；依赖 `get_app_dir()` 的测试用线程局部应用目录 guard；无 guard 时只回落到测试临时 home（显式 HOME 夹具或每线程沙箱），绝不解析真实 release profile，直接改 HOME 或用全局 server 状态的测试保留串行。`[profile.test]` 为 opt-level 1、debug 0、split-debuginfo off，只对 sha2 与本 crate 提升到 2；库与二进制测试目标保持关闭 doctest 与 bin 测试。生产密码学参数不可变：PBKDF2 十万次迭代对应 `src-tauri/src/crypto.rs` 的 `PBKDF2_ITERATIONS`。
- 计时与测量：harness 时间与原始 wall 分别记录，争用扣除估算不当作实测 wall。`tools/measure-core-workflows.mjs` 与 `tools/measure-ai-gateway.mjs` 只用 Node 内置模块，采集 cold 加 5 次 warm，缺失即如实记 `not_measured`，基线文件首次记录后只读；行为测试不含绝对计时阈值。`tools/diagnose-deepseek-cache.mjs` 是可选、按需的诊断工具，只输出元数据白名单，凭据只从进程环境读取，不做配置发现或改写。默认值、profile 取舍与历史测量见 [Cargo test resource defaults](.ai-workflow/notes/implemented/testing/2026-10-21-cargo-test-resource-defaults.md) 与 [Cargo test speedup](.ai-workflow/notes/implemented/testing/2026-09-18-cargo-test-speedup.md)。
- 版本号四处一致：`package.json`、`src-tauri/tauri.conf.json`、`src-tauri/Cargo.toml` 与 `src-tauri/Cargo.lock` 的 `[[package]] name = "OneSpace"`。beta 线由 `skills/onespace-release/scripts/release_tool.py` 维护：`beta <base>` 接受显式 X.Y.Z 基版本并写 `<base>-beta.N`，非法目标、基版本不高于稳定版、低于当前 beta 基版本或四处文件不一致时拒绝写入，dry-run 只报告；previous-tag 与 is-prerelease 供发布工作流把 beta 标签发布为 prerelease；Windows prerelease 只打包 NSIS，因为 MSI/WiX 要求纯数字 prerelease 标识。beta 与稳定版共用 `~/.config/onespace` 及同一份配置与数据，不引入 beta profile。
- macOS 发布签名：发布产物用仓库专用自签名证书 `OneSpace Release Signing` 签署，使指定要求锚定证书哈希而非 cdhash，用户授权因此跨版本保留。引导脚本 `skills/onespace-release/scripts/create_signing_certificate.sh` 幂等且同名证书存在时拒绝运行；发布工作流在 macOS 任务中包含签名守卫、导入证书并断言身份、以及产物验证，缺少证书相关密钥时在任何构建之前失败。验证脚本 `skills/onespace-release/scripts/verify_release_artifact.sh <app>` 要求 `codesign --verify --strict` 通过、identifier 为 `com.onespace.desktop`、签名非 ad-hoc 且锚定证书。发布后绝不 `--force` 重新生成证书。详见 [release-signing.md](skills/onespace-release/references/release-signing.md)。

## 模块根与职责

本清单是模块根的唯一记录权威，必须与 `.ai-workflow/index/navigation.json` 双向一致；feature 的 `owner_role` 必须与所属模块根一致。

- `root` (owner `shared`)
- `src` (owner `shared`)
- `src-tauri` (owner `shared`)
- `tools` (owner `shared`)

`docs` 承载用户手册、CLI/MCP/Skills 文档与设计报告，未登记为模块根。`src-tauri/src` 下的 Rust 源码不被导航定位器做符号索引，需要定位时用 `rg`。

源码入口统一采用门面/容器结构：原路径继续存在并只做再导出、组合与内联测试接缝，`src/i18n/index.ts` 与 `src/lib/aiGateway/index.ts` 是目录门面；公共导入说明符、Tauri 命令名与注册、事件名与负载、持久化格式、schema 版本与 i18n 键值一律不变。新增实现文件不超过 1,200 行，唯一例外是 `src-tauri/src/ai_gateway/runtime_http/streaming.rs`（1,300 行，`attempt_streaming_inner` 逐字节搬移）。需要改逻辑、签名、条件、hook 顺序或契约时停止并报告，不在拆分中改写语义。理由见 [Source Modules Use Facades over Responsibility Submodules](.ai-workflow/notes/implemented/architecture/2026-10-27-source-module-split.md)。

## 前端架构（`src/`）

- `src/App.tsx` 是外壳与总控：侧边栏双模式（展开 256px、图标折叠 64px，`Cmd+B` 持久化）、页面切换、全局状态与快捷键；`src/main.tsx` 经 `resolveEntryKind` 在加载应用模块前选择 Quick AI 或完整入口。`src/lib/runtimeStatus.ts` 为每个 WebView 提供 gateway/router/ssh-tunnels/file-sharing/ble-lock 的共享运行时状态 store：有效事件快照零查询消费、缺失负载每服务至多一次合并回退拉取、`refreshRuntimeStatus` 单飞并丢弃过期响应、错误保留最后一次好数据。BLE 托盘投影由私有 `TrayBleLockBridge` 订阅该 store，只在平台可用性、presence 或完整 config 变化时转发，RSSI 读数不传播。隐藏页面不轮询、不处理事件。
- 工具箱注册表是工具表面的唯一来源：`src/toolbox/types.ts` 定义描述符与 surface，每个工具一个描述符在 `src/toolbox/plugins/`，`src/toolbox/registry.ts` 提供查询与 `assertToolboxRegistryIntegrity`。Hub 卡片、Launcher 快速工具、侧边栏条目、导航别名与启动台可见性都由描述符派生；Hub 卡片永不因可见性隐藏，Notes/Snippets 是插件但无 Hub 卡片，托盘菜单结构仍手工维护。新增工具只注册一个描述符（含动态 import loader），不维护平行清单；描述符总数与清单以该目录为准。逐项理由见 [Toolbox Plugin Registry](.ai-workflow/notes/implemented/architecture/2026-09-25-toolbox-plugin-registry.md)，助手删除见 [应用内助手整体删除](.ai-workflow/notes/implemented/simplification/2026-09-29-ai-workspace-removal.md)。
- 工具条目按工具箱 id、模块根路径与理由归属记录，行为细节从各自的描述符与组件目录读取：
  - `ble-lock`：`src/components/BleLockTool.tsx`、`src/lib/bleLock.ts`，理由见 [BLE Lock](.ai-workflow/notes/implemented/feature/2026-10-10-ble-lock-tool.md)。
  - `port-tunnel`：`src/components/PortTunnelTool/`，理由见 [Port Tunnel](.ai-workflow/notes/implemented/feature/2026-10-21-port-tunnel-tool.md)。
  - `file-sharing`：`src/components/FileSharingTool.tsx`，理由见 [File Sharing Public Access](.ai-workflow/notes/implemented/feature/2026-10-26-file-sharing-public-tunnel.md)。
  - `server-monitor`：`src/components/ServerMonitor/` 加 `src/lib/serverMonitor.ts`，理由见 [Server Monitor 决策记录](.ai-workflow/notes/implemented/feature/2026-10-26-server-monitor.md)，使用说明见 [docs/server-monitor.md](docs/server-monitor.md)。
  - `quick-sftp`：`src/components/QuickSftpTool.tsx`，见下节。
  - 其余工具（含 `ssl-certificate`、`uptime-monitor`、`webhook-catcher`、`url-inspector`、`realtime-playground`、`dns-inspector`、`jwt-inspector`、`curl-playground`）以 `src/toolbox/plugins/<id>.ts` 为入口。
- 文案统一走 `src/i18n/index.ts`：目录入口按功能前缀合并 `src/i18n/locales/{en,zh}/` 的领域文件，中英键值逐键一致，新增界面文本必须同时提供中英文，`src/i18n.test.ts` 断言 en 与 zh 的键路径完全相等。运行时 bundle 是键集合的唯一权威，不再维护根目录键清单镜像。
- 设置页 `src/components/settings/` 以 `MAIN_SETTINGS_CATEGORIES` 为唯一分类来源，按常规与系统、AI 与扩展生态、网络与连接、运维与自动化、数据与安全、资讯与订阅六类渲染，正文在 `sections/`；`resolveSettingsTab` 保留既有深链标识。共享基础组件在 `src/components/ui/`，Provider 在 `src/components/` 顶层。
- 下拉选择器禁止直接渲染裸 `<select>`：`src/index.css` 用 `appearance: none` 加内联 SVG 箭头去平台默认样式，通用组件 `src/components/common/CustomSelect.tsx`（`SettingSelect.tsx` 是兼容代理）保留隐藏原生 select 以兼顾无障碍与测试，核心表单与对话框必须使用它。
- 棘轮基线（只降不升）：`src` 下目前有 30 个文件仍含裸 `<select>`，9 个源文件仍超过 1,200 行；两者任何新增违反都被 `npm run check:agent-docs` 拒绝，修好一处后下调记录值是刻意动作。

## 后端架构（`src-tauri/src/`）

- `lib.rs` 声明模块并由 `app_runtime::run` 启动；`app_runtime/` 负责窗口、托盘、全局快捷键、CLI 入口与 OAuth，`shutdown_runtime_services` 统一托盘退出、`quit_app` 与 `RunEvent::Exit` 的幂等清理。
- 每个业务域一个根文件加同名子目录（如 `ai_sessions.rs` 加 `ai_sessions/`）。根文件只保留 `mod` 声明、门面再导出与内联测试接缝，子目录按 `commands`、`types`、`runtime`、`tests` 等职责拆分，公共路径与命令宏不变。
- SSH 隧道以 desired-state 为准：`forwarding_runtime/supervisor.rs` 让 local/remote/dynamic 都返回 `RuntimeOutcome`，`FailureKind` 把 transport/port/target 视为可重试、auth/host-key/config 视为终态；除 `Stopped` 外都持久化 last_error、按去重键记一条消息并发 `ssh-tunnels-updated`，终态或关闭 auto_reconnect 时清除 desired 标记。退避从 2 秒起、指数增长封顶 48 秒再乘抖动，绝不超过 60 秒。健康检查是 `forwarding_runtime/session_probe.rs` 的双步往返探测，local/dynamic 每 10 秒经池化会话探测，remote 按 `io::ErrorKind` 归类，连续两次 transport 失败才重连。用户意图是进程内 desired 集合：连接标记，断开/删除/upsert 清除；`start_tunnel_watchdog` 每 30 秒只重启无实例且无认领的 desired id，启动认领先于首个启动结果插入管理器，启动期间落地的断开因此获胜。sleep-gap 心跳、macOS 唤醒观察者与 `ssh_tunnels_poke` 递增 poke 纪元，提前结束退避并立即探测。任何不再重试的退出都清除 desired，看门狗与 poke 绝不复活已停止或终态隧道。理由见 [SSH tunnel reconnect resilience](.ai-workflow/notes/implemented/bug-fix/2026-09-30-ssh-tunnel-reconnect-resilience.md)。
- 服务器监控后端（`server_monitor.rs` 加同名目录）：`collector.sh` 是固定的只读 Linux `/bin/sh -s` 脚本，绝不把用户字段插值进远端程序文本；`metrics.rs` 只在同一轮的两次采样间算速率，缺失值保持不可用而不写成 0；`storage.rs` 用主密码加密的 `server_monitor.enc.json` 存目标与设置、用 SQLite 存样本与每日认领，配置整份原子写入，不可解密即拒绝覆盖并拒绝采集，修剪绝不清除当日认领；`runtime.rs` 至多四个并发采集、按目标单飞、每日只在未来时段武装并在任何网络工作前持久认领。`ServerMonitorStore` 是加密配置的唯一入口。
- BLE 锁屏后端（`ble_lock.rs` 加同名目录）：根文件声明 config/state/central 并再导出公共类型，`BleLockConfig` 严格校验后原子写入 profile 应用目录下独立不同步的 `ble_lock.json`（不含密码）；`state.rs` 是纯存在状态机：至多 5 条有效读数均值、锁定延时触发 away、无信号超时触发 lost、每段至多一次锁定、有效恢复取消计时器、away/lost 之后 near 才武装解锁、manual_lock 优先；`central.rs` 是 CoreBluetooth 桥，恰好一个 UUID，主动连接读 RSSI 或被动广播，替换设备时取消旧连接并丢弃过时回调；`native.rs` 是唯一 OS 接缝与 Keychain 入口，只存当前用户普通密码条目且对外只有已配置/未配置。只监测一个设备，不解码 MAC、不推断距离；两个 RSSI 动作与全部可选开关默认关闭，锁定延时默认 10 秒、无信号超时默认 30 秒。设备选择器只由用户显式扫描打开，`ble-lock-devices-updated` 只更新列表绝不自动打开。理由见 [BLE Lock](.ai-workflow/notes/implemented/feature/2026-10-10-ble-lock-tool.md) 与 [重连与设备发现](.ai-workflow/notes/implemented/bug-fix/2026-10-12-ble-lock-reconnect-and-device-discovery.md)。
- 统一网络代理（`proxy.rs`）：托管 HTTP(S) 的唯一代理来源，保存按「校验并准备传输 → 持久化 → 发布运行时快照」串行执行，任一步失败都保留此前已保存与生效的代理。`ProxyManager` 发布不可变 `ProxySnapshot`，generation 只在生效身份（enabled、类型、host、port、username、解密后的 password）变化时递增，仅改检查间隔不递增。所有托管客户端经 `apply_proxy_policy` 构建：先清空自动/系统/环境代理，启用时应用当前显式代理并固定本机回环直连，每次新操作与每次重试都重解析当前快照。进程环境与应用自有 Git 子进程环境由同一快照派生，绝不改写用户 Git 配置。覆盖 AI News、CLI 更新、模型列表、AI 网关、MCP 包版本元数据、HTTP 工具、协议路由、Uptime、SSL/ACME/DoH、Webhook、OAuth、应用更新与 Skills/Subagents Git 源；不覆盖 SSH/SFTP、TCP/Ping/原始 DNS、直连 TLS 证书检查、本地监听与外部进程。`proxy-config-updated` 只携带新 generation。理由见 [Shared Network Proxy Lifecycle](.ai-workflow/notes/implemented/architecture/2026-10-29-shared-network-proxy-lifecycle.md)。
- 写入与去重：`CanonicalStateWriteLease` 是 providers 与 sessions 及其元数据唯一的跨进程事务门，持 profile 应用目录下 `canonical-state.lock` 的持久文件锁与线程互斥，同线程嵌套获取复用当前租约，事务中切换 profile 直接报错；需要原子替换的持久文件统一走 `atomic_file.rs` 的原子写（同级唯一临时文件、`sync_all`、`rename`，失败删临时文件）。进程级同键去重集中在 `job_key.rs` 的单一 `RUNNING_JOB_KEYS` 集合，以域名前缀加 key 记录进行中任务，guard 在 drop 时释放，域间同名键不互相阻塞。目录类域的 IPC 响应信封由 `api_contract.rs` 统一为 ok/data/meta 三段形状。
- 会话入口在 GUI 与内部 CLI 间共享（`app_store/session_service.rs`）：创建与恢复都提供 AppHandle-free、当前终端与 `onespace ai` CLI 三种形态，记录名按用户输入保留、初始 `pending_bind` 直到发现真实 native ID，权限模式经共享校验且绝不弱化配置，spawn 失败才回滚刚发布的记录；去重按 tool、工作目录、runtime 与 preset 作用域。OpenCode 会话历史与用量同时读 legacy JSON、SQLite v1 与 v2，trim 后相同的 session ID 固定按 v2 > v1 > JSON 取源，低优先级只补独有 session，跨源不重复累计。理由见 [OpenCode session storage compatibility](.ai-workflow/notes/implemented/bug-fix/2026-09-20-opencode-session-storage-compatibility.md)。
- 解码缓存与用量：SSH 隧道状态与会话快照各按文件身份（路径加长度加 mtime，SSH 另含 `.local_key` 身份）在进程内缓存，成功写入刷新、元数据变化或解密失败即失效且绝不回退旧值；用量采集有 L1/L2 两级缓存，L2 按文件身份缓存单来源解析结果，解析错误绝不缓存。Antigravity 用量与额度见 [Antigravity Usage and Quota](.ai-workflow/notes/implemented/architecture/2026-09-21-antigravity-usage-and-quota.md)。
- 其余域：`app_store/` 是统一存储与迁移核心，共享 provider 导入递归保留本地真实敏感值；`secrets.rs` 与 `crypto.rs` 持有主密码与加密实现；`cli_probe.rs` 与 `cli_updates.rs` 处理 CLI 探测与版本比较。Telegram 桥接的权限分类、取消与托管提问见 [Telegram 权限审批与任务取消](.ai-workflow/notes/implemented/architecture/2026-11-10-telegram-permission-approval-and-task-cancellation.md)。

## AI 网关模块与边界

- 模块：前端 `src/components/AiGateway/` 加命令封装 `src/lib/aiGateway/index.ts`；后端 `src-tauri/src/ai_gateway.rs` 是门面加同名子目录，子模块清单直接读取该目录，`provider_templates.json` 是同目录内置模板快照。配置变更经 `ai-gateway-config-update` 事件通知前端重读，事件不带凭据。
- 请求语义：映射继承模板协议，显式声明优先；每个映射各有 `enabled` 与运行时 `auto_disabled`，后者只经探测额度恢复，配置读取与写入不再隐式生成推理强度、借用其他服务商的本地模型或复制价格。密钥池有序，带鉴权失败与额度耗尽标记及冷却；候选按映射的生效协议筛选，每个请求至多一次共享的映射与 key 探测，未知或空白模型直接 404 且不请求上游，已知但无可用候选返回 502。
- 冷却与重试预算：HTTP 429、任意 5xx 或传输异常冷却当前 key，先耗尽同服务商其余可用 key 再切下一候选；每个 key 在每个候选内至多尝试一次，冷却中的 key 绝不复用或等待。默认 HTTP 冷却 60 秒、传输异常 30 秒，正有限 `Retry-After` 覆盖默认并由配置封顶 600 秒；全部 key 冷却返回 429 且 `Retry-After` 为最小剩余冷却上取整，不发起上游调用。显式推理偏好的等待预算为 120 秒，常规重试等待耗尽也不压制后备首轮。
- 流式中继以 65536 字节有界读取并立即转发当前可用字节，不等填满最小块并保留短尾块；下游断开即结束中继且不冷却、不切换，上游在响应头提交后读取失败只关闭下游，绝不再写第二个 JSON 响应体或重放。
- 终端同步：OpenCode 只合并 `opencode.json` 的 `provider.gateway`，保留其他 provider 与既有顶层配置，同目录临时文件加原子替换并串行化。Codex 同步同理只写自有段。`/v1/models` 只按模型池、活跃服务商前缀与显式映射解析，过滤未启用与自动禁用项，未知模型不再广播。
- 配置与迁移：`GatewayConfig` 携带 `schema_version`，`src-tauri/src/ai_gateway/migration.rs` 是永久、版本门控的迁移模块，也是旧文件名、旧标记与旧字段名的唯一所在；门控逐级执行且幂等，未来版本原样读取、不重写不降级。`write_config` 每次写入都应用价格裁剪并盖上当前版本，只为成功发布中真正被移除的服务商清理调度器条目。配置读取命中进程内缓存（路径加长度加 mtime），任何元数据变化即失效。理由见 [Gateway Migration Is Permanent and Version-Gated](.ai-workflow/notes/implemented/architecture/2026-09-24-version-gated-gateway-migration.md)。
- 上游卡片：CommandCode 额度与 OpenCode Go 用量是各自独立的数据源与判定规则，都只用该服务商固定的源 key、15 秒超时、禁止重定向的传输，成功快照按服务商缓存五分钟，源 key 值或基础 URL 变更即失效，错误绝不含 key，只读且不写配置或用日志；单飞缓存、精确源身份（服务商、固定源 key 值、base URL、有效策略与全局代理 generation）、generation 门控与取消语义由 `src-tauri/src/ai_gateway/snapshot_cache.rs` 的同一实现提供，两个上游服务商卡片共用：并发匹配的查询共享同一次在途抓取、强制刷新同样加入匹配的在途抓取而不重复请求，结算后条目移除，失败只交给当前加入者且不入缓存、取消的 owner 以错误结算其航班并只移除自己的条目，迟到的加入者仍能取得已发布结果；原始 Key 仅为缓存失效与在途合并判定留在进程内存，绝不持久化、记录日志、进入错误文本或返回字段。
- 请求日志：每行记录入口协议，每个已完成上游尝试记录该尝试实际使用的上游协议，两列可空、幂等加列、不回填也绝不从配置或模型名推断；首字延迟与整次尝试平均 TPS 为可空列，历史行保持 null 且读取时按旧口径复投影，前端以总耗时、首字与 TPS 三行独立分档展示。
- 云端覆盖：桌面端「同步 AI 网关到云端」整体覆盖远端 `ai_gateway` 段，云端自定义的 `auth`、请求体上限与冷却上限需在该操作后补回。

## AI Workflow 模型切换工具与规范

- 工具箱工具 id 为 `ai-workflow-model-switcher`，前端在 `src/components/AiWorkflowModelSwitcher/`，后端在 `src-tauri/src/ai_workflow_profiles.rs` 加同名目录。理由见 [AI Workflow Model Switcher](.ai-workflow/notes/implemented/feature/2026-09-22-ai-workflow-model-switcher.md)。
- 矩阵固定 9 个角色 × 3 个 host（`codex`、`claude`、`opencode`），单元格写 `model` 与 `reasoning_effort`。可写推理强度是 profile schema 的六值枚举，与本地声明的模型能力取交集：已知模型只提供交集，交集为空则禁用控件并在保存前判为无效；未知模型允许手动输入，但后端仍拒绝非六值或已知不支持的 effort。整行、整列与全矩阵批量应用只以已填且已知能力的单元格为目标并取交集，跳过未知单元格，交集为空时禁用。能力来自本地缓存与配置快照，不承诺实时新鲜度。免费模型来源见 [AI Workflow 免费模型来源](.ai-workflow/notes/implemented/feature/2026-10-15-ai-workflow-free-model-sources.md)，能力与批量约束见 [模型推理强度能力](.ai-workflow/notes/implemented/bug-fix/2026-10-15-ai-workflow-model-reasoning-efforts.md)。
- Save 与 Activate 分离：`Save` 只做严格 schema 校验并原子保存 YAML，不执行 CLI、不改变 active profile；`Activate` 只在已保存的 YAML 上执行 CLI 激活，激活失败不丢已保存的矩阵。新建方案首次保存时只询问一次是否立即激活。后端是 profile YAML 的唯一写入者与 CLI 激活的唯一执行者，前端绝不直写配置，接口与日志绝不记录密钥。
- 已安装模型快照与编辑器定义刻意分离：`ai_workflow_get_active_models` 只读各 host 的 9 个角色文件，托盘与快照消费者据此展示「已安装的 agent 配置」，它不代表运行中会话热重载，也不读取当前 token 用量。

## 云端智能体协同套件（Cloud Agent）

- 桌面端在 `src/components/CloudAgent/` 与 `src/lib/cloudAgent.ts`，后端在 `src-tauri/src/cloud_agent/`，云端载荷在 `server/onespace-cloud-agent/`。理由见 [Cloud Agent Hardening Guarantees](.ai-workflow/notes/implemented/architecture/2026-10-29-cloud-agent-hardening.md) 与 [Cloud Agent Plan Execution](.ai-workflow/notes/implemented/feature/2026-10-30-cloud-agent-plan-execution.md)。
- 部署分阶段：探测必需载荷、校验本地载荷与版本、上传到同一文件系统的暂存目录、保留既有 `config.json`、保存代码快照后发布、生成启动器与 systemd 单元、确认实际 active 后才原子写 `install-info.json`、只保留最新 3 份快照。依赖、校验、上传或发布失败不改动活跃安装与既有快照，替换失败恢复旧目录，重复执行幂等；部署只允许一个在途进程，阶段行与 15 分钟截止时间固定，退出时终止本地进程组，不持久化部署日志。
- worker 状态存于 `~/.config/onespace-cloud-agent/worker_state.json`，带版本号并按仓库与 Issue 编号索引；旧「仓库到编号列表」格式在首次写入前一次性备份原始字节且绝不覆盖，损坏状态隔离为带唯一后缀的 `.corrupt` 后以空状态继续，保存走同目录临时文件加原子替换，旧 worker 不得读取新版本。
- 日志：每次尝试写一份日志，记录命令参数、退出码、有界输出与必要 diff 摘要，脱敏后单个上限 2 MiB、全部仓库合计只保留最新 20 份且不影响无关文件。
- 网关：模型相关端点要求 Bearer 鉴权，健康端点公开；任何携带 `Origin` 的请求在认证、读取请求体与转发前统一返回 403，无 `Origin` 的 OPTIONS 返回 204，任何响应都不下发通配符 CORS；请求体上限默认 10 MiB，超限在读取前 413，缺失或非法 `Content-Length`、空请求体与非法 JSON 返回 400；未知模型 404，已知但无可用候选 502；网关同步还会检测同目录 `opencode.jsonc` 并提示 OpenCode 可能优先使用它、需手动合并，该文件字节保持不变。
- 计划任务身份：以规范仓库身份加计划 ID 为唯一键，同 request-id 重放直接返回既有任务，同身份、同基线且同字节的换 request-id 请求只登记别名，基线或字节变化报 `identity_conflict`；不可变上传字节留在状态目录，每个任务拥有自己的克隆与 `ai-workflow/<job-id>` 分支，绝不 reset 或清理共享工作区。
- Issue 权限门：只有作者有效仓库权限为 admin/maintain/write 才处理，triage 归一化为 read 且不构成授权，查询失败 fail closed 且不缓存为授权；无权限、无作者或查询失败的 Issue 只记日志并跳过，不发评论、不建分支、不消耗尝试。
- 关闭：`SIGTERM`/`SIGINT` 只记录停止状态与截止时间，宽限期内不再开始新任务且网关对当前任务保持可用，任务提前完成立即退出，到期只终止自有的任务子进程组并写一条失败终态，独立 SSH/tmux 会话不受影响；systemd 用 `KillMode=mixed` 与无限 `TimeoutStopSec`。

## 数据与存储不变量

- local-first：运行时以本地镜像为主，再按配置同步到 `local`、iCloud 或 Git。
- 主密码加密敏感数据（`secrets.rs` 与 `crypto.rs`），密钥不得写入日志或提交到仓库；除版本门控迁移所需的受控变换外，生产密码学参数（如 `PBKDF2_ITERATIONS`）不因测试或性能调整而改变。
- 备份管理：`BackupManager` 列出当前 profile 的备份并保留恢复、删除与按保留策略清理；手工创建备份的入口已移除，恢复前的安全备份仍由后端内部创建。
- 设置页按分区独立保存与重置，每个分区保持幂等；会话历史、用量与 CLI 配置由后端解析后回填，前端不直接读取这些文件。
- 更新检测：`AboutModal` 打开时触发一次检测，`src/lib/updater.ts` 经原生命令驱动官方 updater 插件，每次建立客户端时解析当前代理快照，generation 变化使旧检测失效并重新节流；设备本地可选字段 `receive_beta_updates` 默认关闭，开启后先查 GitHub Releases 再回退稳定端点，关闭时只查稳定端点；`isBetaVersion` 只匹配 `X.Y.Z-beta.N`，侧边栏品牌区显示 BETA 徽标。

## SFTP 传输工具与远端回收站机制

- 工具 id `quick-sftp`，前端 `src/components/QuickSftpTool.tsx` 与 `src/lib/sftp.ts`，后端 `src-tauri/src/sftp/`：原生 SSH 异步管道流式上下行、节流进度事件（含速率与 ETA）、可取消传输、波浪号展开与父目录递归创建。
- 删除默认移入远端回收站 `$HOME/.onespace_trash/` 而非直接删除，拦截 `/`、`~` 等敏感根路径，回收站内删除转为永久删除；清单 `.manifest` 以 Tab 分隔记录名称、原路径与时间，清单损坏或缺失时从文件名优雅降级还原。前端删除前强制二次确认并结合乐观更新与短时撤销，目录刷新用静默模式避免白屏。
- 一键恢复由 `sftp_restore_trash_item` 自动创建父目录并原路还原、清理清单记录并联动静默刷新；`sftp_restore_entry` 负责回收站内的还原与彻底删除。
- 默认下载路径由设置项 `default_sftp_download_dir` 持久化，未设置时回退系统 Downloads 目录。

## 代码约定

- 只做必要改动并匹配现有风格；不引入未使用的抽象或依赖；新增库前先确认 `package.json` 与 `Cargo.toml` 已有该依赖。
- 前端行为测试用 vitest 与 Testing Library 并与被测文件同目录；后端测试在对应域的 `tests.rs` 或 `tests/` 子目录。
- 无新违规是硬规则：裸 `<select>` 与超过 1,200 行的源文件都按记录基线只降不升，`npm run check:agent-docs` 是这条规则的机器执行者。改文档后同时跑 `npm run check:agent-docs` 与 `ai-workflow context validate`，后者校验导航 JSON 与其生成视图一致。

## 工作流约束

- 请求先分类：意图清晰、有界的小改动或缺陷修复直接实现；新功能、有争议的需求、公共接口、持久化格式、跨模块或跨栈、迁移以及契约变更先 Planning，并保留双轴评审门。
- Planning 逐条澄清业务影响问题并冻结 `spec.md` 与 `plan.md`；Plan-to-tasks 生成不可变任务文件与 `tasks/execution-order.yaml`；Coding 以 TDD 在项目内临时 worktree 实现。`implementation.yaml` 是唯一允许的运行记录，其余 run、event、checkpoint 与 lock 文件只能由执行命令写入，绝不由 agent 手写。
- 拆分计划的执行顺序在拆分时冻结为 `tasks/execution-order.yaml`：覆盖每个任务恰好一次的并行阶段、依赖严格位于更早阶段、同阶段写范围不重叠。它是唯一调度：阶段按文件顺序执行，同阶段任务在单个 worktree 内并发并先写测试，每个任务的写范围经 Git Operator 逐个提交；缺失或非法即停止，没有串行回退，也不从依赖重算。
- 完成实现后同一并行批次执行 Spec Review 与 Standards Review；只有未解决的阻塞项阻止合并，每个边界最多两轮修复与复检。架构、归属、公共符号、路径或工作流规则变化时，必须同步更新 `MEMORY.md` 与 `navigation.json` 并重新生成、校验 `navigation.md`。
- 决策原因与生命周期只记录在 Agent Notes：`.ai-workflow/notes/`，格式与治理的唯一来源是 `.ai-workflow/notes/README.md`。每条 Note 都是英文正文、中文正文与一致性记录的三件套等权同体，配对经 `ai-workflow notes pairing --write` 记录，`ai-workflow notes validate` 校验。本文件记录当前标准（怎么做），与 Notes 不一致即为缺陷，须在同一变更内一起更新。

## Project contract

- 显式读取 `.ai-workflow/AGENTS.md`；其规则对整个项目与每个参与者生效，安装的角色文件不得覆盖它。
- 保持本文件只含当前标准：替代某条陈述的变更必须在同一变更内把它改写为当前状态或删除，被取代的历史属于 Git 与 Agent Notes。
- 导航 JSON 权威，Markdown 视图由其生成；Note 的格式、生命周期、取代与归档治理由 `.ai-workflow/notes/README.md` 承担。
