# DECISIONS.md — token-monitor hub 移植决策记录

每条 ADR 一节,编号后不再重排;变更用新 ADR  supersede 旧条。

## ADR-001: 移植范围——仅 Node Hub,作为独立整体移植
Status: accepted (2026-11-26)
Context: token-monitor 含 Electron widget(桌面 UI)、headless agent(闭包 267 文件/6.5 万行,深度依赖文件监听与 tokscale 子进程)、Node hub(闭包 41 文件/约 1 万行,唯一 npm 依赖 dotenv)、Cloudflare Worker。widget 是 Electron UI,Rust 无对应迁移路径;agent 的 OS 集成面过大。
Decision: 只移植 Node hub(`src/hub/server.js` 及其 `src/shared/` 闭包),产出独立 Rust 二进制。agent、widget、Worker 不移植,它们通过 HTTP wire 协议与 Rust hub 互操作。
Consequences: wire 协议必须字节级兼容(见 ADR-002);`src/electron/` 内嵌 host 模式(in-process createHub)不在范围内。

## ADR-002: 等价标准——字节级一致
Status: accepted (2026-11-26)
Context: AGENTS.md 明确 wire shape、Hub endpoints、env vars、CLI flags 都有外部用户,变更视为 breaking。用户确认字节级标准。
Decision: HTTP 响应 body 字节级一致;时间戳等噪声用 `[..]` 通配符归一化;状态码、错误响应形状、JSON key 顺序(插入序)全部一致。数据文件 `devices.json` 格式兼容——Rust hub 能读写在用的文件。
Consequences: serde_json 必须 preserve_order;数字格式化走 shortest-round-trip(与 V8 一致);排除任何"语义相同但字节不同"的简化。

## ADR-003: 交付目标——可用的替代二进制
Status: accepted (2026-11-26)
Context: 用户确认目标是能真正替换 `npm run hub` 的生产二进制,非演示。
Decision: 最终二进制支持原 hub 的全部 CLI 参数与 env vars(`--port/--host/--secret/--staleAfterMs/--persistIntervalMs/--dataFile/--syncSessionTitles`,`TOKEN_MONITOR_*`),同样的启动日志、SIGINT/SIGTERM 优雅关闭行为。
Consequences: lift  checklist 包含三平台构建检查(macOS/Linux/Windows,ADR-004)。

