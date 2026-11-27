# HUBSPEC.md — server.js 状态核心精确实现规格

面向 Rust 接线的 `src/hub/server.js`（826 行）全量行为规格。除注明外，所有行号指
`src/hub/server.js`；`http.js`/`uploadDelta.js`/`fixedRangeUploads.js`/`fixedRangeSync.js`/
`syncContent.js`/`subscriptionDisplay.js`/`hubProtocol.js`/`hubDelta.js`/`usage.js`/`history.js`
指 `src/shared/` 下的同名文件。

纯函数单元（usage/history/subscriptionDisplay/syncContent/hubProtocol/hubDelta/uploadDelta 等）
已移植并字节级验证，本规格不重复其内部逻辑，只规定 server.js 如何调用、以什么顺序、
用什么键序拼装结果。**凡标注「键序」处，JSON 序列化字节级敏感，Rust 侧必须按插入序复现。**

JS 对象键序总规则（V8）：形如规范数组索引的键（`"0"`、`"123"`，不含前导零、不超过 2^32-2）
按数值升序排在最前，其余字符串键按插入序。serde_json `preserve_order` 只有插入序，
凡是把**外部输入的字符串当对象键**的地方都要注意这条（见第 13 节）。

---

## 1. store 结构与初始化

### 1.1 形状与加载（server.js:73-84）

```
store = readJson(dataFile, { version: 1, devices: {} }) || { version: 1, devices: {} }
```

- `readJson`（config.js:45-60）：文件不存在/读失败/空白/JSON 解析失败 → 返回 fallback
  （解析失败会 console.warn 但不 crash）。**不校验版本、不做迁移**。
- 逐字段修补（均为「缺失或类型不对则替换/创建」；注意 JS `typeof [] === 'object'`，
  所以畸形的数组值会**通过**这些检查被原样保留，Rust 侧类型判断需对齐这一点）：
  - `store.devices`：非对象 → `{}`；随后**总是**被重建为 `Object.create(null)` 副本（server.js:81），键序保留。
  - `store.subscriptions`：非对象 → `emptySubscriptionDocument()` = `{ version: 1, updatedAt: '', subscriptions: [] }`
    （subscriptionDisplay.js:244-246，键序 version/updatedAt/subscriptions）。注释（server.js:75-76）：订阅是 hub 级共享，
    不属于任何设备，所以与 devices 平级。
  - `store.syncTitlePolicies`、`store.syncSettings`、`store.fixedRanges`：缺失则 `{}`，总是重建为 null-prototype 副本
    （server.js:82-84）。`Object.assign(null-prototype, src)` 保留源键序。
- **store 顶层键序**：初始字面量 `{version, devices}`；之后按修补顺序追加
  `subscriptions` → `syncTitlePolicies` → `syncSettings` → `fixedRanges`；`persist()` 再追加 `savedAt`。
  从既有文件加载时保留文件原有键序（JSON.parse 保序）。**数据文件字节级兼容对象**（ADR-002）。

### 1.2 内存态（非持久化）字段

server.js 闭包内、不落盘的状态：

| 状态 | 位置 | 语义 |
| --- | --- | --- |
| `fixedRangeUploads` | server.js:85 | `createFixedRangeUploads()` 分页上传暂存台（stages），容量 4 设备、空闲 5 分钟过期（fixedRangeUploads.js:8-9） |
| `legacyRangeViews` | server.js:86 | **WeakMap，键是 snapshot 对象身份**（见 5.4） |
| `uploadBaselines` | server.js:143 | `createUploadBaselines()` 增量上传基线，最多 32 设备/32 MiB（uploadDelta.js:18） |
| `persistTimer` / `persistPending` | server.js:144-145 | 持久化防抖 |
| `stopping` / `stopPromise` | server.js:146-147 | 关闭状态机 |
| `sseClients` / `statsListeners` | server.js:223-224 | SSE 客户端集 / 进程内监听器集 |
| `broadcastTimer` / `lastSseContentKey` / `lastSseStats` / `streamRevision` | server.js:225-228 | 广播防抖与 delta 基线 |
| `serverTitlesEnabled` | server.js:80 | `syncSessionTitlesEnabled(syncSessionTitles)`：值为 `true` 或 trim+lowercase 后 ∈ {`1`,`true`,`yes`,`on`}（syncContent.js:122-124） |

### 1.3 启动清理（server.js:149-167）

启动时**同步**执行一次，顺序固定：

1. `beforeCleanup = JSON.stringify([store.devices, store.syncTitlePolicies, store.fixedRanges])` 快照（server.js:151）。
2. 遍历 syncTitlePolicies：若 `!serverTitlesEnabled && policy.enabled === true` →
   `nextTitlePolicy(policy, false)` 打墓碑（enabled:false、generation+1，syncContent.js:133-139）（server.js:152-154）。
3. 遍历 devices：每条记录重写为 `stripSessionTextFromDeviceRecord(record, { preserveSessionTitles })`，
   其中 `preserveSessionTitles = serverTitlesEnabled && normalizeTitlePolicy(store.syncTitlePolicies[id]).enabled`
   （server.js:155-159）。strip 删除会话的 title/preview/firstUserMessage 等 11 个文本键
   （SESSION_TEXT_KEYS，usage.js:49-52），preserve 时仅保留规范化后的 `title`。
4. 遍历 fixedRanges：若 `snapshot.titleGeneration` 真值且 `!acceptsSessionTitles(serverEnabled, policy, snapshot.titleGeneration)` →
   `redactDailyRangeSnapshot(snapshot, device?.periodWindows?.today?.key)`，返回 null 则退化为
   `retireFixedRangeSnapshot(snapshot)`（server.js:160-166）。redact 会用**新的 randomUUID** 替换 revision
   并把旧 revision 追加进 retiredRevisions（fixedRangeSync.js:111-122）。
5. 清理后 JSON.stringify 再对比，不同则立即 `persist()`（server.js:167）——**同步直写，不走 queuePersist**。

### 1.4 persist / queuePersist（server.js:169-192）

```
persist():  store.version = 1; store.savedAt = new Date().toISOString();
            writeJsonAtomic(dataFile, store, 0)   // space=0 → 紧凑 JSON + 尾部 '\n'
            clearTimeout(persistTimer); persistTimer = null; persistPending = false
```

- `writeJsonAtomic`（config.js:62-67）：mkdir -p 父目录 → 写 `<file>.tmp` → rename 覆盖。**同步、抛错即失败**。
- `queuePersist()`（server.js:178-192）分支顺序：
  1. `persistIntervalMs === 0` → **同步调 persist()**（异常会传播给调用方！）
  2. 否则置 `persistPending = true`
  3. `stopping` → 直接返回（最终 flush 会兜底，注释 server.js:181）
  4. 已有 timer → 返回（**保留第一个 deadline**：持续上传不得推迟落盘，注释 server.js:183）
  5. 否则 `setTimeout(persistIntervalMs)`，回调内 persist 失败仅 log（`Hub failed to save pending device records:`），
     **不回滚、不重试**；timer `unref()`（不阻止进程退出）。
- 注意 `persistPending` 在定时器模式下先置位、persist 内清除；同步模式下永不置位。

### 1.5 进程退出

见第 11 节。退出前最后的 persist 机会在 stop() 内，进程本身依赖事件循环排空退出
（persistTimer 已 unref）。

---

## 2. ingest 全流程

### 2.1 路由分发（server.js:643）

`POST` 且路径 ∈ {`/api/ingest`, `/api/ingest/delta`, `/api/ingest/compact`}，整个处理体在一个 try 内。

**变体差异**（server.js:646-647）：
- `compact = (pathname === '/api/ingest/compact')`
- `delta = compact || pathname === '/api/ingest/delta'` —— **compact 必走 delta 解包**
- `/api/ingest`：原始 payload 直接使用，除非带 `x-token-monitor-upload: 1` 头才在成功后写基线（见 2.6）

### 2.2 验证/处理顺序（字节级关键，server.js:645-673）

1. `readJsonBody(req)`（http.js:43-70）：utf8 累积，超过 `MAX_UPLOAD_BYTES`（2 MiB，uploadDelta.js:10）
   立即 reject `payload_too_large`（**无 status 字段**）；空/纯空白 body → `{}`；JSON 非法 →
   `Error('Invalid JSON body: …')`（无 code）。
