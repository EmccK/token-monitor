'use strict';

// Generates rust/inputs/http.jsonl — the HTTP recording inputs for app record.
// Run with: node rust/inputs/generate.js
// Cases execute in name order against one server instance; state accumulates.
// Complex payloads (fixed ranges) are built with the original's own modules so
// they pass validation.

const fs = require('node:fs');
const path = require('node:path');
const { encodeFixedRangeSnapshot } = require('../../src/shared/fixedRangeSync');

const AUTH = { authorization: 'Bearer fixture' };
const JSON_HEADERS = { ...AUTH, 'content-type': 'application/json' };
const FUTURE = '2099-01-01T00:00:00.000Z';
const FUTURE_WINDOWS = {
  timeZone: 'Asia/Hong_Kong',
  today: { key: '2099-01-01', endsAt: '2099-01-02T00:00:00.000Z' },
  month: { key: '2099-01', endsAt: '2099-02-01T00:00:00.000Z' }
};

const cases = [];
let seq = 0;
function numbered(slug) {
  seq += 1;
  return `${String(seq).padStart(4, '0')}-${slug}`;
}
function add(name, method, urlPath, options = {}) {
  name = numbered(name);
  const entry = { name, method, path: urlPath };
  const headers = { ...(options.headers || {}) };
  if (options.auth !== false && !headers.authorization && !headers['x-token-monitor-secret']) {
    headers.authorization = AUTH.authorization;
  }
  if (options.body !== undefined) {
    headers['content-type'] = headers['content-type'] || 'application/json';
    entry.body = typeof options.body === 'string' ? options.body : JSON.stringify(options.body);
  }
  if (Object.keys(headers).length) entry.headers = headers;
  cases.push(entry);
}

// ---------- Phase A: baseline auth/routing ----------
add('health', 'GET', '/api/health', { auth: false });
add('stats-no-auth', 'GET', '/api/stats', { auth: false });
add('stats-wrong-secret', 'GET', '/api/stats', { auth: false, headers: { authorization: 'Bearer nope' } });
add('stats-query-secret', 'GET', '/api/stats?secret=fixture', { auth: false });
add('options', 'OPTIONS', '/api/stats', { auth: false });
add('unknown-route', 'GET', '/api/nope');
add('stats-empty', 'GET', '/api/stats');
add('devices-empty', 'GET', '/api/devices');
add('history-empty', 'GET', '/api/history');
add('subscriptions-empty', 'GET', '/api/subscriptions');
add('sync-content', 'GET', '/api/sync/content');
add('sync-settings-uninit', 'GET', '/api/sync/settings/modelAliases');
add('stats-alt-secret-header', 'GET', '/api/stats?seq=alt', { auth: false, headers: { 'x-token-monitor-secret': 'fixture' } });

// ---------- Phase B: ingest basics ----------
add('ingest-dev-a', 'POST', '/api/ingest', {
  body: {
    deviceId: 'dev-a', hostname: 'macbook-air', platform: 'darwin-arm64',
    osName: 'macOS', osVersion: '26.0', agentVersion: '0.98.0', agentRuntime: 'headless-agent',
    deviceKind: 'laptop', updatedAt: FUTURE, periodWindows: FUTURE_WINDOWS,
    trackedClients: ['claude', 'codex'], projectsEnabled: true, historyAvailable: true,
    today: {
      totalTokens: 1234, costUsd: 0.01,
      clients: { claude: 1234 }, clientCosts: { claude: 0.01 },
      models: { 'claude-opus-4-5': 1234 }, modelCosts: { 'claude-opus-4-5': 0.01 }
    },
    month: { totalTokens: 5000, costUsd: 0.05, clients: { claude: 5000 }, clientCosts: { claude: 0.05 } },
    allTime: { totalTokens: 42000, costUsd: 0.5, clients: { claude: 42000 }, clientCosts: { claude: 0.5 } }
  }
});
add('stats-a', 'GET', '/api/stats?seq=1');

