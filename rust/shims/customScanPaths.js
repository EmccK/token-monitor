'use strict';
const original = require('../../src/shared/customScanPaths.js');
function customScanPathLimitError(value, options) { return original.customScanPathLimitError(value, options); }
function customScanPathEntries(value, options) { return original.customScanPathEntries(value, options); }
function customScanPathsFingerprint(value, options) { return original.customScanPathsFingerprint(value, options); }
function normalizeCustomScanPaths(value, options) { return original.normalizeCustomScanPaths(value, options); }
module.exports = { customScanPathLimitError, customScanPathEntries, customScanPathsFingerprint, normalizeCustomScanPaths };
