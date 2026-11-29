# HANDOFF.md — 移植交接(2026-11-27 lift 完成)

## 当前状态

- 2026-11-29 nativeSessions pre-token enrichment 与 Antigravity T3 catalog title 证据最小闭环切片：真实盘点后确认 Rust 此前没有任何 nativeSessions 生成逻辑，完整生成仍依赖 sessionActivity provider/transcript activity runtime（headless 也没有 JS 的 `sessionActivityPolling` scheduler，只有 collector tick 内 refresh 语义可分离）。本切片只落地可独立闭环的 enrichment：`apply_t3_session_parents` 现在支持显式只读 evidence periods，lookup target 仍只来自目标 period；`enrich_native_sessions_with_t3_parents` 把 `nativeSessions` 行克隆成 `{sessions}` 视图后复用同一 T3 relationship/parent 逻辑，accounting summary 只作为 parent evidence、绝不 mutation、绝不变成额外 lookup target，pre-token 行保持 `totalTokens:0/tokenDataUnavailable/native` 且不读取或复制 prompt/customTitle/firstUserMessage。collector 已接入该 enrichment seam：当前不产生 nativeSessions 时无行为变化；后续 activity adapter 一旦生成 nativeSessions，不需要复制 SQL 或改变身份语义。上传 baseline 原本已剥离 nativeSessions/nativeProjects/nativeRanges/nativeRangeWindows/nativeRangeDays/dailySessionPeriods，未改变。JS 侧核对记录：`onAnchorComputed` 可携带 nativeSessions 并写入 `collector-anchor.json`，但 cold-start 恢复字段列表不恢复它们，疑似 JS bug，只记录不修复；Rust 目前因无 nativeSessions 生成而没有对应 anchor 行为。

  Antigravity 部分只闭环 T3 store 证据，不移植 native `conversation_summaries.db` catalog resolver、project attribution 或 transcript activity。`t3relations` 在同一 ownership SQL 上增加可选 `include_antigravity_titles`：fact 可带清理后的 `title` 与 `title_store`，空标题和 T3 默认占位标题是“已读但不可用”的 null 证据，`completed_stores` 标记 ownership schema 完整读取的 store；跨 store 合并沿用第一份 title evidence，tombstone/weak/conflict 仍无 fact，status retryable/unavailable/incomplete 语义不变。`sessiontitles` 新增 Antigravity T3-only resolver：可用 T3 title 覆盖空标题并写入 `t3Titles` 与混形 `catalogTitleSources`（Antigravity 为 `{native,t3}` 对象，既有 Claude/Codex 字符串 provenance 不变）；占位/空标题在完整证据下使旧 T3 title invalidated；先前 title store 缺失、未完整读取或只有无关 store 完整时保留 anchor title；ownership complete 且该 store 无匹配或 ownership ambiguous 时设置 `t3ThreadRevoked`、直接移除行内 T3 link，并复用现有 collector revocation propagation 到 partitions/frozen anchor/native ranges。明确边界：没有 native Antigravity title fallback，因此 T3 占位 invalidated 后标题会变空而不是恢复 `conversation_summaries.db` 标题；catalog project、`catalogTitleSource.native`、跨 IDE native store、fingerprint/cache 与 watch resolver 仍待后续独立切片。新增测试覆盖 first-store title evidence、占位 null evidence、无 include 时不读标题、pre-token enrichment 不改 accounting、T3 title 应用/invalidated、complete absence revocation 与 missing-store retention。`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、完整 `cargo test`（377 lib + main + fixedrange_hub/watch 集成 + doc-tests）已通过。

- 2026-11-29 `t3/sessionIdentity`、Codex `nativeSessionId` 与 T3 parent-link 最小闭环切片：Rust headless collector 现在实现 JS 的 accounting identity 边界：`supportsT3SessionClient` 覆盖内置 driver 与 ACP registry 映射，`nativeAccountingId` 只 trim/拒空、超长或含 whitespace/control 的 id；Codex/Claude 的 UUID 形式 id 才 lowercase，历史 attempt 中二者不接受非 UUID，ACP opaque id 保持大小写敏感。ACP instance 只承认与 T3 store 同目录 `settings.json` 中 `driver: "acpRegistry"`、registry source、无 command override 且 agentId 命中固定映射的配置；settings 缺失/malformed 只让相关 ACP ownership 变 incomplete，不让其他环境的 catalog 猜测身份。单行 `revokeT3SessionLinks` 保持 JS 语义：总是移除 `t3ThreadId`，只有旧边本身是 `t3ParentLink` 时才移除 parent 字段，因此不会误删 native parent lineage。

  Codex accounting-native id 只从 scoped home 下 transcript 第一行完整 `session_meta.payload.id` 读取；rollout 文件名只是候选提示，含多个不同 UUID 且无 verified header 时 fail closed。纯 JSONL reader 遵守 8MiB 首行上限与 Unix `O_NOFOLLOW`，并覆盖 live/archived、日期分层和 flat archived 查找；`.jsonl.zst` 因本切片不新增 zstd 依赖而明确 fail closed，不从压缩字节或文件名猜测。T3 v2 relationship reader 覆盖 strong native reference、deleted thread/tombstone、provider/root ownership、running/completed/failed/interrupted/cancelled/superseded attempt 的历史 native id、subagent delegation node、app-owned running task、跨 provider switch、400-id 分批、跨 store 合并、conflict/ambiguous fail-closed，以及 complete/unavailable/retryable 状态区分；ownership incomplete 时保留未证伪旧边，retryable 不当作确认删除。`applyT3SessionParents` 已按 full scan 全量与 watch targeted key 语义接入 collector：history/month/allTime 只作 parent evidence 而不变成额外 lookup target，native parent link 优先，app-thread identity 可跨 provider switch，parent 可经同 period 或 broader period fallback 解析，跨 client partition 保留 `parentClient`，同 client 则省略。

  watch/anchor 生命周期也已接线：`sessionIdentityVersion`（当前 3）写入并恢复 `collector-anchor.json`；旧 anchor 在 watch tick 只对 retained month/allTime 做一次性 identity upgrade，不刷新 token/context/time。verified change/revocation 会刷新 today partitions、frozen anchor today/month/allTime、nativePastRanges（含 range-local parent redirect）并按 JS 边界触发落盘；T3 revocation 级联到 closed-day rows，但 closed day 仍只传播 identity，不复制 context/time。新增测试覆盖 ACP case-sensitive identity、unsupported/empty SQLite 状态、fork/tombstone/conflict、targeted evidence read-only、多 UUID fail-closed、verified Codex header 链接、provider switch、incomplete schema retention、tombstone revocation，以及 collector full→upgrade→parent-delete watch 的 month/allTime/partition/nativePastRanges/anchor round-trip。边界明确：仍不包含 Antigravity/Cursor catalog resolver、ACP 全量 runtime、sessionDetail 全量移植、sessionActivity pre-token nativeSessions enrichment，或 `.jsonl.zst` native header decode；标题 resolver 优先级、catalogProjects/project identity、Pi scanTitleClears、ordinary/compact/fixed-range baseline、CLI/env、Hub endpoint、partition key 与上传 privacy 契约均未改变。`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、完整 `cargo test`（373 lib + main + fixedrange_hub/watch 集成 + doc-tests）已通过。

- 2026-11-29 catalogProjects/project identity 与 Pi `scanTitleClears` 最小闭环切片：Rust headless collector 现在按 JS shape 持久化并恢复 usage anchor 的 `catalogProjects.today/month/allTime/labels`；缺失时归一为四键空 shape，扁平 legacy shape 仍拒绝信任。watch tick 在 project ledger 变化时按 JS 的 `summary.today` 驱动语义更新 frozen anchor 中 today/month/allTime 的 projectId/projectLabel：只覆盖空 project 或 catalog-owned 行，usage baseline 与 `fullScanAt` 不移动，并只在 title/project/source metadata 变化时重新落盘。`projectsFromToday` 改为调用点语义：watch 派生 month/allTime 与 renderer-facing native range 合成为 false，full-scan 原生范围构造、today partitions 与 closed-day identity 传播为 true；非 catalog-owned 的既有 project identity 不再被普通 watch 扫描错误覆盖，catalog-owned 行可跟随新 identity 并同步 ledger/sources。

  Pi `scanTitleClears` 已接入扫描生命周期：只在 today 报告（含 windowed full 的 today 窗口与 watch 的 targeted/补充/全量 fallback today 扫描）中收集 `client === 'pi'`、`sessionId` 非空且 `title === ''` 的条目；缺失 title、null、空 sessionId 或其他 client 的空 title 都不是清除证据。清除信号按 JS 调用点显式参与 watch month/allTime 与 renderer-facing native range 合成；today partitions、full-scan 原生范围构造和 closed-day identity 传播不额外扩大该语义。新增端到端与单元证据覆盖 Pi 清除/保留边界、catalogProjects anchor round-trip、owned/non-owned project 移动与确认移除、labels 回填、watch anchor frozen-baseline 持久化以及 closed day 不复制 context/time。`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、完整 `cargo test`（357 lib + main + fixedrange_hub/watch 集成 + doc-tests）已通过。边界明确：本切片仍不包含 Antigravity/Cursor/Kimi/ZCode/Grok/OpenCode provider catalog resolver、`catalogOnly`/`catalogProjectRows`/`catalogProjectResolved` 的真实生产路径、catalog fallback restore、`t3/sessionIdentity` 或 sessionDetail 全量移植；因此 catalog ledger 现在能持久化、传播并供未来 resolver 使用，但 Rust 自己还不会从 IDE catalog 生成这些 provenance。

- 2026-11-29 provider/T3 会话标题 metadata resolver 最小闭环切片：Rust headless collector 现在按 JS 语义解析 `claude`/`codex` canonical session title。Claude transcript 只读取 `custom-title`/`ai-title` 记录且 custom 优先，绝不把 first user prompt 当标题；Desktop sidebar title 仅作为 transcript 缺失时的 fallback，并覆盖 macOS/Linux/Windows roaming/config 与 MSIX `claude_*` 数据根。Codex 读取最高版本 `state_N.sqlite`/`sqlite/state_N.sqlite` 的 threads catalog，展开 merged rollout id 与裸 thread UUID candidates，`name` generated title 优先于 T3，prompt-derived `title` fallback 则允许 T3 改善，同时跳过 Guardian 后台线程、清理 file attachment 与 Lody suffix，并按 400 条分批查询。T3 resolver 同时覆盖 v2 orchestration 与 legacy projection/runtime store，遵守 driver/provider 约束、deleted/default/empty title 不可用、v2 行 shadow legacy、跨 store 首个命中优先、missing/unreadable store 不等于确认删除，以及 `T3CODE_HOME` 的 `~` 展开和 userdata/dev 查找顺序。

  collector 接线不再是空传播 metadata：full scan 一次解析 today/month/allTime，watch 只重扫 today 后把 rename、读失败保留与确认失效传播到 month/allTime、today partitions、nativePastRanges 与 dailySessionPeriods；closed day 仍只传播 identity，不复制 context/time。usage anchor 持久化增加 `t3Titles`/`catalogTitleSources`（兼容读取 `todayT3Titles`），tombstone 只在确认失效时写入并阻止旧标题复活；anchor 写回沿用原有 trust/persist 边界。标题链路只写 canonical `title`，内部 `catalogTitleSource`/fallback/provenance 不进入公开行或上传 payload；既有 ordinary/fixed-range wire 隐私测试继续证明 `firstUserMessage`/`customTitle` 不上线。新增确定性单测覆盖 transcript/Desktop/T3/Codex 优先级、tombstone 恢复 fallback、read miss 保留、legacy positive/shadow、watch 传播和 anchor round-trip，真实 Rust hub 的 full→delta fixed-range 集成夹具现在直接验证 T3 title 端到端上线。`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、完整 `cargo test`（348 lib + main + fixedrange_hub/watch 集成 + doc-tests）已通过。边界明确：本切片不包含 Antigravity/Cursor/Kimi/ZCode/Grok/OpenCode 等 provider catalog resolver、`t3/sessionIdentity` 会计身份、IDE/project catalog provenance、`scanTitleClears` 生命周期、sessionDetail 全量移植或 WSL scoped-home/cache 细节；这些仍是后续 parity gap。

