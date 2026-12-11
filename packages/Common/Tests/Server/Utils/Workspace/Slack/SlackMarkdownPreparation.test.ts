import { describe, expect, test } from "@jest/globals";
import SlackUtil from "../../../../../Server/Utils/Workspace/Slack/Slack";
import {
  formatPipeTableForSlack,
  prepareMarkdownForSlack,
} from "../../../../../Server/Utils/Workspace/Slack/SlackMarkdownPreparation";

/*
 * What Slack's mrkdwn cannot show, made ready for it before slackify
 * converts the Markdown (#13704): a postmortem note pasted from Jira
 * reached the incident's channel with raw pipe tables, literal asterisks
 * around its section headings and links reading
 * "<https://…%7C<u>https://…</u>>".
 */

// Slack's text with slackify's zero-width spaces around emphasis taken out.
const visible: (text: string) => string = (text: string): string => {
  return text.split("​").join("");
};

describe("prepareMarkdownForSlack: underline", () => {
  test("a link pasted underlined keeps its words and loses the tags", () => {
    expect(
      prepareMarkdownForSlack(
        "[<u>https://jira.example.com/browse/OPS-1</u>](https://jira.example.com/browse/OPS-1)",
      ),
    ).toBe(
      "[https://jira.example.com/browse/OPS-1](https://jira.example.com/browse/OPS-1)",
    );
  });

  test("underlined words keep their words", () => {
    expect(prepareMarkdownForSlack("This is <u>very</u> important")).toBe(
      "This is very important",
    );
  });

  test("tags in any case come off", () => {
    expect(prepareMarkdownForSlack("<U>a</U> and <u>b</U>")).toBe("a and b");
  });

  test("other HTML is left to slackify, as it always was", () => {
    expect(prepareMarkdownForSlack("<b>x</b> <ul> <unit>")).toBe(
      "<b>x</b> <ul> <unit>",
    );
  });

  test("a code span keeps its tags: they are what the code says", () => {
    expect(prepareMarkdownForSlack("Use `<u>x</u>` for <u>underline</u>")).toBe(
      "Use `<u>x</u>` for underline",
    );
  });

  test("a code span of several backticks keeps its tags too", () => {
    expect(prepareMarkdownForSlack("`` a ` <u>b</u> `` <u>c</u>")).toBe(
      "`` a ` <u>b</u> `` c",
    );
  });

  test("a backtick that opens no span is text, and the rest of the line is read", () => {
    expect(prepareMarkdownForSlack("it`s <u>fine</u>")).toBe("it`s fine");
  });

  test("a fenced code block keeps its tags", () => {
    const markdown: string = "```html\n<u>kept</u>\n```\n<u>taken</u>";

    expect(prepareMarkdownForSlack(markdown)).toBe(
      "```html\n<u>kept</u>\n```\ntaken",
    );
  });

  test("a tilde fence keeps its tags, and a backtick fence does not close it", () => {
    const markdown: string = "~~~\n<u>a</u>\n```\n<u>b</u>\n~~~\n<u>c</u>";

    expect(prepareMarkdownForSlack(markdown)).toBe(
      "~~~\n<u>a</u>\n```\n<u>b</u>\n~~~\nc",
    );
  });

  test("a shorter fence does not close a longer one", () => {
    const markdown: string = "````\n```\n<u>a</u>\n````\n<u>b</u>";

    expect(prepareMarkdownForSlack(markdown)).toBe(
      "````\n```\n<u>a</u>\n````\nb",
    );
  });

  test("a fence never closed keeps everything after it as code", () => {
    expect(prepareMarkdownForSlack("<u>a</u>\n```\n<u>b</u>")).toBe(
      "a\n```\n<u>b</u>",
    );
  });
});

describe("prepareMarkdownForSlack: bold inside a heading", () => {
  test.each([1, 2, 3, 4, 5, 6])(
    "a level %i heading's bold comes off: the heading is bold already",
    (level: number) => {
      const hashes: string = "#".repeat(level);

      expect(prepareMarkdownForSlack(`${hashes} **Executive Summary**`)).toBe(
        `${hashes} Executive Summary`,
      );
    },
  );

  test("bold over part of a heading comes off too", () => {
    expect(prepareMarkdownForSlack("## Impact: **12 minutes**")).toBe(
      "## Impact: 12 minutes",
    );
  });

  test("a heading's code span keeps its asterisks", () => {
    expect(prepareMarkdownForSlack("## **Fix** `a**b`")).toBe("## Fix `a**b`");
  });

  test("bold outside a heading stays bold", () => {
    expect(prepareMarkdownForSlack("**Executive Summary**\n\ntext")).toBe(
      "**Executive Summary**\n\ntext",
    );
  });

  test("a hashtag is no heading", () => {
    expect(prepareMarkdownForSlack("#incident **now**")).toBe(
      "#incident **now**",
    );
  });

  test("seven hashes are no heading", () => {
    expect(prepareMarkdownForSlack("####### **x**")).toBe("####### **x**");
  });

  test("a heading in a code block is code", () => {
    expect(prepareMarkdownForSlack("```\n## **x**\n```")).toBe(
      "```\n## **x**\n```",
    );
  });
});

