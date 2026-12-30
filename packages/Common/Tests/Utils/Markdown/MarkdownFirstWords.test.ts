import { describe, expect, test } from "@jest/globals";
import { getMarkdownFirstWords } from "../../../Utils/Markdown/MarkdownFirstWords";
import { FastestRun, fastestRun } from "../../Helpers/FastestRun";

/*
 * What one line shows of a longer Markdown text - a note somebody started, a
 * note's template, an action item's description: the words of its first line
 * that has any, without Markdown's marks.
 */

describe("the first words of a text", () => {
  test.each<[string, string]>([
    ["## Investigating\nWe are looking.", "Investigating"],
    [
      "\n\n  **Identified.** The cause is known.",
      "Identified. The cause is known.",
    ],
    ["- first bullet\n- second", "first bullet"],
    ["3. third step", "third step"],
    ["> quoted from the customer", "quoted from the customer"],
    ["> - ## all of them", "all of them"],
    ["`code` and _emphasis_", "code and emphasis"],
    ["~~wrong~~ and *right*", "wrong and right"],
    [
      "See [the runbook](https://example.com/runbook) first",
      "See the runbook first",
    ],
    ["", ""],
    ["   \n\t\n", ""],
  ])("%j reads %j", (markdown: string, words: string) => {
    expect(getMarkdownFirstWords(markdown)).toBe(words);
  });

  test.each<[string, string, string]>([
    ["a rule", "---\nRolled back.", "Rolled back."],
    ["a fence", "```bash\nkubectl get pods\n```", "kubectl get pods"],
    [
      "a table",
      "| Service | State |\n| --- | :-: |\n| checkout | down |",
      "| Service | State |",
    ],
    ["the line under a heading", "===\nRolled back.", "Rolled back."],
  ])(
    "skips a line of marks alone: %s",
    (_name: string, markdown: string, words: string) => {
      expect(getMarkdownFirstWords(markdown)).toBe(words);
    },
  );

  test("a picture is read by its words, never as its address", () => {
    expect(
      getMarkdownFirstWords(
        "![The error rate since 18:05](https://example.com/graph.png)",
      ),
    ).toBe("The error rate since 18:05");
  });

  test("the marks inside a name are the name's own", () => {
    expect(getMarkdownFirstWords("checkout_service_eu is down")).toBe(
      "checkout_service_eu is down",
    );
    expect(getMarkdownFirstWords("5 * 3 * 2 pods")).toBe("5 * 3 * 2 pods");
  });

  test("the spaces the editor writes as HTML are spaces", () => {
    expect(getMarkdownFirstWords("Rolled&nbsp;back<br>the deploy")).toBe(
      "Rolled back the deploy",
    );
    expect(getMarkdownFirstWords("&nbsp;\nRolled back")).toBe("Rolled back");
  });

  test("words in any script are read as they are", () => {
    expect(getMarkdownFirstWords("**بازگردانده شد.** علت معلوم است.")).toBe(
      "بازگردانده شد. علت معلوم است.",
    );
    expect(getMarkdownFirstWords("## 復旧しました")).toBe("復旧しました");
  });
});

/*
 * Anybody can paste anything into a note, and the folded line reads it each
 * time it is drawn.
 */
describe("a long text costs no more than its length", () => {
  const LENGTH: number = 400000;

  test.each<[string, string]>([
    ["spaces, then a letter", `${" ".repeat(LENGTH)}x`],
    ["one line of a log", "2026-09-14 GET /checkout 502 ".repeat(LENGTH / 29)],
    ["opening marks", "*a ".repeat(LENGTH / 3)],
    ["opening brackets", "[".repeat(LENGTH)],
    ["pictures left open", "![".repeat(LENGTH / 2)],
    ["backslashes", "\\".repeat(LENGTH)],
    ["line breaks as HTML", "<br ".repeat(LENGTH / 4)],
    ["lines with no words", "-\n".repeat(LENGTH / 2)],
  ])("%s", (_name: string, markdown: string) => {
    const read: FastestRun<string> = fastestRun({
      run: (): string => {
        return getMarkdownFirstWords(markdown);
      },
      limitInMs: 1000,
    });

    expect(read.inMs).toBeLessThan(1000);
  });

  test("and one line shows no more than a line's worth of it", () => {
    expect(
      getMarkdownFirstWords("word ".repeat(100000)).length,
    ).toBeLessThanOrEqual(1000);
  });
});