- 2026-11-29 titleSync/credential/journal correctness 收尾切片：修复 cleanup journal 行提交写失败被吞掉后继续协商的偏差，现在写失败会向外冒泡、invalidate 并 fail closed；修正 consent/destination 更新与 `invalidate()` 之间短暂释放 control mutex 造成的竞态，控制版本、请求上下文与 negotiator invalidation 在同一临界区内原子更新，negotiator 的 ack 提交也与版本检查/缓存写入串行化，invalidate 后的 in-flight ack 不会入缓存。destination 校验按 JS truthiness parity 接受裸 `?`/`#`，仍拒绝非空 query/fragment、userinfo、非 http(s) 与空 deviceId。credential 文件读取改为字节读取后 lossy UTF-8 解码，使非 UTF-8 输入按 malformed document fail closed 且绝不重写；journal row 的 `headers` 缺失、null 或非对象也视为 malformed。新增确定性故障注入证明 admission 写失败绝不发远端 ON、active commit 写失败留下可撤销 pending row、OFF 后本地删除写失败会保留义务并在后续 tick 幂等重试直到落盘；补齐每轮 4 条 pending 旋转、1000 上限 `journal_full` 不发 ON、device/hub 离线轮换顺序、跨 controller generation 恢复、agent 边界 fresh OFF 无限期缓存、invalidate in-flight ack 不缓存、dry-run 不触碰 journal且不发网络协商、malformed journal 形状、credential version 0/非 UTF-8、以及 compact/fixed-range 在 disabled/invalid generation 下不泄露 generation/title/private prompt 的回归证据。ordinary/compact/fixed-range baseline 仍互不串用，真实 Rust hub 集成继续通过。为完成全量验证，还修复了 `syncprocess` 测试读取 child pid 文件时的空文件竞态（测试代码，无运行时行为变化）。`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、完整 `cargo test`（339 lib + main + fixedrange_hub/watch 集成 + doc-tests）已通过。

- 2026-11-29 session title 上传 correctness 切片：Rust headless agent 已对照 JS 移植标题协商、agent 私有清理 journal 与 ordinary/fixed-range 标题 wire 语义。shared negotiator 覆盖 `/api/sync/content` capability 形状校验、`PUT /api/sync/titles/:deviceId`（`encodeURIComponent` deviceId、JSON body、`content-type`、authorization、redirect:error、timeout）、正 safe-integer generation ack、本地 consent/destination 变化清空缓存、TTL revalidation、invalidate 竞态、本地 OFF 无限期缓存、server disabled 的 OFF 仅按 refresh TTL 缓存以及失败绝不缓存。`agent-sync-credentials.json` 现在有独立 credential 文件边界：versioned document 校验、malformed/未知 version 不静默重置、regular-file/no-follow 读取、0600 文件权限、原子 rename、文件与目录 fsync；journal 位于 `credentials.hub.titleSync`，实现串行 lane、epoch/invalidate、active/pending/admission、每轮最多 4 条 pending/1000 上限、跨进程 lock、PID liveness/stale same-PID claim 回收、旧 hub/device/credential 先用旧凭证撤销、admission 先落盘再远端 ON、acknowledged OFF 后才移除本地义务。写失败、journal busy、malformed journal 或无效 destination 全部 fail closed：usage 继续上传但绝不携带标题。

  wire/runtime 已接入：`--syncSessionTitles`/`TOKEN_MONITOR_SYNC_SESSION_TITLES` 原有解析不变；dry-run 不读写 journal、不发协商；非 dry-run 启动先协商，每次 postUsage 前再协商，ingest 最终非 2xx 后 invalidate。ordinary payload 只有 `syncSessionTitles === true` 且 generation 为正 safe integer 时保留规范化 canonical `title` 并携带 `sessionTitleSyncGeneration`，否则继续剥离所有 title/private/custom text；413 缩减重试不丢失该语义。fixedRangeAt 纳入 generation；generation 变化触发 fixed-range full 重发，delta/indexDelta 只允许相同 generation，batch/daily envelope 沿用页内 generation 投影，且 compact/ordinary/fixed-range baseline 仍互相隔离。确定性测试覆盖协商成功/server disabled/ack mismatch/TTL/invalidate/redirect/non-2xx/timeout、credential malformed/version/symlink/权限、credential rotation 与离线清理义务、stale/live lock claim、ordinary disabled/enabled/invalid-generation privacy、fixed-range generation、cross-generation full resend 与 413 retry。真实 Rust hub（以 `--sync-session-titles` 启动）+ passive proxy 集成证明 `/api/sync/content`、`/api/sync/titles`、ingest generation/title 与 fixed-range generation/title 均被真实 hub 接受，且原有 compact ingest、daily fallback、full→delta fixed-range 回归通过。`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、完整 `cargo test` 已通过。边界不变：provider/t3/title metadata resolver 未移植，agent 只使用 scan/session metadata 已有标题；不涉及 limits runtime、hub/worker、Electron 或 OS/WSL 大切片。

