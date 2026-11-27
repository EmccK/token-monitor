'use strict';
const original = require('../../src/shared/tokscaleCapabilities.js');
// rust-anything 的二进制 wire 不能表示 Set；数组保留插入顺序并覆盖同一可观测内容。
function parseSupportedClients(helpText) { return Array.from(original.parseSupportedClients(helpText)); }
function filterSupportedClients(clients, supported) { return original.filterSupportedClients(clients, supported); }
module.exports = { parseSupportedClients, filterSupportedClients };
