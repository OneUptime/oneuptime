import { describe, expect, test } from "@jest/globals";
import { readCutOffJson } from "../../../Utils/Telemetry/CutOffJson";

/*
 * The cases of the server's own reader (llm_calls/cut_off_json.rs in
 * ou-telemetry), so that a call's panel and its conversation read the same of
 * a text whose end is missing.
 */

interface SaidMessage {
  parts?: Array<{ text?: string }>;
}

const WHOLE: string = String.raw`[{"role":"user","parts":[{"text":"Say \"hi\"\n\u00e9 \ud83d\ude00"}]},null,{"n":12,"ok":true,"none":null}]`;

const SAID: string = 'Say "hi"\né 😀';

describe("readCutOffJson", () => {
  test("a list cut off anywhere past its first quote is read as far as it goes", () => {
    const whole: Array<SaidMessage> = JSON.parse(WHOLE);

    expect(whole[0]?.parts?.[0]?.text).toBe(SAID);

    for (let cut: number = 3; cut < WHOLE.length; cut++) {
      const read: Array<SaidMessage> = readCutOffJson(
        WHOLE.slice(0, cut),
      ) as Array<SaidMessage>;

      expect({ cut, isList: Array.isArray(read) }).toEqual({
        cut,
        isList: true,
      });
      expect(read.length).toBeGreaterThanOrEqual(1);
      expect(read.length).toBeLessThanOrEqual(3);

      const text: string = read[0]?.parts?.[0]?.text || "";

      expect({ cut, text, isOfTheText: SAID.startsWith(text) }).toEqual({
        cut,
        text,
        isOfTheText: true,
      });
    }
  });

  test.each([
    ['[{"role":"us', [{ role: "us" }]],
    ['[{"role":"user","par', [{ role: "user" }]],
    ['[{"role":"user","parts":', [{ role: "user" }]],
    ['[{"role":"user"},{"n":1', [{ role: "user" }, {}]],
    ['[{"role":"user"},...', [{ role: "user" }]],
    ['{"a":[1,2,"x"],"b":fal', { a: [1, 2, "x"] }],
    ['["one", "tw', ["one", "tw"]],
  ])("%s says what stands before the cut", (text: string, read: unknown) => {
    expect(readCutOffJson(text)).toEqual(read);
  });

  test.each([
    [
      '[{"text":"Look at th...[TRUNCATED: original length 52133]',
      [{ text: "Look at th" }],
    ],
    [
      '[{"text":"Look"},{"te...[TRUNCATED: original length 12001]',
      [{ text: "Look" }, {}],
    ],
    ["[{...[TRUNCATED: original length 12001]", [{}]],
    ["Look at th...[TRUNCATED: original length 12001]", "Look at th"],
    [
      String.raw`"Be brief.\nSay \"hi\"...[TRUNCATED: original length 12001]`,
      'Be brief.\nSay "hi"',
    ],
    [
      '"Hi", "hey" or "hel...[TRUNCATED: original length 12001]',
      '"Hi", "hey" or "hel',
    ],
    ["[BUG] Look at th...[TRUNCATED]", "[BUG] Look at th"],
  ])(
    "the mark of the cut in %s is no part of what was said",
    (text: string, read: unknown) => {
      expect(readCutOffJson(text)).toEqual(read);
    },
  );

  test.each([
    "[BUG] It is slow",
    "[BUG",
    "[1, 2, 3] - sum these",
    "[1, 2",
    "[link](https://example.com)",
    '["a"] and ["b"]',
    "{not json",
    "{",
    "[TRUNCATED] logs, why?",
    "Why does it say [TRUNCATED: 5 lines] here?",
    "",
  ])("%p is no text that was cut off", (text: string) => {
    expect(readCutOffJson(text)).toBeUndefined();
  });
});