- 2026-11-29 syncPayload/fixedRangeClient wire、重试与错误语义收尾切片：对照 JS 权威实现、测试与 Node probe 后收敛多处残余差异。fixed-range PUT 现在继承 agent 原始语义头 `x-token-monitor-response: minimal`，仍只带 `content-type`/`authorization`，不带 ingest 专用的 upload/fixed-range capability 头；`deviceId` 查询参数按 URLSearchParams 的 form-urlencoded 规则编码（空格为 `+`、`~` 为 `%7E`、`*` 保留），并以 mock Hub 原始请求路径验证。fixed-range PUT 的 2xx 响应按 `response.json()` 语义先 lossy UTF-8 解码再严格解析：malformed JSON 立即中止后续页并向上抛出，JSON null 读取 `complete` 按 JS TypeError 失败，`complete !== true` 继续后续 body，全部页发完仍未 complete 返回未提交；非 2xx 先完整 drain，`400/404/405/409/413` 才进入恢复分支，其他状态与 `301/302/303/307/308` redirect 均按错误处理，而 300/304 仍只是普通非 2xx。ordinary delta 被可恢复状态拒绝后清 baseline、立即用当前 full snapshot 重发一次并用新 revision 重建设备基线；fixed-range delta/indexDelta 被拒后用全新 revision 逐页 full resend，daily legacy fallback 仍不混用 batch/indexDelta/baseline。413 legacy retry 只在缩减后 body 真的变化时发送一次；缩减覆盖 History components、modelThroughput 与 allTime projects。最终 `response.json()` 已移出 uploader 状态机边界：compact 成功响应 malformed 时调用方失败，但 ordinary ACK 已建立的 delta/fixed-range baseline 按 JS 保留；ordinary ACK malformed/null/错误设备仍不能建立或保留 omission/delta baseline。外部 ACK 的 `ok` 改为 JS truthiness，upload revision 长度按 UTF-16 code units 校验。ordinary delta、fixed-range、compact 三条 baseline/状态继续隔离。确定性 mock Hub 覆盖上述 header/path、状态矩阵、多页 continuation、malformed/null/lossy UTF-8、ordinary/fixed-range full fallback、413 changed/unchanged、truthy ACK、compact malformed baseline retention；真实 Rust hub + passive proxy 回归证明 ingest/PUT/compact 的应用级 header wire shape 被真实 hub 接受，compact ingest、daily fallback 与 full→delta fixed-range 均不回归。`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、完整 `cargo test`（307 lib + main + fixedrange_hub/watch 集成 + doc-tests）均已通过。边界不变：title generation/title sync 未移植，fixed-range key 继续使用 title generation 的 JSON null 位；reqwest/undici 自动注入的 transport 头与 `accept-encoding` 压缩协商仍不是本切片的应用级 wire parity，serde 的 JSON 语法错误措辞也仍非 V8 精确文本。

- 2026-11-29 syncPayload compact ingest/History acknowledgement 切片：Rust agent 已按 JS 补齐 History 确认语义。`dailySessionPeriods` 能力存在且 `history.summary.activeDaysComplete === true` 时，`dailyTotalsRevision` 现在是对完整 `dailyTotals` 的 JSON.stringify 字节做 sha256；普通 ingest 超预算省略 `dailyTotals` 后仍保留该指纹，Hub 可据此判断 calendar retention。History omission 以 `hasOwn(payload, "history")` 为准，显式 `history:null` 与对象一样可在 15 分钟窗口和时钟回拨护栏内省略；有 ordinary delta baseline 时仍按 JS 不使用 omission。上传状态边界也修正为普通 ingest 失败或 ack 无效只清 acknowledged history/delta baseline，不再清 fixed-range key/revision/baseline；identity 变化才清全部。compact ingest 已移植：ordinary ingest 记基线后，daily fixed-range key 已确认或本次 committed，且 ack 未声明 `historyCalendarRetained`、结果确因预算省略 `dailyTotals` 时，用本地完整 history 生成 compact 目标，复用 `statsPatch` 以 ordinary upload revision 为 `baseRevision` POST `/api/ingest/compact`；请求带 fixed-range 协商头、不带 upload baseline 头，超过 2MiB 不发，非 2xx drain 后静默留待下次，异常只记录 `compact ingest deferred`，成功响应替换原 ingest 响应且不回写 ordinary/fixed-range baseline。上传与 fixed-range 序列化统一走 `jssemantics::stringify`，使字节数、指纹和 wire body 遵循 V8 JSON.stringify 数字/键序语义。确定性测试覆盖 revision 指纹（含 `1.0` 整数化）、对象与显式 null omission、ack 状态隔离、daily fixed-range 未就绪不触发 compact、409 后下一 tick 以新 ordinary baseline 重试；真实 Rust hub + passive proxy 集成证明 full ingest→fixed-range publish→compact 的真实接受顺序、patch/header wire shape、ordinary delta baseline 不串、stats 中 `activeDaysComplete` 恢复以及下次 `historyCalendarRetained` 后不再 compact。原 full→delta fixed-range 集成测试同步回归通过；`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、完整 `cargo test`（含集成测试）均已通过。title sync 仍未移植，fixed-range key 继续按 JS 使用 title generation 的 JSON null 位；provider metadata、limits runtime、hub/worker、真实 Cursor 登录/网络/SQLite account、session activity scheduler 仍不在本切片内，serde 非截断 JSON 语法错误措辞仍非 V8 精确文本。
- 2026-11-29 nativeRanges/dailySessionPeriods correctness 收尾切片：headless enablement 已按 ADR-014 明确——Rust 以内部常量启用 daily session sync，不新增 CLI/env；这是相对现行 JS headless 的受控差异，依据是上游只把 daily rollout 写到 Electron producers、没有 headless 排除契约，而 Hub 端本来按 ack 协商能力。fixed-range 上传补齐 `uploadFixedRangeVersion` 语义：daily 未 committed（400/409/413、staged batch 被拒、404/405、页面数超限或单行编码 RangeError、200 但 staged 未完成）后，用删除 `dailySessionPeriods` 的 legacy record、空 baseline、逐页 JSON、无 batch/indexDelta 再尝试；legacy 成功只更新 baseline，不确认 daily key，下一 tick 会重新尝试 daily。key 现在按 JS 包含 title generation 的 JSON null 位与 daily 格式位；`fixedRangeRevision` 只有属性缺席时才不参与确认，显式 null 不再误判为缺席，且无 delta baseline 时不用 revision 跳过上传。确定性测试新增 warm scan 复用 persisted `dailySessionPastDays`（昨日保留 closed-day `lastUsedAt`、Today 用 live scan）、缺第 30 个边界日只禁 daily 不毁 legacy nativeRanges、缺最近 29 日任一日同时禁 nativeRanges、malformed daily period/sessions coverage 删除、ordinary ingest 继续剥离 `dailySessionPeriods`、daily/legacy index 与 page row 顺序、65 页与 oversized row 编码失败候选，以及 mock Hub 证明 daily 413 后 legacy 被接受、下次恢复 daily ack 且第三次确认后不重传；真实 Rust hub 的 full→delta 集成测试仍通过；`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、完整 `cargo test`（含集成测试）均已通过。metadata 边界已重新核对：Rust 目前只折叠 tokscale scan 自带 sessions/workspaces metadata；JS 的 `localSessionMetadataDeps` 依赖各 provider transcript/IDE metadata resolver、`t3/sessionMetadata`/`t3/sessionIdentity`、catalog title/project provenance、`scanTitleClears` 与 `revokedT3ThreadKeys` 生命周期。这些 resolver 尚未移植，因此 `revoke_t3_session_links`/identity propagation 只能处理 scan row 已有字段，空 metadata cache 下 revocation 不会触发；不做 speculative fallback，后续必须先移植 provider/title metadata 管线。仍未关闭：hub/worker、真实 Cursor 登录/网络/SQLite account、limits runtime、title sync、session activity scheduler；serde 非截断 JSON 语法错误措辞仍非 V8 精确文本。

- 2026-11-29 Session day archive/native ranges/daily pages 投影切片：`apply_session_day_archive` 已对齐 JS `applySessionDayArchive` 的核心合约——activeClients/canonical、dayCandidates 单日优化、跨日行合并、live 行优先、observedAt tie-break、identity/project 装饰、superseded/split replay 与 malformed window 忽略。`sessionarchiveruntime` 现在按 `usageTransform.js` 顺序应用 session period archive→native range day archive，并在项目 rollup 前执行 `dailySessionsCoverSummary`：daily rows 必须精确重建 Today/Month/native ranges（session 键集合、token 严格相等、cost 5e-7 容差），否则删除 `dailySessionPeriods`；通过时逐日重建 projects。collector full scan 改为扫描额外月末边界日（30 个过去日），`nativeRangeDays` 仍为 capture-only；dailySessionPeriods 键序为昨日向更早 30 日后接 Today，持久化 anchor 的 `dailySessionPastDays` 供 warm scan 使用，缺失/畸形日或 allTimeSince 超出最旧日时按 JS 不发布。Cursor cache day windows 同步包含该边界日。fixed-range 上传按 hub `dailySessionRanges` ack 选择 daily/legacy record，上传 key 纳入格式位，并实现 daily batch envelope（firstPage/baseRevision/unchanged page number 压缩）；普通 ingest 仍剥离 `nativeRanges/nativeRangeDays/dailySessionPeriods`。集成测试改按 daily=1 读取原生页。仍未关闭：hub/worker、真实 Cursor 登录/网络/SQLite account、limits runtime、title sync、session activity scheduler；daily metadata cache/t3 revocation 目前只有无缓存时的结构接线，完整 provider metadata resolver 未移植；serde 非截断 JSON 语法错误措辞仍非 V8 精确文本。

- 2026-11-29 Daily history archive 收尾与 collector 接线证明切片：`ArchivePath` 明确区分 derived shared-data path 与显式 path；timezone calendar 文件缺失时仅 derived path 允许一次性读取 legacy `daily-history-archive.json`，显式 path 永不回退，legacy 文件只导入不改写或删除；`clearDailyHistoryArchive` 对齐 JS（显式 path 只删自身，derived path 同时尝试 legacy 与 calendar 文件，ENOENT 忽略并返回是否有删除）。`validate_archive` 增加递归 scope/嵌套 `activeCalendar`、非法 day-key since、非法 timezone/selectedCalendars 精确拒绝测试；`json_deep_equal` 改为 JS number 语义（`1` 与 `1.0` 相等、`+0`/`-0` 不相等），避免 serde_json 内部整数/浮点表示错误触发或抑制写入；observation 键排序改 UTF-16 代码单元序，累计器从 `.sum::<f64>()` 改为 `fold(0.0, +)`，消除空迭代 `-0.0` 风险。collector 内部测试时钟现在可注入固定 UTC calendar/todayKey（生产默认仍走系统时区），新增 fake-tokscale 收集层端到端测试：同 graph 两 tick 只写一次、graph 变化才第二次写（按路径写计数探针）；376 个活跃日输出 capDays=370 但 archive 保留全部 376 天且 monthly/totalTokens 反映全量；graph scan 失败保留 archive rows 且 `activeDaysComplete=false`、恢复后回到 true 且 unchanged graph 不写；2026-08-05 live 645957554 对较低 graph/live 读数保持单调最大值并完成 transform→capture 接线；dry-run once 收集路径不产生 `daily-history-calendars.json`/`daily-history-archive.json`。continuous tick 用线程隔离事件探针断言 `transform-summary → capture-transformed-daily-live → post-summary`；once 路径有源码顺序回归测试。已补核心用例：首批 selectedCalendars ownership 不被后续 calendar 改写、未来日期删除/超窗保留、Cursor Auto 继承、antigravity-cli canonicalize、reasoning output 不重复计数、图间同日行合并与 contribution 精确键形、numeric equality、clear 语义。仍未关闭：hub/worker、真实 Cursor 登录/网络/SQLite account、limits runtime、title sync、session activity scheduler；serde 非截断 JSON 语法错误措辞仍非 V8 精确文本。

- 2026-11-28 Daily history archive 与 collector 接线切片：`rust/agent/src/dailyhistoryarchive.rs` 移植 `src/shared/dailyHistoryArchive.js` 全量核心——observation 归一化（token component clamp/round、unclassified 推导、`??`/`||` nullish/falsy 链）、pre-split client fold（omp 折入 pi，`CLIENT_IDENTITY_GENERATION=2` 且 legacy day 永不提升）、normalize/read/write/clear、timezone calendar scope（`captureCalendar`/since 迁移/selectedCalendars 首现序）、`periodLiveDay` 的 client×model 记账与 unknown 补齐、`liveDayIsGreater`（tokens→component 质量→cost 不等即替换）、`withReconciledGraphCosts`（revisionChanged/reprice/cursor 正价规则、raw cost 复制）、`graphFromDailyHistoryArchive` 含 timezone 递归合并、retain 的 read→capture→仅变化时重读 rebase→写入、`WriteEnabled` lazy re-check。字节级写入语义：`writeJsonAtomic` 对齐 `JSON.stringify(value,null,2)+"\n"`（插入键序、ECMAScript 数字格式、`.tmp` 追加命名）、写入边界再 normalize、archive 顶层键序固定为 version/days/pricingRevision/activeCalendar/selectedCalendars/liveDays/calendars、错误文本前缀精确 `Could not parse JSON in {path}: `（空文件 `archive is empty`、截断输入映射 V8 `Unexpected end of JSON input`，其余语法错误暂用 serde 措辞——已记录偏差）。collector 接线修正若干真实 bug：`activeDaysComplete` 改为 normalize 后显式 post-set（JS `normalizeHistory` 不读 `complete` 选项）；native scan 失败时 cursor graph 不再混入（JS `options.cursorGraph && !failureCode`）；archive 失败 fallback 只在 scan 本身成功时保留 rows 且 `activeDaysComplete=false`，scan 失败则无 history；graph capture 不再回写 in-memory liveDays overlay（只有 post-transform live capture 更新）；liveDays 提取按 `(retained.calendars?.[tz] || retained).liveDays || {}`——calendar scope 存在即胜出，即使无 liveDays 键；`write_enabled = full_scan || include_history`（rollover 已强制 include_history，第三析取冗余）；pricing/source 输入失效同时清空 `daily_history_live_days`。tickLocalView 结论：Rust 无 Dots/codex local lane，`codexLocalSessionKeys` 只是 session archive capture 侧的去重标记而非 live 数据源，因此 `visibleSummary.today` 本身就是设备的完整 today，post-transform capture 是精确而非近似；session archive replay 出的用量本就该计入 archive。测试：13 个 dailyhistoryarchive 单测（写抑制 only-on-change 计数探针、rebase 不覆盖外部写入、writeEnabled lazy 闸、损坏文件精确错误前缀、pre-split fold 不双计/post-split generation 保持分离、equal live snapshot revision re-stamp、reprice 换价、rollover 单调最大值、write-disabled 纯内存路径、序列化器字节对照）加既有 266 个 lib 测试全绿。未关闭项：collector 级 fake-tokscale 接线测试（capDays 超窗输出、monthly/total 全量反映、恢复后 complete=true）尚未移植；`observationsFromGraphs` 图间同日行合并顺序、`selectedCalendars` 迁移首批、`validate` 递归 scope 的极端畸形输入、graph 失败时 archive 超窗行为仅有构造级覆盖；daily archive enablement 目前绑定 `session_usage_archive_enabled`，JS 侧独立开关语义未核。

- 2026-11-28 Session usage archive SQLite store 与 agent/collector 接线切片：新增已授权依赖 `rusqlite 0.41.1`（`default-features=false` + `bundled`），`rust/agent/src/sessionarchivestore.rs` 移植原版 `metadata`/`sessions` schema、`sessions_revision_idx(revision, session_key)`、schema-version 1、WAL→FULL sync→busy timeout→migration→NORMAL sync 初始化顺序，以及 legacy JSON 在 `BEGIN IMMEDIATE` 内的一次性 migration、migrated 标记后遗留 JSON 不再处理、commit 成功后才删除 legacy、失败保留可重试的分支。capture 按 stored revision 追赶其他 writer、先无-device prune 再 device capture、只给物化 rows 分配同一全局 revision、changedKeys 不落回剪掉的 key、失败 rollback 并要求下一次 capture reload；snapshot 支持 strict read-only legacy/db fallback，revision replay 的 malformed/pruned row 是 tombstone，full scan 坏 row 跳过；`close`/`release` 即使 close 出错也清空内存身份。`sessionarchiveruntime.rs` 接入 `--sessionArchive`/`TOKEN_MONITOR_SESSION_USAGE_ARCHIVE_ENABLED`：dry-run 不创建或修改 SQLite，首次 capture 前用 read-only snapshot fallback，非 dry-run capture error 使该 tick 失败；严格保持 capture → archive canonical/apply → project rollups，输出前摘除 `sessionUsageArchiveFullScan` 与 capture-only `nativeRangeDays`，once 与 continuous shutdown 都关闭 store。collector 现在在 full scan 时发射 `sessionUsageArchiveFullScan: true` 且只在完整 native-range window reports 存在时发射各 day 仅含 sessions 的 `nativeRangeDays`；warm/watch scan 发射 false 且不发射 day 输入，upload wire 继续剥离两个本地字段。新增/扩展 deterministic 测试覆盖真实临时 SQLite schema/index/round-trip、空与非空 migration、malformed legacy、legacy version 严格性、revision 推进/多 writer rebase/prune frontier、增量 tombstone、read-only snapshot 无副作用、migration/capture commit 失败后 reload 与重试、clear 可用、Cursor usageEvents 已链接行提交后不重查、runtime dry/non-dry/disabled 生命周期、collector 标记与 wire 剥离。边界：`applySessionDayArchive` 的 nativeRanges 投影、daily history archive、hub/worker 侧、真实 Cursor 登录/网络/SQLite account 操作仍不在本切片；collector parity 仍未关闭。

- 2026-11-28 Session usage archive 纯函数核心切片：`rust/agent/src/archivehelpers.rs` 移植 archive helper 所需子集（本地 day/month、日期 fallback、`numberValue`、`archivedSessionInput`、JSON round-trip、`isDeepStrictEqual` 对应的严格深比较、period/targetPeriod/hasSummaryPeriod）；`rust/agent/src/sessionarchive.rs` 移植 normalize/canonical/prune/update/capture/apply 与 `captureSessionDays`。实现覆盖 canonical alias 合并、30 个本地日的保留窗口、stale pruning frontier、严格 full-scan 判定、watch zero 确认、`codexLocalSessionKeys`、per-period `capturedAt` 防回退、显式 zero 选择但 replay 不加账、`liveActivity`/`waitingForInput` 不持久化、day capture/delete、period 不凭空创建、merged Pi 延后 replay、supersededBy/fork-parent fallback、token component 与 `modelUnclassifiedTokens` 账目、Cursor legacy link 只在未链接行存在时读取且链接后永不重查、Pi→OMP pre-split reconciliation。新增 19 个 deterministic Rust 单测（含 archive helper 测试；固定本地 civil 时间、真实临时 OMP transcript、计数式 Cursor snapshot reader），未做真实 Cursor 登录、网络或 SQLite account 操作，未新增依赖。边界：SQLite store/migration/revision、legacy JSON migration、post path/collector 接线、`nativeRangeDays`/`sessionUsageArchiveFullScan` collector 标记、projects rollup 顺序与 `applySessionDayArchive` 的 nativeRanges 投影仍属后续切片，不宣称 collector parity。

- 2026-11-28 Session archive 前置 Cursor/Proma/OMP helper 切片：`rust/agent/src/cursorusageevents.rs` 移植 tokscale Cursor JSON cache index——cache root 只跟随 `TOKSCALE_CONFIG_DIR`、live/archive 文件名规则、live 文件 account 归因与 archive 文件无 account fallback、毫秒/UTC-day fallback session、token 截断求和、文件 signature cache，以及 Cursor lifecycle busy 时保留上次完整 index；`cursorsessionguard.rs` 移植 legacy event id 的大小写不敏感正则、CSV 时间戳固定 UTC/毫秒截断、逐 period 最大 rounding tokens lookup 与恰好一个 `(time,totalTokens)` match 才可 supersede 的语义；`promasessionguard.rs` 移植 fork-era `<stem>@<12 lowercase hex>` 判定；`ompreconciliation.rs` 移植 OMP timestamped/task-named transcript 查找、首 64KiB/最多 8 个非空行 session header、parent id/path 引用解析与 path 必须留在 OMP sessions root 内的约束。新增 15 个 deterministic Rust 单测；Cursor lifecycle busy 用真实 `CursorLifecycle` + oneshot gate 验证，不依赖 sleep 宽度；未做真实 Cursor 登录、网络或 SQLite account 操作，未新增依赖。边界：这些 helper 尚未接入 session archive capture/apply 或 post 路径；session archive 纯函数核心、SQLite store/migration/revision、`nativeRangeDays`/`sessionUsageArchiveFullScan` collector 标记、capture→apply→projects rollup 顺序、dry-run read-only snapshot 与真实 auth/account lifecycle 仍未关闭，不宣称 Cursor collector parity。

- 2026-11-28 Cursor startup trust/restart adoption 集成切片：continuous 启动现在按 JS `collectorAnchorTrust` 验证并装载 warm anchor——date/calendar、today/month/allTime、非扁平 `catalogProjects`、Cursor auto-model version 与 pricing/source fingerprint 一体不匹配则整体拒绝；`fullScanAt` 无法解析或在未来只让 full-scan cadence 从 0 开始，不否定 period reuse；`todayPartitions` 按 JS 恢复为 `null`，首个 anchored all-client warm tick 用一次 fresh today scan 重建完整 partitions，`nativePastRanges` 可随 anchor 复用；once/dry-run 不读取持久化 anchor，启动 clients 先经 headless seed 再参与 fingerprint。新增 `CursorIntegrationState` 作为 lane callback、tick worker、actor 与 input invalidation 共享状态：`None` 对应 JS `publishedCursorRevision=-1`，另存 trusted snapshot key 与 restart-read barrier。tick Cursor pre-scan 顺序已对齐为 context fence → restart read barrier（失败吞掉）→ 非阻塞 lane refresh → published revision fence；首轮 scan/post 固定使用 lane refresh 排队前捕获的 snapshot，避免 Rust 并发 lane 抢先发布后产生 JS 不可能出现的 snapshot。为匹配 JS 事件循环中 onChange 先于 promise continuation 的可观察顺序，lane 完整 read 现在先执行 publication callback 再唤醒 context waiter，避免 tokio oneshot 跨线程抢先恢复 tick、绕过 adoption。restart read 不再有一次性布尔，失败后 revision 0 仍 unpublished，下一 tick 自然重试；read 期间所有 onChange 通知都被 barrier 抑制，unchanged cache 且 key 命中时 adoption 直接把 revision 置为已发布并抑制 full-upgrade，startup sync 仍由后续 ordinary lane refresh 启动。任何成功 post 都无条件发布该次 scan 使用的 snapshot revision，包括 targeted 非 Cursor tick 与 revision 0；pricing/source/timezone invalidation 同时清 usage anchor 与共享 trusted key，full-scan anchor commit 再原子替换二者。验证：deterministic lane/pre-scan 单测覆盖 matching adoption、mismatch unpublished、失败后下一 prepare 重试、barrier 全抑制、startup sync 仍启动；dry-run `execute_tick` 回归证明 matching restart cache 下首个 warm tick 保持 today-only；collect 单测覆盖 warm anchor 装载/拒绝矩阵、无效 captured-at、invalidation 清共享 key、null partitions 重建。边界：仍不宣称 Cursor collector parity；refreshClient/manual force 控制面、Cursor usageEvents legacy session index、真实 auth/account lifecycle、Electron 专属控制面，以及真实 Cursor 登录/网络/SQLite account 操作仍未关闭。

- 2026-11-28 Cursor usageSource lane 事件生命周期切片：`rust/agent/src/cursorusagesource.rs` 已从单一布尔 sync 结果改成 `NotAttempted/Completed/Cancelled` outcome，并按 JS lane 重建内部状态机：所有完整 offline read 都进入 Cursor lifecycle FIFO；排队 wait 可取消、已开始 read/import 不因 abort 提前丢弃 close barrier；context 变化 abort 旧 iteration 但下一次 read 等其 close；snapshot 只在完整 read 后不可变发布，read 失败保留旧 snapshot/context 并把 lane 标为未 initialized 以供 retry；`readCache` 总要求 exact context 的新完整 read，`ensureContext` 只在已发布 context 不同时等待，superseded/stopped/parent-abort waiter 均 reject 且不启动新 cache work。force/source/ordinary 请求折叠为串行后续 sync，不重叠；failure callback 按“实际消费事件的 attempt”转移、合并与清理，attempted sync 非取消失败由真实 sync wrapper fan-out，source 因 throttle 未 attempt 会 restore，cancellation/abort 不触发 failure restore；source floor 用执行时动态求值，较晚 idle cadence 不覆盖较短 source floor。offline-ready 与 network-idle 分离，ready 后 0..8 个 `yield_now` 发起的 sync 不被 finishing read 吞掉；unchanged snapshot 仍发布 `changed=false` 健康事件，`graphFailed` 会触发完整重读，行序/`processingTimeMs`/graph `generatedAt`/clients 行序噪声不参与 revision，native-range days 参与 revision 与 restart key。continuous tick 接线改成每次执行按 force/source/acknowledged selection 构造 lane plan 与 per-tick restore callback，不再使用构造级全局 restore。验证：26 个 deterministic `tokio` lane 单测（oneshot/gate/atomic/yield，无 sleep 宽度）、snapshot invalidation matrix、lane-plan restore wiring 测试；完整 `cargo test`、`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings` 通过。边界：本切片只关闭 lane 内部状态机及最小 tick 接线，不宣称 collector integration parity；warm-anchor startup trust、`publishedCursorRevision=-1` restart adoption、restart read 与 runTick pre-scan refresh/fence 的完整集成、refreshClient/manual force、Cursor usageEvents legacy session index、真实 auth/account lifecycle，以及真实 Cursor 登录/网络/SQLite account 操作仍未关闭。

- 2026-11-28 history/rollover 执行时语义切片：`includeHistory` 已从 interval fire 移到每次 scan 真正执行入口；interval 分支只决定 full/today-only scope、target 与 sync selection，不再提前冻结或消耗 history 决策。`HistoryExecutionState` 把 runtime pricing/source revision 作为独立 collector 状态保存：输入变化第一次被某个执行发现时先清 usage anchor 与 Cursor restart trusted key、重置 `lastHistoryAt`、更新 runtime revision，再判断 local rollover；因此 invalidation 与跨日同时发生时不算 rollover，但该执行仍因输入失效强制 history，且同一变化即使 scan 失败也不会被后续 tick 反复当成新变化。`includeHistory` 为真立即用执行时 `collected_ms` 推进 `lastHistoryAt`，scan/graph/post 失败均不回滚。rollover pending 现在只在实际 include history 的执行后 settle：graph scan 成功或一次性 retry marker 清 pending，普通 watch/cursor tick 不再仅因 pending 附带 history，retry 仍单发且折叠 marker 按 OR 保留。input replay 上移到 tick worker 执行循环：sentinel 不发布混合结果，replay 作为新的 full+history 执行重新计算 revision/rollover/history，整条 coalesced 链至多一次的预算不变。watch anchor 缺失或日期/calendar 过期不再经 sentinel fallback，而是在同一次 collection 执行内直接升级 full scan，不为 fallback 重新 plan。新增显式 `now` 纯调度单测（folded interval 执行时重算、失败后 `lastHistoryAt` 不回滚、invalidation 只当次且优先于 rollover）与 collect 级旧 anchor rollover 验收（fake tokscale `contributions` graph，同次执行升级 full 且发布 normalized history）；既有 `tickschedule`、`tests/watch_rearm.rs`、`tests/fixedrange_hub.rs` 均未扩大且通过。边界：本切片只把 Cursor unpublished snapshot 接入现有 shell 的 force-full/history 路径，不宣称 Cursor lane 完整 parity；lane 的启动信任、restart read、context generation、pre-scan refresh/fence 与事件生命周期仍需专门对照切片。WSL/live history archive、session metadata fallback 与 Electron 控制面仍不属于本切片。

- 2026-11-28 tick pending/coalescing actor 切片：`run_continuous` 已改成响应式事件 actor + 串行 tick worker。scan 在飞期间 watch/debounce/interval/source-sync/cursor 输入仍会进入 actor；interval、cursor、rollover、source catch-up 请求按 JS `runTick` 矩阵折叠成一次 `coalesced` 重放（force/history/rollover OR、force/source self-sync 并集、todayOnly AND、target scope 只扩大、activity revision 取最大），watch debounce 到期则按原版 re-arm、不折叠进在飞 tick。watch ceiling 改用进程单调钟，mid-tick fire 会清掉 ceiling，保证 tick 时间不计入 maxWait；full scan 不再吞掉 watch pending 集合。pricing/source 混合结果仍永不发布，full+history input replay 至多一次，且 replay 预算覆盖 initiating tick 与整条 coalesced 链。source-sync 独立 catch-up deadline 遇 busy 也按 debounce/retry 重排，不扩大当前扫描 scope。新增 `tickschedule` 纯状态机单测与 `tests/watch_rearm.rs` 跨进程验收：fake tokscale 阻塞首轮 full scan、受控写入在 tick 中稳定后，下一次 today-only scan 在 full scan 结束后按已 re-arm 的 debounce 快速启动；若 actor 只在 scan 后处理 watcher 输入，会晚一个完整 stability+debounce 周期。边界：Electron manual refresh 控制面仍不属于 headless；`forceSelfSync` 合并语义已建模但 headless 当前没有产生 force 请求的入口。当时遗留的 interval history fire-time plan 已由上方 history/rollover 执行时语义切片关闭。

- 2026-11-28 fixed-range 跨二进制验收切片：`rust/agent/tests/fixedrange_hub.rs` 启动真实 rust/app server 二进制与真实 token-monitor-agent 二进制（continuous、隔离 HOME、受控 fake tokscale 提供扫描输入，仅外部扫描器是 fake，hub 与 agent wire 路径全真），中间夹测试内嵌 TCP 被动记录代理取证。验收面：ingest ack 协商 fixed-range capability → 首轮完整 page 发布 complete:true → GET /api/fixed-ranges 按 revision 读回 index/page → 扫描输入变化触发第二轮 revision，delta/indexDelta/batch 被真实 Hub 接受 → GET /api/stats 的 fixedRangeRevisions 指向新 revision、读回行携带新 usage。本切片修复两个真实 bug：(1) agent 用 `毫秒-计数器` 生成 fixed-range revision，hub 校验 `^[a-f0-9-]{16,64}$`（JS 原版用 randomUUID），早期 revision 仅 15 字符必被 400——已改 uuid v4（getrandom crate，与 hub 同源）；(2) `propagate_today_projects` 为绕借用检查在 session×period 双重循环内整周期深克隆，会话数大时 O(n²) 空转——已改为循环前一次性预计算 usage 键集（突变 pass 不写 totalTokens/不增删会话键，与 JS 原地读等价，已对照 collector.js:855 核实）。另记：debug 构建下 usage-rs normalize/merge 的 serde_json Value 克隆成本随会话数超线性增长（sample 实证热点在 normalize_period_inner 深克隆），跨二进制夹具用 40 个长 sessionId 会话构造多页负载规避；大会话量下 hub ingest 持锁处理同样偏慢，若成真实瓶颈需专门性能切片，release 构建影响未评估。跨二进制验收还暴露一个测试设计约束（产品行为，非 bug）：hub 的 GET /api/fixed-ranges 只在 snapshot observedAt 与设备最新 ingest 的 updatedAt 严格相等时返回快照，每次 ingest 都会使旧快照短暂失效直至本轮 fixed-range 重新发布完成——读取内容证据必须在 agent 存活期间用重试环路采集一致性三元组（index+page+stats），不能在 agent 终止后读（观测过期后 404 不可逆）。本切片顺手修复 toolchain 1.100 新 lint 导致的 clippy 基线失败（let-chain 折叠、if_same_then_else 合并——已核对 JS 原版两分支同体、too_many_arguments allow）。

- 2026-11-28 native-range 切片：Rust headless full scan 已读取 29 个过去日 window，合并 Cursor snapshot day periods，生成并在同日 watch tick 复用 `nativePastRanges`，summary 产出 `nativeRanges/nativeRangeWindows`；普通 ingest 仍按原版剔除这些大字段。agent 已接 fixed-range 分页上传，包括 legacy ranges 的 row delta、index delta、batch 与 baseline 拒绝后的全量重发；dailySessionSyncEnabled 无 headless CLI/env 入口，daily-session 不属于当前 headless parity 面。失败只延迟重试、不使已成功 ingest 失败。session metadata catalog/T3 输入仍不完整，WSL/Codex Dots 参与 suppression 的输入仍待接。pricing/source revision 变化会使 watch anchor 失效，扫描期间变化会丢弃混合结果并重放一次 full+history。

- **移植完成**。`rust/app/target/release/server` 是纯 Rust 产品二进制(前门/原版代理已拆),字节级替代 `node src/hub/server.js`。终验:`app replay` 398/398 fallback 0.0%;`node rust/verify-sse.mjs` 142/142;`cargo test` 11/11(含 8 个启动/关闭集成测试);clippy -D warnings 干净。
- **replay 调用方式(lift 后已变)**:二进制与 node 原版一样不读 plain `PORT` env(只读 `TOKEN_MONITOR_PORT`),harness 的 `{port}` 必须进 argv:`rust-anything app replay --build "rust/app/target/release/server --port {port}"`(`--secret fixture --dataFile devices.json` 由 rust-anything.json 的 http.args 自动追加)。
- 二进制:macOS arm64 6,859,872 字节(strip 后,ADR-011),动态依赖仅 libSystem/libiconv;无 node 的 PATH 下 smoke 通过。
- 三平台(ADR-012):linux x86_64 交叉构建成功且 qemu 容器 runtime smoke 通过;windows x86_64-gnu 交叉链接成功、导入表无 libnode.dll(未做运行时验证)。命令序列见文末"跨平台构建"。
- 单元状态:23/23 全部 done/n/a,权威清单见 MAP.md。
- **agent Rust 化已开工**:wave 0/1 与 collector 若干纯切片已过 gate;权威清单见 AGENTMAP.md。collector 已拆成 collectorcore/collectorclock/collectorstatus/collectoractivity 等 napi 单元;FS、process.cwd、sourceChecks、pricing/config fingerprint、watch/openWatch、tokscale 子进程与状态机均属 shell。低覆盖率若来自 collector/usage/history 依赖闭包稀释,按 intentional slice 解释。
  `rust/agent` shell 已起步:CLI/env 配置、共享数据目录/pid、seeded-client-splits marker、tokscale binary 解析与 JSON 子进程/窗口扫描参数基础;尚不支持 capability retry、cursor lifecycle、session metadata、WSL、history、limits 或真实投递。`--once --dry-run --clients claude` 已实证可跑 window scan 并输出 today/month/allTime 标准 period(2026-11-28 smoke: month=40024746, allTime=335317076);该路径明确是 raw usage 竖切,不是 collector parity。`--once --hub ...` 也已端到端验证:agent 扫描 claude、剥离 allTime sessions/本地字段/session text、POST 到隔离 Rust hub,hub stats 返回 month/allTime tokens 与 month sessions。HTTP 客户端采用 reqwest+rustls;完整 syncPayload 尺寸收缩、history reconcile、delta ACK 与 fixed-range 上传仍未实现。扫描层已补 workspace group-by fallback、按 binary identity 缓存的 window support 判定,以及 today/month/allTime 三次串行扫描 fallback;未知 client 的 --help capability probe 仍未实现。dry-run continuous 已对齐原版 deliver 合同：打印 summary JSON，不 POST、不写 pid/archive marker。原版 headless agent 强制 `sessionActivityPolling: false`，session activity watch sources/scheduler 是 widget runtime 面，不列入当前 Rust headless 移植。常驻模式已接入 watcher runtime:启动后立即全量采集/上传并保留 interval anchor scan；full tick（含 anchor 缺失导致的 watch full fallback）后按 directory key 重算并替换 watch roots，运行中新出现的 client 数据目录会加入 watcher，空 root key 不重复打日志；notify 的 MaxFilesWatch 与 POSIX ENOSPC/EMFILE/ENFILE 会触发 sticky 2s polling fallback，仍受显式 polling forbid 与 20000 entry limit 约束。native/polling watch 事件经 union ignore、写稳定、per-client attribution 与 SQLite SHM self-write 过滤进入 debounce/maxWait scheduler，触发 today-only exact-delta scan 并上传；Antigravity source-sync queue 按 10 秒 floor 做 catch-up。隔离 Claude smoke 已实证运行中创建 `.claude/projects` 后 watcher 会重建，文件写入会触发 watch tick，SIGTERM 可停止并清理 pid；watcher host 进程隔离已接入（同二进制 worker、ready handshake、exit confirmation replacement barrier 与 in-process fallback）；Cursor lifecycle/snapshot lane 已接入普通 tick 与 source-event runtime，pricing fingerprint 已复刻原版并纳入 context/anchor 失效；publication revision/full+history 升级、source-event lane refresh 与 context fence 已对齐。account identity/desktop discovery 与 manual force 属 Electron 控制面，不是 headless agent 缺口；native-range days 消费链已接；interval 在有效 anchor 且未到 1 小时 cadence 时使用 all-client today-only，full scan 至少每小时 reconciliation。local-day rollover 会在收集层强制 history（包括先于 interval 发生的 watch tick），首次 graph 失败 60 秒后做一次 today-only retry。完整 tick coalescing 仍未完成。History 基础竖切已实现并实证:`tokscale graph` 经 parseGraphResult/normalizeHistory 进入 summary,Claude smoke 得 8 个 active days、totalTokens=335317076,与直接 graph 输出一致;daily archive retention、cursor/codex graph merge 仍未实现。tokscale sidecar session/workspace metadata 已接入 extraction:workspace path 经 live git worktree 解析+project-roots cache 形成 project identity,session first/last active/title/parent 折叠到 rows,再按原版 applyProjectRollups 生成 projects;Claude smoke 中 month sessions 已有 projectId/projectLabel/start/end。provider 私有 transcript resolver 仍未实现。project root resolver 已修正 tri-state:`.git` 不存在是 unknown 而不是确认普通目录,deleted worktree 可读 project-roots.json 记忆;无 gitdir pointer/`.git` 目录仍按自身项目处理。host metadata 已补 deviceKind/osName/osVersion/agentVersion(版本由 package.json 经 build.rs 注入);`.env` 的单二进制语义明确为 cwd 向上查找,未命中时只检查可执行文件同目录,不覆盖已有 env,已用空 TOKEN_MONITOR_CLIENTS smoke 验证。Windows registry OS 细节仍是 shell 缺口。上传 wire 已接入 budget-aware syncPayload 子集:syncLimits skeleton、allTime sessions 排除、Reasonix synthetic session 过滤、today/month projects 删除、History 30 天 component 窗口、dailyTotals/modelThroughput/history components/allTime projects 降级、month/today session 二分裁剪与 413 legacy retry;基础 fixture、全量 month omission fixture、部分 month session retention fixture均与 Node syncPayload deepStrictEqual。fixed-range/title paging 仍未实现。ordered SyncUploader 已跨常驻 tick 保留绑定、History ACK 与 upload delta baseline:请求带 x-token-monitor-upload=1,小变更优先 POST /api/ingest/delta,400/404/405/409/413 时清空 baseline 并回退一次全量;mock server 验证第二请求路径和 JSON Pointer patch,无 upload ACK 场景验证 history presence [true,false]。fixed-range/compact ingest 因当前 Rust summary 尚无 nativeRanges/dailySessionPeriods 而未接入。常驻 runtime 已处理 SIGINT/SIGTERM/SIGHUP,信号可中断进行中的 tick,tokscale child 因 kill_on_drop 随 future 取消终止;TERM smoke 验证 agent.pid 清理。缺少 TOKEN_MONITOR_SECRET 的启动 warning 已对齐。常驻 runtime 已接入 History interval:首次必跑,默认/规范化 5/10/15/30/60 分钟间隔,跨本地日期 force;includeHistory 与 historyAvailable 已分开,禁用 history 时 wire 为 null,wslStatus 非 Windows 为 null。pricing/source fingerprint 已接入 anchor 失效与一次性 scan-input replay（full/watch 均升级 full+history 并重 fence Cursor context）；source replay 目前覆盖 Catpaw sources 与 Antigravity ACP paths 的最终一致性检查。`--limitProviders`/`TOKEN_MONITOR_LIMIT_PROVIDERS` 已按原版解析并进入 startup 文本,但 limits runtime 仍未实现。扫描侧已对齐 --offline 定价模式、window 前三个报告的 entries 校验、失败 capability probe 缓存;上传禁用 redirect。 client source stat-only probing 已接入 agent:root 表覆盖静态/动态 provider 枚举(含 Senpi JSONC/session header 拓扑),受控空 HOME 下 44 个非 Senpi client 与 Node clientSourceRoots 0 差异,Senpi/动态 Hermes/Antigravity ACP/Catpaw/MCode/Prime fixture 也一致;workspaceStorage chatSessions、exact file、重复 id OR 均有回归。summary 已带 clientStatus/clientHealth;health fixture 与 Node deriveClientHealth deepStrictEqual,runtime 跨 tick 合并 lastActivityDays。Antigravity 普通 tick self-sync 已接入:存在 `.gemini/antigravity*` 数据时先按 5 分钟 cadence 执行 `tokscale antigravity sync`,timeout 采用 SIGTERM 2 秒宽限后 SIGKILL 再等 close;成功后 health collection 为 ok 并带 attempt/success 时间,非零退出按 process-exit/exitCode/stderr detail code 上报,timeout 会仅删除归属于该 child 的 sync.lock。受控 fake tokscale smoke 验证成功/失败 wire;5 分钟 cadence、rpc-failed 分类与 owned lock 清理均有回归。watch roots 派生 shell 已接入 clientWatchCandidates/watchClientRootsForClients 语义:Copilot overlap 折叠、Kiro interval-only root 排除、self-sync cache root 排除、Cursor Desktop/Antigravity IDE+CLI+ACP+summary/Reasonix native 外部 roots 与 Senpi config ancestor dirs;受控 fixture 与 Node clientWatchCandidates/watchClientRootsForClients 一致,Copilot/Kiro/Senpi/self-sync/Reasonix 均有回归。attribution roots 派生也已接入:Senpi 使用 exact watch targets,Copilot exporter 与 Antigravity summary DB 由 watch parent 改归因 exact file/WAL,组合 fixture 与 Node watchAttributionRootsForClients 一致并有回归。selfSyncSourceRootsForClients 也已独立派生，供后续 source sync queue 使用。watch ignore matcher 第一片已接:通用 bound/root 外不ignore/root 本身保留/recursiveSourceFiles/directChildOnly 骨架，以及 Claude/Codex/Gemini/Kilo/Cline/DSH/Grok 的简单文件形状规则;空 HOME 下前 19 个 entry 与 Node 完全同序，代表性 corpus 判定一致。第二片已补 Kiro/Senpi/Hermes/OpenClaw/Copilot/Cursor/Antigravity 的纯路径 shape lanes 以及 Kiro CLI/Grok unified log direct lanes;受控 corpus 中 entry 数、entry 顺序和 39 项路径判定与 Node 全一致，并确认 bounded root 跨 binding 重复是原版实际行为。随后又接入 Reasonix/Prime/CommandCode/OpenCode/MiMo/Junie/OpenCodeReview/Goose/CherryStudio/Catpaw/Unsloth/Devin/ZCode/Zed/CodeBuddy lanes；修正 fixture 后 bounded entries 前 31 项与 Node 完全同序，55 项代表路径判定全一致。无 custom scan path 输入面下的 recursive fallback 已接：内建递归根 keep-everything、self-sync cache 排除、Antigravity ACP/CLI 例外；同一 fixture 下 40/40 entry 根序列与 Node 完全一致，fallback 深路径判定一致。Copilot exporter exact-file lane 与 inode alias matcher 已接，`.copilot/otel` 内 exporter 正确不作为外部 exact-file root；`rememberExistingAlias` 启动扫描钩子仍属于 watcher runtime。Claude Desktop transcript lane 已接：dependency tree pruning、`.claude/projects|transcripts` lane、目录链接拒绝、lane-root/JSONL 文件链接保留、缺失 JSONL unlink 信号保留；受控 symlink/missing fixture 的 roots 与 16 项判定均与 Node 一致。headless agent 原版本身没有 customScanPaths 配置入口，因此不为 Rust 发明该 CLI/env；custom fallback 仅作为后续 collector 内部面。event predicate 纯层已接：attribution client matching（含共享 Copilot exporter matcher/rememberExistingAlias）、self-write SQLite shm 过滤、polling env 三态、polling entry count；attribution/sidecar/polling/count 对照矩阵与 Node 全一致。notify watcher filesystem primitive 已接：native macOS/Windows 使用递归 OS watch，polling 与 descriptor-per-dir 后端手动按 ignore policy 注册未剪枝目录；事件标准化、动态目录注册、删除/重命名 unwatch、polling/native smoke 均已验证。watch event scheduler 纯状态机已接：debounce/maxWait、mid-tick re-arm、无 cooldown、target client insertion-order union、失败升级 full scan。source-sync queue 纯层也已接：source event 10 秒 floor、失败回退 5 分钟 cadence、acknowledge/restore 语义；Antigravity sync 现在也有 source-event floor 入口。anchor partition/delta 纯层已接：complete/replace/merge today partitions、target eligibility、usage presence 与 usage-rs applyPeriodDelta 封装。full scan 现在会把 native today/month/allTime 与完整 today partitions 捕获进 CollectionState 作为 watch delta anchor。targeted today-only 收集能力已接：安全时只替换目标 partition，cross-attribution/unattributed/missing-target 风险会重建全量 today，并用 usage-rs applyPeriodDelta 精确推 month/allTime；该能力尚未被 watcher runtime 启用。openWatch 启动边界已接成 watchsetup：确定性 client/root 顺序、polling require/env 三态、20000 entry polling limit、attribution/self-sync roots 与 Copilot exporter 启动 alias 初始化；notify primitive 通过 Tokio unbounded channel 等待异步事件批次。chokidar awaitWriteFinish 状态机已接入主循环：add/change 按 size 每 200ms 检查、500ms 稳定后补发，pending 重复事件不重置，pending add unlink 抑制、pending change unlink 保留。runtime 事件循环已接 attribution、debounce/maxWait、targeted exact delta、Antigravity source-sync catch-up 与 full-tick directory-key root rebuild；watcher host 进程隔离、Cursor exact-dir state.vscdb/WAL source-sync 事件过滤纯层、FIFO lifecycle、tokscale cursor sync subprocess actor 与 snapshot canonical revision/usage-key 纯层、一次完整 offline cache read 与 refresh/read coalescing lane 骨架已接，termination-unconfirmed 诊断属 Electron diagnostic observer 面；WSL 仍未接。
- 语料大文件:`fixedrangesync-rs`/`fixedrangeuploads-rs` 的 `inputs.jsonl`/`cases.jsonl` 以 `.jsonl.gz` 形式入库(合计约 12MB)。fresh clone 后先运行 `rust/corpus.sh extract` 解出裸 JSONL,再跑对应单元 gate;重新录制后用 `rust/corpus.sh pack` 更新压缩语料。裸 JSONL 已 gitignore;`rust/app-cases` 不压缩,app replay 不依赖该步骤。

## 上游补丁与 ADR 更新(2026-11-26 午)

- `crypto.randomUUID` pinning 已提交上游 rust-anything main:`84cc23a`(pin.rs + fuzz.rs 端到端测试 + STATUS.md)。fixedRangeSync gate(4304/4304)依赖此补丁。上游 `library` 套件 `a_c_library_lifts` 在干净 main 上预先失败,与本次改动无关。
- **ADR-010**:Rust 二进制缺失 `--dataFile`/`TOKEN_MONITOR_DATA_FILE` 时启动即失败(fail-fast),不提供 cwd 兜底。接线完成后需移除 hub/mod.rs 脚手架遗留的 `devices.json` cwd 默认。

## 下一步(按优先级)
## 已知保真缺口(2026-11-27 午后审计;当日全部硬化完毕)

- **shell 小型保真缺口——已修复**:DELETE devices persist 失败回滚后外抛 500 internal_error(decodeURIComponent 失败同路径,"URI malformed" 与 node 逐字节一致,已对照实证);startup_cleanup 的 strip/redact/normalize/accepts 失败按原版 uncaught 语义 panic(fail-fast);UUIDv4 换 getrandom crate(跨平台熵源)。残留:V8 token 错误中控制字符消息按推测文案未实证;persist 失败的 fs 错误消息文本是 Rust io 格式而非 node `EISDIR: ... rename 'a' -> 'b'` 格式(仅在 persist 失败场景可观测,状态码/错误码/回滚语义均已一致)。
- **gzip 字节级——已修复,旧实证结论作废**:旧记录"flate2 zlib 后端与 node 逐字节一致仅差第 9 字节"是错的——它只在小负载(单 deflate block 平凡匹配)成立;真实负载上 node 的 Chromium zlib fork(1.3.2.1-motley)与 stock zlib/flate2 各后端全发散。最终方案:vendor node v26.8.2 deps/zlib 源码(build.rs + cc 标量编译,gzshim.c 一次性 gzip),8 种负载语料与 node gzipSync level 1 逐字节全等,端到端 HTTP 实证一致;第 9 字节无需补丁(zutil.h 平台宏天然复现)。语料已补 10 个 gzip 用例(0089-0098:大页压缩/q=0 拒绝/`*` 通配压缩/小响应不压缩),全部存活双 run 稳定性检查,replay 字节级钉死。
- **persist 时序语义——已修复**:queuePersist 防抖语义完整实现(首 deadline 不推迟/stopping 闸门/persist 成功后清状态/失败保留 persistPending);仅 ingest 与 publishFixedRanges 走 queuePersist,deleteDevice/sync writes/subscriptions/startup/stop 全部同步 persist;stop() 两阶段冲刷(排水前失败仅 log,drain 后失败 exit 1)。功能性实证:防抖 300ms 窗口文件先无后有、t+150 第二次 ingest 不推迟 t+500 首次 deadline、SIGTERM 冲刷 pending、writeJsonAtomic 紧凑 JSON+尾部单换行+`<file>.tmp` 追加式命名+父目录递归创建。另修复 ADR-010 遗留:dataFile 缺失 fail-fast。


## 剩余工作(可选,非阻塞)

1. windows 运行时验证:windows-gnu 产物目前只有链接成功+导入表干净的证据(ADR-012),有 windows 环境时跑一遍 startup smoke(tests/startup.rs 的用例手工重演)。
2. 启动恢复路径(titles 清理/persist 读取)的专门录制:录制从空状态开始,恢复路径未进语料,可加 `--fresh` 种子文件录一轮。
3. 若上游 rust-anything 给 #[napi] 导出加 feature gate(方案A,见"关键路径分析"节),可重开 ADR-011 裁掉 napi 死重。

## 已完成单元

23/23 全部 done/n/a;逐项状态以 MAP.md 为准。

## jssemantics 共享 crate(重要)

`rust/jssemantics/` —— ECMAScript 隐式转换语义:to_number(含 StringNumericLiteral 严格解析、hex/binary/octal、符号+radix 为 NaN)、string_convert、truthy、js_trim、nfc、utf16_cmp、number_to_string。所有需要 JS 转换语义的 port 都应依赖它(`jssemantics = { path = "../jssemantics" }`),不要在 port 里重写。注意:port.rs 里的辅助函数若不需要暴露给绑定,用 pub(crate),否则 refresh 会把它当成单元导出。

- gate 的 size 检查(>3x 失败)是信号:要么该用 crate,要么该抽共享。currency 的 toFixed 用 Rust 精确十进制展开(format!("{:.1100}") 截断精确二进制值)实现 ECMAScript 半进位语义,已在 jssemantics 外、currency crate 内——若别的单元也需要,提升到 jssemantics。
- clippy let-chains 可用(edition 2024)。gate 会跑 clippy -D warnings,写 port 时避免 collapsible if、match_single_binding。大量同类 lint 用 `cargo clippy --fix --allow-dirty --lib` 一把修。
- **Option<Value> 参数分不清 null 和缺席**(serde 把 null 反序列化成 None)。null 与缺席语义不同(如 JS 默认参数只对 undefined 生效)时,必须用裸 Value 参数 + is_undefined 判断,index.cjs 永远补齐 undefined 标记。
- **napi crate 之间不能互相依赖**(同一 cdylib 里两份 rustAnythingWireInit 冲突,buffer 注册错 crate)。单元间复用先 vendor 复制,等 lift 合一。hubprotocol-rs/src/delta.rs 是 hubdelta 的 vendored 副本,修复要双向同步。
- 对象展开/剩余解构会枚举原始类型:字符串按 UTF-16 索引、数组按索引。用 jssemantics::spread_entries,不要只处理 object。
- JS TypeError 消息按录制原文复制(如 "Cannot destructure property 'reason' of '(intermediate value)(intermediate value)(intermediate value)' as it is null.")——diff 字节级比对错误文本。
- uploadDelta 不做独立单元:工厂闭包+randomUUID revision,不可静态录制,随 ingest/delta 接线由 HTTP replay 验证。

## 关键机制知识(踩过的坑,别再踩)
- **app 录制按 req_key 去重**(method+path+headers+body 全同则丢弃):状态机序列测试需要重复相同请求(幂等重试)时,必须用多余 query 参数消歧(`&retry=1`)——服务器忽略未知参数但 recorder 视为不同请求。否则重试用例静默消失且序列断裂(后续页 409 级联)。
- **分裂脑**:部分路由 Rust、部分代理原版时,状态不共享。正向多请求状态链(ingest→fixed-ranges 上传)必须整链 Rust 化才能验证——代理只能掩盖纯负向用例。
- **录制语料的静默无效化**:fixed-range 用例曾全部 400/404 却因"录制通过"被当作有效覆盖——revision 不符 `[a-f0-9-]{16,64}` 正则 + last7 窗口需足 7 天。教训:构造正向用例后必须核对录制出的实际状态码符合预期。
- compact/delta 正向链不可静态录制:upload baseline revision 是 randomUUID,两次 run 不同导致用例不稳定被丢弃。靠 hubdelta 单元验证覆盖(已在 HANDOFF 记录,此处确认仍成立)。


- **UMD/间接导出必须写 shim**:模块用 `(function expose(root, factory)…)` 或 `module.exports = api`(变量)的,bridge 分析不出来。shim 模式:`const original = require('../../src/shared/x.js'); function f(...){ return original.f(...); } module.exports = { f };`——必须本地 function 声明+对象字面量导出。shim 在 rust/shims/。
- **record 覆盖不足时用 --inputs**:生成用例很难随机命中有效枚举值(如 'node-hub')。`record <crate> --inputs <crate>/inputs.jsonl`,格式 `{"fn":"name","args":[...]}`。
- **相同 method+path+headers 的请求会被去重**:序列中多次轮询同端点要加区分 query(`?seq=N`),服务器忽略多余 query,不影响响应。
- **录制状态泄漏**:hub 的 `--dataFile devices.json` 相对路径会写到 repo 根并跨 run 残留,污染录制。已用 `--db-reset 'node -e "require(\"fs\").rmSync(\"devices.json\",{force:true})"'` 解决(每次启动前删文件)。devices.json 已加 .gitignore。
- **replay 的 `--arg` 与 `--port` 分工**:`--secret fixture --dataFile devices.json` 走 `--arg`(存进 rust-anything.json 的 http.args,harness 自动追加);端口必须在 build 命令里写 `--port {port}`(lift 后二进制与 node 一样不读 plain PORT env,见文末"前门 replay 调用方式演变")。
- **gzip 用例可录制但只限无噪声端点**:压缩体字节级比对,任何墙钟噪声(receivedAt/ageMs/updatedAt/srvnow)都无法通配——stats/devices/history 永远不可 gzip 录制。fixed-range 页面是纯客户端冻结数据,可稳定录制(0089-0098 已证)。旧记录"flate2 level 1 = Z_BEST_SPEED"作废,见"已知保真缺口"节。
- **unit record 的环境噪声**:`record --count 0 --inputs <file>` 只录制定向输入,适用于 `process.cwd()`/FS/env 边界会导致原版与 Rust scratch cwd 不同的单元。不要手工删改 `cases.jsonl`(gate 的 recording 指纹会拒绝);把不可控 OS fallback 记入 shell 边界,并用 `cwdDir`/显式 env 输入覆盖可控路径逻辑。
- **噪声 normalizer**(已存):`ageMs="ageMs":-?[0-9]+`(墙钟派生);`srvnow=202[6-9]-...T...\.\d{3}Z`(服务器 now/receivedAt/updatedAt 时间戳,客户端时间戳用 2099/2020 年区分)。upload baseline revision 是 randomUUID,双 run 自动通配,所以有效 delta patch 流程无法用静态输入录制——靠 hubDelta 单元验证覆盖。
- **compile 坑**:OnceLock<Mutex<Hub>> 的 set().expect 需要 Debug;HeaderMap insert 非静态 str 要转 HeaderName。
- **gate 前记得 `cargo fmt --manifest-path <crate>/Cargo.toml`**。

## 单元移植节奏(每个单元)

```
# UMD 模块先写 rust/shims/<name>.js
rust-anything bridge . rust/shims/<name>.js    # 或 src/shared/<plain>.js
# 写 rust/<name>-rs/src/port.rs(读透原 JS,注意 JS 语义陷阱)
rust-anything record rust/<name>-rs --inputs rust/<name>-rs/inputs.jsonl  # inputs 按需
rust-anything build rust/<name>-rs && rust-anything diff rust/<name>-rs
cargo fmt --manifest-path rust/<name>-rs/Cargo.toml && rust-anything gate rust/<name>-rs
```

## JS 语义陷阱清单(移植每个函数时对照)

- 数字全是 f64:整数打印无 `.0`;`1e-7` 等用指数记法(zmij_ecma);-0 打印 `0`;JSON.stringify(NaN/Infinity) → `null`。
- `String(x)` 转换:undefined→"undefined",null→"null",数组 join(",") 且 null/undefined 元素变空串,对象→"[object Object]"。
- undefined 经 marker `{"$undefined":true}` 传递;NaN/±Infinity/-0 经 `{"$num":...}`;孤立代理对经 `{"$utf16":[...]}`。crate 的 src/js.rs 有 is_undefined 等 helper。
- 真值判断:undefined/null/false/0/NaN/'' 为 falsy,数组对象(含空)为 truthy。
- 对象 key 顺序:整数型 key 升序在前,其余按插入序(serde_json preserve_order 只保插入序——整数 key 要手工排序!未验证,遇到再研究)。
- 字符串比较 `<` 是 UTF-16 码元序(BMP 外字符与 UTF-8 字节序不同!);toLowerCase 是 Unicode 感知;normalize('NFC') 需要 unicode-normalization crate。
- toFixed/toPrecision 有浮点精度陷阱;parseFloat/parseInt 的容错解析与 Rust 完全不同。
- 数组 holes、Object.assign 顺序、hasOwn 检查、typeof/null 区分。

## 已知缺口(录制覆盖不到,需专门验证)

1. ~~SSE /api/stats/stream~~ 已补齐(2026-11-27):`node rust/verify-sse.mjs` 双 hub 对照,9 场景 142 项断言——三类客户端初始帧、ingest 防抖/freshness 协商/delta 链、delete/settings/titles/subscriptions 立即广播、fixed-ranges 发布广播、delta 中途入链、背压跳帧与 drain 重同步、心跳。已知未覆盖:blocked 客户端的心跳抑制(需 30s+ 阻塞窗口)、心跳与广播帧交错时序。**S8 时间敏感性已修**:背压场景曾回拨 1 小时造数,UTC 午夜后第一小时内数据全部落入"昨天",today.totalTokens 归零致两个断言恒假(node/rust 同假,帧比对本身不受影响)——已改为回拨 45 秒,残留在午夜前后 45 秒窗口(0.05%/天)。
2. ~~gzip 压缩响应字节~~ 已字节级钉死(vendored Chromium zlib + 语料 0089-0098,见"已知保真缺口"节)。
3. delta upload 有效 patch 流程(baseline token 随机):靠 hubDelta 单元 record/diff 覆盖;409/400 路径已在 HTTP 录制。
4. 启动恢复逻辑(titles 清理/persist 读取):录制从空状态开始,恢复路径未覆盖。可后续加 --fresh 种子文件专门录制一轮。
5. ~~关闭行为(503 hub_stopping、drain)~~ 已覆盖(2026-11-27):tests/startup.rs 集成测试——SIGTERM 冲刷 pending persist、5s drain deadline 强关、503 hub_stopping gate;启动参数校验/日志字节级对照均在内。`cd rust/app && cargo test` 可跑。

## 工作流备忘

- rust-anything 二进制:`/Users/kai/Code/GithubSpace/rust-anything/target/release/rust-anything`(已从源码构建,勿依赖 PATH)。
- 原版 hub 运行依赖:node_modules/dotenv 已手动复制(零依赖单包),`npm install` 不必跑。
- 提交规范:`<type>(<scope>): <subject>` 中文 subject,不必加 body 除非 why 不明显。

### Rust `Iterator::sum::<f64>()` 空迭代器产生 -0.0（重大陷阱）

Rust std 对浮点求和用 -0.0 作为单位元（为保留 `[-0.0]` 求和符号），空迭代器 `.sum()` 得到 **-0.0**；
JS `reduce((s,x)=>s+x, 0)` 初始值是 +0。凡是移植 reduce 求和，必须写 `.fold(0.0f64, |a, b| a + b)`。
history 单元曾因此产生 158 个 `{"$num":"-0"}` vs `0` 的 totalTokens/totalCost mismatch。

### V8 lenient date parser（`new Date(string)` 非 ISO 输入）实证规则

`new Date(x)` 的类型转换：null→0ms，true→1ms，false→0ms，number→直接 ms（截断小数），array/object→ToPrimitive 字符串后走 lenient parse，string→parse。空串/无数字串→NaN。

lenient parse（在非 UTC 时区机器上验证，local time）：
- 裸数字 1-12 → 月份，年默认 2001，日默认 1，local midnight："5"→May 1 2001 local
- 裸数字 13-31 → NaN；32-49 → year 20xx Jan1 local；50-99 → 19xx；>=100 → year 原样
- 4 位数字年单独出现时（"2024"）按 UTC 午夜解析（ISO 语义），不是 local！
- "M/D"、"M,D"、"M-D" 分隔 → month/day，year 默认 2001 local；三段第 3 个为年（pivot 规则同上）："1,2,3"→Jan 2 2003
- "1/2"→Jan 2 2001 local；"12/25/2024"→Dec 25 2024 local
- 月份名 Jan..Dec 识别（"Jan 5 2024"）
- 前导垃圾容忍（"x 2024"→Jan 1 2024 local），尾部垃圾使整个无效（"2024 x"→NaN）
- 时间部分 "h:m:s" 与 timezone 后缀未完全探测

应用点：limits/core `new Date(nowMs).toISOString()`（aggregateLimits）、`normalizeIsoTimestamp` 的 `new Date(String(value))`、clientHealth/history 的 `Date.parse`。乱码输入全 replication 是 rabbit hole，按 corpus 迭代即可。

### limits-core 进行中状态（checkpoint）

- 已桥接 rust/limitscore-rs，port.rs 约 2400 行已写完所有导出函数
- 当前 diff：659/730，剩余三类差异：(1) `new Date(x)` 非数值输入的 lenient parse（数组/字符串垃圾）；(2) isProviderStale 的 provider null/undefined 应 throw "Cannot read properties of null (reading 'updatedAt')"（源代码无 optional chaining），primitive 不 throw；(3) updatedAt 细节
- normalizeIsoTimestamp 注意：数字 < 20e9 当秒处理；`timestampMs` 用 Date.parse
- 未提交的改动都在 rust/limitscore-rs/

### limits-core done (gate passed)

- 765/765 cases match, coverage 86%, size 2.5x。literals/clippy/fmt 全过。
- 关键坑：(1) `String(value || '')` — falsy 变空串而不是 "null"，string_convert 不能直接用于 `||` 链；(2) serde_json preserve_order 下对 object 做 remove/insert 会打乱 key 序——publicLimits 剥离必须迭代重建而非原地删除；(3) `new Date(x)` 单参数语义：null→0ms，bool→0/1，number→截断 ms，array/object→ToPrimitive string→lenient parse；(4) lenient date parse 规则已记录在本文件上方；(5) isProviderStale 的 `provider.updatedAt || summary.updatedAt` 两侧 null/undefined 都抛 TypeError。
- jssemantics 新增：`parse_lenient_date_ms`、`date_constructor_ms`、ISO 纯日期形式(UTC)/无时区 datetime(local)。依赖 jiff 做本地时区。
- limits-provider-policies 标记 n/a（无其他模块引用，已吸收进 limitscore-rs 的 dispatch）。
- 下一步候选：http.js（99 行，gzip/auth/sendJson）、usage.js（2480 行巨兽，依赖 limits-core 已完成）、subscriptionDisplay。

### synccontent WIP（未完成——下会话继续）

- 已桥接 rust/synccontent-rs，port.rs 357 行写完，编译通过。
- 当前 diff: 376/638。系统性差异：acceptsSessionTitles(212)/syncContentCapability(12)/syncSessionTitlesEnabled(12) "return vs throw"——JS 原版 throw 而我的 port return。尚未诊断：疑似原始版本的 throw 路径（optional chaining 不抛错，需查 corpus 实际输入与 expected error 文案）。
- 跨 crate 复用模式突破：limitscore-rs 的 `normalize_account_label` 已改 pub 并在 lib.rs re-export（`pub use crate::port::normalize_account_label;`），synccontent 直接调用。napi 包装的 pub fn 不能跨 crate 调（签名被宏改写），只有纯 rust fn 可以。
- LIMIT_PROVIDER_IDS 以 recorded-literal 内联（35 个，catalog 顺序）。
- nextSharedSyncDocument 的 updatedAt 是墙钟，不稳定用例会被双 run 自动丢弃。
- 覆盖率 38%，limitAccountPresentation/customPricing 路径需补定向输入。

### sync-content done (gate passed)

- 678/678 cases match，coverage 47% 但 gate 通过（未覆盖行几乎全是 limits/core.js——由它自己的单元覆盖——和 createSessionTitleSyncNegotiator 149-194 的 fetch glue）。
- **重大根因记录：napi 单元 crate 不能互相链接**。synccontent 曾依赖 limitscore-rs，导致两个 crate 的 `rustAnythingWireInit` 都注册进同一个 .node——napi 导出冲突，init 存进 limitscore 的 thread-local，synccontent 自己的 wire_io 永远读空，所有用例报 "wire buffers are not registered"。修法：不依赖 napi 单元 crate，把需要的纯逻辑（normalizeAccountLabel ~50 行）内联。
- **usage.js 预警**：usage 依赖 sessionLive/limits-core/clientHealth/history 四个单元，内联不现实。必须先给 rust-anything codegen 打上游补丁——生成的 lib.rs 用 feature gate（如 `binding`）包住所有 #[napi] 导出，作为依赖时 `default-features = false` 关闭注册。这是 usage.js 开工前的前置任务。
- **--pin-clock 机制**：`record --pin-clock` 冻结 Date.now/new Date/Math.random，port 端用 `src/port/pinned.rs` 的 `pinned::now_ms()` 替代真实时钟。墙钟用例（nextSharedSyncDocument 的 updatedAt）靠它字节级稳定。mod 声明 `mod pinned;` 放 port.rs，文件在 src/port/pinned.rs（record 自动生成）。

### subscription-display done (gate passed)

- 2886/2886 cases match，99% 覆盖（未覆盖 5 行是 currencyApi 活注入路径——corpus 无法注入函数，integration 层覆盖）。
- 关键语义坑：(1) `(subscriptions || []).filter is not a function`——truthy 非数组在 filter 抛错，同 flatMap 模式；(2) 解构字段 missing 是 undefined(NaN) 不是 null(0)——`unwrap_or(Value::Null)` 是错的，要 `unwrap_or(undefined)`；(3) `todayString` 非 Date 输入调用 `now.getFullYear()` 抛 "not a function"，不是产生 undefined；(4) null anchor 抛 reading 'year'；(5) `options = {}` 默认只对 undefined 生效，null 穿透抛错；(6) JS `%` 是 remainder 不是 euclid。
- **literals 标注抗 fmt 模式**：rustfmt 会把长 `String::from("...")` 拆行导致 `// recorded-literal:` 与字面量分离。解法：顶层 `const ERR_X: &str = "..."; // recorded-literal: ...`（rustfmt 不拆字符串常量），使用处 `String::from(ERR_X)`。history-rs 的内联注释在括号内字面量同行也行。
- base36 随机数切片：`Math.random().toString(36).slice(2,6)` 用精确整数算术展开 k/2^32 的前 4 位（pinned::random 是 mulberry32，与录制侧一致）。
- todayString 用本地日历字段（jiff system tz），harness TZ=UTC 时与 UTC 一致；$date 标记反序列化为单键对象，注意 plain object 撞 key 会被 $object 包装区分。

