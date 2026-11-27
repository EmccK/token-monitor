#!/usr/bin/env node
// ADR-006 SSE 对照验证:同时驱动原版 node hub 与 Rust hub,比对两类客户端事件流。
// 手动运行:node rust/verify-sse.mjs(需要先 cargo build --release rust/app)。
// 归一化:ISO 时间戳与 ageMs 都是墙钟派生,两侧同帧比对前统一占位。
import http from 'node:http';
import net from 'node:net';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const RUST_BIN = path.join(REPO, 'rust/app/target/release/server');
const SECRET = 'fixture';

let failures = 0;
let checks = 0;

function fail(message) {
  failures += 1;
  console.error(`  ✗ ${message}`);
}

function pass(message) {
  console.error(`  ✓ ${message}`);
}

// ---- normalization ------------------------------------------------------------

// ageMs = 聚合墙钟 − receivedAt。防抖广播里 now 与 receivedAt 同步前移,相邻广播的 ageMs
// 是否跨过整数毫秒纯属抖动——补丁里 replace …/ageMs 操作的出现与否两个实现都不可复现,
// 结构性剔除;其余时间戳/age 值归一化占位。
function scrub(value) {
  if (Array.isArray(value)) {
    if (value.length > 0 && value.every((item) => item && typeof item === 'object' && typeof item.op === 'string')) {
      return value.filter((op) => !(typeof op.path === 'string' && op.path.endsWith('/ageMs'))).map(scrub);
    }
    return value.map(scrub);
  }
  if (value && typeof value === 'object') {
    const out = {};
    for (const [key, item] of Object.entries(value)) {
      out[key] = key === 'ageMs' ? '<n>' : scrub(item);
    }
    return out;
  }
  if (typeof value === 'string' && /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/.test(value)) return '<ts>';
  return value;
}

function normalize(frame) {
  const event = (frame.match(/^event: (.+)$/m) || [])[1] || '';
  const data = (frame.match(/^data: (.+)$/m) || [])[1];
  if (!data) return frame;
  return `${event}\n${JSON.stringify(scrub(JSON.parse(data)))}`;
}

// ---- SSE capture ----------------------------------------------------------------

function openSse(port, version) {
  return new Promise((resolve, reject) => {
    const headers = { authorization: `Bearer ${SECRET}` };
    if (version) headers['x-token-monitor-stream'] = version;
    const request = http.get({ host: '127.0.0.1', port, path: '/api/stats/stream', headers }, (response) => {
      const frames = [];
      let buffer = '';
      response.setEncoding('utf8');
      response.on('data', (chunk) => {
        buffer += chunk;
        let index;
        while ((index = buffer.indexOf('\n\n')) !== -1) {
          const frame = buffer.slice(0, index);
          buffer = buffer.slice(index + 2);
          if (!frame.startsWith(':')) frames.push(frame);
        }
      });
      resolve({ frames, headers: response.headers, close: () => request.destroy() });
    });
    request.on('error', reject);
  });
}

// ---- raw TCP SSE client(chunked 解码) ----------------------------------------------
//
// 背压/心跳场景需要精确控制读取节奏,走裸 TCP。线上响应是 Transfer-Encoding: chunked,
// 帧边界与 write 对齐但 chunk 头尾插在帧之间(http.get 客户端会透明解码,裸 socket 不会)。
// 先剥响应头,再按 chunk 解码,最后在解码字节流上切 \n\n 帧——0x0A 不出现在 UTF-8
// 多字节序列里,字节层扫描安全。

function makeChunkedFrameParser(onFrame) {
  let raw = Buffer.alloc(0);
  let body = Buffer.alloc(0);
  let state = 'headers';
  return function feed(chunk) {
    raw = Buffer.concat([raw, chunk]);
    for (;;) {
      if (state === 'headers') {
        const end = raw.indexOf('\r\n\r\n');
        if (end === -1) return;
        raw = raw.slice(end + 4);
        state = 'chunked';
      }
      const lineEnd = raw.indexOf('\r\n');
      if (lineEnd === -1) return;
      const size = Number.parseInt(raw.slice(0, lineEnd).toString('ascii'), 16);
      if (!Number.isFinite(size)) throw new Error('corrupt chunk size line');
      if (size === 0) return;
      if (raw.length < lineEnd + 2 + size + 2) return;
      body = Buffer.concat([body, raw.slice(lineEnd + 2, lineEnd + 2 + size)]);
      raw = raw.slice(lineEnd + 2 + size + 2);
      for (;;) {
        const frameEnd = body.indexOf('\n\n');
        if (frameEnd === -1) break;
        onFrame(body.slice(0, frameEnd).toString('utf8'));
        body = body.slice(frameEnd + 2);
      }
    }
  };
}

// 裸 TCP SSE 客户端:立刻发请求,feed 回调逐帧。暴露 socket 供 pause/resume/destroy。
function openRawSse(port, onFrame) {
  const sock = net.connect(port, '127.0.0.1');
  const feed = makeChunkedFrameParser(onFrame);
  sock.on('connect', () => {
    sock.write(`GET /api/stats/stream HTTP/1.1\r\nhost: 127.0.0.1:${port}\r\nauthorization: Bearer ${SECRET}\r\n\r\n`);
  });
  sock.on('data', feed);
  return sock;
}

// ---- hub processes ---------------------------------------------------------------

let portCounter = 18600 + Math.floor(Math.random() * 800);

