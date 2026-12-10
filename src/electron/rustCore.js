// @ts-check
'use strict';

const path = require('node:path');
const { spawn } = require('node:child_process');

/**
 * Runs the Rust `token-monitor-core` (hub + headless agent in one process) as a
 * child of the app. The core owns its own lifecycle: it exits with its parent
 * (`--exit-with-parent`) and shuts down in order on SIGTERM, so this module only
 * spawns it, signals it on quit and reports an unexpected exit. It never
 * restarts a failed core.
 */

const CORE_BINARY = process.platform === 'win32' ? 'token-monitor-core.exe' : 'token-monitor-core';

/** @param {{ resourcesPath?: string, env?: NodeJS.ProcessEnv }} [options] */
function coreBinaryPath({ resourcesPath = process.resourcesPath, env = process.env } = {}) {
  const override = String(env.TOKEN_MONITOR_CORE_BIN || '').trim();
  return override || path.join(resourcesPath || '', 'rust-core', CORE_BINARY);
}

/**
 * The core finds tokscale by looking for `node_modules` above its own
 * executable; the packaged app keeps it under `app.asar.unpacked`, which is not
 * an ancestor of `Resources/rust-core`, so the app names the directory.
 * @param {string} tokscaleBin `require.resolve('tokscale/bin.js')`, asar path or not
 */
function tokscaleRootFor(tokscaleBin) {
  // require.resolve() answers inside app.asar, where a native process cannot read.
  const asar = `${path.sep}app.asar${path.sep}`;
  const unpacked = tokscaleBin.includes(asar)
    ? tokscaleBin.replace(asar, `${path.sep}app.asar.unpacked${path.sep}`)
    : tokscaleBin;
  const marker = `${path.sep}node_modules${path.sep}`;
  const index = unpacked.lastIndexOf(marker);
  return index === -1 ? '' : unpacked.slice(0, index + marker.length - 1);
}

/**
 * @param {{
 *   binary?: string,
 *   tokscaleBin?: string,
 *   env?: NodeJS.ProcessEnv,
 *   spawnFn?: typeof spawn,
 *   onExit?: (info: { code: number | null, signal: NodeJS.Signals | null, expected: boolean }) => void,
 *   log?: (line: string) => void
 * }} options
 */
function createRustCore({ binary = coreBinaryPath(), tokscaleBin = '', env = process.env, spawnFn = spawn, onExit, log = () => {} } = {}) {
  /** @type {import('node:child_process').ChildProcess | null} */
  let child = null;
  let stopping = false;

  function start() {
    if (child) return child;
    const root = tokscaleRootFor(tokscaleBin);
    const childEnv = { ...env, ...(root ? { TOKEN_MONITOR_TOKSCALE_ROOTS: root } : {}) };
    const spawned = spawnFn(binary, ['--exit-with-parent'], { env: childEnv, stdio: ['ignore', 'pipe', 'pipe'] });
    child = spawned;
    stopping = false;
    spawned.stdout?.on('data', (chunk) => log(String(chunk).trimEnd()));
    spawned.stderr?.on('data', (chunk) => log(String(chunk).trimEnd()));
    spawned.once('exit', (code, signal) => {
      if (child === spawned) child = null;
      onExit?.({ code, signal, expected: stopping });
    });
    return spawned;
  }

  /** Signals synchronously and does not wait: the quit path must never block. */
  function stop() {
    if (!child) return false;
    stopping = true;
    try { child.kill('SIGTERM'); } catch (_) {}
    return true;
  }

  return { start, stop, get running() { return child !== null; }, get pid() { return child?.pid ?? null; } };
}

module.exports = { createRustCore, coreBinaryPath, tokscaleRootFor, CORE_BINARY };