2. `delta` 为真 → `payload = uploadBaselines.prepare(incoming)`（uploadDelta.js:41-55），顺序：
   - `deviceId` 非非空字符串 / `baseRevision` 非字符串 / `patch` 非数组 / `patch.length > 20000`
     → `invalid_upload_delta`，**带 status=400**
   - 整个 envelope 序列化 > 2 MiB → `payload_too_large`，**带 status=413**
   - 无基线或 `baseRevision` 不等于已存 revision → `upload_baseline_mismatch`，**带 status=409**
   - `applyStatsPatch`（hubDelta.js:43-88，RFC6902 add/remove/replace）抛错 → `invalid_upload_delta` 400
   - patch 结果非对象/是数组/`String(next.deviceId || next.id || '')` 不等于 envelope 的 deviceId → `invalid_upload_delta` 400
   - 重建结果 > 2 MiB → `payload_too_large` 413
3. **compact 专属前置校验**（server.js:649-655），在 ingestRecord 之前：
   `published = getFixedRanges(payload.deviceId)`，若 `!published || published.observedAt !== payload.updatedAt
   || !Object.hasOwn(published.ranges, day)`（day = `payload.periodWindows?.today?.key`）
   → 直接返回 **409 `{error:'fixed_range_revision_mismatch'}`**（不是异常，后续不再执行）。
   推论：设备不存在时 getFixedRanges 必为 undefined → compact 永远 409（见 2.5 末注）。
4. `record = ingestRecord(payload, { historyOnly: compact })`（server.js:656，见 2.4/2.5）。
5. 成功后按 2.6 写 upload 基线、按 2.7 拼响应。

### 2.3 ingest() 与 ingestRecord() 的关系（server.js:318-321）

`ingest()` 是进程内 API：先查 `stopping` → 抛 `{code:'hub_stopping'}`。HTTP 层在 handleRequest 顶部已拦截
stopping（server.js:496-499），所以 HTTP 路径直接调 `ingestRecord`，永远遇不到 hub_stopping。

### 2.4 ingestRecord 普通路径（server.js:323-348）

逐步顺序（historyOnly=false）：

1. `!payload || (!payload.deviceId && !payload.id)` → 抛 `Error('deviceId_required')`（**裸 Error，无 code**，
   靠 message 匹配，server.js:324-326）。`deviceId = String(payload.deviceId || payload.id)`。
2. `uploadBaselines.forget(deviceId)`（server.js:328）——**先废弃旧基线**；新基线在响应阶段才写（2.6）。
   historyOnly 时**不**废弃（compact 不打断 delta 链）。
3. `removed = removedPagedClients(previous, payload)`（fixedRangeSync.js:71-75）：previous 有
   `sessionDetailsOmitted` 与 `trackedClients`、incoming.trackedClients 是数组时，返回「在旧名单不在新名单」的客户端数组。
4. `published = removed.length ? getFixedRanges(deviceId) : null`；有 published 则
   `previousWithSessions = restorePagedClientSessions(previous, published.ranges, published.pages, removed)`
   （fixedRangeSync.js:84-104）：从已发布页里把被移除客户端的会话解回 previous 的 today/month periods，
   让合并把它们保留为未追踪用量（server.js:330-333）。
5. `record = mergeSyncDeviceRecord(previousWithSessions, { ...payload, receivedAt: new Date().toISOString() },
   { preserveSessionTitles })`（server.js:334-336）：
   - **receivedAt 在合并前打戳**；`preserveSessionTitles = acceptsSessionTitles(serverTitlesEnabled,
     store.syncTitlePolicies[deviceId], payload.sessionTitleSyncGeneration)`（syncContent.js:141-144：
     server 开 + policy.enabled + generation 是安全整数且等于当前 generation）。
   - mergeSyncDeviceRecord（usage.js:1749-1765）= 先 strip 双方文本 → mergeDeviceRecord（usage.js:1678-1744，
     内部 normalizeDeviceRecord 规范化）→ limitsOnly 时回补标题。**存储的是规范化后记录**，不是原始 payload。
6. `rememberFixedRangeObservation(record, previous)`（fixedRangeUploads.js:28-35）：
   `latest = previous?.fixedRangeObservedAt ?? previous?.updatedAt`；若 latest 可解析且
   （incoming updatedAt 不可解析或 latest > incoming）→ `record.fixedRangeObservedAt = latest`。
   这是「回退写入」阴影标记：**只在发生回退的这一代记录上存在**，因为 normalizeDeviceRecord 不复制该键，
   下一次非回退 ingest 自然清除它。带标记的设备 `hasCurrentFixedRangeObservation` 为 false →
   fixed ranges 不可见也不接受新上传。该键对所有输出隐藏（`withoutFixedRangeObservation`，fixedRangeUploads.js:43-47）。
7. 失效判定（server.js:338-340）：
   - `projectsChanged = (previous?.projectsEnabled !== false) !== (record.projectsEnabled !== false)`
   - `dayChanged = previous?.periodWindows?.today?.key !== record.periodWindows?.today?.key`
   - 若 `previous?.updatedAt !== record.updatedAt || dayChanged || projectsChanged` → `fixedRangeUploads.discard(deviceId)`
     （丢弃该设备暂存的分页上传）
8. `projectsChanged && snapshot?.revision` → `store.fixedRanges[deviceId] = retireFixedRangeSnapshot(snapshot)`
   （server.js:341-342）。退休形状 `{observedAt, revision: null, pageCount: 0, pages: [], retiredRevisions: [...旧, 旧revision]}`
   （fixedRangeUploads.js:15-23）。**此写入无回滚保护**，随 queuePersist 落盘。
9. `store.devices[record.deviceId] = record`（server.js:343）——键是 **record.deviceId（规范化后）**，
   不一定等于入参 deviceId 字符串原样（normalizeDeviceRecord 里 `String(record.deviceId || record.id || 'unknown')`）。
10. `queuePersist()`（server.js:344）。**注意：persist 同步失败时异常外抛，但 store.devices 已写入、不回滚**——
    与 deleteDevice/setSubscriptions 的事务性回滚不对称，必须原样复现。
11. `if (statsListeners.size > 0) notifyStatsListeners('ingest')`（server.js:345）——stats 默认参数现场 `getStats()`。
12. `queueStatsBroadcast()`（server.js:346，见第 9 节）。
13. 返回 `withoutFixedRangeObservation(record)`。

### 2.5 ingestRecord historyOnly 路径（compact）

`record = restoreDeviceHistory(previous, payload)`（usage.js:1426-1431）：
- `!record || !hasOwn(incoming,'history') || record.historyAvailable === false` → 原样返回 previous（**不合并任何其他字段**）
- 否则规范化 incoming.history，要求 `summary.activeDaysComplete` 且 `dailyTotals` 是数组 → `{ ...record, history }`
- 之后同样走 2.4 的 6-13 步（rememberFixedRangeObservation、失效判定、写 store、queuePersist、广播）。
- 边界：previous 不存在时返回 undefined，`rememberFixedRangeObservation` 访问 `record.updatedAt` 会抛 TypeError
  → 走 catch-all。HTTP 层因 2.2-3 的 409 前置拦截永远到不了这里；进程内 `restoreHistory`（server.js:785）可以。

### 2.6 upload 基线写入（server.js:657-660）

```
upload = !compact && (delta || req.headers[UPLOAD_HEADER] === UPLOAD_VERSION)
  ? uploadBaselines.commit(record.deviceId, stripSessionTextFromDeviceRecord(payload, { preserveSessionTitles }))
  : undefined
```

- `UPLOAD_HEADER = 'x-token-monitor-upload'`，`UPLOAD_VERSION = '1'`（uploadDelta.js:5-6）。头比较**区分大小写**（Node 已 lowercase 头名，值不 trim）。
- commit 的是**strip 后的入站 payload（delta 场景为重建后的完整 payload）**，不是合并后记录。
- commit（uploadDelta.js:29-39）：先 forget 旧条目；序列化 > 2 MiB 或超总预算或 maxEntries<1 → 返回 undefined
  （**静默，不影响响应其余部分**）；超出条目/字节预算时按插入序逐出最老条目；`revision = crypto.randomUUID()`；
  返回 `{ version: 1, revision }`（键序 version/revision）。
- preserveSessionTitles 重算方式与 2.4-5 相同，但用 `record.deviceId` 查 policy。

### 2.7 响应体（server.js:661-673，键序敏感）

```
{
  ok: true,
  deviceId: record.deviceId,
  ...(头 x-token-monitor-fixed-ranges === '1' 时: {
    fixedRanges: 1, fixedRangeDelta: 1, fixedRangeBatch: 1, fixedRangeIndexDelta: 1, dailySessionRanges: 1,
    fixedRangeRevision: getFixedRanges(record.deviceId)?.revision ?? null
  }),
  ...(upload ? { upload } : {}),
  ...(historyCalendarRetained ? { historyCalendarRetained: true } : {})
}
```