## ADR-004: 目标平台 macOS + Linux + Windows
Status: accepted (2026-11-26)
Context: 原 hub 三平台运行;用户确认一致。
Decision: 只用跨平台纯 Rust 依赖;不引入平台特定代码路径。
Consequences: 路径处理必须用 std::path 抽象;Windows 上 `\` 路径分隔符不影响 wire 行为(数据文件路径不出现在 wire 中)。

## ADR-005: HTTP replay 是首要证明,单元 record/diff 服务于此
Status: accepted (2026-11-26)
Context: hub 的有状态逻辑(in-memory store、SSE fanout、持久化、upload baselines、fixed-range 上传状态机)无法通过 napi 桥接验证——工厂函数返回闭包,跨不了桥。纯函数模块(usage.js、history.js、subscriptionDisplay.js 等)适合逐单元 record/diff。
Decision: 双层验证——(1) `app record --http` 录制端到端 HTTP 行为,每次 wire 后 replay 必须 100%;(2) 纯函数模块走 bridge/record/diff/gate 单元循环。状态性 glue(server.js 的 store/SSE/持久化)在 `rust/app` 手写,仅由 HTTP replay 证明。
Consequences: 录制输入的覆盖面直接决定移植质量,inputs 必须覆盖 ingest 变体、聚合、分页、冲突、认证、gzip、错误路径。

## ADR-006: SSE 端点不在 HTTP 录制内,单独验证
Status: accepted (2026-11-26)
Context: `/api/stats/stream` 是永不结束的流;`app record` 的请求/响应模型无法自然表达。心跳 30s、背压跳帧、delta/freshness frames 都是时序行为。
Decision: SSE 不进 `rust/app-cases/http/`。移植时用 Rust 重写后,以原 hub 的 `tests/hub/server.test.js`、`sseBackpressure.test.js`、`deltaStream.test.js` 中描述的行为为规格,写专门的对照验证脚本(同时连两个 hub,比对事件序列)。
Consequences: replay 覆盖率声明中 SSE 单独标注;lift 前必须完成 SSE 对照验证。

## ADR-007: 单元粒度 = 闭包内的模块文件,按依赖波次移植
Status: accepted (2026-11-26)
Context: 闭包 41 文件,拓扑排序 8 个 wave(见 MAP.md)。`src/shared/usage.js`(2480 行)与 `server.js` 之外的模块多为纯函数集合。
Decision: 每个 `.js` 模块一个移植单元,crate 名 `<name>-rs`;wave 0 先行;`providers/*/corePolicy.js` 等小文件按目录合并为一个单元 `providers-core-policies`(它们总共不到 800 行且形状相同)。`hubBuildRegistry.json` 作为数据嵌入,不算单元。
Consequences: 大文件 usage.js 单独一个 wave;wire 按路由组进行,一个路由的所有依赖移植完才能 wire。

## ADR-008: Rust 依赖选型
Status: accepted (2026-11-26);gzip 选型 2026-11-27 修订
Context: 原闭包只用 node 内置模块 + dotenv。需要:HTTP 服务器、JSON、gzip、sha256、timing-safe 比较、dotenv 解析、atomic 文件写入。
Decision: axum(front-door 脚手架默认)/tokum 栈由 `app front-door` 生成;sha256 用 sha2;dotenv 手写解析(原 dotenv 语义简单:KEY=VALUE 行);时间戳用 std::time + 手写 ISO8601 格式化或 time crate。不引入数据库层。**gzip(2026-11-27 修订)**:初版"flate2 level 1 = Z_BEST_SPEED"被实证推翻——node 内置 zlib 是 Chromium fork(1.3.2.1-motley),其 deflate 算法与 stock zlib 在真实负载上发散(19580 字节 JSON:node 889 字节 vs 系统 zlib 915 字节),flate2 的 zlib/zlib-ng/miniz_oxide 后端及上游 madler/zlib 全参数空间扫描均不匹配。唯一逐字节一致的方案是把 node v26.8.2 deps/zlib 的 C 源码 vendored 进 `rust/app/zlib/`(BSD 许可,LICENSE 随附),build.rs 用 cc crate 以纯标量路径编译(SIMD 只是同输出的加速,不影响字节),gzshim.c 一次性 deflate 对齐 gzipSync 调用形态。gzip 头第 9 字节(OS)无需补丁:zutil.h 按编译器平台宏取值(__APPLE__→0x13,WIN32→0x0a,其余 unix→0x03),与 node 在各平台的编译天然一致。系统熵用 getrandom crate(跨平台,对应 crypto.randomUUID 的熵源语义)。
Consequences: 依赖锁定在 Cargo.lock;新增依赖必须在 wire 前评估其格式化行为(尤其 JSON 数字)。vendored zlib 与 node 版本的绑定关系:语料用当前 node 录制,node 升级换 zlib 版本时需对照重录(gzip 语料是裁决)。

## ADR-009: 工作方式——token-monitor 仓库 rust-port 分支,rust/ 目录承载一切
Status: accepted (2026-11-26)
Context: 仓库是用户 fork(EmccK/token-monitor),工作区干净。rust-anything 约定所有移植产物在 `<repo>/rust/`。
Decision: 在 `rust-port` 分支工作;`rust/` 目录含 MAP/DECISIONS/GLOSSARY/HANDOFF/research/app-cases/单元 crate/app crate。不改动原 JS 代码(它是参照物,保持可运行)。
Consequences: 原版始终是 ground truth;上游 sync 时按 `app drift` 流程处理。

## ADR-010: dataFile 无默认值——显式传参或启动失败
Status: accepted (2026-11-26)
Context: Node 原版的 dataFile 默认值是 `path.join(projectRoot(), 'data', 'devices.json')`(server.js:67, 801),锚点 `projectRoot()` 是 config.js 文件位置的上两级——即 JS 仓库根。Rust 二进制没有等价锚点:可执行文件位置取决于安装布局(/usr/local/bin 等只读位置不能写),cwd 语义随启动目录漂移,两个候选都引入隐性错误行为。replay 验证链路始终显式传 `--dataFile`(original.rs),默认值不影响验证。
Decision: Rust 二进制不提供默认值——`--dataFile` 或 `TOKEN_MONITOR_DATA_FILE` 必须显式给定,缺失时启动即失败并指明两个配置方式。这是对原版的**有意偏差**:原版的默认本身不可移植,fail-fast 比错误的隐式默认更符合部署安全。若未来确立二进制分发布局(如平台数据目录约定),可修订本 ADR。
Consequences: HUBSPEC 13.14 的待决策项关闭;hub/mod.rs 中脚手架遗留的 `devices.json` cwd 兜底必须移除;文档与启动错误文案保持一致。

## ADR-011: lift 后二进制形态——接受 napi 死重,strip 裁符号,不启用 LTO
Status: accepted (2026-11-27)
Context: lift 后 rust/app 是纯 Rust 产品二进制,但单元 crate 为 record/diff 桥而生,传递依赖 napi/napi-sys 进入产物。约束禁止改动单元 crate 内部,napi 依赖面无法消除。实证:napi-sys 默认 feature `dyn-symbols`——全部平台上 napi 符号经运行时动态加载(libloading),静态符号表是惰性 stub,非 node 宿主进程内永不调用也不解析;产物对 libnode 零链接依赖(macOS otool 仅 libSystem/libiconv,windows 导入表仅系统 dll)。死重只是编译进二进制的未用代码,不活跃、无运行时成本。
Decision: 接受 napi 死重——它在既定约束下不可移除且实证惰性。release profile `strip = "symbols"`(macOS arm64 8,539,040 → 6,859,872 字节,-19.7%);thin-lto 实测无收益(7,016,816 字节,反而略大于纯 strip)且增加编译时间,不启用。移除未直接使用的 serde 显式依赖(serde_json 传递依赖不受影响)。替代方案——上游 codegen 给 #[napi] 导出加 feature gate(HANDOFF 方案A)——需要改 rust-anything 上游且触及全部单元 crate,与"不动单元 crate 内部"的约束冲突,不取。
Consequences: 二进制尺寸的天花板由单元 crate 闭包决定;若未来约束放宽(feature-gate 落地),可重开本条。getrandom/zmij_ecma/futures-core 各有一处直接使用,保留。

## ADR-012: 跨平台构建——docker 交叉编译,windows-gnu 用 stub libnode 满足 napi 构建脚本
Status: accepted (2026-11-27)
Context: ADR-004 要求 macOS/Linux/Windows 三平台。宿主只有 macOS arm64;无原生 linux/windows 机器,docker 可用。
Decision: 在 debian 容器内交叉编译。linux x86_64:gcc-x86-64-linux-gnu 工具链,一次构建成功;产物经 `--platform linux/amd64`(qemu)容器运行时 smoke(启动日志/health/鉴权/ingest/SIGTERM 冲刷全过)。windows x86_64-gnu:mingw-w64 工具链;napi 3.16.3 build.rs 对 windows-gnu 无条件要求 libnode.dll 并 panic——这是 dyn-symbols 成为默认之前的残留逻辑(实际链接零符号引用),用 mingw 编译一个空 stub dll 满足其文件查找即可链接成功,导入表不含 libnode.dll。msvc 路线需要 xwin 拉取 MSVC/UCRT 头文件与库 + clang-cl,成本远超收益,不取。windows 产物未做运行时验证(无 windows 环境),证据止于链接成功与导入表干净。
Consequences: gzip 头第 9 字节按 zutil.h 平台宏天然逐平台正确(ADR-008),交叉编译不改变该性质。具体命令序列在 HANDOFF.md;windows 运行验证留给有 windows 环境时的后续工作。

## ADR-013: 范围扩展——headless agent 作为第二个产品二进制移植
Status: accepted (2026-11-27)
Context: ADR-001 曾明确排除 agent,原因是闭包 267 文件/约 6.5 万行且 OS 集成面大。hub 已完成并验证后,用户要求继续 Rust 化。agent 是下一个有独立部署价值的组件:它是无头进程,理论上可像 hub 一样交付单二进制;但其闭包实测 266 文件/64782 行,171 个 provider 文件,复杂度远高于 hub。`rust/app` 与 `rust/app-cases` 已被 hub 占用,rust-anything 当前单仓库单 app 的假设不能直接复用。
Decision: 扩展范围,启动 headless agent(`node src/agent/agent.js`)移植,最终目标是纯 Rust 替代二进制;widget、Worker、原生 UI 组件仍不在范围内。tokscale 扫描器本身已是 Rust 二进制,作为外部 pinned 子进程调用,不重写。等价标准仍是受控夹具下外部可观察行为字节级一致:stdout/stderr/exit code、HTTP effect、写盘文件与 wire payload;墙钟/pid/临时路径等噪声必须显式 normalizer。采用阶段路线:先做配置/身份/collector 纯函数切片,再做 usage-only `--once` 骨架,随后按 AGENTMAP 的 runtime、archive、watch、sync、limits、OS/WSL 阶段扩展。agent shell 与行为 harness 放 `rust/agent`,不覆盖 hub 的 `rust/app`。
Consequences: 这不是单个大爆炸重写;每个阶段必须有可重复对照证据。由于完整 provider/limits/OS 面积极大,不能以“agent 已启动”宣称迁移完成;完成标准以 AGENTMAP 阶段出口与最终全功能对照为准。若上游 rust-anything 未来支持一仓库多 app,可重评是否把 agent harness 纳入 `app record/replay`。

## ADR-014: Rust headless 暂启用 daily session sync 能力,记录与现行 JS headless 的受控差异
Status: accepted (2026-11-29)
Context: `src/agent/agent.js` 显式传入 `nativeRangesEnabled: true`,但没有传入 `dailySessionSyncEnabled`;因此现行 JS headless 实际只扫描 29 个过去日并发布 legacy fixed ranges。`#1667` 说明作者明确知道 headless 需要单独 opt-in native ranges,而 `#1682` 的说明与实现把验证范围写成 Electron Hub producers。另一方面,代码和架构文档没有把 headless 定义为不支持的 producer;`dailySessionRanges` 是 Hub 按 ack 协商的 producer 能力,普通 ingest 永远剥离 `dailySessionPeriods`,且不支持该能力的 producer 本来就会落到 legacy。没有证据表明这是永久的 headless 排除契约;更合理的解释是上游修复 Electron 上传上限时的 rollout 范围/遗漏。
Decision: Rust agent 以内部常量启用 collector 的 daily session sync 能力,不新增 CLI/env 配置面,并在此明确记录它与现行 JS headless 的差异。daily 记录只在 Hub ack `dailySessionRanges: 1` 后使用;否则必须走 legacy fixed-range record,daily 未 committed 时也必须按 JS 用干净 legacy record 重试。
Consequences: Rust 会多扫描一个月末边界日,并可能在支持 daily 的 Hub 上发布 JS headless 目前不会发布的 daily pages。这是有意的移植完成决策,不是逐字节 parity 声明;若上游之后明确 headless 应长期禁用,需要用新 ADR 反转。测试必须固定 warm anchor、缺失日、legacy fallback、格式隔离和 ack 恢复行为。

## ADR-015: WSL anchor 留存 merged periods——win32 exact-delta 的受控差异
Status: superseded (2026-12-10)——两处受控差异均已消解：anchor 改存 normalize 后、merge 前的 windows-only clone（`e9560819`，实证 JS capture 后 `windowsPeriods` 仅读取、行对象已被 normalize 重建，clone 与引用语义等价）；WSL 行的 scopedHome 装饰已接线（`decorate_scoped_home_periods`，JS `applySessionMetadata(..., {scopedHome:true})` 对应物，含收尾的 T3 父子关系步骤）。下方 Context/Decision/Consequences 保留为决策历史，其中"留存 merged periods"与"装饰未接线"均已不再成立。win32 实机运行时验证仍是外部环境依赖。
Correction (2026-12-10): 上方"clone 与引用语义等价"的实证只覆盖了 merge 本身，漏看了 capture 之后、anchor 提交之前对行的就地修改（codex 身份补全、T3 父子链接等）。JS 的 `windowsPeriods` 是引用，这些修改会落进 anchor；Rust 的时点克隆没有，首轮之后的 watch tick 因此把 14 个空闲 codex month 行整行重发并抹掉 `nativeSessionId`（真实数据对照暴露）。现在 anchor 提交时由 `share_host_row_updates` 把"没有 WSL 对应行"的行的最终状态交还给克隆，与 JS 的共享语义一致；有 WSL 贡献的行仍保持 windows-only。
Context: JS collector 的 watch anchor 存 `windowsPeriods`（WSL merge 前的 host-only periods），`wslAnchor` 单独冻结 WSL 贡献，watch tick 以 windows-only anchor 推导 exact delta 后再合并冻结 WSL——WSL 贡献因此永不进入 delta 推导。该语义依赖两个 JS 对象模型事实：(1) `mergeNormalizedPeriods` 对 host 行不做拷贝，merged 与 windowsPeriods 共享行对象引用（2026-12-11 实证 `merged.sessions[k] === host.sessions[k]`）；(2) anchor capture 是引用赋值而非快照——后续 materialize/delegation 等行 mutation 经共享引用自动反映到 anchor。Rust 所有权模型无法复刻引用共享：任何 clone 都是时点快照，而 capture 之后的行 mutation（sessionactivity materialize、T3 delegation links 位于流水线更后段）无法回写。
Decision: Rust 的 anchor 留存 merged periods（WSL 贡献并入），不实施 windows-only 分离。备选方案"把 wsl merge 推迟到全部行 mutation 之后"经评估否决：mutation 点横跨 title/T3/activity/materialize 四个阶段且 JS 侧语义本就是"mutation 作用于 merged"，重排会改变 mac/linux 上可实测的 parity 行为去修复 win32 上无法本机验证的路径，风险收益倒挂。
Consequences: mac/linux 上 empty-bundle merge 为 identity，行为与 JS 逐字节一致（harness 六项矩阵实证）。win32 上若用户同时有 host 与 WSL 用量，watch tick 的 exact-delta 会把冻结 WSL 贡献再计一次（双计边缘），且仅持续到下一次 full scan（小时级兜底校正）。Win32 实机验证取得后若确认影响，可用新 ADR 反转并实施流水线重排。WSL scan 的 scopedHome transcript 装饰（`applySessionMetadata(periods, home, {scopedHome:true})`）同因无法本机验证暂未接线，win32 上 WSL 行的 title/project metadata 缺失——同一 ADR 覆盖，待实机验证时一并处理。

## ADR-016: Codex local usage 写侧 observer 暂缓移植——opt-in 功能的依赖决策记录
Status: superseded (2026-12-09)——依赖决策落定（用户批准 tokio-tungstenite），写侧 observer 已按 localUsageSource.js 合约完整移植并生产接线（`61bd84ac` WS 状态机+fixture 端到端、`c0a2e5b2` continuous 集成+executor 探测+pid_alive 跨平台），本 ADR 保留为决策历史。
Context: `localUsageSource.js`（391 行）与 `localExecutor.js`（87 行）构成 Codex local usage 的写侧 observer：连接 `wss://codex-cloud-backend.chatgpt.com/` 接收 codex 本地 session 写入事件。该功能为 **opt-in**——collector 仅在 `codexDotsEnabled===true` 或 env `TOKEN_MONITOR_CODEX_LOCAL_USAGE=1` 时启动，headless 默认行为不涉及。读侧/merge parity 已完整落地（ledger schema、checkpoint 语义、pricing cache、`read_local_usage_view`、collector merge、`codexLocalSessionKeys`/`codexDotsUsage`/`codexLocalGraph` wire 面与集成测试）。写侧移植需要 WebSocket client 能力：Cargo.lock 无 websocket crate，而 AGENTS.md 约定新增依赖需先讨论；备选 tokio-tungstenite（生态标准）与手写最小 RFC6455 over rustls（约 250 行帧层）各有取舍。
Decision: 暂缓写侧移植，记录为受控差异而非静默缺失。默认 headless 行为与 JS 逐字节一致（harness 实证）；仅在用户显式 opt-in codex local usage 时 Rust 缺少写侧事件流（读侧 ledger 仍完整工作）。反转路径明确：依赖决策落定后按 localUsageSource.js 合约移植，localExecutor 的 JSON-RPC 中继语义随之落地。
Consequences: wire 面的 `codexDotsUsage`/`codexLocalGraph` 在 opt-in 场景下只反映读侧 ledger，不含写侧实时事件。该差异不影响默认部署；文档与 AGENTMAP 条目标记本 ADR，避免被误认为遗漏。

## ADR-017: `--once` 在跟踪 cursor 时输出完整记录——与 JS 首轮 tick 的受控差异
Status: accepted (2026-12-10)
Context: JS `--once` 经 `startCollector` 运行，只取第一条 usage 记录。只要 clients 含 `cursor`（默认即含），collector 会创建 cursor 快照源，但首轮 tick 开始时它尚未完成首读，collector 拿到 `revision === 0` 的空快照：`collectHistoryOnce` 因 `cursorGraphFailed` 直接跳过（无 `history`，进而无 `lastActivityDay`），窗口扫描因快照无 `days` 判 `daysComplete=false`（无 `nativeRanges`/`nativeRangeWindows`/`nativeRangeDays`），cursor 的 `clientHealth.collection` 由快照源汇报为 `ok`。这是长驻进程里"先发一条不含 cursor 与历史的首轮记录、等快照就绪后下一轮补齐"的设计，`--once` 恰好只截取了那条过渡记录。2026-12-10 在真实数据上实证：同一份 tokscale，仅去掉 `cursor` 后 JS 与 Rust 的字段集合完全一致。Rust 的 `--once`（dry-run 与 POST 两条路径）走 `collect_raw_usage_once`，不创建 cursor 快照源，因此输出的是"完整"记录。
Decision: 保持 Rust `--once` 输出完整记录（含 `history`、`nativeRanges*`、`lastActivityDay`），不复刻 JS 的过渡记录。长驻模式（`run_continuous`）已经有 cursor 快照源且首轮同样使用 revision 0 快照，两端行为一致，不受本 ADR 影响。
Consequences: 跟踪 cursor 的机器上，`--once` 的 Rust 记录比 JS 多 `history`、`nativeRanges`/`nativeRangeWindows`/`nativeRangeDays`、各 client 的 `clientHealth.*.data.lastActivityDay`，且 cursor 的 `collection.state` 为 `idle` 而非 `ok`。对 Hub 而言这是更完整的上行（JS `--once` 周期性上报永远不带历史与固定区间）。若要求逐字节一致，需要给 `--once` 接入 cursor 快照源并复刻"首轮取 revision 0 快照、健康态取结束时快照源状态"的时序，成本高且复刻的是一个过渡态；以新 ADR 反转。不跟踪 cursor 时两端字节一致（见 `rust/compare-real-data.sh`）。

## ADR-018: Hub 与 headless agent 合成单进程 `token-monitor-core`，由 UI 外壳拉起
Status: accepted (2026-12-11)
Context: 用户要"开一个 App 就够"，并计划把 Electron 换成 Tauri 或原生 Swift。原项目的做法是 Hub 作为 JS 模块 `require` 进 Electron 主进程、采集在 App 自己的 worker 里，换 UI 就要整套重写。先前的判断"桌面 App 无法关闭自身采集所以 Rust agent 无法接入"是错的：`main.js` 读 `agent.pid`（`externalAgentActive`），agent 在位时 App 不再上报。
Decision: 新增 `rust/core`，同一进程跑 Hub（`server::serve_with_ready`）与 agent（`run_continuous_until`），关闭顺序固定为先 agent 后 Hub，任一方意外退出整体非零退出且不静默重启。Hub 只绑 127.0.0.1，且必须在 Hub 报告绑定成功之后才启动 agent，否则端口被陌生进程占用时 agent 会带着 secret 向它上报（回归测试 `tests/startup.rs`）。设置来自 App 的 `settings.json`/`credentials.json`，翻译成 Hub 与 agent 各自已有的 argv 与环境变量（`settings.rs`），只翻译 headless agent 认的键，其余设置（多账号、代理、自定义计价与扫描路径等）与 Node headless 一样被忽略，本机核对过没有启用这些。`--exit-with-parent` 让外壳崩溃时 core 自行退出，换 UI 时同样适用。tokscale 在打包后的 App 里位于 `app.asar.unpacked`，不在 core 的祖先目录，由外壳通过 `TOKEN_MONITOR_TOKSCALE_ROOTS` 指出。Electron 一侧只有 `rustCore.js` 与 `main.js` 里几行接线。
Consequences: 外壳只需 spawn 一个二进制、等 Hub 端口、退出时发 SIGTERM。切换后设置变更需要重启 core 才生效（App 的设置页不会通知 core）。limits 由 core 里的 agent 接管，在本机真实环境下 11 个 provider 的状态与 JS 逐项一致，但本机没有任何 provider 取得有效额度（JS 也是），所以"取得有效额度"仍只有 fixture 证据。已知代价：资源占用高于 JS 采集器。实测口径（本机 Mac Studio，44 个客户端，limits 关闭，`/usr/bin/time -l` 含已退出的 tokscale 子进程，首轮之后 22 分钟、覆盖一个 15 分钟 history 周期）：总 CPU JS 34.8% 对 core 41.3% 单核；只看进程本体（10 分钟，不含 tokscale 子进程）JS 3.1% 对 core 17.0%；峰值内存 JS 约 0.93 GB 对 core 约 1.39 GB。大头是 tokscale 子进程，两边相同，所以机器总负载只高约 19%，不是进程本体的 5 倍。原因是整条流水线以 `serde_json::Value` 深拷贝复刻 JS 的对象引用语义。已修掉其中唯一的二次方行为（`normalize_period` 对每个会话复制整个 period，1575 个会话时每次约 4.7 秒，改为借用后约 0.17 秒，输出哈希在冻结输入下一致；修复前 core 本体约 48% 到 76% 单核）。剩余的稳态 tick 约 0.8 秒，其中会话归档应用约 0.2 秒、归档写入 0.06 秒、项目汇总 0.04 秒，其余是采集阶段，都是线性代价。再降要缓存 anchor 中不变部分的归一化结果，但 `normalize_period` 的输出依赖整个输入的聚合，增量合并等于重写几千行字节级对照过的代码，收益上限约 5% 单核，风险高于收益，决定不做。
测量方法的教训（避免重蹈）：短窗口只含 watch tick，会严重低估 JS，因为 history、interval tick、full scan 周期都比窗口长；用 `ps cputime` 累加进程树会因 tokscale 子进程不断退出而出现负增量；在 CPU 高的瞬间采样得到的是首轮追尾而不是稳态；用正在被写入的活数据做等价性对照会得到假的不一致，必须冻结输入。
