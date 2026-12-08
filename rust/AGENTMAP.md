# AGENTMAP.md — token-monitor headless agent Rust 移植地图

**目标**: 最终产出纯 Rust headless agent,替代 `node src/agent/agent.js`;CLI flags、env vars、wire payload、持久化文件与外部副作用在受控夹具环境下字节级一致。本地图是 agent 专用;hub 移植的已完成状态仍以 [MAP.md](MAP.md) 为准。

## 范围事实(2026-11-27 静态闭包)

- `src/agent/agent.js` 本地 require 闭包:**266 文件 / 64782 行**。
- 其中 `src/shared/providers/` 171 文件,是最大面积;`src/shared/collector.js` 单文件 3928 行,`src/shared/usage.js` 2479 行,limits/provider 网络层数千行。
- hub 阶段已有可复用 crate:`usage`、`history`、`client-health`、`hub-protocol`、`fixed-range-sync`、`fixed-range-uploads`、`sync-content`、`session-live`、`limits-core` 等。它们是同一批 shared JS 模块的 byte 级移植,不代表 collector/runtime 已完成。
- `tokscale` 扫描器本身已是 Rust 二进制;agent 移植的边界是编排、归一化、状态、持久化、上传与 OS 集成,不重写 tokscale 扫描器。

## 阶段路线

| 阶段 | 内容 | 出口标准 | 状态 |
| --- | --- | --- | --- |
| A0 | 移植决策、依赖闭包、单元波次 | ADR-013 + 本地图 | done |
| A1 | 配置与客户端身份叶子单元 | clientCatalog/clientTracking/clientIdentitySplits/tokscaleClientMapping 过 gate | done (2026-11-27) |
| A2 | collector 纯函数切片 | tokscale capabilities/config、watch policy、client sources、period/window/calendar helper 过 gate | open |
| A3 | usage-only `--once` 骨架 | Rust shell 能调用 tokscale、组 wire summary、dry-run/POST;受控夹具对照 | open |
| A4 | runtime 状态编排 | orderedSink/deviceState/deviceRuntime、错误路径、flush/stop 语义 | in-progress（headless 发布编排第一切片已落地） |
| A5 | 持久化与归档 | session/daily archive、anchor、cold start、strict failure 语义 | open |
| A6 | watch 与常驻进程 | watcherHost/fileWatcher/watchPolicy、3-5s 更新契约、interval fallback | open |
| A7 | syncPayload 与 titleSync | 上传分页/delta/content、title 协商/撤销/清理 journal | done (2026-11-29) |
| A8 | limits runtime 与 providers | 调度/并发/退避/凭据;37+ provider 按目录分批 | in-progress(runtime 核心与异步可取消 probe seam 已移植,provider registry 已按 id 分派,OpenRouter、OpenDesign、ZaiTeam、Zed、Notion、Trae、Command Code、StepFun、Mistral、Qoder、WorkBuddy、Kimi、Muse、Copilot、Devin、DeepSeek、Ollama、Kiro、Factory、Hark、Manus、Cline、Third-party APIs、Cursor、Volcengine、OpenCode、Grok、Z.ai、Alibaba Cloud、Xiaomi MiMo 与 MiniMax 三十一个 headless lane 已接,未移植 provider 仍 missing-fetcher notConfigured) |
| A9 | OS/WSL/跨平台 | macOS/Linux/Windows、WSL、进程优先级、SQLite/文件系统边缘 | open |

## 单元波次(初版,随实现修正)

### wave 0 — 配置与身份叶子

| 单元 | JS 文件 | 行数 | 状态 |
| --- | --- | ---: | --- |
| client-catalog | src/shared/clientCatalog.js | 142 | done (gate✓ 7/7, cov 100%) |
| client-tracking | src/shared/clientTracking.js | 57 | done (gate✓ 135/135, cov 100%) |
| client-identity-splits | src/shared/clientIdentitySplits.js | 119 | done (gate✓ 153/153, cov 100%) |
| tokscale-client-mapping | src/shared/tokscaleClientMapping.js | 73 | done (gate✓ 41/41, cov 100%) |

### wave 1 — collector 边界纯函数

