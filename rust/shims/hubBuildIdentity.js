'use strict';
const original = require('../../src/shared/hubBuildIdentity.js');
function currentHubBuild(runtime) { return original.currentHubBuild(runtime); }
function normalizeRuntime(value) { return original.normalizeRuntime(value); }
module.exports = { currentHubBuild, normalizeRuntime };