function nextPort() {
  portCounter += 1;
  return portCounter;
}

function waitListening(port, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  return new Promise((resolve, reject) => {
    const probe = () => {
      const request = http.get({ host: '127.0.0.1', port, path: '/api/health', timeout: 1000 }, (response) => {
        response.resume();
        resolve();
      });
      request.on('error', () => {
        if (Date.now() > deadline) return reject(new Error(`port ${port} never listened`));
        setTimeout(probe, 100);
      });
    };
    probe();
  });
}

function startHub(kind, directory) {
  const port = nextPort();
  const dataFile = path.join(directory, `${kind}.json`);
  let process_;
  if (kind === 'node') {
    process_ = spawn('node', [path.join(REPO, 'src/hub/server.js'), '--port', String(port), '--secret', SECRET, '--dataFile', dataFile], {
      stdio: ['ignore', 'pipe', 'pipe']
    });
  } else {
    process_ = spawn(RUST_BIN, ['--port', String(port), '--secret', SECRET, '--dataFile', dataFile], {
      stdio: ['ignore', 'pipe', 'pipe']
    });
  }
  process_.stderr.on('data', () => {});
  process_.stdout.on('data', () => {});
  return { kind, port, process: process_ };
}

async function startPair() {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'tm-sse-verify-'));
  const node = startHub('node', directory);
  const rust = startHub('rust', directory);
  await Promise.all([waitListening(node.port), waitListening(rust.port)]);
  return {
    directory,
    hubs: { node, rust },
    async stop() {
      for (const hub of [node, rust]) {
        if (!hub.process.killed) hub.process.kill('SIGTERM');
      }
      for (const hub of [node, rust]) {
        await new Promise((resolve) => {
          hub.process.once('exit', resolve);
          setTimeout(resolve, 3000);
        });
        if (!hub.process.killed) hub.process.kill('SIGKILL');
      }
      fs.rmSync(directory, { recursive: true, force: true });
    }
  };
}

// ---- driving both hubs ------------------------------------------------------------

function request(port, method, pathName, body, extraHeaders = {}) {
  return new Promise((resolve, reject) => {
    const payload = body === undefined ? null : JSON.stringify(body);
    const request = http.request({
      host: '127.0.0.1',
      port,
      path: pathName,
      method,
      headers: {
        authorization: `Bearer ${SECRET}`,
        ...(payload ? { 'content-type': 'application/json' } : {}),
        ...extraHeaders
      }
    }, (response) => {
      let text = '';
      response.setEncoding('utf8');
      response.on('data', (chunk) => { text += chunk; });
      response.on('end', () => resolve({ status: response.statusCode, body: text }));
    });
    request.on('error', reject);
    if (payload) request.write(payload);
    request.end();
  });
}

// 同一操作按相同顺序喂给两个 hub;每步各自等待响应,保持两侧节奏一致。
async function drive(pair, method, pathName, body, extraHeaders = {}) {
  const results = {};
  for (const kind of ['node', 'rust']) {
    results[kind] = await request(pair.hubs[kind].port, method, pathName, body, extraHeaders);
  }
  return results;
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function waitFrames(streams, counts, timeoutMs = 3000) {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    let ready = true;
    for (const [stream, count] of counts) {
      if (stream.frames.length < count) ready = false;
    }
    if (ready) return;
    if (Date.now() > deadline) throw new Error('timed out waiting for SSE frames');
    await sleep(15);
  }
}

// ---- comparison -------------------------------------------------------------------

// clients: { label: { node: stream, rust: stream } }
function compareStreams(scenario, clients, upto = {}) {
  for (const [label, pair] of Object.entries(clients)) {
    const nodeFrames = pair.node.frames.map(normalize);
    const rustFrames = pair.rust.frames.map(normalize);
    const limit = upto[label] ?? Math.max(nodeFrames.length, rustFrames.length);
    const total = Math.max(Math.min(nodeFrames.length, limit), Math.min(rustFrames.length, limit));
    let mismatched = false;
    for (let index = 0; index < Math.max(nodeFrames.length, rustFrames.length) && index < limit; index += 1) {
      checks += 1;
      const a = nodeFrames[index];
      const b = rustFrames[index];
      if (a === undefined || b === undefined) {
        fail(`${scenario}/${label}: frame count diverges at #${index} (node ${nodeFrames.length}, rust ${rustFrames.length})`);
        mismatched = true;
        break;
      }
      if (a !== b) {
        mismatched = true;
        fail(`${scenario}/${label}: frame #${index} differs`);
        const eventA = (a.match(/^event: (.+)$/m) || [])[1];
        const eventB = (b.match(/^event: (.+)$/m) || [])[1];
        console.error(`    node event=${eventA} len=${a.length}  rust event=${eventB} len=${b.length}`);
        const maxLen = Math.max(a.length, b.length);
        let at = -1;
        for (let i = 0; i < maxLen; i += 1) {
          if (a[i] !== b[i]) { at = i; break; }
        }
        if (at >= 0) {
          console.error(`    first diff at char ${at}`);
          console.error(`    node: …${a.slice(Math.max(0, at - 60), at + 120)}…`);
          console.error(`    rust: …${b.slice(Math.max(0, at - 60), at + 120)}…`);
        } else {
          console.error(`    node len ${a.length} vs rust len ${b.length}`);
        }
        break;
      }
    }
    if (!mismatched && total > 0) {
      pass(`${scenario}/${label}: ${total} frames identical`);
    }
  }
}

