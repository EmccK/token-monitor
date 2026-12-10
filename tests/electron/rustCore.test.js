'use strict';

const assert = require('node:assert/strict');
const { EventEmitter } = require('node:events');
const path = require('node:path');
const test = require('node:test');

const { createRustCore, coreBinaryPath, tokscaleRootFor, CORE_BINARY } = require('../../src/electron/rustCore');

function fakeChild() {
  const child = new EventEmitter();
  child.pid = 4242;
  child.stdout = new EventEmitter();
  child.stderr = new EventEmitter();
  child.signals = [];
  child.kill = (signal) => { child.signals.push(signal); return true; };
  return child;
}

test('the core binary sits under the packaged resources unless overridden', () => {
  assert.equal(
    coreBinaryPath({ resourcesPath: '/App/Contents/Resources', env: {} }),
    path.join('/App/Contents/Resources', 'rust-core', CORE_BINARY)
  );
  assert.equal(coreBinaryPath({ resourcesPath: '/x', env: { TOKEN_MONITOR_CORE_BIN: ' /dev/core ' } }), '/dev/core');
});

test('the tokscale root is the node_modules directory holding the unpacked package', () => {
  const unpacked = '/App/Contents/Resources/app.asar.unpacked/node_modules/tokscale/bin.js';
  assert.equal(tokscaleRootFor(unpacked), '/App/Contents/Resources/app.asar.unpacked/node_modules');
  const inAsar = '/App/Contents/Resources/app.asar/node_modules/tokscale/bin.js';
  assert.equal(tokscaleRootFor(inAsar), '/App/Contents/Resources/app.asar.unpacked/node_modules');
  assert.equal(tokscaleRootFor('/no/such/layout/bin.js'), '');
});

test('start spawns the core tied to its parent and tells it where tokscale lives', () => {
  const calls = [];
  const child = fakeChild();
  const core = createRustCore({
    binary: '/core',
    tokscaleBin: '/R/app.asar.unpacked/node_modules/tokscale/bin.js',
    env: { KEEP: '1' },
    spawnFn: (...args) => { calls.push(args); return child; }
  });
  core.start();
  core.start();
  assert.equal(calls.length, 1, 'a second start does not spawn a second core');
  const [binary, args, options] = calls[0];
  assert.equal(binary, '/core');
  assert.deepEqual(args, ['--exit-with-parent']);
  assert.equal(options.env.TOKEN_MONITOR_TOKSCALE_ROOTS, '/R/app.asar.unpacked/node_modules');
  assert.equal(options.env.KEEP, '1');
  assert.equal(core.running, true);
  assert.equal(core.pid, 4242);
});

test('stop signals synchronously and the exit that follows is expected', () => {
  const child = fakeChild();
  const exits = [];
  const core = createRustCore({ binary: '/core', spawnFn: () => child, onExit: (info) => exits.push(info) });
  assert.equal(core.stop(), false, 'nothing to stop before start');
  core.start();
  assert.equal(core.stop(), true);
  assert.deepEqual(child.signals, ['SIGTERM']);
  child.emit('exit', 0, null);
  assert.deepEqual(exits, [{ code: 0, signal: null, expected: true }]);
  assert.equal(core.running, false);
});

test('an exit nobody asked for is reported and is not restarted', () => {
  const children = [];
  const exits = [];
  const core = createRustCore({
    binary: '/core',
    spawnFn: () => { const child = fakeChild(); children.push(child); return child; },
    onExit: (info) => exits.push(info)
  });
  core.start();
  children[0].emit('exit', 1, null);
  assert.deepEqual(exits, [{ code: 1, signal: null, expected: false }]);
  assert.equal(children.length, 1, 'no silent restart');
  assert.equal(core.running, false);
});

test('core output is forwarded to the log', () => {
  const child = fakeChild();
  const lines = [];
  const core = createRustCore({ binary: '/core', spawnFn: () => child, log: (line) => lines.push(line) });
  core.start();
  child.stdout.emit('data', Buffer.from('hub ready\n'));
  child.stderr.emit('data', Buffer.from('boom\n'));
  assert.deepEqual(lines, ['hub ready', 'boom']);
});