| 单元 | JS 文件 | 行数 | 状态 |
| --- | --- | ---: | --- |
| tokscale-capabilities | src/shared/tokscaleCapabilities.js | 99 | done (gate✓ 117/117；resolver 属 shell，cov 59% 为有意切片) |
| tokscale-config | src/shared/tokscaleConfig.js | 60 | done (gate✓ 57/57；Windows 原生目录枚举属 shell/FFI，cov 66% 为有意切片) |
| custom-scan-paths | src/shared/customScanPaths.js 纯函数切片 | 232 | done (gate✓ 388/388；tokscaleExtraDirsEnv/canonicalDir 属 shell，cov 83% 为有意切片) |
| client-source-registration | src/shared/clientSourceRegistration.js | 112 | done (gate✓ 102/102, cov 100%) |
| claude-paths | src/shared/providers/claude/paths.js | 27 | done (gate✓ 30/30, cov 100%) |
| devin-paths | src/shared/providers/devin/paths.js | 109 | done (gate✓ 74/74, cov 100%) |
| dsh-paths | src/shared/providers/dsh/paths.js | 59 | done (gate✓ 52/52, cov 100%) |
| reasonix-paths | src/shared/providers/reasonix/paths.js | 186 | done (gate✓ 53/53, cov 98%；process.cwd fallback 属 shell 边界) |
| client-source-paths | src/shared/clientSources.js（仅 cherry/antigravity 路径叶子） | 614 | done (gate✓ 24/24；低 cov 是整依赖闭包稀释，非切片遗漏) |
| watch-policy-core | src/shared/watchPolicy.js（polling 决策 + sqlite sidecar 归因） | 1068 | done (gate✓ 67/67；watch entries/openWatch/FS ignore 规则属 shell) |
| limits-reset-boundary | src/shared/limits/resetBoundary.js | 88 | done (gate✓ 37/37, cov 100%, fuzz 189/189；Set 经数组观测适配) |
| self-sync-core | src/shared/selfSyncThrottle.js（纯选择/计时切片） | 393 | partial (gate✓ 311/311；agent shell 已接 Antigravity 普通 tick 同步、source roots 派生、source-event queue/10 秒 floor 与失败恢复；manual force 属 Electron 控制面而非 headless agent 入口；Cursor lane/cancellation 已接) |
| collector-core | src/shared/collector.js（env/client filter/history 决策） | 3928 | done (gate✓ 371/371；低 cov 是整依赖闭包稀释，非切片遗漏) |
| collector-clock | src/shared/collector.js（本地日期键/calendar key/period windows） | 3928 | done (gate✓ 42/42；Date 经 epoch-ms 观测适配，极端年份受 jiff 范围约束) |
| collector-status | src/shared/collector.js（注入式 source presence/status/wsl preview） | 3928 | done (gate✓ 19/19；sourceChecks 缺失时的 FS 探测属 shell) |
| collector-activity | src/shared/collector.js（history/today 的 client activity day 合并） | 3928 | done (gate✓ 7/7；复用 history alias + usage canonical 规则) |
| tokscale-client-mapping | src/shared/tokscaleClientMapping.js | 73 | wave 0 |
| client-sources | src/shared/clientSources.js | 614 | partial(agent shell 已接 root 表、watch roots 与 attribution roots 派生；event predicates/openWatch 未接) |
| client-source-observations | src/shared/clientSourceObservations.js | 101 | partial(stat-only probing/clientStatus/clientHealth 已接；visible diagnostics/WSL 未接) |
| watch-policy | src/shared/watchPolicy.js | 1068 | partial(watch-policy-core 已过 gate；agent shell 已接 roots/attribution、ignore lanes、recursive fallback、exporter、notify primitive、openWatch 启动边界、write stability、debounce/maxWait scheduler、targeted exact-delta runtime、Antigravity source-sync catch-up 与 full-tick root rebuild 与 descriptor-exhaustion sticky polling fallback；watcher host 进程隔离已接；Cursor snapshot lane、warm-anchor startup trust、restart adoption 与 tick publication fence 已接；refreshClient/manual force、真实 auth/account lifecycle 仍未接；Cursor usageEvents legacy session index 与 Proma/OMP archive helper 已移植但尚未接 archive/post 管线，account identity/desktop discovery 属 Electron 控制面) |
| collector-pure | src/shared/collector.js 导出纯函数切片 | 3928 | partial(core/clock/status/activity 已过 gate；native-range/anchor/health 组合切片待拆) |

### wave 2+ — 状态机/IO/网络(暂不进 napi 单元循环)