function eventOf(frame) {
  return (frame.match(/^event: (.+)$/m) || [])[1];
}

function dataOf(frame) {
  return JSON.parse((frame.match(/^data: (.+)$/m) || [])[1]);
}

function expectEvent(scenario, stream, index, expected, note) {
  checks += 1;
  const actual = stream.frames[index] ? eventOf(stream.frames[index]) : '<missing>';
  if (actual === expected) pass(`${scenario}: ${note} → ${expected}`);
  else fail(`${scenario}: ${note} — expected ${expected}, got ${actual}`);
}

// fixed-range 上传链夹具:逐字取自 rust/app-cases/http 语料
// (0039-ingest-dev-g / 0041/0043/0044-fixedrange-put-page*),时间无关(2099 年)。
const FR_SEED = "{\"deviceId\":\"dev-g\",\"hostname\":\"range-box\",\"updatedAt\":\"2099-01-01T00:00:00.000Z\",\"periodWindows\":{\"timeZone\":\"Asia/Hong_Kong\",\"today\":{\"key\":\"2099-01-01\",\"endsAt\":\"2099-01-02T00:00:00.000Z\"},\"month\":{\"key\":\"2099-01\",\"endsAt\":\"2099-02-01T00:00:00.000Z\"}},\"trackedClients\":[\"claude\"],\"today\":{\"totalTokens\":30},\"month\":{\"totalTokens\":30},\"allTime\":{\"totalTokens\":30}}";
const FR_CHAIN = [
  { path: "/api/fixed-ranges?deviceId=dev-g&p=0", body: "{\"revision\":\"abcdef0123456789abcd\",\"observedAt\":\"2099-01-01T00:00:00.000Z\",\"page\":0,\"rows\":[[\"last7\",\"sessions\",\"claude:s0\",{\"client\":\"claude\",\"sessionId\":\"s0\",\"totalTokens\":10,\"costUsd\":0.01,\"messageCount\":0,\"inputTokens\":0,\"outputTokens\":0,\"cacheReadTokens\":0,\"cacheWriteTokens\":0,\"reasoningTokens\":0,\"timedOutputTokens\":0,\"timedDurationMs\":0,\"startedAt\":\"\",\"lastUsedAt\":\"\",\"contextTokens\":0,\"contextWindow\":0,\"projectId\":\"\",\"projectLabel\":\"Project\",\"title\":\"\",\"sessionKind\":\"\",\"models\":{},\"modelCosts\":{},\"providers\":{}}]],\"ranges\":{\"last7\":{\"start\":\"2098-12-26\",\"end\":\"2099-01-01\",\"totals\":{\"capabilities\":{\"tokenComponents\":false,\"throughput\":false},\"totalTokens\":30,\"costUsd\":0,\"cacheReadTokens\":0,\"cacheWriteTokens\":0,\"outputTokens\":0,\"unclassifiedTokens\":30,\"timedTokens\":0,\"timedOutputTokens\":0,\"timedDurationMs\":0,\"clients\":{\"claude\":30},\"clientCosts\":{},\"clientCacheReads\":{},\"clientCacheWrites\":{},\"clientOutputs\":{},\"clientUnclassifiedTokens\":{\"claude\":30},\"models\":{\"first\":29,\"second\":1},\"modelCosts\":{},\"modelCacheReads\":{},\"modelCacheWrites\":{},\"modelOutputs\":{},\"modelUnclassifiedTokens\":{\"first\":29,\"second\":1},\"clientModels\":{},\"clientModelCosts\":{}},\"sessions\":3,\"projects\":1,\"firstPage\":0,\"pageCount\":3}},\"totalPages\":3}" },
  { path: "/api/fixed-ranges?deviceId=dev-g&p=1", body: "{\"revision\":\"abcdef0123456789abcd\",\"observedAt\":\"2099-01-01T00:00:00.000Z\",\"page\":1,\"rows\":[[\"last7\",\"sessions\",\"claude:s1\",{\"client\":\"claude\",\"sessionId\":\"s1\",\"totalTokens\":10,\"costUsd\":0.01,\"messageCount\":0,\"inputTokens\":0,\"outputTokens\":0,\"cacheReadTokens\":0,\"cacheWriteTokens\":0,\"reasoningTokens\":0,\"timedOutputTokens\":0,\"timedDurationMs\":0,\"startedAt\":\"\",\"lastUsedAt\":\"\",\"contextTokens\":0,\"contextWindow\":0,\"projectId\":\"\",\"projectLabel\":\"Project\",\"title\":\"\",\"sessionKind\":\"\",\"models\":{},\"modelCosts\":{},\"providers\":{}}]]}" },
  { path: "/api/fixed-ranges?deviceId=dev-g&p=2", body: "{\"revision\":\"abcdef0123456789abcd\",\"observedAt\":\"2099-01-01T00:00:00.000Z\",\"page\":2,\"rows\":[[\"last7\",\"sessions\",\"claude:s2\",{\"client\":\"claude\",\"sessionId\":\"s2\",\"totalTokens\":10,\"costUsd\":0.01,\"messageCount\":0,\"inputTokens\":0,\"outputTokens\":0,\"cacheReadTokens\":0,\"cacheWriteTokens\":0,\"reasoningTokens\":0,\"timedOutputTokens\":0,\"timedDurationMs\":0,\"startedAt\":\"\",\"lastUsedAt\":\"\",\"contextTokens\":0,\"contextWindow\":0,\"projectId\":\"\",\"projectLabel\":\"Project\",\"title\":\"\",\"sessionKind\":\"\",\"models\":{},\"modelCosts\":{},\"providers\":{}}],[\"last7\",\"projects\",\"project\",{\"label\":\"Project\",\"tokens\":30,\"costUsd\":0.03,\"clients\":{\"claude\":30}}]]}" }
];

