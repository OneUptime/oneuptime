"use strict";

/*
 * parse5 8+ (patched for GHSA-wp8c-jm64-5g84) is ESM-only. Node 26 supports
 * require(esm) natively, whereas Jest's CJS VM rejects `import` statements
 * inside node_modules/parse5 when tests directly import `jsdom` (and Jest's
 * sandboxed require("module").createRequire routes back through
 * moduleNameMapper). `process.getBuiltinModule("module")` accesses Node's
 * native `module` builtin directly so jsdom receives the real parse5 8+
 * package without mocking or transpiling it.
 */
const nodeModule = process.getBuiltinModule("module");
const nodeRequire = nodeModule.createRequire(__filename);

module.exports = { ...nodeRequire("parse5") };