### 关键路径分析：napi 跨 crate 链接是唯一的剩余阻塞（必读）

依赖链事实：
- usage.js(2480行) 依赖 sessionLive/limits-core/clientHealth/history 四个已移植单元
- fixedRangeSync.js(349行) 依赖 usage.js 的 mergePeriods/normalizePeriod/stripSessionTextFromPeriod
- 其余纯函数单元已全部完成或 n/a（config/http 是 glue）。**剩余所有单元都被跨 crate 链接阻塞**

冲突机制（已实证）：两个 napi 单元 crate 链接进同一 .node 时，双方的 `rustAnythingWireInit`/`rustAnythingWireFlush` 都注册进 napi 导出表，后注册者覆盖。init 存进**自己 crate 的 thread-local WIRE**，被覆盖方的 wire_io 永远读空 → 所有 wire 调用报 "wire buffers are not registered"。flush 返回 0 不代表依赖方已注册（它读的是赢家 crate 的 WIRE）。

两个候选方案（未决策）：
- **方案A：上游 codegen 补丁**。rust-anything 的 codegen_tswire.rs:628 生成 lib.rs。给所有 #[napi] 导出和 wire 机制加 `#[cfg(feature = "binding")]`，Cargo.toml 模板加 `[features] default = ["binding"]`。单元作为依赖时 `default-features = false` 关闭注册，只暴露纯 rust port fns。 rust-anything build/gate/refresh 用默认 features 不受影响。需要同步修改生成模板+测试现有单元不回归（refresh 会重生成 lib.rs——补丁在生成器层面做则天然兼容）。
- **方案B：`#[path]` 源码包含**。dependent crate 里 `#[path = "../../limitscore-rs/src/port.rs"] mod limitscore_port;`。port.rs 内的 `crate::js` 解析到 dependent 自己的 js.rs（生成内容相同），`mod pinned;` 相对于文件位置解析到 limitscore-rs/src/port/pinned.rs（存在）。 hacky 但零上游改动。风险：port.rs 若有 crate 级属性或依赖差异会碎。