// ---- fixtures -----------------------------------------------------------------------

// lastUsedAt 钉死为常量:它是内容键的一部分,随 updatedAt 移动会让"仅时钟"用例变成内容变更。
const SESSION_AT = '2026-01-01T00:00:00.000Z';

function rec(deviceId, updatedAt, totalTokens, extra = {}) {
  return {
    deviceId,
    updatedAt,
    today: {
      totalTokens,
      sessions: {
        a: { client: 'codex', sessionId: 'a', totalTokens, lastUsedAt: SESSION_AT, turnEnded: false }
      }
    },
    ...extra
  };
}

function liveRec(deviceId, updatedAt, observedAt) {
  return {
    deviceId,
    updatedAt,
    today: {
      totalTokens: 1,
      sessions: {
        a: {
          client: 'codex', sessionId: 'a', totalTokens: 1, lastUsedAt: SESSION_AT, turnEnded: false,
          liveActivity: { state: 'waiting', observedAt }
        }
      }
    }
  };
}

// ---- scenarios ----------------------------------------------------------------------

// S1: 三类客户端初始 snapshot 差异(delta 首连带 revision;中途加入的 delta 不带)。
async function scenarioInitialSnapshots() {
  const pair = await startPair();
  const name = 'S1-initial';
  try {
    const base = new Date(Date.now() - 60_000).toISOString();
    await drive(pair, 'POST', '/api/ingest', rec('dev-a', base, 1));
    await sleep(250);
    const clients = {};
    for (const [label, version] of [['delta', '4'], ['freshness', '3'], ['legacy', undefined]]) {
      const node = await openSse(pair.hubs.node.port, version);
      const rust = await openSse(pair.hubs.rust.port, version);
      clients[label] = { node, rust };
    }
    for (const pair_ of Object.values(clients)) {
      await waitFrames({}, [[pair_.node, 1]]);
      await waitFrames({}, [[pair_.rust, 1]]);
    }
    // 中途加入的第二个 delta 客户端:初始帧不带 revision。
    const late = { node: await openSse(pair.hubs.node.port, '4'), rust: await openSse(pair.hubs.rust.port, '4') };
    await waitFrames({}, [[late.node, 1]]);
    await waitFrames({}, [[late.rust, 1]]);
    clients['delta-late'] = late;
    // 响应头契约:该路由不走 sendJson,没有 CORS 字段;关键头逐值与原版一致。
    for (const [label, pair_] of Object.entries(clients)) {
      checks += 1;
      const wanted = ['content-type', 'cache-control', 'connection', 'x-accel-buffering'];
      const missing = wanted.filter((key) => pair_.node.headers[key] !== pair_.rust.headers[key]);
      const cors = Object.keys(pair_.rust.headers).filter((key) => key.startsWith('access-control'));
      if (missing.length === 0 && cors.length === 0) {
        pass(`${name}/${label}: stream response headers match, no CORS fields`);
      } else {
        fail(`${name}/${label}: header mismatch ${missing.join(',')} cors ${cors.join(',')}`);
      }
    }
    compareStreams(name, clients, { 'delta-late': 1, delta: 1, freshness: 1, legacy: 1 });
    checks += 1;
    const firstDelta = dataOf(clients.delta.node.frames[0]);
    const lateDelta = dataOf(late.node.frames[0]);
    if (Number.isSafeInteger(firstDelta.revision) && lateDelta.revision === undefined) {
      pass(`${name}: first delta snapshot carries revision, mid-join does not (node semantics pinned)`);
    } else {
      fail(`${name}: revision presence mismatch in reference implementation itself`);
    }
    for (const pair_ of Object.values(clients)) {
      pair_.node.close();
      pair_.rust.close();
    }
  } finally {
    await pair.stop();
  }
}

