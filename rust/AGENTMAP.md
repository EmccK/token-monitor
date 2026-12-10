# AGENTMAP.md — token-monitor headless agent Rust 移植地图

**目标**: 最终产出纯 Rust headless agent,替代 `node src/agent/agent.js`;CLI flags、env vars、wire payload、持久化文件与外部副作用在受控夹具环境下字节级一致。本地图是 agent 专用;hub 移植的已完成状态仍以 [MAP.md](MAP.md) 为准。

## 范围事实(2026-12-09 全量审计)

- `src/agent/agent.js` 本地 require 闭包:**267 文件 / 65245 行**（含 `package.json` 元数据）。下表逐个模块列出 Rust 对应位置与状态。
- 状态含义：`done` 表示该文件的 headless 可达合约已按现有证据移植；`partial` 表示仍有明确缺口；`missing` 表示尚无对应实现；`非 headless 可达` 只对能由 JS 入口证明 headless agent 不会执行的面使用。
- 最大剩余面积不再是 collector 主体或上传 wire：它们已经成体系；剩余集中在 account-slot 通用边界、Claude session activity、Codex local usage、WSL/Windows 进程面与端到端对照 harness。
- `tokscale` 扫描器本身已是 Rust 二进制;agent 移植的边界是编排、归一化、状态、持久化、上传与 OS 集成,不重写 tokscale 扫描器。

## 非 headless 可达证据

- **E1 控制面**:`src/agent/agent.js` 只调用 `runAgent`/`runAgentOnce`；`src/shared/usage/deviceRuntime.js` 的 `reconfigureUsage`、`reconfigureLimits`、`clearLimits`、`refreshClient`、`setCodexDotsVisible`、`getDiagnostics` 没有 headless CLI/IPC caller。因此这些导出及 manual force 不属于 headless 合约。
- **E2 session activity polling**:`src/agent/runtime.js` 构造 runtime 时显式 `sessionActivityPolling:false`。scheduler、activity watch source、long-polling patch lane 不运行；但 `collectUsageOnce` 每次扫描末尾仍同步执行 `refreshSessionActivity`，所以 Claude/Codex adapter 与 pre-token T3 enrichment 是 headless 可达。
- **E3 custom scan paths**:`src/agent/agent.js` 的 `usageOptions` 不读 settings，也不传 `customScanPaths`；normalize/fingerprint helper 可在 Rust 复用，用户自定义 scan root 配置面不是 headless 合约。
- **E4 visible diagnostics**:`visibleDiagnosticRoots` 只在 `collector.js` re-export，headless agent 无调用者；diagnostics/status/health 的 stat-only probe 本身是可达的并已移植。
- **E5 settings/account slots**:`src/agent/agent.js` 的 `limitsOptions` 只传布尔/字符串 env 派生值，不读 Electron settings store；settings migration、credential storePath 编辑面不是 headless 合约，但 credential 文件低级原子读写和 provider 自己声明的文件/Keychain/WinCred 合约是可达的。
- **E6 Reasonix native/sessionDetail**:`collectUsageOnce` 只有 `options.reasonixNativeSessionsEnabled === true` 才扫描 Reasonix native sessions，`src/agent/agent.js` 从不设置该选项；`sessionDetailResolver`/worker 也不在 agent require 闭包内。因此 Reasonix native row 生成与 sessionDetail 全量 replay 不是 headless 可达；watch policy 中 Reasonix source root 的静态路径仍可达并已覆盖。

## 阶段路线（按当前事实重写）

| 阶段 | 内容 | 出口标准 | 状态 |
| --- | --- | --- | --- |
| A0 | 移植决策、依赖闭包、单元波次 | ADR-013 + 本地图 | done |
| A1 | 配置与客户端身份叶子单元 | clientCatalog/clientTracking/clientIdentitySplits/tokscaleClientMapping 过 gate | done |
| A2 | collector 纯函数切片与 collector 主体 | scan/capability/history/native range/anchor/health/watch 组合接入 | done（主体 done 且 harness 六项矩阵字节级一致；WSL anchor windows-only capture 已对齐 JS（normalize 后、merge 前 clone，行级共享顾虑实证不适用——ADR-015 消解关闭）） |
| A3 | usage-only `--once` 骨架 | Rust shell 调 tokscale、组 wire summary、dry-run/POST | done（既有 smoke/集成测试；最终仍需 Node-vs-Rust harness 复核） |
| A4 | runtime 状态编排 | orderedSink/deviceState/deviceRuntime、错误路径、flush/stop | done（headless 可达面） |
| A5 | 持久化与归档 | session/daily archive、anchor、cold start、strict failure | done（headless 可达面） |
| A6 | watch 与常驻进程 | watcherHost/fileWatcher/watchPolicy、3-5s 更新契约、interval fallback | done（headless 可达面；平台边缘并入 A9） |
| A7 | syncPayload 与 titleSync | 上传分页/delta/content、title 协商/撤销/清理 journal | done |
| A8 | limits runtime 与 providers | 调度/并发/退避/凭据；catalog 全 provider production fetcher | done（35 个已接；account-slot 边界已证据关闭；typesafe 生产可达性经 wreq TLS 指纹通道落地） |
| A9 | OS/WSL/跨平台 | macOS/Linux/Windows、WSL、进程优先级、路径、SQLite/文件系统边缘 | done（WSL/registry/process/start/priority/knownFolders 均已落地；cfg(windows) 编译警告清零（交叉 check 实证）；WSL anchor windows-only capture 已对齐（ADR-015 消解关闭）；win32 实机运行时验证为外部环境依赖，非代码缺口） |

