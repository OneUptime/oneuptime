import { toInlineScriptJson } from "../../Utils/InlineScriptJson";
import { describe, expect, test } from "@jest/globals";
import { JSDOM } from "jsdom";

/*
 * A value a page's HTML carries in a <script> element (#12396): the HTML
 * parser decides where the element ends, so nothing in the JSON may end it,
 * and the script must read the value itself.
 */

const LINE_SEPARATOR: string = String.fromCharCode(0x2028);
const PARAGRAPH_SEPARATOR: string = String.fromCharCode(0x2029);

// The value as a page's script reads it, from a page that carries it.
const readInPage: (value: unknown) => {
  read: unknown;
  scripts: number;
  ranOther: boolean;
} = (value: unknown): { read: unknown; scripts: number; ranOther: boolean } => {
  const page: JSDOM = new JSDOM(
    `<!DOCTYPE html><html><head><script>window.carried = ${toInlineScriptJson(
      value,
    )};</script></head><body></body></html>`,
    { runScripts: "dangerously" },
  );

  const pageWindow: Record<string, unknown> = page.window as unknown as Record<
    string,
    unknown
  >;

  return {
    read: JSON.parse(JSON.stringify(pageWindow["carried"])) as unknown,
    scripts: page.window.document.querySelectorAll("script").length,
    ranOther: pageWindow["ranOther"] === true,
  };
};

describe("toInlineScriptJson", () => {
  test("a value that would end the element stays one string, read whole", () => {
    const value: Record<string, string> = {
      HOST: "</script><script>window.ranOther = true</script>",
    };

    const page: { read: unknown; scripts: number; ranOther: boolean } =
      readInPage(value);

    expect(page.read).toEqual(value);
    expect(page.scripts).toBe(1);
    expect(page.ranOther).toBe(false);
  });

  test("a comment opened in a value hides nothing of the page", () => {
    const value: Record<string, string> = { NAME: "<!-- <script>" };

    const page: { read: unknown; scripts: number; ranOther: boolean } =
      readInPage(value);

    expect(page.read).toEqual(value);
    expect(page.scripts).toBe(1);
  });

  test("writes no <, > or & and no line or paragraph separator", () => {
    const json: string = toInlineScriptJson({
      text: `<b>&amp;</b>${LINE_SEPARATOR}${PARAGRAPH_SEPARATOR}`,
    });

    expect(json).not.toMatch(/[<>&]/);
    expect(json).not.toContain(LINE_SEPARATOR);
    expect(json).not.toContain(PARAGRAPH_SEPARATOR);
    expect(json).toContain("\\u003cb\\u003e\\u0026amp;\\u003c/b\\u003e");
    expect(json).toContain("\\u2028\\u2029");
  });

  test("is JSON that parses to the same value", () => {
    const value: Record<string, unknown> = {
      text: `a < b && c > d ${LINE_SEPARATOR} e ${PARAGRAPH_SEPARATOR}`,
      number: 3,
      flag: true,
      nothing: null,
      list: ["x", "</script>"],
    };

    expect(JSON.parse(toInlineScriptJson(value))).toEqual(value);
    expect(readInPage(value).read).toEqual(value);
  });

  test("leaves a value without such characters as JSON.stringify writes it", () => {
    const value: Record<string, string> = {
      statusPageId: "5c000000-0000-4000-8000-000000000001",
      host: "status.acme.example",
    };

    expect(toInlineScriptJson(value)).toBe(JSON.stringify(value));
  });
});
