'use strict';
const original = require('../../src/shared/tokscaleConfig.js');
function tokscaleConfigDir(options) { return original.tokscaleConfigDir(options); }
function tokscaleHomeDir(options) { return original.tokscaleHomeDir(options); }
function customPricingPath(options) { return original.customPricingPath(options); }
module.exports = { tokscaleConfigDir, tokscaleHomeDir, customPricingPath };
