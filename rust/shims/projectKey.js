'use strict';
const original = require('../../src/shared/projectKey.js');
function canonicalProjectKey(value) { return original.canonicalProjectKey(value); }
function deterministicProjectLabel(left, right) { return original.deterministicProjectLabel(left, right); }
module.exports = { canonicalProjectKey, deterministicProjectLabel };