describe("prepareMarkdownForSlack: pipe tables", () => {
  test("each row is a line for each cell, its header in bold", () => {
    expect(
      prepareMarkdownForSlack(
        "Before\n\n| Key | Status |\n| --- | --- |\n| OPS-1 | Done |\n| OPS-2 | Open |\n\nAfter",
      ),
    ).toBe(
      "Before\n\n_Row 1_\n**Key:** OPS-1\n**Status:** Done\n\n_Row 2_\n**Key:** OPS-2\n**Status:** Open\n\nAfter",
    );
  });

  test("a table of one row has no row numbers", () => {
    expect(
      formatPipeTableForSlack([
        "| Host | State |",
        "| --- | --- |",
        "| web | down |",
      ]),
    ).toBe("**Host:** web\n**State:** down");
  });

  test("an empty cell is left out, and a row with nothing in it too", () => {
    expect(
      formatPipeTableForSlack([
        "| A | B |",
        "| --- | --- |",
        "| 1 |  |",
        "|  |  |",
        "| 3 | 4 |",
      ]),
    ).toBe("_Row 1_\n**A:** 1\n\n_Row 3_\n**A:** 3\n**B:** 4");
  });

  test("a cell past the headers is named by its column", () => {
    expect(formatPipeTableForSlack(["| A |", "| --- |", "| 1 | 2 |"])).toBe(
      "**A:** 1\n**Column 2:** 2",
    );
  });

  test("an escaped pipe is a pipe in its cell", () => {
    expect(
      formatPipeTableForSlack(["| Query |", "| --- |", "| a \\| b |"]),
    ).toBe("**Query:** a | b");
  });

  test("a bold header is bold once", () => {
    expect(
      formatPipeTableForSlack(["| **Owner** |", "| --- |", "| Maya |"]),
    ).toBe("**Owner:** Maya");
  });

  test("pipes with no delimiter row are text", () => {
    expect(prepareMarkdownForSlack("a | b\nc | d")).toBe("a | b\nc | d");
  });

  test("a table in a code block is code", () => {
    const markdown: string = "```\n| a | b |\n| - | - |\n| 1 | 2 |\n```";

    expect(prepareMarkdownForSlack(markdown)).toBe(markdown);
  });

  test("underline in a cell comes off", () => {
    expect(
      prepareMarkdownForSlack(
        "Text\n| Link |\n| --- |\n| [<u>OPS-1</u>](https://x.example/OPS-1) |\nMore",
      ),
    ).toBe("Text\n**Link:** [OPS-1](https://x.example/OPS-1)\nMore");
  });
});

describe("prepareMarkdownForSlack: what it leaves", () => {
  test("empty Markdown is empty", () => {
    expect(prepareMarkdownForSlack("")).toBe("");
  });

  test("Markdown with nothing to make ready is unchanged", () => {
    const markdown: string =
      "## Summary\n\n**Bold**, _italic_, `code`, [link](https://x.example)\n\n- one\n- two";

    expect(prepareMarkdownForSlack(markdown)).toBe(markdown);
  });

  // In one pass: a note of twenty thousand table rows, within the test's time.
  test("reads a large note in one pass", () => {
    const row: string = "| [<u>OPS-1</u>](https://x.example) | **Done** |\n";
    const markdown: string =
      "## **Timeline**\n\n| Key | Status |\n| --- | --- |\n" +
      row.repeat(20000);

    const prepared: string = prepareMarkdownForSlack(markdown);

    expect(prepared).not.toContain("<u>");
    expect(prepared).not.toContain("| ");
    expect(prepared.startsWith("## Timeline")).toBe(true);
  }, 20000);
});

describe("SlackUtil.slackify: a postmortem pasted from Jira (#13704)", () => {
  test("a heading with bold in it is bold once, with no asterisks shown", () => {
    expect(visible(SlackUtil.slackify("### **Executive Summary**"))).toBe(
      "*Executive Summary*\n",
    );
  });

  test("an underlined link is a link Slack reads, its words with no tags", () => {
    expect(
      SlackUtil.slackify(
        "[<u>https://jira.example.com/browse/OPS-1</u>](https://jira.example.com/browse/OPS-1)",
      ),
    ).toBe(
      "<https://jira.example.com/browse/OPS-1|https://jira.example.com/browse/OPS-1>\n",
    );
  });

  test("a pipe table reaches a channel as lines with bold headers, not raw pipes", () => {
    const text: string = visible(
      SlackUtil.slackify(
        "| Key | Status |\n| --- | --- |\n| OPS-1 | Done |\n| OPS-2 | Open |",
      ),
    );

    expect(text).not.toContain("|");
    expect(text).toContain("*Key:* OPS-1");
    expect(text).toContain("*Status:* Open");
    expect(text).toContain("_Row 2_");
  });

  test("code keeps what it says", () => {
    expect(SlackUtil.slackify("```\n| a | b |\n| - | - |\n```")).toContain(
      "| a | b |",
    );
  });

  test("a message posted through the workspace's markdown block is made ready too", () => {
    const blocks: Array<Record<string, unknown>> = SlackUtil.getMarkdownBlocks({
      payloadMarkdownBlock: {
        text: "## **Follow-ups**\n\n| Owner | Task |\n| --- | --- |\n| Maya | [<u>OPS-1</u>](https://x.example/OPS-1) |",
      },
    } as never) as Array<Record<string, unknown>>;
    const text: string = visible(JSON.stringify(blocks));

    expect(text).toContain("*Follow-ups*");
    expect(text).not.toContain("**");
    expect(text).not.toContain("<u>");
    expect(text).not.toContain("| Maya");
    expect(text).toContain("*Owner:* Maya");
    expect(text).toContain("<https://x.example/OPS-1|OPS-1>");
  });
});
