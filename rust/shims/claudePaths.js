'use strict';
const original = require('../../src/shared/providers/claude/paths.js');
function resolveClaudeConfigDir(options) { return original.resolveClaudeConfigDir(options); }
function claudeSessionRoots(options) { return original.claudeSessionRoots(options); }
module.exports = { resolveClaudeConfigDir, claudeSessionRoots };
