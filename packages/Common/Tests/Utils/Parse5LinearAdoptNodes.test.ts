import { fastestRun } from "../Helpers/FastestRun";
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
    let childCount: number = 0;
    let firstText: string | null = null;
    let lastText: string | null = null;

    // O(n^2) on jsdom 20 + parse5 8.1.1 took >3s for 15k siblings and >200s for 133k.
    const elapsedMs: number = fastestRun({
      run: (): void => {
        const template: HTMLTemplateElement =
          document.createElement("template");
        template.innerHTML = html;
        childCount = template.content.childNodes.length;
        firstText = template.content.firstChild?.textContent ?? null;
        lastText = template.content.lastChild?.textContent ?? null;
      },
      limitInMs: 2000,
    }).inMs;

    expect(childCount).toBe(count + 1);
    expect(firstText).toBe("x");
    expect(lastText).toBe("y");
    expect(elapsedMs).toBeLessThan(2000);
  });
});