- `FIXED_RANGE_HEADER='x-token-monitor-fixed-ranges'`，`FIXED_RANGE_VERSION='1'`（fixedRangeSync.js:10-11）。
- `historyCalendarRetained` 条件（server.js:668-671，全部必须满足）：`!compact` 且
  `payload.history?.dailyTotalsOmitted > 0` 且 `payload.history.dailyTotalsRevision` 真值
  且等于 `record.history?.dailyTotalsRevision` 且 `record.history.summary?.activeDaysComplete === true`。
- 默认在末尾追加 `stats` 键：`{ ...response, stats: getStats() }`（stats 键在最后）；
  请求头 `x-token-monitor-response` 值 trim+lowercase 后为 `minimal` 时**不追加**（wantsMinimalResponse，hubProtocol.js:24-26）。

### 2.8 ingest 错误映射（catch 内顺序，server.js:674-682）

1. `error.status` 真值 → `sendJson(res, error.status, { error: error.code })`。
   **prepare() 抛的 payload_too_large 走这里**：`{error:'payload_too_large'}`，无 message、**无 connection: close**。
2. `error.message === 'deviceId_required'` → 400 `{error:'deviceId_required'}`
3. `error.code === 'payload_too_large'`（来自 readJsonBody）→ 413 `{error:'payload_too_large', message}`
   + `res.shouldKeepAlive = false` + 头 `connection: 'close'`
4. 其余一切（含 Invalid JSON、merge 内部 TypeError、甚至响应拼装阶段 getStats 抛错——都在同一个 try 内）
   → 400 `{error:'bad_request', message: error.message}`

compact 的 409 是直接 return，不经 catch。

---

## 3. getStats 精确语义（server.js:194-213）

### 3.1 聚合管线顺序

1. `stats = aggregateDevices(Object.values(store.devices), staleAfterMs)`（usage.js:2020-2114，已移植）。
   内部：逐设备 normalizeDeviceRecord → 算 ageMs/stale（`staleAfterMsForSyncUpload` 按设备 syncUploadIntervalMs 放宽）
   → periods 按 PERIODS=today/month/allTime 累加（过期窗口跳过）→ `aggregate.limits = aggregateLimits(devices, staleAfterMs, now)`
   → devices 按 `deviceId.localeCompare` 排序 → 成本类数值 `toFixed(6)` 收尾。
2. `stats.staleAfterMs = staleAfterMs`（server.js:196）
3. `history = aggregateHistory(Object.values(store.devices))`（usage.js:1858-1908，已移植；
   todayKey 由设备 periodWindows 投票+本地时钟兜底）
4. `stats.historyPreview = historyPreview(history)`（history.js:603-611：daily 尾部 30 天、monthly 尾部 12 月、summary）
5. `stats.historyRevision = historyRevision(history)`（history.js:638-640，双 FNV 风格稳定哈希）
6. `stats.deviceHistoryRevision = deviceHistoryRevision(Object.values(store.devices))`（history.js:646-666）
7. `stats.fixedRangeRevisions`（server.js:201-205）：遍历 `Object.keys(store.fixedRanges)`，
   仅当 `getFixedRanges(id)` 有效（见 5.2）时收 `[id, snapshot.revision]`。**键序遵循 store.fixedRanges 的 JS 键序
   （整型键数值优先）**；无有效条目时为 `{}`（键存在）。
8. `stats.subscriptionsUpdatedAt = store.subscriptions?.updatedAt || ''`（server.js:210）。
   注释（server.js:206-209）：永远只带版本戳不带列表本体。Node hub 无公开路由，所以 getStats 直接设置
   （对比 Worker 的 statsWithSubscriptionVersion 区分认证路径——AGENTS.md tripwire，与本端口无关）。
9. `stats.syncSettingsRevisions = Object.fromEntries(SHARED_SYNC_KINDS.map(kind => [kind, getSyncSettings(kind).revision]))`
   （server.js:211）。键序固定为 `modelAliases, customPricing, limitAccountPresentation`（syncContent.js:3）。
   未写过的 kind revision 为 0（emptySharedSyncDocument）。**只读，不回写 store**。

### 3.2 输出键序（字节级关键）

```
updatedAt, periods, devices, projectsIncomplete, limits,
[sessionDetailsOmitted], [periodProjectsOmitted],
staleAfterMs, historyPreview, historyRevision, deviceHistoryRevision,
fixedRangeRevisions, subscriptionsUpdatedAt, syncSettingsRevisions
```

依据：aggregateDevices 字面量 `{updatedAt, periods, devices, projectsIncomplete}`（usage.js:2022）→
`.limits` 追加（usage.js:2085）→ 两个 omitted 条件追加（usage.js:2086-2087）→ getStats 依次追加其余七键。

- `periods` 内键序固定 today/month/allTime；period 内部键序按 emptyPeriod+addPeriodInto（usage.js:237-285，已移植）。
- `devices` 每项键序（usage.js:2032-2062）：deviceId, hostname, [deviceKind], platform, [osName], [osVersion],
  agentVersion, agentRuntime, updatedAt, receivedAt, ageMs, stale, [trackedClients], [clientStatus], [clientHealth],
  [wslStatus], [projectsEnabled], [allTimeProjectsOmitted], [allTimeProjectsIncomplete], [sessionDetailsOmitted],
  [periodProjectsOmitted], [syncUploadIntervalMs], [periodWindows], periods, limits
  （方括号 = `hasOwn` 条件出现）。
- 哪些来自 store、哪些实时计算：`updatedAt`（聚合时刻本机时钟）、`ageMs`/`stale`（实时）、`periods`/`limits`
  （实时重聚合）、`history*`（实时）、`fixedRangeRevisions`（store+实时有效性判定）、
  `subscriptionsUpdatedAt`/`syncSettingsRevisions`（store 版本戳）。store 里存的是合并后的规范化设备记录。

### 3.3 无缓存

每次调用全量重算（无 memo）。SSE 场景每次 fanout 前都重新 getStats。

---

## 4. getDevices / getHistory（server.js:215-221）

- `getDevices()`：`Object.values(store.devices).map(withoutFixedRangeObservation)` ——
  存储记录原样（合并后的规范化形态），仅剥除 `fixedRangeObservedAt` 阴影键（有该键时返回副本，键序其余不变）。
  数组顺序 = store.devices 的 JS 键序（整型键数值优先，余按插入序）。**不做 normalize、不排序**。
- HTTP：`GET /api/devices` → 200 `{ devices: [...] }`（server.js:589）。
- `getHistory()`：`aggregateHistory(Object.values(store.devices))`，与 getStats 内同一个全量聚合。
- HTTP：`GET /api/history` → 200 聚合历史本体（server.js:590）。

---

## 5. fixed-ranges 端点

### 5.1 快照存储形状

`store.fixedRanges[deviceId]` 两种形态：

- 已发布（fixedRangeUploads.js:221-223）：`{ observedAt, revision, ranges, pages, titleGeneration, retiredRevisions }`。
  `titleGeneration` 键**总存在**（不接受标题时为 null）。ranges 键为日期（daily 模式）或
  yesterday/week/last7/last30（legacy 模式）；pages 是 DetailRow 数组的数组。
- 已退休（fixedRangeUploads.js:15-23）：`{ observedAt, revision: null, pageCount: 0, pages: [], retiredRevisions }`。

### 5.2 getFixedRanges 有效性门（server.js:87-93）

snapshot 可见**当且仅当**全部满足：
1. `snapshot?.revision` 真值（退休态 revision:null → 不可见）
2. `hasCurrentFixedRangeObservation(device)` —— 设备存在且无 fixedRangeObservedAt 阴影
3. `snapshot.observedAt === device.updatedAt` —— 严格字符串相等
4. `rangesMatchDeviceDay(snapshot.ranges, device.periodWindows?.today?.key)`（fixedRangeSync.js:277-294：
   daily 模式要求 ranges 正好是「今天及之前 30 天」共 31 个日期键；legacy 模式按名称校验窗口端点）

任一不满足 → 返回 undefined。设备每次 ingest 更新 updatedAt 后旧快照即失效（客户端靠
fixedRangeRevisions 消失发现需重传）。

### 5.3 acceptFixedRange 包装（server.js:112-129）与 PUT 流程

1. `pages = fixedRangeRequestPages(payload)`（fixedRangeUploads.js:90-111）——三种入站形态：
   - 单页：`payload.pages === undefined` → `[payload]`
   - **batch 压缩形态**：`firstPage !== undefined` → 校验 pages 非空数组、firstPage 非负安全整数、
     `firstPage + pages.length <= 64`(MAX_DAILY_RANGE_PAGES)；数组项为整数时展开为
     `{delta:{baseRevision, basePage:entry, upsert:[], remove:[]}}`；每项补上
     `page = firstPage+offset` 及外层的 revision/observedAt/sessionTitleSyncGeneration
   - **显式数组形态**：`payload.pages` 长度 2..64，页号必须连续、revision/observedAt/sessionTitleSyncGeneration
     首末一致
   - 任一不满足 → null → `acceptFixedRange` 返回 `{status: 400}`（server.js:114）