## 逐模块差距清单

该表是本轮全量迁移的执行清单。`done` 不等于免除最终对照：所有 done 仍需通过统一 Node-vs-Rust harness 与三平台构建验证；`partial/missing` 是仍需写代码的项。

### agent shell

| JS 模块 | 行数 | Rust 对应位置 | 状态 | 证据/缺口 |
| --- | ---: | --- | --- | --- |
| `package.json` | 196 | `rust/agent build script/hostmeta.rs` | done | 版本元数据在构建期嵌入；npm/Electron 字段不是运行时合约。 |
| `src/agent/agent.js` | 241 | `main.rs/runtime.rs/config.rs` | done | headless shell 完整（CLI/配置/runtime 装配对照无遗项）；collector/limits/A2-A9 缺口全部关闭，win32 实机验证为外部环境依赖。 |
| `src/agent/runtime.js` | 88 | `runtime.rs/deviceruntime.rs/continuous.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/agent/seedClients.js` | 54 | `seed.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/agent/titleSync.js` | 208 | `titlesync.rs/titlenegotiator.rs/credentialstore.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |

### shared core

| JS 模块 | 行数 | Rust 对应位置 | 状态 | 证据/缺口 |
| --- | ---: | --- | --- | --- |
| `src/shared/abortSignal.js` | 17 | `cancellation.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/appVersion.js` | 11 | `hostmeta.rs/build.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/archiveHelpers.js` | 119 | `archivehelpers.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/browserUserAgent.js` | 25 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/clientCatalog.js` | 142 | `clientcatalog-rs crate` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/clientHealth.js` | 530 | `clienthealth.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/clientIdentitySplits.js` | 119 | `clientidentitysplits-rs crate` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/clientSourceObservations.js` | 101 | `sources.rs/clienthealth.rs` | done | stat probe/status/health 已接；visibleDiagnosticRoots 唯一消费者是 electron/clientSourceIpc.js（collector.js:3873 纯 re-export），非 headless 可达。 |
| `src/shared/clientSourceRegistration.js` | 120 | `clientregistration-rs crate` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/clientSources.js` | 614 | `sources.rs` | done | 逐项导出对照完成（2026-12-11）：`antigravityCliDataDir`/`canonicalWatchPath`/`canonicalWatchFilePath`/`cherryStudioTranscriptRoots`/`clientSourceRoots`/`copilotExporterWatch` 全部在 sources.rs/watchpolicy.rs 接线。 |
| `src/shared/clientTracking.js` | 57 | `clienttracking-rs crate` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/collector.js` | 3928 | `collect.rs + scan/watch/session 模块` | done | 主体已移植且 harness 六项矩阵字节级一致；WSL/进程优先级/process-start/unknown-client probe 已落地，custom scan input 证据关闭；WSL anchor windows-only capture 已对齐（ADR-015 消解关闭）；cfg(windows) 编译警告已清零（交叉 check 实证）。 |
| `src/shared/config.js` | 157 | `config.rs/paths.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/credentialStore.js` | 457 | `credentialstore.rs/titlesync.rs` | done | headless 所需的 title-sync credential 文件原子读写/权限/no-follow 已具备；Electron settings migration/storePath 控制面无 headless 入口（agent.js 不注入）。 |
| `src/shared/customScanPaths.js` | 209 | `scan.rs/sources.rs` | done | 纯函数与 fingerprint 已移植；`rg customScanPaths src/agent/agent.js` 为空——生产配置面非 headless 可达。 |
| `src/shared/dailyHistoryArchive.js` | 958 | `dailyhistoryarchive.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/deviceHardware.js` | 48 | `hostmeta.rs` | done | 三分支均已实现（win32 PowerShell CIM chassis types）；编译级交叉验证，win32 实机未验证。 |
| `src/shared/deviceKind.js` | 13 | `hostmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/fileWatcher.js` | 8 | `watchruntime.rs/notify` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/fixedRangeClient.js` | 255 | `upload.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/fixedRangeSync.js` | 348 | `upload.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/hashKey.js` | 11 | `upload.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/history.js` | 674 | `history-rs crate/collect.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/http.js` | 98 | `upload.rs（仅 MAX_JSON_BODY_BYTES 合约）` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/hubDelta.js` | 119 | `upload.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/hubProtocol.js` | 277 | `hub-protocol-rs crate` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/limits/accountScope.js` | 78 | `limitsruntime.rs/limitsproviders.rs/limitsscope.rs/limitsdriver.rs/limitsretry.rs/limitsburn.rs` | done | headless scope/previous/removal 语义已覆盖；generic account-slot fetcher 证据关闭（见 accountSlots.js 行）。 |
| `src/shared/limits/accountSlotFetcher.js` | 356 | `limitsruntime.rs/limitsproviders.rs/limitsscope.rs/limitsdriver.rs/limitsretry.rs/limitsburn.rs` | done | headless 可达面已闭合：discovery provider 恰好五个（zai/factory/hark/manus/cline，已落地）；其余 `accountSlots:true` provider 无 `discoveredAccounts`，accountSlotFetcher.js:218-232 fast path 在无 configured slots 时纯直通 fetchLimits；configured slots/ambient metadata/onAccountSlotResolved/limitRefreshScope 均无 headless 注入入口（agent.js limitsOptions 证据 + deviceRuntime refreshClient 非 headless）。 |
| `src/shared/limits/accountSlots.js` | 124 | `limitsruntime.rs/limitsproviders.rs/limitsscope.rs/limitsdriver.rs/limitsretry.rs/limitsburn.rs` | done | 声明解析已覆盖已接 provider；multiAccountProviders wire key 与 physical-bound 乘法已落地；configured slots/ambient metadata 非 headless 输入；discovery 五 provider 中 factory/hark/manus/cline 的 `discoverAccountSlots` 数学上最多返回 1 个 account（逐文件审计实证），fingerprint 重叠无发生可能，lane 计数即精确；唯一多账号 zai 已精确复刻 fingerprint 去重。 |
| `src/shared/limits/accounts.js` | 302 | `limitsruntime.rs/limitsproviders.rs/limitsscope.rs/limitsdriver.rs/limitsretry.rs/limitsburn.rs` | done | credential 声明/优先级在全部 35 provider 落地；catalog 已统一。 |
| `src/shared/limits/ambientAccounts.js` | 53 | `limitsruntime.rs/limitsproviders.rs/limitsscope.rs/limitsdriver.rs/limitsretry.rs/limitsburn.rs` | done | ambient discovery 已覆盖全部五个 discovery provider；multiAccountProviders wire key 已落地；headless 可达面已闭合：discovery provider 恰好五个（zai/factory/hark/manus/cline，已落地）；其余 `accountSlots:true` provider 无 `discoveredAccounts`，accountSlotFetcher.js:218-232 fast path 在无 configured slots 时纯直通 fetchLimits；configured slots/ambient metadata/onAccountSlotResolved/limitRefreshScope 均无 headless 注入入口（agent.js limitsOptions 证据 + deviceRuntime refreshClient 非 headless）。 |
| `src/shared/limits/burnRate.js` | 253 | `limitsruntime.rs/limitsproviders.rs/limitsscope.rs/limitsdriver.rs/limitsretry.rs/limitsburn.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/limits/collector.js` | 382 | `limitsruntime.rs/limitsproviders.rs/limitsscope.rs/limitsdriver.rs/limitsretry.rs/limitsburn.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/limits/core.js` | 807 | `limitsruntime.rs/limitsproviders.rs/limitsscope.rs/limitsdriver.rs/limitsretry.rs/limitsburn.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/limits/failureDetail.js` | 117 | `limitsruntime.rs/limitsproviders.rs/limitsscope.rs/limitsdriver.rs/limitsretry.rs/limitsburn.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/limits/ownerAccountSlots.js` | 20 | — | 非 headless 可达 | configured-slots owner 投影（`options[providerAccountSlots]`），main-only 注释明示 Electron 面；headless 无 slots 注入入口。 |
| `src/shared/limits/products.js` | 13 | `limitsruntime.rs/limitsproviders.rs/limitsscope.rs/limitsdriver.rs/limitsretry.rs/limitsburn.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/limits/providerHelpers.js` | 268 | `limitsruntime.rs/limitsproviders.rs/limitsscope.rs/limitsdriver.rs/limitsretry.rs/limitsburn.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/limits/providerPolicies.js` | 28 | `limitsruntime.rs/limitsproviders.rs/limitsscope.rs/limitsdriver.rs/limitsretry.rs/limitsburn.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/limits/providers.js` | 151 | `limitsruntime.rs/limitsproviders.rs/limitsscope.rs/limitsdriver.rs/limitsretry.rs/limitsburn.rs` | done | catalog 内每个 provider 均有 production fetcher（claude/codex/antigravity/typesafe 第三十二至三十五竖切已接；typesafe 经 wreq Chrome143 TLS 指纹通道穿 Cloudflare）。 |
| `src/shared/limits/registry.js` | 143 | `limitsruntime.rs/limitsproviders.rs/limitsscope.rs/limitsdriver.rs/limitsretry.rs/limitsburn.rs` | done | registry/endpoint injection/分派已具备；全部 provider 已注册。 |
| `src/shared/limits/resetBoundary.js` | 79 | `limitsruntime.rs/limitsproviders.rs/limitsscope.rs/limitsdriver.rs/limitsretry.rs/limitsburn.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/limits/retryPolicy.js` | 66 | `limitsruntime.rs/limitsproviders.rs/limitsscope.rs/limitsdriver.rs/limitsretry.rs/limitsburn.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/limits/runtime.js` | 1301 | `limitsruntime.rs/limitsproviders.rs/limitsscope.rs/limitsdriver.rs/limitsretry.rs/limitsburn.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/limits/windowLabels.js` | 126 | `limitsruntime.rs/limitsproviders.rs/limitsscope.rs/limitsdriver.rs/limitsretry.rs/limitsburn.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/namedProfile.js` | 31 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/orderedSink.js` | 99 | `ordered_sink.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/osVersion.js` | 163 | `hostmeta.rs` | done | macOS/Linux/Windows 三分支已具备；win32 registry probe（`79555e22`）含 DisplayVersion/build/Server 阶梯，编译级交叉验证、win32 实机未验证。 |
| `src/shared/outboundFetch.js` | 125 | `limitsproviders.rs/syncprocess.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/pricingCatalog.js` | 105 | `pricing.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/probeDeadline.js` | 71 | `limitsruntime.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/processStarts.js` | 67 | `processstarts.rs` | done | 跨 provider createProcessStartBatch per-collect memo 已落地并被 registry/T3 共享；windows FFI lane 已实现，待 win32 运行时验证。 |
| `src/shared/projectKey.js` | 22 | `sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/projectRoot.js` | 82 | `sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |

### providers

| JS 模块 | 行数 | Rust 对应位置 | 状态 | 证据/缺口 |
| --- | ---: | --- | --- | --- |
| `src/shared/providers/alibaba/account.js` | 118 | `limitsproviders.rs` | done | headless direct auto lane、scope/removal previousLimits 与 Windows `.mjs` 引导已补齐；configured slots 属 generic account-slot seam。 |
| `src/shared/providers/alibaba/cli.js` | 195 | `limitsproviders.rs` | done | headless CLI discovery、env、deadline、stdout bound、Windows `.mjs` node.exe 引导与输出校验已移植。 |
| `src/shared/providers/alibaba/corePolicy.js` | 6 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/alibaba/limits.js` | 1062 | `limitsproviders.rs` | done | headless direct auto lane、scope/region、unproven-CLI fallback、replacement/removal rows 与 Windows `.mjs` 引导已移植；configured slots 属 generic account-slot seam。 |
| `src/shared/providers/alibaba/runtimeIdentity.js` | 33 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/antigravity/account.js` | 28 | settings-only managed-account metadata；headless 无输入 | 非 headless 可达 | `src/agent/agent.js` 不注入 `antigravityManagedAccounts`/`antigravityAccountSlots`（E5）。 |
| `src/shared/providers/antigravity/acpPaths.js` | 35 | `selfsync.rs/sources.rs/sessiontitles.rs；limits lane 缺失` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/antigravity/corePolicy.js` | 45 | `limitsproviders.rs` Antigravity section | done | quota group rank/label policy 已随 RPC lane 移植。 |
| `src/shared/providers/antigravity/limits.js` | 245 | `limitsproviders.rs` Antigravity section | done | headless 可达 local RPC lane、previous/source failure rows 与 anonymous replacement removal 已移植；settings-only OAuth managed accounts 非 headless（E5）。 |
| `src/shared/providers/antigravity/oauth.js` | 579 | settings-only managed OAuth lane | 非 headless 可达 | 只有 `antigravityManagedAccounts` 存在时才执行；headless `limitsOptions` 不注入该输入（E5）。 |
| `src/shared/providers/antigravity/probe.js` | 1027 | `limitsproviders.rs` Antigravity section | done | 进程发现、端口/endpoint 解析、desktop socket ownership verification、quota/status RPC 与错误分类已移植。 |
| `src/shared/providers/antigravity/selfSync.js` | 311 | `selfsync.rs/sources.rs/sessiontitles.rs；limits lane 缺失` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/antigravity/sessionMetadata.js` | 330 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/catpaw/paths.js` | 57 | `sources.rs/watchpolicy.rs/paths.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/catpaw/sessionContext.js` | 154 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/catpaw/sessionMetadata.js` | 26 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/claude/account.js` | 93 | `limitsproviders/claude.rs` | done | headless 可达的 automatic OAuth/CLI account lane 已移植；settings-owned Web/managed lane 非 headless 可达（`agent.js` 固定空 cookie 且不注入 slots/hooks）。 |
| `src/shared/providers/claude/desktopSessionTitles.js` | 118 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/claude/limits.js` | 2326 | `limitsproviders/claude.rs` | done | headless 可达 OAuth/CLI lane 已移植；Web/managed lane 非 headless 可达。 |
| `src/shared/providers/claude/linuxProcessIdentity.js` | 37 | `processstarts.rs` | done | proc ticks 恒等式与 machine-id boot 种子已随 Claude activity adapter 接入；待 linux 运行时验证。 |
| `src/shared/providers/claude/paths.js` | 27 | `sources.rs/watchpolicy.rs/paths.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/claude/probe.js` | 107 | `limitsproviders/claude.rs` | done | probe dir、受限 args、PTY/printed usage 安全边界已移植。 |
| `src/shared/providers/claude/sessionActivity.js` | 225 | `claudeactivity.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/claude/sessionMetadata.js` | 805 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/claude/webAccounts.js` | 43 | `limitsproviders/claude.rs` | 非 headless 可达 | settings-owned Web/managed accounts；`agent.js` 不注入 accounts/slots/renewal hooks。 |
| `src/shared/providers/cline/account.js` | 57 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/cline/limits.js` | 602 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/codebuddy/extension.js` | 278 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/codebuddy/paths.js` | 62 | `sources.rs/watchpolicy.rs/paths.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/codebuddy/sessionMetadata.js` | 250 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/codebuddy/subagents.js` | 123 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/codebuddy/transcript.js` | 183 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/codex/account.js` | 26 | `limitsproviders.rs` | done | headless live lane 的 source/identity/account metadata 已接入；managed account declaration 只服务 settings/Electron 输入，`agent.js` 不注入。 |
| `src/shared/providers/codex/auth.js` | 264 | `limitsproviders.rs` | done | auth.json/JWT identity 已接入；headless limits probe 不触发 token refresh/写回。 |
| `src/shared/providers/codex/corePolicy.js` | 139 | `limitscore-rs`/`limitsproviders.rs`/`sessiontitles.rs`/`sessionmeta.rs` | done | windowRank/snapshotRank/transient retention 已落地；Codex local-usage 读侧 lane 已落地（写侧 observer 为 opt-in 且阻塞于 WebSocket 决策，见 HANDOFF 待决策）。 |
| `src/shared/providers/codex/limits.js` | 1464 | `limitsproviders.rs` | done | headless live OAuth/RPC probe 已接入；`runCodexLogin` 与 managed-account orchestration 非 headless（`agent.js` 无对应 deps）；Codex local usage 写侧 observer 已移植（ADR-016 superseded——tokio-tungstenite 批准落地）。 |
| `src/shared/providers/codex/localExecutor.js` | 87 | `codexlocalexec.rs` | done | 正则提取/环境分类纯函数与 ps/PowerShell 生产探测（2s/15s timeout、4MiB 上限）已移植；ADR-016 superseded。 |
| `src/shared/providers/codex/localUsage.js` | 187 | `codexlocalusage.rs` | done | buildLocalUsageView/pricing 旋转缓存/read 编排已复刻；collector merge 已接。 |
| `src/shared/providers/codex/localUsageSource.js` | 391 | `codexlocalsource.rs` | done | 写侧 observer 完整移植：WS 连接状态机/JSON-RPC/线程订阅生命周期/usage_counters 严格验证/baseline checkpoint 语义/store 租约五方法/continuous 生产接线（env 门控+onChange channel 调度）；fixture 端到端实证；ADR-016 superseded。 |
| `src/shared/providers/codex/localUsageStore.js` | 200 | `codexlocalusage.rs` | done | SQLite 账本 schema/权限/observe checkpoint 语义/rows join 已复刻。 |
| `src/shared/providers/codex/sessionActivity.js` | 264 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/codex/sessionContext.js` | 203 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/codex/sessionIdentity.js` | 50 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/codex/sessionMetadata.js` | 327 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/codex/transcript.js` | 52 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/commandcode/account.js` | 50 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/commandcode/limits.js` | 499 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/copilot/account.js` | 56 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/copilot/corePolicy.js` | 5 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/copilot/limits.js` | 490 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/cursor/account.js` | 47 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/cursor/auth.js` | 439 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/cursor/corePolicy.js` | 12 | `cursor*.rs/sessiontitles.rs/limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/cursor/desktopState.js` | 36 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/cursor/lifecycle.js` | 74 | `cursor*.rs/sessiontitles.rs/limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/cursor/limits.js` | 313 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/cursor/probe.js` | 438 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/cursor/selfSync.js` | 58 | `cursor*.rs/sessiontitles.rs/limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/cursor/sessionGuard.js` | 59 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/cursor/sessionMetadata.js` | 269 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/cursor/usageEvents.js` | 126 | `cursor*.rs/sessiontitles.rs/limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/cursor/usageSource.js` | 233 | `cursor*.rs/sessiontitles.rs/limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/deepseek/account.js` | 54 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/deepseek/balanceHistory.js` | 226 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/deepseek/limits.js` | 177 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/devin/account.js` | 89 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/devin/limits.js` | 424 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/devin/paths.js` | 109 | `sources.rs/watchpolicy.rs/paths.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/devin/sessionMetadata.js` | 132 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/droid/sessionMetadata.js` | 83 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/dsh/paths.js` | 59 | `sources.rs/watchpolicy.rs/paths.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/dsh/sessionFiles.js` | 587 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/dsh/sessionMetadata.js` | 157 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/factory/account.js` | 58 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/factory/limits.js` | 323 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/grok/account.js` | 17 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/grok/limits.js` | 868 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/grok/sessionContext.js` | 125 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/grok/sessionMetadata.js` | 216 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/hark/account.js` | 61 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/hark/desktop.js` | 111 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/hark/limits.js` | 228 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/hermes/profiles.js` | 61 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/kimi/account.js` | 70 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/kimi/limits.js` | 647 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/kimi/sessionMetadata.js` | 217 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/kiro/account.js` | 14 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/kiro/limits.js` | 457 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/manus/account.js` | 54 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/manus/desktop.js` | 150 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/manus/limits.js` | 226 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/mcode/paths.js` | 60 | `sources.rs/watchpolicy.rs/paths.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/mimo/account.js` | 21 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/mimo/browserHeaders.js` | 37 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/mimo/desktop.js` | 133 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/mimo/endpointTime.js` | 22 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/mimo/limits.js` | 847 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/mimo/membership.js` | 159 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/mimo/session.js` | 303 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/mimo/spendHistory.js` | 115 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/minimax/account.js` | 75 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/minimax/cliProcess.js` | 93 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/minimax/corePolicy.js` | 19 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/minimax/limits.js` | 962 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/mistral/account.js` | 33 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/mistral/limits.js` | 170 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/muse/account.js` | 36 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/muse/corePolicy.js` | 12 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/muse/limits.js` | 200 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/muse/webLimits.js` | 145 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/notion/account.js` | 71 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/notion/limits.js` | 278 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/ollama/account.js` | 101 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/ollama/limits.js` | 649 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/omp/archiveReconciliation.js` | 49 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/omp/paths.js` | 15 | `sources.rs/watchpolicy.rs/paths.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/omp/subagents.js` | 74 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/opencode/account.js` | 35 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/opencode/console.js` | 123 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/opencode/corePolicy.js` | 229 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/opencode/goApi.js` | 278 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/opencode/goLimits.js` | 224 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/opencode/identity.js` | 15 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/opencode/limits.js` | 476 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/opencode/profiles.js` | 289 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/opencode/session.js` | 482 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/opencode/web.js` | 435 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/opendesign/account.js` | 52 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/opendesign/corePolicy.js` | 10 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/opendesign/limits.js` | 117 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/openrouter/account.js` | 41 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/openrouter/limits.js` | 258 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/pi/paths.js` | 17 | `sources.rs/watchpolicy.rs/paths.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/prime-agent/paths.js` | 26 | `sources.rs/watchpolicy.rs/paths.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/proma/sessionGuard.js` | 17 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/qoder/account.js` | 82 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/qoder/corePolicy.js` | 47 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/qoder/limits.js` | 358 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/reasonix/fileIo.js` | 130 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | 非 headless 可达 | E6 |
| `src/shared/providers/reasonix/paths.js` | 186 | `sources.rs/watchpolicy.rs/paths.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/reasonix/sessionDetail.js` | 928 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | 非 headless 可达 | E6 |
| `src/shared/providers/reasonix/sessionGuard.js` | 49 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | 非 headless 可达 | E6 |
| `src/shared/providers/reasonix/sessions.js` | 648 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | 非 headless 可达 | E6 |
| `src/shared/providers/reasonix/watchPaths.js` | 61 | `sources.rs/watchpolicy.rs/paths.rs` | 非 headless 可达 | E6 |
| `src/shared/providers/senpi/paths.js` | 164 | `sources.rs/watchpolicy.rs/paths.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/stepfun/account.js` | 44 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/stepfun/limits.js` | 179 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/stepfun/refresh.js` | 80 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/thirdparty/account.js` | 26 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/thirdparty/limits.js` | 1113 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/trae/account.js` | 96 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/trae/limits.js` | 265 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/typesafe/account.js` | 49 | `limitsproviders.rs` | done | typesafe 无 discoveredAccounts，headless 走 fast path 纯直通——单账号 lane 即完备；runtime-state/scope/slots 均无 headless 输入。 |
| `src/shared/providers/typesafe/limits.js` | 306 | `limitsproviders.rs TypeSafe section` | done | 单账号 fetch 合约、cache、bundle discovery、usage/credits wire 已移植；生产 TLS 指纹经 wreq Chrome143 emulation 穿防（实证 401 到达真实 API；Node/curl 全 403 challenge——功能强于 JS headless 的受控差异）。 |
| `src/shared/providers/volcengine/account.js` | 101 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/volcengine/arkcli.js` | 279 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/volcengine/limits.js` | 806 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/workbuddy/account.js` | 29 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/workbuddy/corePolicy.js` | 12 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/workbuddy/identity.js` | 24 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/workbuddy/limits.js` | 631 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/workbuddy/sessionContext.js` | 106 | `workbuddycontext.rs + sessiontitles.rs` | done | 2026-12-10 才真正落地：此前该行标 done 但 Rust 没有对应读取器，常驻对照在真实数据上暴露（workbuddy 会话上下文恒为 0）；现读两个 `workbuddy.db` 的 `session_usage`，先到先得，仅 30 分钟窗口内的会话，以 JS 裁判 6 场景对照。 |
| `src/shared/providers/workbuddy/sessionMetadata.js` | 50 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/zai/account.js` | 101 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/zai/limits.js` | 872 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/zai/zcodeDiscovery.js` | 358 | `limitsproviders.rs/sessiontitles.rs/sessionmeta.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/zaiteam/account.js` | 89 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/zaiteam/limits.js` | 127 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/zcode/sessionMetadata.js` | 154 | `sessiontitles.rs/sessionmeta.rs/sessionpropagation.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/zed/account.js` | 49 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/providers/zed/limits.js` | 275 | `limitsproviders.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |

