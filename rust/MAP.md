# MAP.md — token-monitor hub Rust 移植地图

**目标**: 独立 Rust 二进制,字节级替代 `node src/hub/server.js`(npm run hub),replay 100%,fallback 0,lift 后纯 Rust。
决策索引见 [DECISIONS.md](DECISIONS.md)(ADR-001~012);术语见 [GLOSSARY.md](GLOSSARY.md)。

## 状态图例

`open` / `claimed by <session> <date>` / `done`(附 gate+diff 结果)/ `n/a`(不测单元的 glue)

## 阶段

| 阶段 | 状态 |
| --- | --- |
| 1. 脚手架 + ADR | done (2026-11-26) |
| 2. app record 录制 + 原版 replay 100% | done (2026-11-26 初版 377;2026-11-27 v2 语料 387 含 fixed-range 正向链) |
| 3. front-door 脚手架 + replay 100% | done (2026-11-26, fallback 99.7%) |
| 4. 逐波移植 + wire | done (23 单元全部 done/n/a;全部路由纯 Rust,HTTP replay 398/398 fallback 0.0%) |
| 5. SSE 对照验证(ADR-006) | done (2026-11-27,rust/verify-sse.mjs 9 场景 142 项全过) |
| 6. lift + 三平台构建 | done (2026-11-27:纯 Rust 二进制,前门/代理已拆;macOS arm64 运行验证+linux x86_64 qemu smoke+windows-gnu 交叉链接,见 ADR-011/012) |

## 单元(按依赖波次;行数为 JS 行数)

### wave 0 — 叶子模块
| 单元 | JS 文件 | 行数 | 状态 |
| --- | --- | ---: | --- |
| config | src/shared/config.js | 158 | n/a (hub-shell 纯 IO/env 解析，前门 hub::config_from_argv 已覆盖，app replay 验证) |
| currency | src/shared/currency.js | 104 | done (gate✓ 378/378) |
| device-kind | src/shared/deviceKind.js | 14 | done (gate✓ 12/12) |
| hub-build-identity | src/shared/hubBuildIdentity.js(+registry.json 数据) | 37 | done (gate✓ 35/35,wired GET /api/health) |
| hub-delta | src/shared/hubDelta.js | 120 | done (gate✓ 218/218,78% cov——余行为故意排除的客户端接收器) |
| limits-products | src/shared/limits/products.js | 14 | done (gate✓ 12/12) |
| limits-providers | src/shared/limits/providers.js | 152 | done (gate✓ 44/44) |
| project-key | src/shared/projectKey.js | 23 | done (gate✓ 101/101) |
| providers-core-policies | src/shared/providers/*/corePolicy.js + paths/identity/sessionGuard(13 文件合并) | ~800 | n/a (核心已吸收进 limits-core dispatch；reasonix/sessionGuard 单独过 gate) |
| session-activity-providers | src/shared/sessionActivityProviders.js | 19 | done (gate✓ 12/12) |
| subscription-display | src/shared/subscriptionDisplay.js | 736 | done (gate✓ 2886/2886, cov 99%) |
| sync-upload-interval | src/shared/syncUploadInterval.js | 38 | done (gate✓ 300/300) |

### wave 1
| 单元 | JS 文件 | 行数 | 状态 |
| --- | --- | ---: | --- |
| client-health | src/shared/clientHealth.js | 531 | done |
| history | src/shared/history.js | 675 | done |
| hub-protocol | src/shared/hubProtocol.js | 278 | done (gate✓ 742/742) |
| session-live | src/shared/sessionLive.js | 295 | done |
| upload-delta | src/shared/uploadDelta.js | 61 | hub-shell:工厂+随机 revision,随 ingest/delta 接线由 HTTP replay 验证 |

### wave 2
| 单元 | JS 文件 | 行数 | 状态 |
| --- | --- | ---: | --- |
| http | src/shared/http.js | 99 | open |
| limits-provider-policies | src/shared/limits/providerPolicies.js | 29 | n/a (absorbed into limits-core dispatch) |

### wave 3
| 单元 | JS 文件 | 行数 | 状态 |
| --- | --- | ---: | --- |
| limits-core | src/shared/limits/core.js | 808 | done (gate✓ 765/765, cov 86%) |

### wave 4
| 单元 | JS 文件 | 行数 | 状态 |
| --- | --- | ---: | --- |
| sync-content | src/shared/syncContent.js | 201 | done (gate✓ 678/678) |
| usage | src/shared/usage.js | 2479 | done (gate✓ 1268/1268) |

### wave 5/6
| 单元 | JS 文件 | 行数 | 状态 |
| --- | --- | ---: | --- |
| fixed-range-sync | src/shared/fixedRangeSync.js | 349 | done (gate✓ 4304/4304) |
| fixed-range-uploads | src/shared/fixedRangeUploads.js | 233 | 纯函数 done (gate✓ 1659/1659);createFixedRangeUploads 状态机已随 ingest/fixed-ranges 接线,HTTP replay 验证 |

### glue(不进单元循环,由 HTTP replay 证明)
| 部分 | 来源 | 状态 |
| --- | --- | --- |
| server shell:store、路由、auth、shutdown | src/hub/server.js | done (replay + tests/startup.rs 集成测试) |
| SSE fanout/心跳/背压 | src/hub/server.js + hubProtocol.js | done (verify-sse.mjs 双 hub 对照) |
| 持久化 writeJsonAtomic/queuePersist | src/hub/server.js + config.js | done (时序语义实证,见 HANDOFF) |

## 路由 → 依赖单元(wire 顺序参考)

| 路由 | 依赖 |
| --- | --- |
| GET /api/health | hub-build-identity, config |
| GET /api/stats, /api/devices, /api/history | usage, history, subscription-display, sync-content, client-health, session-live, fixed-range-sync |
| POST /api/ingest* | usage, upload-delta, fixed-range-sync, fixed-range-uploads, hub-protocol |
| PUT/GET /api/fixed-ranges | fixed-range-sync, fixed-range-uploads, usage |
| GET/PUT /api/subscriptions | subscription-display, currency |
| GET/PUT /api/sync/settings/*, /api/sync/titles/*, /api/sync/content | sync-content, usage |
| GET /api/stats/stream | hub-protocol, hub-delta, usage (SSE glue) |
| auth/413/gzip/404/OPTIONS | http(glue 层) |

## 开放问题

- `--fresh` 能否注入带状态的 devices.json 以录制恢复路径(启动时 title 政策清理逻辑)。录制首轮后验证。

## 明确不做(out of scope)

- Electron widget、agent、macOS/Windows 原生组件、Cloudflare Worker、插件系统。
- tokscale 扫描器及其缓存自同步。
- host 模式 in-process createHub(widget 嵌入用法)。