2. `preserveTitles = acceptsSessionTitles(serverTitlesEnabled, store.syncTitlePolicies[deviceId],
   pages[0]?.sessionTitleSyncGeneration)`（server.js:115）
3. 逐页调 `fixedRangeUploads.accept(deviceId, page, store.devices[deviceId], preserveTitles, published)`
   （server.js:118-126）。`published` 构造（server.js:119-123）：仅当 `previous.revision === page.revision` 时
   用 `{...previous, pageCount: previous.pages.length, rows: previous.pages.length===0 && page.page===0 ? [] : previous.pages[page.page]}`，
   否则原样传 previous。这是**批内重放**支持：同一 revision 的早前页已在 store 里时，用已发布内容自证。
   任一非 200 立即短路返回。
4. 全部接受后 `result.snapshot` 存在 → `publishFixedRanges(deviceId, result.snapshot)`（server.js:127）。
   snapshot 只在最后一页齐时产生（fixedRangeUploads.js:211-223）。

accept 内部状态机（fixedRangeUploads.js:128-224，未移植单元，按原文实现）要点：
- revision 必须匹配 `/^[a-f0-9-]{16,64}$/`、page 非负整数，否则 400
- 设备不存在/有阴影/无 periodWindows.today/`device.updatedAt !== payload.observedAt` → 409
- observedAt 不可解析 → 400；已发布 observedAt 更晚 → 409
- indexDelta/delta 变体：baseRevision 与已发布不符或 titleGeneration 变化 → 409；patch 应用失败 → 400
- 相同 revision 重放：observedAt/titleGeneration/index/页内容不一致 → 409，一致 → 200 `{complete:true}` 无 snapshot
- retiredRevisions 含此 revision 或超 32 次替换 → 409
- stage 容量满（4 台设备）→ **429**
- 页号跳跃/titleGeneration/projectsEnabled 与 stage 不符 → 409
- 中间页 → 200 `{complete:false}`；最后一页解码校验全部 range 失败 → 400，成功 → 200 `{complete:true, snapshot}`

### 5.4 publishFixedRanges（server.js:131-141）

1. 写入 `store.fixedRanges[id] = snapshot`
2. `queuePersist()`——**抛错时回滚**（恢复/删除该键）并外抛
3. `statsListeners.size > 0` → `notifyStatsListeners('fixed-ranges')`
4. `queueStatsBroadcast()` —— 注意广播 reason 最终是 **'ingest'**（见 9.4 flush 硬编码）

### 5.5 PUT /api/fixed-ranges（server.js:519-533）

- **deviceId 校验在读 body 之前**（server.js:520-521）：query 无 deviceId → 400 `{error:'deviceId_required'}`
  （超大 body 也先吃 400）。
- 正常：`{ status, complete } = acceptFixedRange(deviceId, payload)`；
  200 → `{ complete }`；非 200 → 状态码原样 + `{ error: status===409 ? 'fixed_range_revision_mismatch' : 'bad_fixed_range_page' }`
  ——**429 也映射为 bad_fixed_range_page**。
- catch（server.js:529-532）：`payload_too_large` → 413 `{error:'payload_too_large'}`（**无 message、无 connection close，
  与 ingest 路由不同**）；其余一切（含非法 JSON）→ 400 `{error:'bad_fixed_range_page'}`。
- 方法非 PUT/GET 时：有 deviceId 则穿透此块继续向下匹配最终 404；**无 deviceId 则先吃 400**（server.js:521 在方法分派之外）。

### 5.6 GET /api/fixed-ranges（server.js:534-559）

1. 无快照 → 404 `{error:'not_found'}`
2. **legacy 投影**（server.js:539-548）：当 `url.searchParams.get('daily') !== '1'` 且
   `Object.hasOwn(snapshot.ranges, day)`（day = 设备 periodWindows.today.key，即快照是 daily 形态）：
   - `legacyRangeViews.get(snapshot)` —— **WeakMap，键是 snapshot 对象身份**；未命中则
     `legacyFixedRangeView(snapshot.ranges, snapshot.pages, day)` 现算并存入。
   - 失效机制依赖身份：store 里 snapshot 被**整体替换**（重新发布/退休/redact）后旧 WeakMap 条目随对象回收，
     新对象重新计算。对象身份不变（无写入）则缓存持续有效。
   - `view = { ...snapshot, ...legacy }`：legacy = `{ranges, pages}`，两键在 snapshot 中已存在，
     **位置不变、值被替换**；其余键（observedAt/revision/titleGeneration/retiredRevisions）保持原序。
3. 无 `page` 参数 → 200 index：解构剔除 `pages`、`retiredRevisions` 后的其余部分。
   **键序：observedAt, revision, ranges, [titleGeneration]**（titleGeneration 总存在，可能为 null；
   redact 过的快照无此键）。
4. 有 `page` 参数：先比 `url.searchParams.get('revision') !== snapshot.revision`（字符串全等；缺参/不符）
   → 409 `{error:'fixed_range_revision_mismatch'}`；`page` 必须匹配 `/^(0|[1-9]\d*)$/` 否则按 null 处理 → 404；
   `rows = view.pages[Number(page)]`（**legacy 模式下给的是投影页**）；rows 真值 → 200 `{ rows }`，否则 404。
   注意 JS 空数组为真值，但实际页永非空（admitFixedRangePage 拒绝空页）。

### 5.7 readFixedRange（server.js:95-110）

进程内 API（HTTP 未用）：按 name/window/revision 从快照解码单个 period，daily 范围逐日 decode 后 mergePeriods。
Rust 独立二进制可留空实现，但widget host 模式本就不在范围（ADR-001）。

---

## 6. sync content / settings / titles

### 6.1 GET /api/sync/content（server.js:562）

200 `syncContentCapability(serverTitlesEnabled)`，键序（syncContent.js:118-120）：
`{ ok: true, version: 1, sessionTitles: { enabled }, sharedSettings: true }`。无状态、无版本戳。

### 6.2 存储形状

`store.syncSettings[kind]` 文档（syncContent.js:100-116）：`{ version: 1, revision, updatedAt, value }`。
空文档 `{version:1, revision:0, updatedAt:'', value:null}`。**未写入的 kind 不占 store 键**——
getSyncSettings 回退空文档但不回写（server.js:382）。

### 6.3 GET /api/sync/settings/:kind（server.js:564-565）

正则 `^/api/sync/settings/(modelAliases|customPricing|limitAccountPresentation)$`。
200 `{ ok: true, version, revision, updatedAt, value }`——ok 在最前，其余按文档键序。

### 6.4 PUT /api/sync/settings/:kind —— nextSharedSyncDocument 验证顺序（syncContent.js:104-116）

1. `onlyKeys(payload, ['baseRevision','value'])`：payload 非对象/有多余键 → bad_request
   `expected an object containing only baseRevision, value`
2. `baseRevision` 非非负安全整数 → bad_request `baseRevision must be a non-negative integer`
3. **`value` 规范化验证先于 staleness 检查**（syncContent.js:107 在 108 之前）——
   过期写入遇上非法值返回 400 而非 409。三种 kind 的规则在 normalizeSharedSyncValue（syncContent.js:37-98），
   已移植；要点：拒绝整个非法替换而非过滤（注释 syncContent.js:35-36）。
4. `payload.baseRevision !== stored.revision` → 抛 `stale_write`，`error.current = stored`（**当前存储文档**）
5. `stored.revision >= Number.MAX_SAFE_INTEGER` → 裸 Error（无 code）→ 走 fallback 400
6. 新文档 `{ version: 1, revision: stored.revision + 1, updatedAt: new Date().toISOString(), value }`

setSyncSettings（server.js:385-398）：先写内存 → `persist()` **同步**，失败回滚（恢复/删除键、还原 savedAt）并外抛
→ `broadcastStats('sync-settings')`（立即广播，见 9.5）→ 返回新文档。

HTTP 响应：200 `{ ok: true, version, revision, updatedAt, value }`。

### 6.5 PUT /api/sync/titles/:device（server.js:566-586）

- 路径正则 `^/api/sync/titles/([^/]+)$`，匹配**未解码**的 pathname，随后 `decodeURIComponent`（server.js:575）。
- 形状预检（server.js:571-574）：payload 非对象/是数组/含 `enabled` 以外的键/`enabled` 非布尔 →
  400 `{ error:'bad_request', message:'enabled must be a boolean' }`。