评估状态：刚定位到 codegen_tswire.rs:628 是 lib.rs 生成入口，尚未读实现细节。

### usage.js 开战状态（14/23 单元已过 gate 后）

**已决策并验证：跨 crate 依赖用 `#[path]` 源码包含**（方案B，见上节的方案分析）。spike 验证通过：
- dependent crate 里 `#[path = "../../limitscore-rs/src/port.rs"] pub mod limitscore_port;`
- 被包含 port.rs 的 `crate::js` 解析到 dependent 自己的 js.rs（生成内容跨单元相同）
- 需 `#[allow(dead_code)]`（大量函数用不到）
- edition 必须 2024（let chains）；serde 依赖要齐
- 零上游改动，已有单元完全不动

**usage-rs 脚手架已就位**（已提交）：
- shim: rust/shims/usage.js（25 个函数 variadic 形式，`fn(...args)` 桥接为 `Option<Vec<Value>>`）
- crate: rust/usage-rs 已桥接，25 个 stub 签名是 variadic——args[0] 是第一实参
- lib.rs 已挂 9 个依赖 port 模块：sessionactivityproviders/sessionlive/limitscore/clienthealth/devicekind/history/projectkey/syncuploadinterval/reasonixsessionguard
- src/port/pinned.rs 已复制（usage.js 有 16 处 Date.now/new Date）——录制必须 --pin-clock
- localDayKey（history.js 内部函数，未随 history 移植）需在 usage-rs 内联实现：本地日历字段拼 YYYY-MM-DD，参照 subscriptiondisplay 的 today_string 模式