// S2: ingest 防抖广播——内容变更全量/delta、内容未变 freshness、突发合并。
async function scenarioIngestBroadcasts() {
  const pair = await startPair();
  const name = 'S2-ingest';
  try {
    const t0 = new Date(Date.now() - 60_000).toISOString();
    const t1 = new Date(Date.now() - 59_000).toISOString();
    const t2 = new Date(Date.now() - 58_000).toISOString();
    await drive(pair, 'POST', '/api/ingest', rec('dev-a', t0, 1));
    await sleep(250);
    const clients = {};
    for (const [label, version] of [['delta', '4'], ['freshness', '3'], ['legacy', undefined]]) {
      clients[label] = {
        node: await openSse(pair.hubs.node.port, version),
        rust: await openSse(pair.hubs.rust.port, version)
      };
    }
    for (const pair_ of Object.values(clients)) {
      await waitFrames({}, [[pair_.node, 1]]);
      await waitFrames({}, [[pair_.rust, 1]]);
    }

    // 1) 只有 updatedAt/receivedAt 时钟移动 → 内容键不变 → freshness/小帧。
    await drive(pair, 'POST', '/api/ingest', rec('dev-a', t1, 1));
    await sleep(300);
    expectEvent(name, clients.delta.node, 1, 'freshness', 'node delta ts-only update');
    expectEvent(name, clients.freshness.node, 1, 'freshness', 'node freshness ts-only update');
    expectEvent(name, clients.legacy.node, 1, 'stats', 'node legacy ts-only update');
    compareStreams(name + '-ts-only', clients, { delta: 2, freshness: 2, legacy: 2 });

    // 2) liveActivity.observedAt 移动 → 仍是 freshness(归约布尔)。
    const act1 = new Date(Date.now() - 5_000).toISOString();
    const act2 = new Date(Date.now() - 4_000).toISOString();
    await drive(pair, 'POST', '/api/ingest', liveRec('dev-a', t1, act1));
    await sleep(300);
    await drive(pair, 'POST', '/api/ingest', liveRec('dev-a', t1, act2));
    await sleep(300);
    compareStreams(name + '-activity', clients, { delta: 4, freshness: 4, legacy: 4 });

    // 3) totalTokens 变更 → 内容变化 → delta 客户端收 delta 帧,其余全量。
    await drive(pair, 'POST', '/api/ingest', liveRec('dev-a', t2, act2));
    await drive(pair, 'POST', '/api/ingest', rec('dev-a', t2, 2));
    await sleep(300);
    const dEvents = clients.delta.node.frames.map(eventOf);
    if (dEvents.includes('delta')) {
      pass(`${name}: content change produced a delta frame on the v4 client`);
    } else {
      fail(`${name}: no delta frame on v4 client after content change (events: ${dEvents.join(',')})`);
    }
    compareStreams(name + '-content', clients);

    // 4) 突发合并:100ms 防抖窗内 5 次写入合并为一次广播。
    const before = {
      node: clients.legacy.node.frames.length,
      rust: clients.legacy.rust.frames.length
    };
    for (let tokens = 3; tokens <= 7; tokens += 1) {
      // 两侧背靠背,不等待响应,保持突发形状一致。
      const fires = [];
      for (const kind of ['node', 'rust']) {
        fires.push(request(pair.hubs[kind].port, 'POST', '/api/ingest', rec('dev-a', t2, tokens)));
      }
      await Promise.all(fires);
    }
    await sleep(400);
    checks += 1;
    const addedNode = clients.legacy.node.frames.length - before.node;
    const addedRust = clients.legacy.rust.frames.length - before.rust;
    if (addedNode === 1 && addedRust === 1) {
      pass(`${name}: burst of 5 ingests coalesced into one broadcast on both hubs`);
    } else {
      fail(`${name}: burst coalescing diverges (node +${addedNode}, rust +${addedRust})`);
    }
    compareStreams(name + '-burst', clients);
    const lastStats = dataOf(clients.legacy.node.frames.at(-1));
    checks += 1;
    if (lastStats.stats.periods.today.totalTokens === 7) {
      pass(`${name}: coalesced frame carries the last write (totalTokens 7)`);
    } else {
      fail(`${name}: coalesced frame totalTokens ${lastStats.stats.periods.today.totalTokens}, expected 7`);
    }
    for (const pair_ of Object.values(clients)) {
      pair_.node.close();
      pair_.rust.close();
    }
  } finally {
    await pair.stop();
  }
}

// S3: deleteDevice 立即广播——真实删除与幽灵删除都永远全量。
async function scenarioDelete() {
  const pair = await startPair();
  const name = 'S3-delete';
  try {
    const t0 = new Date(Date.now() - 60_000).toISOString();
    await drive(pair, 'POST', '/api/ingest', rec('dev-a', t0, 1));
    await sleep(250);
    const clients = {};
    for (const [label, version] of [['delta', '4'], ['freshness', '3'], ['legacy', undefined]]) {
      clients[label] = {
        node: await openSse(pair.hubs.node.port, version),
        rust: await openSse(pair.hubs.rust.port, version)
      };
    }
    for (const pair_ of Object.values(clients)) {
      await waitFrames({}, [[pair_.node, 1]]);
      await waitFrames({}, [[pair_.rust, 1]]);
    }
    await drive(pair, 'DELETE', '/api/devices/dev-a');
    await sleep(250);
    expectEvent(name, clients.delta.node, 1, 'stats', 'node delta frame after delete is full stats');
    for (const pair_ of Object.values(clients)) {
      const data = dataOf(pair_.node.frames[1]);
      checks += 1;
      if (data.reason === 'delete') pass(`${name}: delete broadcast reason pinned`);
      else fail(`${name}: expected reason delete, got ${data.reason}`);
    }
    compareStreams(name + '-real', clients);

    // 幽灵删除:内容未变但 allowFreshness false → 仍然全量帧。
    await drive(pair, 'DELETE', '/api/devices/dev-ghost');
    await sleep(250);
    expectEvent(name, clients.delta.node, 2, 'stats', 'node ghost delete still full stats on v4');
    expectEvent(name, clients.freshness.node, 2, 'stats', 'node ghost delete still full stats on v3');
    compareStreams(name + '-ghost', clients);
    for (const pair_ of Object.values(clients)) {
      pair_.node.close();
      pair_.rust.close();
    }
  } finally {
    await pair.stop();
  }
}