- setSyncTitlePolicy（server.js:400-430）顺序：
  1. `enabled === true && !serverTitlesEnabled` → 抛 `forbidden`，message `session title sync is disabled on the server`
  2. `next = nextTitlePolicy(previous, enabled)`：enabled 非布尔抛 bad_request（HTTP 预检已挡）；
     `enabled && previous.enabled` → 返回规范化后的**原 policy**（不加 generation）
  3. **早退**（server.js:408）：`enabled && normalizeTitlePolicy(previous).enabled` → 直接返回 next——
     不 forget 基线、不写 store、不 persist、**不广播**。响应仍是 200 `{ok, enabled, generation}`。
  4. `uploadBaselines.forget(deviceId)`（server.js:409）——同意状态变化打断 delta 链
  5. 写入 policy；`!enabled` 且设备存在 → 设备记录 strip 文本（server.js:414）；
     `!enabled` 且 `previousRanges?.titleGeneration` → redact 或退休快照（server.js:415-418）
  6. `persist()` 同步，失败整体回滚（policy/device/ranges/savedAt）并外抛
  7. `fixedRangeUploads.discard(deviceId)` + `broadcastStats('sync-titles')`
- 响应 200 `{ ok: true, enabled, generation }`（policy 键序 enabled/generation）。
- 墓碑语义：禁用不是删除，`{enabled:false, generation:+1}` 留在 store 防重放（注释 server.js:150）。

### 6.6 该组共享 catch（server.js:577-585），顺序：

1. `stale_write` → 409 `{ error:'stale_write', version, revision, updatedAt, value }`（error 键在前，文档键随后）
2. `forbidden` → 403 `{ error:'forbidden', message }`
3. `payload_too_large` → 413 `{ error:'payload_too_large' }` + shouldKeepAlive=false + connection:close（**无 message**）
4. 其余 → 400 `{ error:'bad_request', message }`

---

## 7. subscriptions

### 7.1 GET（server.js:687-689）

200 `{ ok: true, version, updatedAt, subscriptions }`——store.subscriptions 原样展开，ok 在前。
注释（server.js:685-686）：与其他数据路由同秘钥门，这是用户记钱的唯一位置。

### 7.2 PUT 验证顺序（setSubscriptions，server.js:438-486）

1. `!Array.isArray(subscriptions)` → `bad_subscriptions`，message `subscriptions must be an array`
   （注释 server.js:439-441：非数组会规范化为空列表静默清账，宁可拒绝；有意清空传 `[]`）
2. `isStaleSubscriptionWrite(store.subscriptions, baseUpdatedAt)`（subscriptionDisplay.js:275-279）：
   stored.updatedAt 非空且 `cleanText(baseUpdatedAt) !== storedAt` → stale。空 stored.updatedAt（全新 hub）放行一切。
   抛 `stale_write`，`error.current = store.subscriptions`。
3. 币种白名单（server.js:456-463）：第一个 `entry.currency` trim+uppercase 后不在 CURRENCY_CODES 的条目 →
   `bad_subscriptions`，message `unsupported currency: XXX`
4. `subscriptionDocument(subscriptions, { previousUpdatedAt: store.subscriptions?.updatedAt,
   currencyApi: { normalizeCurrency } })`（subscriptionDisplay.js:251-268）：
   - updatedAt 取当前时刻；**若 <= previousUpdatedAt 则 previous+1ms**（同毫秒双写必须产生不同 token，
     ISO 定宽字符串按字典序即时间序）
   - 逐条 normalizeSubscriptions（已移植；含去重 id、字段清洗；非法条目丢弃而非报错——与 sync settings 相反）
   - 键序 `{ version: 1, updatedAt, subscriptions }`
5. 先写内存再 `persist()` 同步；失败回滚 subscriptions+savedAt 并外抛（注释 server.js:468-470：
   落盘必须先于内存生效，否则重启悄悄回滚这份无处可存的数据）
6. `broadcastStats('subscriptions')`，返回 store.subscriptions

### 7.3 HTTP 错误映射（server.js:696-708）

1. `stale_write` → 409 `{ error:'stale_write', version, updatedAt, subscriptions }`（error 键在前）
2. `bad_subscriptions` → 400 `{ error:'bad_request', message }`
3. `payload_too_large` → 413 `{ error:'payload_too_large', message }` + connection:close（**有 message**）
4. 其余（含非法 JSON）→ 400 `{ error:'bad_request', message }`

成功 200 `{ ok, version, updatedAt, subscriptions }`。

---

## 8. DELETE /api/devices/:id（server.js:711-715）

- 匹配：`req.method === 'DELETE' && url.pathname.startsWith('/api/devices/')`。
  `deviceId = decodeURIComponent(pathname.slice('/api/devices/'.length))`——**空前缀也匹配**（id=''，照常 200）。
- deleteDevice（server.js:350-370）顺序：
  1. `uploadBaselines.forget(deviceId)`
  2. `store.syncTitlePolicies[deviceId] = nextTitlePolicy(previousPolicy, false)` —— **无论设备是否存在都写墓碑**
     （无既有 policy 时生成 `{enabled:false, generation:1}`）
  3. `delete store.devices[deviceId]; delete store.fixedRanges[deviceId]`
  4. `persist()` **同步**，失败整体回滚（policy/device/ranges/savedAt 四处）并外抛 → 路由无 try，
     由外层 catch-all 变 500 `internal_error`
  5. `fixedRangeUploads.discard(deviceId)`
  6. `broadcastStats('delete')`（立即广播）
- 200 `{ ok: true, deviceId }`（键序 ok/deviceId）。删除不存在设备同样 200。

---

## 9. SSE /api/stats/stream

### 9.1 建连（server.js:592-640）

1. 先算 `stats = getStats()`，再 writeHead 200，头：
   `content-type: text/event-stream`、`cache-control: no-cache, no-transform`、`connection: keep-alive`、
   `x-accel-buffering: no`。**无 CORS 头**（不经 sendJson）。
2. client 对象键序：`{ res, freshnessEvents, deltaEvents, streamRevision: null, blocked: false, backlogLimit: 0, needsSnapshot: false }`。
   - `freshnessEvents`：头 `x-token-monitor-stream` trim 后 ∈ {`3`,`4`}（hubProtocol.js:28-30）
   - `deltaEvents`：值为 `4`（hubProtocol.js:32-34）
   - 无头/其他值 → legacy 客户端（只收全量 stats 帧）
3. 若添加前 `sseClients.size === 0`（server.js:629-633）：`lastSseContentKey = hubStatsContentKey(stats)`、
   `lastSseStats = stats`、delta 客户端的 `streamRevision` 置为当前**全局** streamRevision（未递增）。
4. `sseClients.add(client)`；心跳 `setInterval(30000)`：仅 `!client.blocked` 时写 `': hb\n\n'`（server.js:635-637）。
5. 初始帧（server.js:638-639）：事件名 **`snapshot`**，data 键序
   `{ type:'stats', reason:'snapshot', stats, at, ...(Number.isSafeInteger(client.streamRevision) ? { revision } : {}) }`。
   序列化格式（hubProtocol.js:180-182）：`event: <name>\ndata: <JSON.stringify(data)>\n\n`。

### 9.2 广播状态变量

- `streamRevision`：hub 全局单调计数，每次 prepareSseFanout 前 `++`（server.js:279, 303）。sseClients 为空时不递增。
- `lastSseContentKey`/`lastSseStats`：上一次 fanout 建立的内容指纹与 stats 基线（对象引用！）。
- 最后一个客户端断开时（cleanup，server.js:606-611）：两者清空、broadcastTimer 清除。

### 9.3 fanout 帧类型选择（prepareSseFanout，hubProtocol.js:199-248，已移植）

输入 reason/stats/at/lastContentKey/previousStats/revision/客户端构成/allowFreshness：
- `unchanged = lastContentKey 非空 && nextContentKey === lastContentKey`；`useFreshness = allowFreshness && unchanged`
- 全量 stats 帧：`!useFreshness || hasLegacyClients || hasDeltaClients` 时构造，
  `event: stats`，data 键序 `{type:'stats', reason, stats, at, ...(hasDeltaClients ? {revision} : {})}`
- freshness 帧：仅 `useFreshness && hasFreshnessClients`；data 键序
  `{type:'freshness', reason, stats:{updatedAt, staleAfterMs, [sessionActivityObservedAt], [limits:{updatedAt}], devices:[…]}, at}`
  （hubProtocol.js:129-153；设备项含 deviceId/updatedAt/receivedAt/ageMs/stale/[sessionActivityObservedAt]/[clientHealthObservedAt]）