const devB = {
  deviceId: 'dev-b', hostname: 'windows-工作站', platform: 'win32-x64',
  osName: 'Windows', osVersion: '11 24H2', agentVersion: '0.98.0', agentRuntime: 'headless-agent',
  deviceKind: 'workstation', updatedAt: FUTURE, periodWindows: FUTURE_WINDOWS,
  trackedClients: ['codex', 'claude'], projectsEnabled: true, historyAvailable: true,
  syncUploadIntervalMs: 1200000,
  clientStatus: { codex: 'active', claude: 'waiting' },
  today: {
    capabilities: { tokenComponents: true, throughput: true },
    totalTokens: 8842, costUsd: 0.30000000000000004,
    cacheReadTokens: 5000, cacheWriteTokens: 200, outputTokens: 642,
    timedTokens: 8800, timedOutputTokens: 640, timedDurationMs: 4200,
    clients: { codex: 8000, claude: 842 }, clientCosts: { codex: 0.2, claude: 0.1 },
    clientCacheReads: { codex: 5000 }, clientCacheWrites: { codex: 200 }, clientOutputs: { codex: 600, claude: 42 },
    models: { 'gpt-5': 8000, 'claude-opus-4-5': 842 }, modelCosts: { 'gpt-5': 0.2, 'claude-opus-4-5': 0.1 },
    modelThroughput: { 'gpt-5': { timedTokens: 7900, timedOutputTokens: 600, timedDurationMs: 4000 } },
    sessions: {
      'codex:session-únïcode-🚀': {
        client: 'codex', sessionId: 'session-únïcode-🚀', totalTokens: 8000, costUsd: 0.2,
        messageCount: 42, inputTokens: 7200, outputTokens: 600, cacheReadTokens: 5000, cacheWriteTokens: 200,
        reasoningTokens: 150, timedOutputTokens: 600, timedDurationMs: 4000,
        startedAt: '2099-01-01T00:30:00.000Z', lastUsedAt: '2099-01-01T01:00:00.000Z',
        contextTokens: 190867, contextWindow: 950000, turnEnded: false,
        projectId: 'sha256:abc123', projectLabel: 'token-monitor',
        title: '私有标题不该出现',
        models: { 'gpt-5': 8000 }, modelCosts: { 'gpt-5': 0.2 }, providers: { openai: 8000 }
      },
      'claude:emoji-会话-💡': {
        client: 'claude', sessionId: 'emoji-会话-💡', totalTokens: 842, costUsd: 0.1,
        messageCount: 7, inputTokens: 800, outputTokens: 42,
        projectLabel: 'another-project', models: { 'claude-opus-4-5': 842 }
      }
    }
  },
  month: {
    totalTokens: 30000, costUsd: 1.5,
    clients: { codex: 25000, claude: 5000 }, clientCosts: { codex: 1.2, claude: 0.3 }
  },
  allTime: {
    totalTokens: 100000, costUsd: 5,
    clients: { codex: 90000, claude: 10000 }, clientCosts: { codex: 4.5, claude: 0.5 },
    projects: {
      'token monitor': { label: 'Token Monitor', tokens: 60000, costUsd: 3, clients: { codex: 60000 }, models: { 'gpt-5': 60000 } }
    }
  },
  limits: {
    updatedAt: FUTURE, refreshMs: 300000,
    providers: [
      {
        provider: 'claude', accountKey: 'sha256:deadbeef', status: 'ok', updatedAt: FUTURE,
        windows: [
          { kind: 'session', usedPercent: 42, remainingPercent: 58, resetsAt: '2099-01-01T05:00:00.000Z' },
          { kind: 'weekly', usedPercent: 20, remainingPercent: 80, resetsAt: '2099-01-08T00:00:00.000Z' }
        ]
      },
      {
        provider: 'codex', accountKey: 'sha256:cafe', status: 'ok', updatedAt: FUTURE,
        windows: [{ kind: 'credits', metric: 'credits', used: 1200, remaining: 800, total: 2000, resetsAt: '2099-01-02T00:00:00.000Z' }]
      }
    ]
  },
  history: {
    version: 1,
    daily: [
      { date: '2099-01-01', totalTokens: 8842, totalCost: 0.3, perClient: { codex: { totalTokens: 8000, cost: 0.2 } } }
    ],
    dailyTotals: { '2099-01-01': { totalTokens: 8842, cost: 0.3 } },
    dailyTotalsRevision: 'rev-1',
    summary: { totalTokens: 100000, totalCost: 5, activeDays: 30 }
  }
};
add('ingest-dev-b-rich', 'POST', '/api/ingest', { body: devB });
add('stats-b', 'GET', '/api/stats?seq=2');
add('devices-b', 'GET', '/api/devices?seq=1');
add('history-b', 'GET', '/api/history?seq=1');