**usage.js 导出 25 函数**：addPeriodInto, isPeriodExpired, aggregateDevices, aggregateHistory, applyPeriodDelta, applyProjectRollups, canonicalProjectKey(re-export), carryDeviceHistory, restoreDeviceHistory, emptyPeriod, extractUsageBundleFromTokscale, extractUsageFromTokscale, mergeDeviceRecord, mergeNormalizedPeriods, mergeSyncDeviceRecord, mergePeriods, normalizeClientName, normalizeModelName, normalizeModelNameForClient, normalizeLatestModel, normalizeDeviceRecord, normalizePeriod, projectRollupFromSessions, stripSessionTextFromDeviceRecord, stripSessionTextFromPeriod

**内部结构**（行号）：1-55 常量表（TOKEN_KEYS 等别名表）；56-350 小型规范化 helper；387-531 project 合并；558-640 日期/行收集；645-1000 session 合并状态机（mergeSession 733-861 是核心）；1041-1220 normalizePeriod 主函数；1221-1330 throughput/unattributed；1348-1430 tokscale 提取+设备历史；1436-2479 normalizeDeviceRecord/mergeDeviceRecord/aggregateDevices/mergePeriods 等大头。

**子代理正在起草 port.rs**（background agent）——完成后需要：build 修正 → record --pin-clock → diff 迭代 → 补覆盖输入 → gate。diff 迭代会很长（参照 sessionlive 295 行都迭代了多轮），预留整个会话。