- delta 帧（仅 hasDeltaClients）：
  - `previousStats && useFreshness` → freshness 事件加 baseRevision/revision（event 名仍为 `freshness`）
  - `previousStats && allowFreshness`（即内容变了）→ `event: delta`，data 键序
    `{type:'delta', reason, baseRevision, revision, patch, at}`，patch = statsPatch(previousStats, stats)（hubDelta.js:10-38）
  - **体积门**（hubProtocol.js:236-244）：delta UTF-16 长度×3 < stats 长度 → 采用；delta 长度 ≥ stats 长度×3 → 放弃；
    之间则精确 UTF-8 编码比较。不采用则无 delta 帧（delta 客户端收全量）
- 内容指纹 hubStatsContentKey（hubProtocol.js:105-127）：剔除 updatedAt/receivedAt/ageMs、limits.updatedAt，
  liveActivity.observedAt 归约为布尔，clientHealth.observedAt 归约为布尔——这些走 freshness，其余变化都要全量。

### 9.4 两条广播路径（关键不对称）

**A. 防抖路径 queueStatsBroadcast**（server.js:311-314）：仅 `sseClients.size > 0` 且无现存 timer 时
`setTimeout(flushQueuedStatsBroadcast, max(0, Number(broadcastDelayMs) || 0))`——**保留第一个 deadline**，
期间所有 ingest/fixed-ranges 写入合并为一次 fanout。flush（server.js:292-309）：
- **reason 硬编码 `'ingest'`**——连 publishFixedRanges 触发的广播也叫 ingest
- `allowFreshness` 缺省 true → 内容未变时 freshness/delta 客户端收小帧
- 触发方：ingestRecord（server.js:346）、publishFixedRanges（server.js:140）

**B. 立即路径 broadcastStats(reason)**（server.js:264-290）：
- 先清待发的 broadcastTimer（吞掉未发的防抖广播）
- `sseClients.size === 0 && statsListeners.size === 0` → 直接返回（**连 stats 都不算**）
- **`allowFreshness: false`**（server.js:281）——永远全量 stats 帧；对 delta 客户端也不产生 delta 帧
  （prepareSseFanout 里两条 delta 分支都要求 useFreshness 或 allowFreshness）
- 触发方及 reason：deleteDevice `'delete'`、setSyncSettings `'sync-settings'`、
  setSyncTitlePolicy `'sync-titles'`、setSubscriptions `'subscriptions'`
- `notifyStatsListeners(reason, sseClients.size > 0 && statsListeners.size > 0 ? getStats() : stats, at)`
  （server.js:289）——两类听众并存时**第二次** getStats，防止内嵌 widget 的本地标注污染 SSE delta 基线对象
  （注释 server.js:287-288）。Rust 独立二进制 statsListeners 恒空（见 13.6），但此分支行为要保持语义一致。

两路径共同：`lastSseContentKey = frames.contentKey`、`lastSseStats = stats`（基线对象引用更新）、
fanoutSseFrames 分发。

### 9.5 逐客户端帧选择与写（server.js:252-256，hubProtocol.js:250-256）

```
sseFrameForClient(frames, client):
  deltaEvents → (frames.delta 且 client.streamRevision === frames.baseRevision) ? frames.delta : frames.stats
  unchanged && freshnessEvents → frames.freshness
  否则 → frames.stats
```

fanout 按 sseClients **Set 插入序**遍历；写成功且是 delta 客户端 → `client.streamRevision = frames.revision`
（server.js:254）。新加入客户端 streamRevision 为 null ≠ baseRevision → 第一帧必全量，写成功后并入 delta 链。

### 9.6 背压（server.js:230-250, 613-626）

writeSseFrame：
1. 空帧直接 false
2. `client.blocked && (client.needsSnapshot || res.writableLength + frameBytes > client.backlogLimit)`
   → 置 `needsSnapshot = true`、**跳帧**返回 false（注释 server.js:230-232：预算内保序排队，
   超预算合并为一次重同步；预算 = 阻塞时 writableLength + 1 MiB，SSE_BACKLOG_LIMIT_BYTES hubProtocol.js:12）
3. `res.write(frame)` 返回 false 且未 blocked → `blocked = true`，`backlogLimit = writableLength + 1MiB`，
   `res.once('drain', client.onDrain)`
4. write 抛异常 → `client.cleanup()`，false

onDrain（server.js:613-626）：`blocked = false`；有 needsSnapshot 则清除后写**重同步帧**——
事件名 **`stats`**（注意不是 snapshot），data `{type:'stats', reason:'snapshot', stats: lastSseStats,
at: 当前时刻, ...(client.deltaEvents ? { revision: streamRevision } : {})}`——**用全局最新基线与全局 revision**；
写成功且 delta 客户端 → `client.streamRevision = streamRevision`。失败 → cleanup。

### 9.7 关闭行为

- `res.on('close', cleanup)`、`res.on('error', cleanup)`（server.js:627-628）。
- cleanup（server.js:602-612）：清心跳、摘 drain 监听、移出 sseClients；**最后一个离开时**重置
  lastSseContentKey/lastSseStats、清除 broadcastTimer。
- stop() 时（server.js:755-758）：逐客户端 cleanup + `res.end()`。

---

## 10. 认证（http.js:72-89，server.js:517）

- `isAuthorized(req, secret)`：**secret 为空 → 永远放行**。否则 `timingSafeEqualText(requestSecret(req), secret)`。
- `requestSecret`：authorization 头**大小写不敏感**匹配 `bearer ` 前缀 → 取原串 slice(7) trim；
  否则 `x-token-monitor-secret` 头 trim。**query string 不接受**（tests/hub/server.test.js:88 明确钉死）。
- 比较方式：双方各取 SHA-256 摘要后 `crypto.timingSafeEqual`——等长输入不泄露 secret 长度（http.js:78-84 注释）。
- **跳过认证的路由**：`OPTIONS *`（server.js:500，204 空体）与 `GET /api/health`（server.js:503-515）。
  其余一切（含未知路径的 404）都在认证门后——未认证请求连 404 都拿不到，只有 401 `{error:'unauthorized'}`。
- 无 secret 时绑定地址收敛（resolveBindHost，server.js:52-56）：请求 host 非 loopback（127.0.0.1/localhost/::1，
  大小写不敏感）→ 强制 `127.0.0.1`；注释 server.js:48-51 说明缘由。

---

## 11. 启动 / 关闭

### 11.1 standalone 入口（server.js:789-824）

1. `loadDotEnv()`（projectRoot/.env，dotenv quiet）
2. `parseArgs`（config.js:23-43）：`--k=v` / `--k v` / `--flag`；值不以 `--` 开头才被消费
3. `--persistIntervalMs` 无值（flag 形态或空串）→ stderr `Hub failed to start: --persistIntervalMs requires a numeric value` + exit 1
   ——**即使 env 有有效值也失败**（CLI 优先于 env 且先校验）
4. 参数优先级：`--port || TOKEN_MONITOR_PORT || 17321`（`||` 链）；host/secret/staleAfterMs/dataFile 同构；
   persistIntervalMs 用 `??` 链（`--persistIntervalMs ?? env ?? 0`）。全部经 `Number()`/`String()` 转换。
5. `createHub` 校验 persistIntervalMs：非有限/<0/>2147483647 → RangeError 抛出（server.js:70-72），
   standalone 中未捕获 → 崩溃退出（栈踪迹 + 非零码）
6. `process.once('SIGINT'|'SIGTERM')` → `hub.stop()`；stop 失败 → stderr `Hub failed to stop: …` + exitCode=1
7. 启动成功日志（字节级，server.js:814-818）：
   ```
   Token Monitor hub listening on http://<bindHost>:<port>
   Data file: <dataFile>
   Persistence interval: <persistIntervalMs>ms
   ```
   无 secret 时追加 warn：`Warning: TOKEN_MONITOR_SECRET is not set, so the hub is bound to <bindHost> (localhost only) to keep account identity off the network. Set a secret to accept connections from other devices.`
8. listen 失败 → stderr `Hub failed to start: <message>` + exit 1

### 11.2 start()（server.js:731-745）

- `stopPromise` 存在 → reject `Hub is stopping`（关闭排水期间不可重启入场）
- `stopping = false`；listen 一次性 error/listening 竞速；**listening 时若 persistPending 残留重新 queuePersist**
  （stop 失败重试场景，server.js:738）
- `server.listen(port, bindHost)`

### 11.3 stop()（server.js:747-780）

1. 幂等：stopPromise 共享；`stopping = true`（此后新请求 503、ingest() 拒绝、queuePersist 不再排新 timer）
2. 清 persistTimer/broadcastTimer；逐 SSE 客户端 cleanup + `res.end()`
3. **排水前第一次 flush**：`persistPending` 则 persist()，失败仅 log（`Hub failed to save before draining requests:`），
   注释 server.js:759-760——被确认的上传即使别的请求挂死也要落盘，瞬态失败还有第二次机会