orderedSink、deviceState、usageRuntime、deviceRuntime、collector tick 状态机、watcherHost、selfSyncThrottle、sessionUsageArchiveStore、syncPayload、titleSync、limitsRuntime。这些按 rust-anything 既有纪律属于 shell/glue 或异步状态机:用 Rust shell 手写,单元 crate 只承接其中可抽出的纯函数,最终由 agent 行为对照证明。headless 发布编排第一切片已在 `rust/agent/src/devicestate.rs`/`ordered_sink.rs`/`deviceruntime.rs`/`delivery.rs` 落地：usage/limits 双通道合并、latest-wins 串行 lane、continuous limits 独立 post 与 once 单/双 post 语义均已接通；usageRuntime/collector tick 其余状态机仍按既有 shell 切片推进。Antigravity 普通 tick self-sync 已按该方式落成首个竖切；session usage archive 的 normalize/update/capture/apply 纯函数核心与 Cursor/Proma/OMP helper 接线已在 `rust/agent/src/sessionarchive.rs` 落地，`sessionarchivestore.rs` 已接 SQLite store/migration/revision，`sessionarchiveruntime.rs` 已接 agent post 路径与 dry-run read-only fallback，collector 已发射/剥离 `sessionUsageArchiveFullScan` 与 `nativeRangeDays`；daily history archive 核心与 collector 接线已在 `rust/agent/src/dailyhistoryarchive.rs`/`collect.rs` 落地（含 timezone calendar 模式、legacy 导入边界、live capture、write suppression/rebase、numeric deep equality 与 collector 级 fake-tokscale 接线测试）；`applySessionDayArchive` nativeRanges/dailySessionPeriods 投影、31 日 daily pages、fixed-range daily batch 上传、compact ingest 与 History acknowledgement 已接；provider/T3 标题最小闭环已接：`rust/agent/src/sessiontitles.rs` 覆盖 Claude transcript/Desktop、Codex catalog、Cursor desktop composer（modern composerHeaders + legacy ItemTable fallback 的 plain title evidence）、T3 v2/legacy 标题优先级与失效传播，collector/watch/anchor 已使用真实 propagation metadata。其余 collector/provider metadata parity 仍未完成；尤其是 JS `localSessionMetadataDeps` 背后的其他 provider transcript/IDE resolver、除 Antigravity native/T3 title evidence 外的 catalog project provenance 真实生产路径与 sessionDetail 全量移植尚未完成。`t3/sessionIdentity`、Codex verified `nativeSessionId`、T3 v2 parent-link propagation/revocation 与 `sessionIdentityVersion` anchor 生命周期以及 compressed `.jsonl.zst` transcript identity/metadata evidence 已接 headless 主路径，但 sessionActivity pre-token enrichment 与 ACP 全量 runtime 仍未闭环。catalogProjects anchor shape/round-trip、project identity propagation ownership 与 Pi `scanTitleClears` 生命周期已接，但 Antigravity 等 catalog resolver 尚不会生成 `catalogOnly`/`catalogProjectRows`/`catalogProjectResolved` provenance。

## 验证策略

1. 纯函数单元继续走 `bridge/record/diff/gate`;输入优先从原仓库 node:test 捕获。
2. agent 不是 HTTP server,且 `rust/app` 已被 hub 占用;`rust-anything app` 的单应用假设不适用于本仓库第二个产品二进制。agent shell 的对照 harness 手工建在 `rust/agent`(或使用上游未来多 app 能力),不走 hub 的 `rust/app-cases`。
3. 受控夹具必须隔离 HOME、TOKEN_MONITOR_SHARED_DIR、tokscale 缓存与 hub sink。动态字段(墙钟、receivedAt、duration、pid、路径前缀)只能用明确 normalizer;扫描结果本身不得伪造。
4. 第一行为里程碑不是全功能 parity,而是 usage-only `--once`:limits/archive/watch/title-sync 关闭时,Rust 与 Node 在同一夹具 HOME 下产生一致 summary 与 HTTP effect。其后每个阶段扩展功能矩阵。

## 明确不做

- 不重写 tokscale 扫描器;它是外部 pinned Rust 二进制。
- 不移植 Electron widget、Cloudflare Worker、macOS/Windows 原生 UI 组件。
- 不为“简单”改变 wire shape、CLI/env 兼容性、客户端 partition key 或 watch 3-5 秒契约。