// S4: subscriptions 写入广播 + stale 写入不广播。
async function scenarioSubscriptions() {
  const pair = await startPair();
  const name = 'S4-subscriptions';
  try {
    const clients = {};
    for (const [label, version] of [['delta', '4'], ['legacy', undefined]]) {
      clients[label] = {
        node: await openSse(pair.hubs.node.port, version),
        rust: await openSse(pair.hubs.rust.port, version)
      };
    }
    for (const pair_ of Object.values(clients)) {
      await waitFrames({}, [[pair_.node, 1]]);
      await waitFrames({}, [[pair_.rust, 1]]);
    }
    const record = { id: 'sub_1', provider: 'codex', planName: 'Plus', amountMinor: 9000, currency: 'HKD', startDate: '2026-05-31' };
    await drive(pair, 'PUT', '/api/subscriptions', { subscriptions: [record], baseUpdatedAt: '' });
    await sleep(250);
    expectEvent(name, clients.delta.node, 1, 'stats', 'node subscriptions broadcast full stats on v4');
    for (const pair_ of Object.values(clients)) {
      checks += 1;
      if (dataOf(pair_.node.frames[1]).reason === 'subscriptions') pass(`${name}: reason pinned`);
      else fail(`${name}: wrong reason`);
    }
    compareStreams(name + '-write', clients);

    // stale 写入被拒,不产生任何广播帧。
    const before = {
      node: clients.legacy.node.frames.length,
      rust: clients.legacy.rust.frames.length
    };
    const rejected = await drive(pair, 'PUT', '/api/subscriptions', { subscriptions: [], baseUpdatedAt: 'not-the-version' });
    checks += 1;
    if (rejected.node.status === 409 && rejected.rust.status === 409) pass(`${name}: stale write 409 on both`);
    else fail(`${name}: stale write status ${rejected.node.status}/${rejected.rust.status}`);
    await sleep(250);
    checks += 1;
    if (clients.legacy.node.frames.length === before.node && clients.legacy.rust.frames.length === before.rust) {
      pass(`${name}: no broadcast after a refused write`);
    } else {
      fail(`${name}: frames appeared after a refused write`);
    }
    for (const pair_ of Object.values(clients)) {
      pair_.node.close();
      pair_.rust.close();
    }
  } finally {
    await pair.stop();
  }
}

// S5: sync-settings / sync-titles 立即广播。
async function scenarioSyncWrites() {
  const pair = await startPair();
  const name = 'S5-sync';
  try {
    const t0 = new Date(Date.now() - 60_000).toISOString();
    await drive(pair, 'POST', '/api/ingest', rec('dev-a', t0, 1));
    await sleep(250);
    const clients = {};
    for (const [label, version] of [['delta', '4'], ['legacy', undefined]]) {
      clients[label] = {
        node: await openSse(pair.hubs.node.port, version),
        rust: await openSse(pair.hubs.rust.port, version)
      };
    }
    for (const pair_ of Object.values(clients)) {
      await waitFrames({}, [[pair_.node, 1]]);
      await waitFrames({}, [[pair_.rust, 1]]);
    }
    await drive(pair, 'PUT', '/api/sync/settings/modelAliases', {
      baseRevision: 0,
      value: { modelAliases: { 'gpt-5': 'gpt-5.1' }, modelAliasGrouping: 'off' }
    });
    await sleep(250);
    for (const pair_ of Object.values(clients)) {
      checks += 1;
      if (pair_.node.frames[1] && dataOf(pair_.node.frames[1]).reason === 'sync-settings') {
        pass(`${name}: sync-settings reason pinned`);
      } else {
        fail(`${name}: sync-settings frame missing or wrong reason`);
      }
    }
    compareStreams(name + '-settings', clients);
    await drive(pair, 'PUT', '/api/sync/titles/dev-a', { enabled: false });
    await sleep(250);
    for (const pair_ of Object.values(clients)) {
      checks += 1;
      if (pair_.node.frames[2] && dataOf(pair_.node.frames[2]).reason === 'sync-titles') {
        pass(`${name}: sync-titles reason pinned`);
      } else {
        fail(`${name}: sync-titles frame missing or wrong reason`);
      }
    }
    compareStreams(name + '-titles', clients);
    for (const pair_ of Object.values(clients)) {
      pair_.node.close();
      pair_.rust.close();
    }
  } finally {
    await pair.stop();
  }
}

