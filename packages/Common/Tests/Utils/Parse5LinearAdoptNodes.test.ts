import { describe, expect, test } from "@jest/globals";

/*
 * Regression guard for jsdom 20 + parse5 8.1.1+:
 * parse5 8.1.1 changed Parser.prototype._adoptNodes to detach children from
 * the end, which triggers O(n^2) SymbolTree index scans in jsdom 20's
 * Node._remove on fragments with many sibling elements. Parse5CjsBridge
 * restores front-to-back detachment for non-default tree adapters while
 * preserving exact DOM child order.
 */
describe("Parse5CjsBridge linear _adoptNodes in jsdom", () => {
  test("preserves exact fragment child order across mixed nodes", () => {
    const template: HTMLTemplateElement = document.createElement("template");
    template.innerHTML = "lead<b>one</b><!--note--><i>two</i>tail";

    expect(template.innerHTML).toBe("lead<b>one</b><!--note--><i>two</i>tail");
    expect(template.content.childNodes.length).toBe(5);
  });

  test("parses 15,000 sibling divs into a template fragment in linear time", () => {
    const count: number = 15000;
    const html: string = `x${"<div>y</div>".repeat(count)}`;
    const template: HTMLTemplateElement = document.createElement("template");

    const startedAt: number = Date.now();
    template.innerHTML = html;
    const elapsedMs: number = Date.now() - startedAt;

    expect(template.content.childNodes.length).toBe(count + 1);
    expect(template.content.firstChild?.textContent).toBe("x");
    expect(template.content.lastChild?.textContent).toBe("y");
    // O(n^2) on jsdom 20 + parse5 8.1.1 took >3s for 15k siblings and >200s for 133k.
    expect(elapsedMs).toBeLessThan(2000);
  });
});