### shared core

| JS 模块 | 行数 | Rust 对应位置 | 状态 | 证据/缺口 |
| --- | ---: | --- | --- | --- |
| `src/shared/selfSyncThrottle.js` | 406 | `selfsync.rs` | done | source queue/floor/failure restore 已接；manual force/refreshClient 为 Electron 控制面非 headless 可达。 |
| `src/shared/sessionActivityProjection.js` | 289 | `sessionactivity.rs/claudeactivity.rs` | done | headless 每次 collect 的 materialize/projection 两 provider 路径已具备；长轮询 cache/activityPatch/applyActivityPatch 是 polling lane（E2 非 headless）。 |
| `src/shared/sessionActivityProviders.js` | 18 | `sessionactivity.rs/collect.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/sessionActivityRegistry.js` | 71 | `sessionactivity.rs/claudeactivity.rs/collect.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/sessionActivityScheduler.js` | 56 | `未接（widget lane）` | 非 headless 可达 | E2 |
| `src/shared/sessionActivityWatch.js` | 101 | `未接（widget lane）` | 非 headless 可达 | E2 |
| `src/shared/sessionContext.js` | 66 | `sessionmeta.rs/catpawcontext.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/sessionLive.js` | 294 | `session-live-rs crate/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/sessionMetadata.js` | 616 | `sessionmeta.rs/sessiontitles.rs/sessionpropagation.rs` | done | 逐项导出对照完成（2026-12-11）：`applySessionTimestamps`/`sessionTimestampMap` 实证为 `applySessionMetadata`/`sessionMetadataMap` 别名；`applySessionIdentities` 已由 `t3parents::apply_codex_session_identities` 接线（collect.rs scan 流程）；`sessionDetail` resolver 非 headless 可达。 |
| `src/shared/sessionPromptCache.js` | 61 | `sessiontitles.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/sqliteReadOnly.js` | 23 | `rusqlite read-only helpers` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/subprocessPriority.js` | 55 | `subprocesspriority.rs` | done | Windows-only lowering/10s restore/exit 取消与 libuv 映射逐值复刻；两个 JS 接线点（scan funnel、antigravity sync）已接，cursor sync 按 JS 不 lower。 |
| `src/shared/subprocessTermination.js` | 126 | `syncprocess.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/syncContent.js` | 200 | `sync-content-rs crate` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/syncPayload.js` | 562 | `upload.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/syncUploadInterval.js` | 37 | `config.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/t3/sessionActivity.js` | 129 | `t3identity.rs/t3relations.rs/t3parents.rs/sessiontitles.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/t3/sessionIdentity.js` | 70 | `t3identity.rs/t3relations.rs/t3parents.rs/sessiontitles.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/t3/sessionMetadata.js` | 450 | `t3identity.rs/t3relations.rs/t3parents.rs/sessiontitles.rs/sessionactivity.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/tokscaleCapabilities.js` | 99 | `scan.rs/tokscalecapabilities-rs crate` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/tokscaleClientMapping.js` | 73 | `tokscaleclientmapping-rs crate` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/tokscaleConfig.js` | 60 | `scan.rs/tokscaleconfig-rs crate` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/tokscalePlatform.js` | 15 | `scan.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/uploadDelta.js` | 60 | `upload.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/usage.js` | 2479 | `usage-rs crate/collect.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/usage/agentPid.js` | 19 | `pid.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/usage/deviceRuntime.js` | 242 | `deviceruntime.rs/continuous.rs` | done | runOnce/run continuous/flush/stop 已接；`rg 'refreshClient|clearLimits|reconfigure' src/agent/agent.js` 为空——控制面非 headless 可达。 |
| `src/shared/usage/deviceState.js` | 200 | `devicestate.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/usage/sessionUsageArchive.js` | 826 | `sessionarchive.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/usage/sessionUsageArchiveStore.js` | 476 | `sessionarchivestore.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/usage/usageRuntime.js` | 12 | `runtime.rs/continuous.rs` | done | headless 可达合约已在对应 Rust 模块或专用 crate 落地；最终由对照 harness 回归。 |
| `src/shared/watchPolicy.js` | 1068 | `watchpolicy.rs` | done | 逐项导出对照完成（2026-12-11）：`watcherOptions`/`openWatch` 是 chokidar 实现面，Rust 以 notify 行为等价落地并由 harness continuous-watch 矩阵实证；`watchPathsForClients` 为 `watchClientRootsForClients` 扁平包装（已接）；`isCodexHome`/`customCodexHomes` 重检仅服务 custom scan paths——JS/Rust headless 输入面均无此配置（`src/agent/` 零引用实证），非 headless 可达；`watchIgnoreMatcher`/`antigravitySummaryWatchSources`/`isSelfWatchSqliteSidecarEvent`/polling 决策族均已接线。 |
| `src/shared/watcherHost.js` | 360 | `watchhost.rs` | done | 进程隔离宿主已接（start/next_batch/terminate/run_worker 全面对应）；取消关闭矩阵由测试覆盖；win32 运行时验证属 A9 平台验证族外部依赖，非代码缺口。 |
| `src/shared/windowsKnownFolders.js` | 37 | `sources.rs` | done | shell32/ole32 FFI（SHGetKnownFolderPath/CoTaskMemFree/CoInitializeEx）已具备并进程级 memo 化（对齐 JS 缓存语义）；tokscaleConfigDir 全部 headless 调用点（sources path_options、pricing config_dir/custom_pricing_path、selfsync sync.lock）已注入 windowsFolders。Windows 运行时行为未经实机验证，仅编译级交叉验证。 |
| `src/shared/windowsProcessStarts.js` | 47 | `processstarts.rs` | done | CreateToolhelp32Snapshot lane 已实现并随 batch 接入；待 win32 运行时验证。 |
| `src/shared/wslUsage.js` | 289 | `wslusage.rs + collect.rs` | done | 采集/merge/status/anchor/persist/来源接线已落地（`09bdd792`）；win32 anchor 存 windows-only clone、WSL 行 scopedHome 装饰（`decorate_scoped_home_periods`：各 resolver 只读 distro home 默认位置、不跟随宿主 env 根，项目路径按 Linux 处理，收尾补 T3 父子关系）均已对齐 JS，ADR-015 superseded（win32 实机运行时验证为外部环境依赖）；`refreshWsl` 的 Rust 对应为 full scan 重扫；`detectWslClientsAsync` 仅 Electron 消费，非 headless 可达。 |


## 当前执行优先级

1. 第三十五竖切已接入 Claude；limits catalog production fetcher 已齐。继续关闭 account-slot 通用边界与既有 provider HANDOFF 缺口。
2. 关闭 generic account-slot/runtime-state/alias retirement/onAccountSlotResolved；审计中确认的其他 provider bug 用独立 `fix(<id>):` 提交。
3. 接入 Claude session activity adapter、T3 activity batching/process-start 共享语义、Codex local usage lane；确认 Reasonix/sessionDetail 非 headless 证据保持有效。
4. 关闭 WSL usage/status、Windows process starts/priority/known folders/registry/os metadata 等 A9 边缘。
5. 建立 Node-vs-Rust 对照 harness（同一隔离 HOME/shared-dir/fake tokscale/local hub sink），覆盖 `--once --dry-run`、`--once --hub`、continuous watch、limits fixture、archive/history、title sync、错误路径。
6. 三平台构建与四条 cargo 验证。

## 验证策略

1. 纯函数单元继续走既有 `bridge/record/diff/gate` 或直接 Rust deterministic tests；输入优先从原仓库 node:test 捕获。
2. agent 不是 HTTP server，且 `rust/app` 已被 hub 占用；`rust-anything app` 的单应用假设不适用于本仓库第二个产品二进制。agent shell 的对照 harness 建在 `rust/agent`，不走 hub 的 `rust/app-cases`。
3. 受控夹具必须隔离 HOME、TOKEN_MONITOR_SHARED_DIR、tokscale 缓存与 hub sink。动态字段（墙钟、receivedAt、duration、pid、路径前缀）只能用明确 normalizer；扫描结果本身不得伪造。
4. 覆盖矩阵：`--once --dry-run`、`--once --hub`、continuous 加 watch 事件、limits 开启（fixture providers）、archive/history、title sync、错误路径。test/verify 路径不得下载 tokscale。

## 明确不做

- 不重写 tokscale 扫描器;它是外部 pinned Rust 二进制。
- 不移植 Electron widget、Cloudflare Worker、macOS/Windows 原生 UI 组件。
- 不为“简单”改变 wire shape、CLI/env 兼容性、客户端 partition key 或 watch 3-5 秒契约。