// S6: delta 客户端中途加入——首帧全量,写成功后并入 delta 链。
async function scenarioDeltaMidJoin() {
  const pair = await startPair();
  const name = 'S6-midjoin';
  try {
    const t0 = new Date(Date.now() - 60_000).toISOString();
    const t1 = new Date(Date.now() - 59_000).toISOString();
    const t2 = new Date(Date.now() - 58_000).toISOString();
    const t3 = new Date(Date.now() - 57_000).toISOString();
    await drive(pair, 'POST', '/api/ingest', rec('dev-a', t0, 1));
    await sleep(250);
    const first = {
      node: await openSse(pair.hubs.node.port, '4'),
      rust: await openSse(pair.hubs.rust.port, '4')
    };
    await waitFrames({}, [[first.node, 1]]);
    await waitFrames({}, [[first.rust, 1]]);
    // 第一次内容变更:first 收 delta。
    await drive(pair, 'POST', '/api/ingest', rec('dev-a', t1, 2));
    await sleep(300);
    // 中途加入的第二个 delta 客户端。
    const late = {
      node: await openSse(pair.hubs.node.port, '4'),
      rust: await openSse(pair.hubs.rust.port, '4')
    };
    await waitFrames({}, [[late.node, 1]]);
    await waitFrames({}, [[late.rust, 1]]);
    // 第二次内容变更:first 收 delta,late 收全量(streamRevision null ≠ baseRevision)。
    await drive(pair, 'POST', '/api/ingest', rec('dev-a', t2, 3));
    await sleep(300);
    checks += 1;
    const firstSecond = eventOf(first.node.frames[1]);
    const lateSecond = eventOf(late.node.frames[1]);
    if (firstSecond === 'delta' && lateSecond === 'stats') {
      pass(`${name}: chained client gets delta, mid-join gets full stats (node semantics pinned)`);
    } else {
      fail(`${name}: frame types first=${firstSecond} late=${lateSecond}`);
    }
    compareStreams(name + '-fork', { first, late });
    // 第三次内容变更:late 已入链,两侧都收 delta。
    await drive(pair, 'POST', '/api/ingest', rec('dev-a', t3, 4));
    await sleep(300);
    checks += 1;
    const lateThird = eventOf(late.node.frames[2]);
    if (lateThird === 'delta') pass(`${name}: mid-join client merged into the delta chain`);
    else fail(`${name}: mid-join third frame is ${lateThird}, expected delta`);
    compareStreams(name + '-merged', { first, late });
    first.node.close();
    first.rust.close();
    late.node.close();
    late.rust.close();
  } finally {
    await pair.stop();
  }
}

// S7: fixed-ranges 发布触发防抖广播,reason 硬编码 ingest。
async function scenarioFixedRanges() {
  const pair = await startPair();
  const name = 'S7-fixedranges';
  try {
    const extra = { 'x-token-monitor-fixed-ranges': '1' };
    const results = await drive(pair, 'POST', '/api/ingest', JSON.parse(FR_SEED), extra);
    checks += 1;
    if (results.node.status === 200 && results.rust.status === 200) pass(`${name}: seed ingest accepted`);
    else fail(`${name}: seed ingest status ${results.node.status}/${results.rust.status}`);
    await sleep(300);
    const clients = {};
    for (const [label, version] of [['delta', '4'], ['freshness', '3'], ['legacy', undefined]]) {
      clients[label] = {
        node: await openSse(pair.hubs.node.port, version),
        rust: await openSse(pair.hubs.rust.port, version)
      };
    }
    for (const pair_ of Object.values(clients)) {
      await waitFrames({}, [[pair_.node, 1]]);
      await waitFrames({}, [[pair_.rust, 1]]);
    }
    let published = true;
    for (const [index, fixture] of FR_CHAIN.entries()) {
      const result = await drive(pair, 'PUT', fixture.path, JSON.parse(fixture.body));
      const complete = JSON.parse(result.node.body).complete;
      if (result.node.status !== 200 || result.rust.status !== 200) {
        published = false;
        fail(`${name}: page${index} status ${result.node.status}/${result.rust.status} — chain broken, broadcast check invalid`);
      }
      if (index === FR_CHAIN.length - 1 && complete !== true) {
        published = false;
        fail(`${name}: final page did not complete the publish (complete=${complete})`);
      }
    }
    await sleep(400);
    if (published) {
      expectEvent(name, clients.legacy.node, 1, 'stats', 'node fixed-range publish broadcast');
      checks += 1;
      const reason = dataOf(clients.legacy.node.frames[1]).reason;
      if (reason === 'ingest') pass(`${name}: publish broadcast reason is hardcoded ingest`);
      else fail(`${name}: publish broadcast reason ${reason}, expected ingest`);
      compareStreams(name, clients);
    }
    for (const pair_ of Object.values(clients)) {
      pair_.node.close();
      pair_.rust.close();
    }
  } finally {
    await pair.stop();
  }
}


