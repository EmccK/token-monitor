'use strict';
const original = require('../../src/shared/sessionActivityProviders.js');
function isSessionActivityClient(client) { return original.isSessionActivityClient(client); }
module.exports = { isSessionActivityClient };