add('ingest-dev-a-update', 'POST', '/api/ingest', {
  body: {
    deviceId: 'dev-a', hostname: 'macbook-air', platform: 'darwin-arm64',
    updatedAt: FUTURE, periodWindows: FUTURE_WINDOWS, trackedClients: ['claude', 'codex'],
    today: { totalTokens: 9999, costUsd: 0.09, clients: { claude: 9999 }, clientCosts: { claude: 0.09 } },
    month: { totalTokens: 6000, costUsd: 0.06 }, allTime: { totalTokens: 43000, costUsd: 0.51 }
  }
});
add('stats-a2', 'GET', '/api/stats?seq=3');

add('ingest-no-deviceid', 'POST', '/api/ingest', { body: { today: { totalTokens: 1 } } });
add('ingest-malformed-json', 'POST', '/api/ingest', { body: '{"deviceId": tru' });
add('ingest-array-body', 'POST', '/api/ingest', { body: '[1,2,3]' });
add('ingest-null-body', 'POST', '/api/ingest', { body: 'null' });

add('ingest-dev-old-stale', 'POST', '/api/ingest', {
  body: {
    deviceId: 'dev-old', hostname: 'ancient', updatedAt: '2020-01-01T00:00:00.000Z',
    today: { totalTokens: 100 }, month: { totalTokens: 100 }, allTime: { totalTokens: 100 }
  }
});
add('stats-stale', 'GET', '/api/stats?seq=4');

// trackedClients: codex omitted from dev-b's clients this tick → previous usage preserved
add('ingest-dev-b-tracked', 'POST', '/api/ingest', {
  body: {
    ...devB,
    today: {
      ...devB.today,
      clients: { claude: 842 }, clientCosts: { claude: 0.1 },
      sessions: { 'claude:emoji-会话-💡': devB.today.sessions['claude:emoji-会话-💡'] }
    }
  }
});
add('stats-tracked', 'GET', '/api/stats?seq=5');

add('ingest-expired-windows', 'POST', '/api/ingest', {
  body: {
    deviceId: 'dev-expired', hostname: 'expired-box', updatedAt: '2020-06-01T00:00:00.000Z',
    periodWindows: { timeZone: 'UTC', today: { key: '2020-06-01', endsAt: '2020-06-02T00:00:00.000Z' }, month: { key: '2020-06', endsAt: '2020-07-01T00:00:00.000Z' } },
    today: { totalTokens: 777 }, month: { totalTokens: 777 }, allTime: { totalTokens: 777 }
  }
});
add('stats-expired', 'GET', '/api/stats?seq=6');

add('ingest-float-edge', 'POST', '/api/ingest', {
  body: {
    deviceId: 'dev-float', updatedAt: FUTURE, periodWindows: FUTURE_WINDOWS,
    today: {
      totalTokens: 9007199254740991, costUsd: 0.30000000000000004,
      clients: { claude: 9007199254740991 }, clientCosts: { claude: 1e-7 },
      models: { 'model-x': 9007199254740991 }, modelCosts: { 'model-x': 2.5e-8 }
    },
    month: { totalTokens: 0, costUsd: 0 }, allTime: { totalTokens: -5, costUsd: -0.5 }
  }
});
add('stats-float', 'GET', '/api/stats?seq=7');