// S8: 背压状态机。裸 TCP 客户端读完初始帧后停读,大帧(60 台设备放大 stats,单帧
// 约 200KB)持续广播使服务端队列越过 16KiB 高水位进入 blocked,堆积超过 1MiB
// backlog 后开始跳帧(needsSnapshot);恢复读取排空队列后,末端必须收到
// event:stats / reason:snapshot 的重同步帧。帧计数随内核缓冲抖动,只比对定性形态
// 与末端重同步帧内容——两侧实现分别断言同一套不变量。
// 时间戳只回拨 45 秒:无 periodWindows 的记录按服务器 UTC 日键归期,回拨 1 小时
// 会在 UTC 午夜后第一小时内全部落入"昨天",today.totalTokens 归零,断言恒假。
async function scenarioBackpressure() {
  const pair = await startPair();
  const name = 'S8-backpressure';
  try {
    const base = new Date(Date.now() - 45_000).toISOString();
    for (let d = 0; d < 60; d += 1) {
      const sessions = {};
      for (let s = 0; s < 4; s += 1) {
        sessions[`s${s}`] = { client: 'codex', sessionId: `s${s}`, totalTokens: 10, lastUsedAt: SESSION_AT };
      }
      await drive(pair, 'POST', '/api/ingest', { deviceId: `dev-${d}`, updatedAt: base, today: { totalTokens: 40, sessions } });
    }
    await sleep(300);

    // 两侧各挂一个 legacy 客户端(永远全量帧,帧最大),读完初始帧即停读。
    const socks = {};
    const states = {};
    let collecting = false;
    for (const kind of ['node', 'rust']) {
      const port = pair.hubs[kind].port;
      const state = { initialLen: 0, frames: [] };
      states[kind] = state;
      const sock = openRawSse(port, (frame) => {
        if (collecting) state.frames.push(frame);
        else if (!state.initialLen) state.initialLen = frame.length;
      });
      for (let waited = 0; !state.initialLen && waited < 3000; waited += 15) await sleep(15);
      checks += 1;
      if (state.initialLen > 100_000) pass(`${name}: ${kind} initial frame is large (${state.initialLen} bytes)`);
      else fail(`${name}: ${kind} initial frame only ${state.initialLen} bytes — amplification insufficient`);
      sock.pause();
      socks[kind] = sock;
    }

    // 30 个广播窗口,内容帧帧变更;总量约 6MB,远超 1MiB backlog 上限。
    for (let round = 0; round < 30; round += 1) {
      const at = new Date(Date.now() - 45_000 + round * 1000).toISOString();
      const body = {
        deviceId: 'dev-0',
        updatedAt: at,
        today: { totalTokens: 40 + round, sessions: { s0: { client: 'codex', sessionId: 's0', totalTokens: 10 + round, lastUsedAt: SESSION_AT } } }
      };
      await drive(pair, 'POST', '/api/ingest', body);
      await sleep(150);
    }
    await sleep(400);

    // 恢复读取,收集 3s 内到达的帧,逐 hub 断言重同步形态。
    collecting = true;
    for (const kind of ['node', 'rust']) {
      socks[kind].resume();
    }
    await sleep(3000);
    for (const kind of ['node', 'rust']) {
      const frames = states[kind].frames.filter((frame) => !frame.startsWith(':'));
      socks[kind].destroy();
      checks += 1;
      if (frames.length > 0 && frames.length < 30) {
        pass(`${name}: ${kind} delivered ${frames.length}/30 frames after resume — skipping happened`);
      } else {
        fail(`${name}: ${kind} delivered ${frames.length}/30 frames after resume — backpressure model broken`);
      }
      const last = frames.at(-1);
      checks += 1;
      if (last) {
        const data = dataOf(last);
        const event = eventOf(last);
        if (event === 'stats' && data.reason === 'snapshot') {
          pass(`${name}: ${kind} tail frame is the drain resync (event stats, reason snapshot)`);
        } else {
          fail(`${name}: ${kind} tail frame event=${event} reason=${data.reason} — expected the resync frame`);
        }
        checks += 1;
        if (data.stats && data.stats.devices && data.stats.devices.length === 60
          && data.stats.periods.today.totalTokens > 0) {
          pass(`${name}: ${kind} resync frame carries the full current stats`);
        } else {
          fail(`${name}: ${kind} resync frame content wrong (devices ${data.stats?.devices?.length})`);
        }
      } else {
        fail(`${name}: ${kind} no frames after resume at all`);
      }
    }
  } finally {
    await pair.stop();
  }
}


// S9: 心跳。间隔 30s,32.5s 窗口内两侧应各收到恰好 1 个 `: hb` 注释帧。
// 被阻塞客户端抑制心跳的路径不在此覆盖(需要 blocked 状态跨 30s 窗口,成本过高)。
async function scenarioHeartbeat() {
  const pair = await startPair();
  const name = 'S9-heartbeat';
  try {
    const counts = { node: 0, rust: 0 };
    const socks = {};
    for (const kind of ['node', 'rust']) {
      socks[kind] = openRawSse(pair.hubs[kind].port, (frame) => {
        if (frame === ': hb') counts[kind] += 1;
      });
    }
    await sleep(500);
    await sleep(32_500);
    for (const kind of ['node', 'rust']) {
      socks[kind].destroy();
      checks += 1;
      if (counts[kind] === 1) pass(`${name}: ${kind} sent exactly one heartbeat in 32.5s`);
      else fail(`${name}: ${kind} sent ${counts[kind]} heartbeats in 32.5s, expected 1`);
    }
  } finally {
    await pair.stop();
  }
}

// ---- main ------------------------------------------------------------------------------

async function main() {
  if (!fs.existsSync(RUST_BIN)) {
    console.error(`rust binary missing: ${RUST_BIN} — run cargo build --release in rust/app first`);
    process.exit(2);
  }
  const scenarios = [
    ['S1 initial snapshots', scenarioInitialSnapshots],
    ['S2 ingest broadcasts', scenarioIngestBroadcasts],
    ['S3 delete broadcasts', scenarioDelete],
    ['S4 subscriptions', scenarioSubscriptions],
    ['S5 sync writes', scenarioSyncWrites],
    ['S6 delta mid-join', scenarioDeltaMidJoin],
    ['S7 fixed-ranges publish', scenarioFixedRanges],
    ['S8 backpressure', scenarioBackpressure],
    ['S9 heartbeat', scenarioHeartbeat]
  ];
  const filter = process.argv[2];
  for (const [label, fn] of scenarios) {
    if (filter && !label.startsWith(filter)) continue;
    console.error(`\n== ${label}`);
    try {
      await fn();
    } catch (error) {
      failures += 1;
      console.error(`  ✗ scenario crashed: ${error.stack || error}`);
    }
  }
  console.error(`\n${checks} checks, ${failures} failures`);
  process.exit(failures ? 1 : 0);
}

main();