### usage-rs variadic glue 疑点（必须先验证再 diff）

shim 用 `function fn(...args)` variadic 形式，桥接生成 `args: Option<Vec<Value>>` 签名。
风险：index.cjs 的 glue `prepare(a, [1])` 不会把 N 个展开参数收拢成数组——`fn(x,y)`
调用时 native 收到的是 encode(x) 而非 encode([x,y])。驱动 `fn(...c.args.map(dec))`
两侧一致 spread，若 glue 不收拢则全数 mismatch。
**验证法**：build 后 node probe `m.emptyPeriod()`/`m.normalizePeriod('x',{k:1})`——
若报 unimplemented panic 说明 glue 通（参数到达了 port），若报参数类型/数量错则 glue 坏。
**修复预案**：重写 shim 为显式 arity（`node -e "console.log(require('./src/shared/usage.js').normalizePeriod.length)"` 取各函数 length），
`function normalizePeriod(a, b) { return original.normalizePeriod(a, b); }`，
refresh 桥接后签名变为固定参数（与其他单元一致，proven pattern）。
port 内部的 args 数组解包逻辑可机械转换：函数头构造 `let args = vec![input, options]` 适配。

### usage.js done —— 核心巨兽攻克（gate passed, 1268/1268）

**架构事实（重要）**：
- 跨 crate 依赖用 `#[path]` 源码包含，9 个依赖 port 模块挂在 usage-rs/src/lib.rs（refresh 会重生成 lib.rs 摧毁它们——重挂脚本就在 git 历史里）
- **index.cjs 有人工补丁**：variadic shim 的 glue 收拢逻辑（`(...a) => out(call(encode(a)))`）。`rust-anything build` 不重新生成 index.cjs，补丁在 build/diff/gate 流程中存活；但 **`refresh` 会摧毁补丁且摧毁 lib.rs 的 depmods——本单元永远不要 refresh**，除非重做固定 arity 迁移
- 录制用 --pin-clock（pinned.json 已提交）；1268 例输入来自自制捕获 harness（rust/capture-usage.cjs）对原测试套件捕获
- WeakSet 对象身份无法穿过 wire——port 用 `\0usage-rs-hidden:*` 隐藏键模拟单次调用内身份传播，导出时递归清除。跨调用的身份保留在 wire 层本质不可表达（已验证不影响语料）
- 覆盖率 68% gate 接受（分母含整个依赖闭包 history.js/limits-core 等）