// ---------- Phase C: delta upload ----------
add('ingest-upload-ack', 'POST', '/api/ingest', {
  headers: { 'x-token-monitor-upload': '1' },
  body: {
    deviceId: 'dev-f', updatedAt: FUTURE, periodWindows: FUTURE_WINDOWS,
    today: { totalTokens: 50, clients: { codex: 50 } }, month: { totalTokens: 50 }, allTime: { totalTokens: 50 }
  }
});
add('delta-bad-baseline', 'POST', '/api/ingest/delta', {
  body: { deviceId: 'dev-f', baseRevision: 'wrong-revision', patch: [{ op: 'replace', path: '/today/totalTokens', value: 51 }] }
});
add('delta-malformed-envelope', 'POST', '/api/ingest/delta', { body: { deviceId: 'dev-f' } });
add('delta-no-device', 'POST', '/api/ingest/delta', {
  body: { deviceId: 'dev-ghost', baseRevision: 'x', patch: [] }
});
add('ingest-minimal-response', 'POST', '/api/ingest', {
  headers: { 'x-token-monitor-response': 'minimal' },
  body: {
    deviceId: 'dev-f', updatedAt: FUTURE, periodWindows: FUTURE_WINDOWS,
    today: { totalTokens: 60, clients: { codex: 60 } }, month: { totalTokens: 60 }, allTime: { totalTokens: 60 }
  }
});

// ---------- Phase D: fixed ranges ----------
// dev-g: ingest with fixed-range negotiation, then publish pages generated by
// the original's own encoder.
const devG = {
  deviceId: 'dev-g', hostname: 'range-box', updatedAt: FUTURE, periodWindows: FUTURE_WINDOWS,
  trackedClients: ['claude'],
  today: { totalTokens: 30 }, month: { totalTokens: 30 }, allTime: { totalTokens: 30 }
};
add('ingest-dev-g', 'POST', '/api/ingest', {
  headers: { 'x-token-monitor-fixed-ranges': '1' },
  body: devG
});

const rangeSessions = Object.fromEntries(Array.from({ length: 3 }, (_, i) => [`claude:s${i}`, {
  client: 'claude', sessionId: `s${i}`, totalTokens: 10, costUsd: 0.01,
  title: 'private title', projectLabel: 'Project'
}]));
const rangeRecord = {
  ...devG,
  nativeRanges: {
    last7: { totalTokens: 30, clients: { claude: 30 }, models: { first: 29, second: 1 }, sessions: rangeSessions }
  },
  nativeRangeWindows: { last7: { start: '2098-12-26', end: '2099-01-01' } }
};
const { ranges, pages } = encodeFixedRangeSnapshot(rangeRecord, { maxPageBytes: 600, preserveSessionTitles: false });
const rangeRevision = 'abcdef0123456789abcd';
// out-of-order: page 1 before any stage exists -> 409. The `probe` query param
// keeps the request distinct from the real page-1 PUT for the recorder's dedup
// (the server ignores unknown query params).
if (pages.length > 1) {
  add('fixedrange-put-outoforder', 'PUT', '/api/fixed-ranges?deviceId=dev-g&probe=1', {
    body: { revision: rangeRevision, observedAt: FUTURE, page: 1, rows: pages[1] }
  });
}
pages.forEach((rows, page) => {
  const payload = { revision: rangeRevision, observedAt: FUTURE, page, rows };
  if (page === 0) Object.assign(payload, { ranges, totalPages: pages.length });
  add(`fixedrange-put-page${page}`, 'PUT', `/api/fixed-ranges?deviceId=dev-g&p=${page}`, { body: payload });
  // mid-sequence idempotent retry of page 0 -> 200 complete:false
  if (page === 0 && pages.length > 1) {
    add('fixedrange-put-page0-retry', 'PUT', '/api/fixed-ranges?deviceId=dev-g&p=0&retry=1', { body: { ...payload } });
  }
});
// idempotent re-PUT of page 0 after completion -> 200 complete:true
add('fixedrange-put-page0-after-complete', 'PUT', '/api/fixed-ranges?deviceId=dev-g&p=0&after=1', {
  body: { revision: rangeRevision, observedAt: FUTURE, page: 0, rows: pages[0], ranges, totalPages: pages.length }
});
add('fixedrange-get-index', 'GET', '/api/fixed-ranges?deviceId=dev-g');
add('fixedrange-get-page0', 'GET', `/api/fixed-ranges?deviceId=dev-g&page=0&revision=${encodeURIComponent(rangeRevision)}`);
add('fixedrange-wrong-revision', 'GET', '/api/fixed-ranges?deviceId=dev-g&page=0&revision=wrong');
add('fixedrange-missing-device', 'GET', '/api/fixed-ranges?deviceId=dev-ghost');
add('fixedrange-missing-page', 'GET', `/api/fixed-ranges?deviceId=dev-g&page=99&revision=${encodeURIComponent(rangeRevision)}`);
const conflictRows = JSON.parse(JSON.stringify(pages[0]));
if (conflictRows[0] && conflictRows[0][3]) conflictRows[0][3].totalTokens = (conflictRows[0][3].totalTokens || 0) + 1;
add('fixedrange-put-conflict', 'PUT', '/api/fixed-ranges?deviceId=dev-g&conflict=1', {
  body: { revision: rangeRevision, observedAt: FUTURE, page: 0, rows: conflictRows, ranges, totalPages: pages.length }
});
add('fixedrange-put-bad-page', 'PUT', '/api/fixed-ranges?deviceId=dev-g&bad=1', {
  body: { revision: 'abcdef0123456789abcf', observedAt: FUTURE, page: 0, rows: 'not-an-array', ranges, totalPages: 1 }
});
add('fixedrange-no-deviceid', 'PUT', '/api/fixed-ranges', { body: { revision: 'x', page: 0, rows: [] } });