4. `deadline = setTimeout(server.closeAllConnections, 5000)`（SHUTDOWN_DRAIN_TIMEOUT_MS，server.js:46），unref
5. `server.close` 回调：clearTimeout(deadline)；**最终 flush**——`persistPending` 再 persist()，
   这次失败会 reject stop（含排水期间完成 body 的上传，注释 server.js:769）；
   close 错误非 ERR_SERVER_NOT_RUNNING → reject
6. `stopPromise.finally(() => stopPromise = null)`——stop 可重入，失败后能再 stop

### 11.4 请求层关闭联动（server.js:720-729, 493-499）

- 每个响应 finish 后：stopping 中 → `server.closeIdleConnections()`（keep-alive 空闲连接即关，不等 5s 强清）
- stopping 中**所有**请求（含 health）→ 503 `{error:'hub_stopping'}` + `connection: close` 头 +
  `res.shouldKeepAlive = false`——已accept的 socket 可以发完头部但不准入新工作（注释 server.js:494-495）
- handleRequest 未捕获异常 → log + 500 `{error:'internal_error', message}`（server.js:725-728）

---

## 12. 错误响应矩阵

通用：一切经 sendJson 的响应都带 CORS 头（http.js:11-18）+ `cache-control: no-store` + content-length；
body ≥ 1024 字节且客户端 `accept-encoding` 含 gzip（q>0，支持 `*` 通配，hubProtocol.js:40-53）
→ gzip（zlib level 1 = Z_BEST_SPEED）+ `content-encoding: gzip` + `vary: accept-encoding`。
「connclose」= shouldKeepAlive false + `connection: close` 头。

| 路由 | 条件 | 状态 | body（键序） | 备注 |
| --- | --- | --- | --- | --- |
| 任意 | stopping | 503 | `{error:'hub_stopping'}` | connclose |
| OPTIONS 任意 | — | 204 | 空 | 无认证 |
| 任意（health 外） | 认证失败 | 401 | `{error:'unauthorized'}` | |
| 任意 | 未捕获异常 | 500 | `{error:'internal_error', message}` | |
| 任意 | 路由未命中 | 404 | `{error:'not_found'}` | 过了认证才有 |
| PUT/GET fixed-ranges | 无 deviceId | 400 | `{error:'deviceId_required'}` | 读 body 之前 |
| PUT fixed-ranges | body 超大 | 413 | `{error:'payload_too_large'}` | 无 message 无 connclose |
| PUT fixed-ranges | 非法 JSON 等 | 400 | `{error:'bad_fixed_range_page'}` | |
| PUT fixed-ranges | accept 400/429 | 400/429 | `{error:'bad_fixed_range_page'}` | |
| PUT fixed-ranges | accept 409 | 409 | `{error:'fixed_range_revision_mismatch'}` | |
| PUT fixed-ranges | 成功 | 200 | `{complete}` | |
| GET fixed-ranges | 无快照 | 404 | `{error:'not_found'}` | |
| GET fixed-ranges | revision 不符 | 409 | `{error:'fixed_range_revision_mismatch'}` | |
| GET fixed-ranges | 页号非法/越界 | 404 | `{error:'not_found'}` | |
| GET fixed-ranges | index | 200 | `{observedAt, revision, ranges, [titleGeneration]}` | |
| GET fixed-ranges | 页 | 200 | `{rows}` | |
| GET sync/settings/:kind | — | 200 | `{ok, version, revision, updatedAt, value}` | |
| PUT sync/settings | 形状/值非法 | 400 | `{error:'bad_request', message}` | 先于 staleness |
| PUT sync/settings | baseRevision 不符 | 409 | `{error:'stale_write', version, revision, updatedAt, value}` | |
| PUT sync/settings/titles | body 超大 | 413 | `{error:'payload_too_large'}` | connclose，无 message |
| PUT sync/titles | enabled 形状 | 400 | `{error:'bad_request', message:'enabled must be a boolean'}` | |
| PUT sync/titles | server 未启用标题同步 | 403 | `{error:'forbidden', message}` | |
| PUT sync/titles | 成功 | 200 | `{ok, enabled, generation}` | 重复 enable 也 200 |
| POST ingest* | prepare invalid | 400 | `{error:'invalid_upload_delta'}` | 无 message |
| POST ingest* | 基线不符 | 409 | `{error:'upload_baseline_mismatch'}` | |
| POST ingest* | prepare 413 | 413 | `{error:'payload_too_large'}` | 无 message 无 connclose |
| POST ingest* | readJsonBody 413 | 413 | `{error:'payload_too_large', message}` | connclose |
| POST ingest* | 缺 deviceId | 400 | `{error:'deviceId_required'}` | |
| POST ingest/compact | fixed-range 前置校验 | 409 | `{error:'fixed_range_revision_mismatch'}` | 直接 return |
| POST ingest* | 非法 JSON/其他一切 | 400 | `{error:'bad_request', message}` | |
| POST ingest* | 成功 | 200 | 见 2.7 | |
| PUT subscriptions | 非数组/币种 | 400 | `{error:'bad_request', message}` | |
| PUT subscriptions | stale | 409 | `{error:'stale_write', version, updatedAt, subscriptions}` | |
| PUT subscriptions | 413 | 413 | `{error:'payload_too_large', message}` | connclose |
| PUT subscriptions | 成功 | 200 | `{ok, version, updatedAt, subscriptions}` | |
| GET subscriptions | — | 200 | `{ok, version, updatedAt, subscriptions}` | |
| DELETE devices/:id | — | 200 | `{ok, deviceId}` | 不存在也 200 |
| DELETE devices/:id | persist 失败 | 500 | `{error:'internal_error', message}` | 已回滚 |
| GET stats/devices/history | — | 200 | 见 3/4 节 | |

方法/路径错配边角：
- `POST /api/fixed-ranges`（无 deviceId）→ 400 deviceId_required；**有** deviceId → 404 not_found（穿透）
- `GET /api/sync/settings/<kind>` 以外的 settings 路径 → 404（正则只认三种 kind）
- DELETE `/api/devices/`（空 id）→ 200 `{ok, deviceId:''}`
- GET ingest 路径 / PUT stats 等方法错配 → 404

---

## 13. Rust 接线难点清单

### 13.1 对象身份缓存：legacyRangeViews（WeakMap）

JS 用语义：缓存键是 store 里 snapshot 的**对象身份**，替换即失效。Rust 没有 WeakMap/身份语义，建议：
- 给每个 fixed-range 快照在写入 store 时附带一个**单调递增的内部代际号**（不序列化进 wire/数据文件的旁表，
  或包一层 `{ inner, generation }` 结构），legacy 视图缓存键用 `(deviceId, generation)`；
- 或者更简单：凡是替换 `store.fixedRanges[id]` 的写点（publishFixedRanges、retire/redact、deleteDevice、
  setSyncTitlePolicy）同步使该设备缓存失效。因为**替换是整个对象替换**（JS 里从不原地 mutate snapshot），
  按写点失效与按身份失效完全等价。推荐后者——所有写点本文已列全（server.js:133, 342, 359, 416-417, 163）。
- 注意缓存的是 `legacyFixedRangeView` 的计算结果 `{ranges, pages}`，日界线变化不影响（day 来自设备记录，
  设备记录变化必然伴随 ingest → snapshot 因 observedAt 不等而失效 404，无所谓缓存命中）。

### 13.2 SSE 流与背压

- axum/tokio 的背压语义与 Node `res.write()===false`+`drain` 不同。需要按语义而非 API 复现：
  每个 SSE 客户端一个 mpsc/有界队列或直写 task；跟踪「在途+排队字节数」，
  实现 `blocked / backlogLimit(=阻塞时writableLength+1MiB) / needsSnapshot / drain-resync` 状态机。
  writableLength 在 Rust 侧没有直接对应——建议用「已写入 channel 但未 flush 完的字节计数」模拟，
  hyper 的 `poll_ready`/flush 完成后视为 drain。
- 心跳 30s、广播防抖 broadcastDelayMs、shutdown 5s 排水都是定时器行为；tokio interval/timeout 直接对应，
  注意 queueStatsBroadcast 的「保留第一个 deadline」语义（已存在 timer 不重置）。
- 帧字节内容已由 hubprotocol-rs 保证；接线层只需保证：fanout 遍历顺序 = 客户端加入顺序、
  per-client streamRevision 更新时机（写成功后）、跳帧/重同步语义、最后客户端离开重置基线与 timer。
- 验证按 ADR-006：不进 HTTP replay，双 hub 事件序列对照。