**剩余单元**：fixed-range-sync(349行,依赖usage已就位)、fixed-range-uploads(233行)、hub shell 接线（ingest/stats/devices/history 路由组）、SSE 对照、lift 纯二进制。

### 字节级 JSON.stringify 陷阱（frs 分页测量关键）

`encodeFixedRangeSnapshot` 用 `encoder.encode(JSON.stringify(row)).byteLength` 决定分页——Rust 侧必须按 JS 语义计算字节长度，**不能用 serde_json::to_string**。实证差异：
- `123456789012345680000`（<1e21）：JSON.stringify 全展开十进制，serde_json 输出 `1.2345678901234568e+20`
- `-0`：JSON.stringify 是 `0`，serde_json 是 `-0.0`
- `1e-6` 边界：JSON.stringify `0.000001`，serde/ryu 倾向 `1e-6`
- 指数形式两者都带 `e+`/`e-` 号（1e+21 一致）

正确实现已在 rust/app/src/hub/json.rs（前门）：插入序键、ECMAScript 数字格式化用 **zmij_ecma crate**（Schubfach 算法 V8 忠实）、字符串转义只转 `"` `\` 和控制字符。frs-rs port 的字节测量应复制这套逻辑（zmij_ecma = "1.0.23" 加依赖）。若分页字节数错，page 边界漂移，diff 会出现 pageCount/pages 形状差异。

js.rs 的 `number_to_string` 也是完整 ECMAScript Number::toString 实现（k/n/digits 算法），数字格式化可以信它；但整行 JSON 序列化（含字符串转义/键序）需要 json.rs 那种完整 write_value。

### 前门 replay 调用方式演变（lift 后陷阱已消除，调用方式已变）

**lift 后（当前）**：`--build "rust/app/target/release/server --port {port}"`。二进制是纯 Rust，与 node 原版一样只读 `TOKEN_MONITOR_PORT`、不读 plain `PORT` env，所以 harness 分配的端口必须经 `{port}` 进 argv（harness 对 build 命令每个词做 `{port}` 替换，另总是设置 PORT env——被正确忽略）。`--secret fixture --dataFile devices.json` 不必重复，http.args 自动追加。

**lift 前的历史陷阱（已随前门拆除消失，存档备查）**：前门时代命令行**不能**含 `--port {port}`——前门把自身 argv 透传给原版子进程，node parseArgs 后者覆盖前者，子进程抢占前门端口，前门 bind 失败死掉，所有请求由 node 原版直接回答——replay 假通过且 fallback 假 0.0%。当时正确调用不含 port，靠前门内 PORT env 兜底——那是脚手架行为而非保真目标（node 从来不读 plain PORT）。

### fixed-range-uploads 纯函数 done (gate passed, 1659/1659)

- 只移植 5 个纯导出函数（createFixedRangeUploads 闭包状态机随接线验证）。shim rust/shims/fixedRangeUploads.js，variadic glue 补丁照旧。
- **变异函数的 shim 观测模式**：rememberFixedRangeObservation 返回 undefined，唯一效果是就地修改 record——透传 shim 的验证形同虚设。shim 改为返回调用后的 `args[0]`，post-state 进 wire，diff 才能字节级验证变异。此类函数都应照此办理（usage.js 的变异函数碰巧都 return target，天然可观测）。
- 无时钟依赖，不需要 --pin-clock。输入：tests/hub 全量捕获（capture-fru.cjs）+ gen-fru-inputs.cjs 定向覆盖 fixedRangeRequestPages 批次展开/拒绝路径。
- 键序陷阱实证：`{...entry, page, revision, ...}` 中 spread 先按键序复制，后四键**原位覆盖或追加**（entry 已有 page 键时位置不变值更新）；输出对象永远带全部四键（undefined 值键也在）。serde indexmap insert 语义天然一致。
- **jssemantics 修复（影响面注意）**：local_midnight_ms 对 lenient 解析产生的越界年份（`year as i16` 截断后）和非法 month/day 直接 jiff panic——已加前置校验返回 None。panic/环绕年份输出不可能存在于任何通过的语料（否则 diff 早就失败），故对依赖单元零回归（limitscore 765/765 复验）。lenient 玄学分歧（bare "0"→year2000、ISO 无时区 len-19、year-first 斜杠式、日溢出翻滚）仍在——fuzz-dates 探针 160/1492 分歧全在语料外，按既定 rabbit-hole 边界不深挖。
- 数组 record 的变异：JS 数组接受字符串键但 JSON.stringify 只序列化索引——wire 上变异不可见，port 直接 no-op。

## 跨平台构建(ADR-012,2026-11-27 实证命令序列)

宿主 macOS arm64 + docker。debian 容器 `wangkai9799/rustify-ci:rust1-bookworm-node22`(任意带 rustup 的 debian 镜像均可)。源码副本必须排除 target;若复制整个 rust 目录,fixedrangesync-rs/fixedrangeuploads-rs 的压缩语料约 12MB 属正常(仅构建 app 时可排除 `*-rs/cases.jsonl*` 与 `*-rs/inputs.jsonl*`)。**容器是临时的,构建与取证必须在同一容器会话内完成**(产物拷出到挂载目录)。

linux x86_64(arm64 容器原生速度交叉):

```
docker run --rm --platform linux/arm64 -v /path/to/rust:/src:ro -v /tmp/out:/out <image> bash -c '
  rustup target add x86_64-unknown-linux-gnu &&
  apt-get update -qq && apt-get install -y -qq gcc-x86-64-linux-gnu &&
  cp -r /src /work && cd /work/app &&
  CC_x86_64_unknown_linux_gnu=x86_64-linux-gnu-gcc \
  CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc \
  cargo build --release --target x86_64-unknown-linux-gnu &&
  cp target/x86_64-unknown-linux-gnu/release/server /out/server-linux-x86_64'
```

linux runtime smoke(amd64 qemu 容器,二进制拷入后跑启动日志/health/401/200/ingest/SIGTERM 冲刷,2026-11-27 全过):

```
docker run --rm --platform linux/amd64 -v /tmp/out:/out:ro <image> bash /smoke.sh
```

windows x86_64-gnu(关键:stub libnode.dll 绕过 napi 3.16.3 build.rs 的 windows-gnu 查找——dyn-symbols 默认开后没有任何符号引用该 dll,导入表干净):

```
docker run --rm --platform linux/arm64 -v /path/to/rust:/src:ro -v /tmp/out:/out <image> bash -c '
  rustup target add x86_64-pc-windows-gnu &&
  apt-get update -qq && apt-get install -y -qq gcc-x86-64-linux-gnu mingw-w64 &&
  mkdir -p /tmp/stubnode && printf "void __napi_noop(void) {}\n" > /tmp/stubnode/empty.c &&
  x86_64-w64-mingw32-gcc -shared -o /tmp/stubnode/libnode.dll /tmp/stubnode/empty.c &&
  cp -r /src /work && cd /work/app &&
  LIBNODE_PATH=/tmp/stubnode \
  CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc \
  CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc \
  cargo build --release --target x86_64-pc-windows-gnu &&
  x86_64-w64-mingw32-objdump -p target/x86_64-pc-windows-gnu/release/server.exe | grep -i "DLL Name" &&
  cp target/x86_64-pc-windows-gnu/release/server.exe /out/server-windows-x86_64.exe'
```

实证结果(2026-11-27):linux ELF x86-64 9,860,368 字节(未 strip 配置前;strip 后会更小——profile 是全平台生效的);windows PE32+ 15,304,398 字节,导入表仅 KERNEL32/USERENV/WS2_32/msvcrt/ntdll/bcryptprimitives 等系统 dll,无 libnode.dll。