// replacement upload: a second valid snapshot with changed content retires rev1.
const rev2Sessions = { ...rangeSessions, 'claude:s3': { client: 'claude', sessionId: 's3', totalTokens: 5, costUsd: 0.005, title: 'more', projectLabel: 'Project' } };
const rev2Record = {
  ...rangeRecord,
  nativeRanges: { last7: { totalTokens: 35, clients: { claude: 35 }, models: { first: 29, second: 6 }, sessions: rev2Sessions } }
};
const rev2Encoded = encodeFixedRangeSnapshot(rev2Record, { maxPageBytes: 600, preserveSessionTitles: false });
const rev2 = 'abcdef0123456789abce';
rev2Encoded.pages.forEach((rows, page) => {
  const payload = { revision: rev2, observedAt: FUTURE, page, rows };
  if (page === 0) Object.assign(payload, { ranges: rev2Encoded.ranges, totalPages: rev2Encoded.pages.length });
  add(`fixedrange-replace-page${page}`, 'PUT', `/api/fixed-ranges?deviceId=dev-g&r2=${page}`, { body: payload });
});
// the retired rev1 must now conflict even with byte-correct content
add('fixedrange-retired-revision', 'PUT', '/api/fixed-ranges?deviceId=dev-g&retired=1', {
  body: { revision: rangeRevision, observedAt: FUTURE, page: 0, rows: pages[0], ranges, totalPages: pages.length }
});
add('fixedrange-get-after-replace', 'GET', '/api/fixed-ranges?deviceId=dev-g&after=1');

// compact ingest: only valid when published ranges match observedAt and day
add('ingest-compact', 'POST', '/api/ingest/compact', {
  headers: { 'x-token-monitor-fixed-ranges': '1' },
  body: {
    deviceId: 'dev-g', updatedAt: FUTURE, periodWindows: FUTURE_WINDOWS,
    today: { totalTokens: 31 }, month: { totalTokens: 31 }, allTime: { totalTokens: 31 }
  }
});
add('stats-after-compact', 'GET', '/api/stats?seq=8');