### 13.3 闭包可变状态与并发模型

JS 单线程语义：所有 store 读写、stages、baselines、SSE 集合操作都是「运行到完成」，
不存在两个 handler 交错。Rust 侧最简单等价：**单 Mutex<HubState> 串行化全部 store 操作**
（脚手架已是 OnceLock<Mutex<Hub>> 方向），SSE 写出走 per-client channel 把锁内生成的帧异步 flush。
千万别把 lock 持过 .await——在锁内算好帧字节再释放。
异步交错点差异：JS 中 readJsonBody 完成前其他请求可进来；body 读完后的处理是原子的。
Rust 在「body 收齐后」拿锁即可等价。

### 13.4 crypto.randomUUID

两处：uploadDelta.js:35 commit 基线 revision、fixedRangeSync.js:119 redact 快照 revision。
格式是随机 v4 UUID（hex+连字符，小写）。`uuid` crate 的 `Uuid::new_v4().to_string()` 字节兼容。
另 fixedRangeUploads 的 revision 输入校验 `/^[a-f0-9-]{16,64}$/`（不是严格 UUID 形）原样保留。

### 13.5 时钟依赖

- `new Date().toISOString()`：UTC、毫秒固定三位、`YYYY-MM-DDTHH:MM:SS.sssZ`。timeutil.rs 已有。
- 调用点密集且**每次独立取值**：persist savedAt、ingest receivedAt、aggregate updatedAt（aggregateDevices 内部
  `new Date().toISOString()`，usage.js:2022）、广播 at、SSE 帧 at、subscriptionDocument updatedAt、bump 逻辑
  Date.parse(previous)+1。字节级 replay 靠 `[..]` 通配符归一化（ADR-002），但相对顺序敏感
  （如 subscriptions 的同毫秒 bump）必须真实时钟。
- `Date.parse` 容错差异：JS 接受多种格式，Rust parse_iso_ms 只认 ISO。wire 上出现的都是 ISO，
  但 `isPlausibleProducerDay`、`rememberFixedRangeObservation` 等依赖 NaN 语义（解析失败 → NaN → 比较 false），
  Rust 侧用 Option 映射时保持「None 参与比较恒 false」。

### 13.6 statsListeners 恒空化

host 模式 widget 不在范围（ADR-001）→ Rust 二进制里没有任何途径注册 onStats 监听器，statsListeners 恒空。
推论：`notifyStatsListeners` 全是死代码；`broadcastStats` 里「两类听众并存时第二次 getStats」的分支永不触发；
ingest/publishFixedRanges 里的 `statsListeners.size > 0` 判断恒 false。**建议保留分支结构但常量折叠**，
并在代码注释说明，避免未来误删语义（若 Rust 侧永远无此 API，可直接省略，差异不可观测）。

### 13.7 gzip 字节级

Node zlib level 1（Z_BEST_SPEED）的 deflate 输出与 flate2 默认后端（miniz_oxide）**不保证字节一致**。
若 replay 比较解压后内容则无妨；若压缩字节也纳入对比，flate2 必须启用 `zlib` feature 链接系统 zlib
（与 Node 同源）。压缩触发条件（≥1024 字节 + accept-encoding 协商含 q 值与通配）在 hubprotocol-rs 已有，
接线层照用。

### 13.8 JS 对象键序：整型键数值优先

serde_json preserve_order 只有插入序。任何把**设备 id 等外部字符串**用作对象键再序列化的地方，
若键是 `"0"…"4294967294"` 形（无前导零），V8 会把它排到最前。受影响位置：store.devices（影响
getDevices 数组顺序与数据文件）、store.fixedRanges、fixedRangeRevisions、syncSettings、syncTitlePolicies、
以及 usage 聚合内所有以客户端/模型/项目/会话名为键的 map（这些已由各单元 crate 在 js 语义层处理）。
接线层新增对象时务必经统一的「JS 键序插入」helper，而不是裸 serde_json Map。

### 13.9 URL 解析与百分解码

- JS `new URL()` 的 pathname **保持百分编码**；`/api/sync/titles/:device` 与 `DELETE /api/devices/:id`
  先按编码态匹配再 decodeURIComponent。`%2F` 不构成路径段分隔。axum 的 `uri.path()` 同样是编码态，
  但需要自己实现段匹配与 decode（axum 的 Path extractor 会解码且对嵌套路径语义不同——建议手写字段串匹配）。
- decodeURIComponent 对非法序列抛 URIError → 走 400/500 路径。Rust 侧 percent-encoding crate 行为差异
  （`%` 后跟非 hex）需对齐：JS 抛错，percent-encoding 默认不抛。建议：decode 失败按 JS 的 URIError 处理
  （进 catch-all → 400/500）。
- `url.searchParams.get`：首次出现值、已解码、`+` 在 query 中表示空格（URL 规范）。`has`/`get` 语义照此。

### 13.10 错误对象的三通道

JS 错误通过 `error.message` / `error.code` / `error.status` 三个通道携带信息，catch 分支顺序决定优先级
（如 prepare 的 payload_too_large 带 status 走第一分支 → 响应形态与 readJsonBody 的 413 不同）。
Rust 侧建议 hub 内部统一 `struct HubError { message, code: Option<&str>, status: Option<u16> }`，
严格按各路由 catch 链顺序匹配，不要合并「看起来相同」的分支。

### 13.11 持久化时机与回滚不对称

逐条复现，不要「统一事务化」：
- ingest：写内存 → queuePersist 失败**不回滚**（记录已在内存，调用方却收到错误）
- publishFixedRanges/deleteDevice/setSyncSettings/setSyncTitlePolicy/setSubscriptions：persist 失败**回滚**
- 启动清理/ stop flush / deleteDevice / subscriptions / settings / titles 用**同步 persist**（即使
  persistIntervalMs > 0）；只有 ingest 与 publishFixedRanges 走 queuePersist（间隔模式防抖）。
  注意 publishFixedRanges 调的是 queuePersist——persistIntervalMs>0 时它根本不会同步失败，
  回滚分支只在 ==0 时可达。
- 文件格式：紧凑 JSON（space=0）+ 尾部单个 `\n`，tmp+rename。savedAt 在序列化前写入 store 本身。

### 13.12 shutdown 语义

axum graceful shutdown 只等连接排空，不原生提供「5s 后强清全部连接 + 逐请求 finish 后关空闲 +
停止准入新 SSE」的组合。需要：`stopping` 原子标志（路由层 503）、SSE 客户端注册表逐 end、
drain 超时 task 强制 close、排水前后两次 persist flush。SIGINT/SIGTERM 各 once 注册，
stop 幂等共享 future（stopPromise 语义）。

### 13.13 数字格式化

已节流进 json.rs（zmij_ecma shortest-round-trip）。接线层新增数字输出（如 content-length、
stats 内的整数）注意：JS 里 `Math.round`/`toFixed(6)` 的结果序列化走 Number→string 规则；
`-0` 序列化为 `0`；NaN/Infinity 在 JSON.stringify 里是 `null`。不要直接用 Rust `{}` 格式化 f64。

### 13.14 启动参数与 env 细节

- `||` 与 `??` 链的差异（persistIntervalMs 用 `??`：`--persistIntervalMs 0` 显式零不被 env 覆盖；
  其他参数空串/0 会被 `||` 链跳过）。
- `--persistIntervalMs` 无值即死（在 env fallback 之前）。
- createHub 的 RangeError 校验在 standalone 无捕获 → panic 级退出，Rust 侧打印对齐 stderr 格式即可
  （该行本就是进程死亡信息，不进 wire）。
- `--syncSessionTitles` / `--sync-session-titles` 两种拼写都认，env `TOKEN_MONITOR_SYNC_SESSION_TITLES`
  按 syncSessionTitlesEnabled 的 1/true/yes/on 规则。
- dataFile 默认值是 `path.join(projectRoot(), 'data', 'devices.json')`（server.js:67, 801），
  其中 `projectRoot()` 是**config.js 文件位置的上两级**（config.js:8-10），即 JS 仓库根，不是进程 cwd。
  Rust 二进制没有等价锚点——ADR-010 决策：不提供默认值，`--dataFile`/`TOKEN_MONITOR_DATA_FILE`
  缺失即启动失败（有意偏差，fail-fast 优于不可移植的隐式默认）。
- 以上各条已在 rust/app 落地（2026-11-27 启动对齐）：`||`/`??` 链按 JS 短路语义、persistIntervalMs
  裸旗标在 env fallback 之前即死、RangeError 文案与退出码、port 范围校验的 libuv 文案、
  启动日志三行字节级一致、plain `PORT` env 与 node 一样不读。tests/startup.rs 集成测试钉住。
