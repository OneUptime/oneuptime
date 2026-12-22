"use strict";

/*
 * parse5 8+ (patched for GHSA-wp8c-jm64-5g84) is ESM-only. Node 26 supports
 * require(esm) natively, whereas Jest's CJS VM rejects `import` statements
 * inside node_modules/parse5 when tests directly import `jsdom` (and Jest's
 * sandboxed require("module").createRequire routes back through
 * moduleNameMapper). `process.getBuiltinModule("module")` accesses Node's
 * native `module` builtin directly so jsdom receives the real parse5 8+
 * package without mocking or transpiling it.
 *
 * Also keep jsdom 20's linked-list SymbolTree adapter linear-time under
 * parse5 8.1.1+: parse5 8.1.1's `Parser.prototype._adoptNodes` detaches from
 * the end (O(1) on array-backed defaultTreeAdapter, but O(n^2) on jsdom 20's
 * SymbolTree because Node._remove computes domSymbolTree.index(node) from the
 * head on every detach, making fragment parsing of >100k sibling elements hang
 * Tests/UI/Components/MarkdownEditorLinearTime.test.ts). Detaching from the
 * front is O(1) per child on SymbolTree and preserves exact child order.
 */
const nodeModule =
  typeof process.getBuiltinModule === "function"
    ? process.getBuiltinModule("module")
    : require("module");
const nodeRequire = nodeModule.createRequire(__filename);
const parse5 = nodeRequire("parse5");

const LINEAR_ADOPT_PATCHED = Symbol.for(
  "oneuptime.parse5.linearAdoptNodesPatched",
);

if (
  parse5.Parser &&
  parse5.Parser.prototype &&
  typeof parse5.Parser.prototype._adoptNodes === "function" &&
  !parse5.Parser.prototype[LINEAR_ADOPT_PATCHED]
) {
  const originalAdoptNodes = parse5.Parser.prototype._adoptNodes;

  parse5.Parser.prototype._adoptNodes = function adoptNodesLinear(
    donor,
    recipient,
  ) {
    if (this.treeAdapter === parse5.defaultTreeAdapter) {
      return originalAdoptNodes.call(this, donor, recipient);
    }

    let child = this.treeAdapter.getFirstChild(donor);

    while (child) {
      this.treeAdapter.detachNode(child);
      this.treeAdapter.appendChild(recipient, child);
      child = this.treeAdapter.getFirstChild(donor);
    }

    return undefined;
  };

  parse5.Parser.prototype[LINEAR_ADOPT_PATCHED] = true;
}

module.exports = { ...parse5 };