// ---------- Phase E: subscriptions ----------
add('subscriptions-put', 'PUT', '/api/subscriptions', {
  body: {
    subscriptions: [{
      id: 'sub_test_1', provider: 'codex', kind: 'subscription',
      binding: { profileName: '', accountKey: 'sha256:abc', accountEmail: 'user@example.com' },
      planName: 'Plus', amountMinor: 9000, currency: 'HKD', interval: 'month', intervalCount: 1,
      startDate: '2026-05-31', topUps: [{ id: 'tu1', date: '2026-06-15', amountMinor: 5000 }],
      autoRenew: true, nextRenewalOverride: null, endDate: null, note: '团队订阅 💼'
    }],
    baseUpdatedAt: ''
  }
});
add('subscriptions-get', 'GET', '/api/subscriptions?seq=1');
add('subscriptions-stale', 'PUT', '/api/subscriptions', {
  body: { subscriptions: [], baseUpdatedAt: '2020-01-01T00:00:00.000Z' }
});
add('subscriptions-bad-currency', 'PUT', '/api/subscriptions', {
  body: {
    subscriptions: [{ id: 'sub_x', provider: 'codex', amountMinor: 100, currency: 'XXXNOPE', interval: 'month' }],
    baseUpdatedAt: ''
  }
});
add('subscriptions-non-array', 'PUT', '/api/subscriptions', { body: { subscriptions: 'nope' } });
add('subscriptions-malformed-json', 'PUT', '/api/subscriptions', { body: '{bad json' });

// ---------- Phase F: sync settings + titles ----------
add('put-modelaliases', 'PUT', '/api/sync/settings/modelAliases', {
  body: { baseRevision: 0, value: { modelAliases: { 'gpt-5-turbo': 'gpt-5', 'claude-4.5': 'claude-opus-4-5' }, modelAliasGrouping: 'duplicates' } }
});
add('get-modelaliases', 'GET', '/api/sync/settings/modelAliases?seq=1');
add('put-modelaliases-stale', 'PUT', '/api/sync/settings/modelAliases', {
  body: { baseRevision: 0, value: { modelAliases: {}, modelAliasGrouping: 'off' } }
});
add('put-modelaliases-bad', 'PUT', '/api/sync/settings/modelAliases', {
  body: { baseRevision: 1, value: { modelAliases: {}, modelAliasGrouping: 'bogus' } }
});
add('put-custompricing', 'PUT', '/api/sync/settings/customPricing', {
  body: { baseRevision: 0, value: [{ modelId: 'gpt-5', inputPerM: 1.25, outputPerM: 10, cacheReadPerM: 0.125 }] }
});
add('put-custompricing-bad', 'PUT', '/api/sync/settings/customPricing', {
  body: { baseRevision: 1, value: [{ modelId: 'gpt-5', inputPerM: -5 }] }
});
add('put-limitaccount', 'PUT', '/api/sync/settings/limitAccountPresentation', {
  body: { baseRevision: 0, value: { claude: { labels: { 'sha256:deadbeef': '工作账号' }, order: ['sha256:deadbeef'] } } }
});
add('get-syncsettings-unknown-kind', 'GET', '/api/sync/settings/notAKind');

add('put-titles-enable', 'PUT', '/api/sync/titles/dev-a', { body: { enabled: true } });
add('ingest-with-titles', 'POST', '/api/ingest', {
  body: {
    deviceId: 'dev-a', hostname: 'macbook-air', updatedAt: FUTURE, periodWindows: FUTURE_WINDOWS,
    sessionTitleSyncGeneration: 1, trackedClients: ['claude'],
    today: {
      totalTokens: 100, clients: { claude: 100 },
      sessions: { 'claude:titled': { client: 'claude', sessionId: 'titled', totalTokens: 100, title: '同步的标题 你好', preview: 'preview 永远不该出现', first_user_message: '私密 prompt' } }
    },
    month: { totalTokens: 100 }, allTime: { totalTokens: 100 }
  }
});
add('stats-titles', 'GET', '/api/stats?seq=9');
add('put-titles-disable', 'PUT', '/api/sync/titles/dev-a', { body: { enabled: false } });
add('stats-titles-stripped', 'GET', '/api/stats?seq=10');
add('put-titles-malformed', 'PUT', '/api/sync/titles/dev-a', { body: { enabled: true, extra: true } });
add('put-titles-nonboolean', 'PUT', '/api/sync/titles/dev-a', { body: { enabled: 'yes' } });

// ---------- Phase G: delete + misc ----------
add('delete-dev-a', 'DELETE', '/api/devices/dev-a');
add('stats-after-delete', 'GET', '/api/stats?seq=11');
add('delete-unknown', 'DELETE', '/api/devices/dev-ghost');
add('devices-final', 'GET', '/api/devices?seq=final');
add('unicode-path-device', 'DELETE', `/api/devices/${encodeURIComponent('dev-不存在')}`);

