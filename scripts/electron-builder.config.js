'use strict';

const fs = require('node:fs');
const path = require('node:path');
const packageJson = require('../package.json');
const { createBuilderConfig } = require('./macos-packaging');
const { resolveElectronVersionOverride } = require('./electron-builder-version');

// electron-builder downloads the framework selected by this top-level option.
// Releases use the package.json version on every platform. The optional Linux
// override remains available for builds that need a platform-specific runtime.
const electronVersion = resolveElectronVersionOverride();

// The Rust core (hub + headless agent in one process) ships next to the app
// when it has been built; `rust/core` is opt-in, so a checkout without a Rust
// toolchain still packages exactly as before.
const coreName = process.platform === 'win32' ? 'token-monitor-core.exe' : 'token-monitor-core';
const coreBinary = path.resolve(__dirname, '..', 'rust', 'core', 'target', 'release', coreName);
const rustCoreResources = fs.existsSync(coreBinary)
  ? [{ from: coreBinary, to: path.join('rust-core', coreName) }]
  : [];
const baseBuild = {
  ...packageJson.build,
  extraResources: [].concat(packageJson.build.extraResources || [], rustCoreResources)
};

module.exports = createBuilderConfig({
  baseConfig: {
    ...baseBuild,
    ...(electronVersion ? { electronVersion } : {})
  }
});
