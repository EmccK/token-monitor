'use strict';
const original = require('../../src/shared/limits/providers.js');
function isPluginLimitModuleId(value) { return original.isPluginLimitModuleId(value); }
function limitProviderForClient(client) { return original.limitProviderForClient(client); }
function limitProvidersForDetectedClients(clientHealth) { return original.limitProvidersForDetectedClients(clientHealth); }
module.exports = { isPluginLimitModuleId, limitProviderForClient, limitProvidersForDetectedClients };