// ---------- Phase H: gzip content-encoding ----------
// Compressed bodies replay as byte-exact binaries, so only noise-free
// endpoints can carry gzip cases: fixed-range pages are frozen client data,
// unlike stats/devices/history with their wall-clock receivedAt/ageMs fields.
// dev-gz publishes pages large enough to cross the 1024-byte threshold.
const devGz = {
  deviceId: 'dev-gz', hostname: 'gz-box', updatedAt: FUTURE, periodWindows: FUTURE_WINDOWS,
  trackedClients: ['claude'],
  today: { totalTokens: 1600 }, month: { totalTokens: 1600 }, allTime: { totalTokens: 1600 }
};
add('ingest-dev-gz', 'POST', '/api/ingest', {
  headers: { 'x-token-monitor-fixed-ranges': '1' },
  body: devGz
});
const gzSessions = Object.fromEntries(Array.from({ length: 16 }, (_, i) => [`claude:gz${i}`, {
  client: 'claude', sessionId: `gz${i}`, totalTokens: 100 + i, costUsd: 0.01,
  title: `a reasonably long session title number ${i} with padding text for size`,
  projectLabel: `Project-${i}`
}]));
const gzRecord = {
  ...devGz,
  nativeRanges: {
    last7: { totalTokens: 1600, clients: { claude: 1600 }, models: { first: 1500, second: 100 }, sessions: gzSessions }
  },
  nativeRangeWindows: { last7: { start: '2098-12-26', end: '2099-01-01' } }
};
const gzEncoded = encodeFixedRangeSnapshot(gzRecord, { maxPageBytes: 2400, preserveSessionTitles: false });
const gzRevision = 'c0ffee0123456789abcd';
gzEncoded.pages.forEach((rows, page) => {
  const payload = { revision: gzRevision, observedAt: FUTURE, page, rows };
  if (page === 0) Object.assign(payload, { ranges: gzEncoded.ranges, totalPages: gzEncoded.pages.length });
  add(`gzip-put-page${page}`, 'PUT', `/api/fixed-ranges?deviceId=dev-gz&p=${page}`, { body: payload });
});
// Each page body exceeds 1024 bytes, so these GETs compress; the byte-exact
// replay pins the deflate stream itself against zlib level 1.
add('gzip-page0', 'GET', `/api/fixed-ranges?deviceId=dev-gz&page=0&revision=${gzRevision}&gz=1`, {
  headers: { 'accept-encoding': 'gzip' }
});
add('gzip-page1-multi-encoding', 'GET', `/api/fixed-ranges?deviceId=dev-gz&page=1&revision=${gzRevision}&gz=1`, {
  headers: { 'accept-encoding': 'br, gzip' }
});
// Same large pages, but encodings that do not accept gzip stay uncompressed:
// q=0 rejects, and the wildcard alone does accept (hubProtocol acceptsEncoding).
add('gzip-page0-qzero', 'GET', `/api/fixed-ranges?deviceId=dev-gz&page=0&revision=${gzRevision}&gz=q0`, {
  headers: { 'accept-encoding': 'gzip;q=0' }
});
add('gzip-page0-wildcard', 'GET', `/api/fixed-ranges?deviceId=dev-gz&page=0&revision=${gzRevision}&gz=star`, {
  headers: { 'accept-encoding': '*' }
});
// Controls: responses under 1024 bytes never compress even when gzip is
// offered — dev-g's current revision is rev2 after the replacement upload.
add('gzip-small-page-control', 'GET', `/api/fixed-ranges?deviceId=dev-g&page=0&revision=abcdef0123456789abce&gz=1`, {
  headers: { 'accept-encoding': 'gzip' }
});
add('gzip-small-sync-content', 'GET', '/api/sync/content?gz=1', {
  headers: { 'accept-encoding': 'gzip' }
});

// ---------- write ----------
const out = cases.map((entry) => JSON.stringify(entry)).join('\n') + '\n';
fs.writeFileSync(path.join(__dirname, 'http.jsonl'), out);
console.log(`wrote ${cases.length} cases to rust/inputs/http.jsonl`);
