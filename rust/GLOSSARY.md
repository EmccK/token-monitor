# GLOSSARY.md — 领域术语对照

原 JS 术语 → Rust 命名。每个单元移植时沿用,保证全项目一致。

| 术语 | 含义 | Rust 命名 |
| --- | --- | --- |
| device record | 一台设备上报的用量快照(wire 主体) | `DeviceRecord` |
| ingest | 设备上报 POST 行为及合并逻辑 | `ingest` / `ingest_record` |
| period / periodWindows | today/month/allTime 及昨天/周/7天/30天扫描周期 | `Period` / `PeriodWindows` |
| clients | 被追踪的 AI 客户端(claude/codex/…)分区键 | `clients` (serde map, 保序) |
| aggregate / aggregateDevices | 多设备合并为 stats 响应 | `aggregate_devices` |
| history / aggregateHistory | 日粒度历史聚合 | `aggregate_history` |
| historyPreview / historyRevision | stats 里的历史摘要与版本戳 | `history_preview` / `history_revision` |
| fixed ranges | 设备上传的分页扫描周期快照(yesterday/week/7d/30d/daily) | `FixedRangeSnapshot` |
| fixed-range page / revision | 分页上传的页与版本号;不匹配返回 409 | `page` / `revision` |
| upload delta / baselines | 增量上传:hub 记录每设备基线,设备只发差异 | `UploadBaselines` |
| compact ingest | `/api/ingest/compact` 仅历史+固定范围的上报 | `compact` |
| subscriptions | 用户订阅记录(金额),hub 级共享文档 | `SubscriptionDocument` |
| stale write | 基于 baseUpdatedAt 的写冲突,409 | `stale_write` |
| sync settings | modelAliases/customPricing/limitAccountPresentation 三类共享设置 | `SyncSettings` |
| sync content | 共享同步文档(syncContent.js) | `SyncContent` |
| session titles / title policy | 会话标题同步开关及按设备策略(含 tombstone) | `TitlePolicy` |
| SSE frames | snapshot(全量)/ freshness / delta 三种帧 + `: hb` 心跳 | `SseFrame` |
| streamRevision | SSE delta 流的单调版本号 | `stream_revision` |
| hubStatsContentKey | stats 内容指纹,用于跳过无变化广播 | `hub_stats_content_key` |
| stale device | updatedAt 超过 staleAfterMs 的设备,聚合时剔除 | stale 判断 `is_stale` |
| hubBuild | 内容寻址的 hub 构建身份(core/runtime revision+hash) | `HubBuild` |
| clientHealth | 各客户端来源健康度(采集异常) | `client_health` |
| sessionLive | 活跃会话速率投影 | `session_live` |
| limits (core) | 额度/配额窗口聚合(limits/core.js) | `limits` |
| balance / credits | windows[].metric==='credits' 的余额显示 | `balance` |
| wire shape | 线上 JSON 契约,字节级兼容对象 | wire(不翻译) |
| tokscale | 扫描器二进制,产生设备侧原始用量(hub 只见其聚合结果) | 不涉及(hub 之外) |
| mergePeriods | 多周期用量合并(usage.js) | `merge_periods` |
| stripSessionTextFromDeviceRecord | 按标题策略移除会话标题/文本 | `strip_session_text` |
| normalizeClientName | 客户端名规范化(分区键不动点) | `normalize_client_name` |
