'use strict';
const original = require('../../src/shared/currency.js');
function convertUsd(value, currency) { return original.convertUsd(value, currency); }
function formatCurrencyFromUsd(value, currency) { return original.formatCurrencyFromUsd(value, currency); }
function currencyFractionDigits(currency) { return original.currencyFractionDigits(currency); }
function normalizeCurrency(value, fallback) { return original.normalizeCurrency(value, fallback); }
function configureRates(map) { return original.configureRates(map); }
function resolveEffectiveRates(fetched, overrides) { return original.resolveEffectiveRates(fetched, overrides); }
module.exports = { convertUsd, formatCurrencyFromUsd, currencyFractionDigits, normalizeCurrency, configureRates, resolveEffectiveRates };
