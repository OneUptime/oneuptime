import MonitorStatusChangeMessage, {
  MonitorStatusChangeText,
} from "../../../../Server/Utils/Monitor/MonitorStatusChangeMessage";
import { leadWithAuthorMarkdown } from "../../../../Utils/Markdown/FeedLead";
import { mdText } from "../../../../Utils/Markdown/FeedMarkdown";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT A MONITOR'S STATUS CHANGE SAYS (#12330).
 *
 * One status change reads in the monitor's feed and in every channel as it
 * always has. Several that one change made in one status - a maintenance
 * event on many monitors - are one message in a channel that hears of more
 * than one of them: the first twenty named, the rest counted.
 */

const LINK: string =
  "https://oneuptime.example/dashboard/12330000-0000-4000-8000-000000000001/monitors/12330000-0000-4000-8000-0000000000aa";

function textOf(
  name: string | null,
  overrides?: Partial<MonitorStatusChangeText>,
): MonitorStatusChangeText {
  return {
    monitorName: name,
    monitorLink: LINK,
    stateName: "Under Maintenance",
    stateEmoji: "➡️",
    ...overrides,
  };
}

// The template createStatusChangeFeedItem wrote the feed item with before #12330.
function asBefore(text: MonitorStatusChangeText): string {
  return mdText`${text.stateEmoji} Changed Monitor **[${text.monitorName}](${text.monitorLink}) State** to **${text.stateName}**`.toString();
}

describe("MonitorStatusChangeMessage.ofOne", () => {
  test.each([
    ["a plain name", textOf("API")],
    ["a name of Markdown", textOf("*bold* [link](x) _it_ `code` <@U123>")],
    ["no name", textOf(null)],
    ["an empty status name", textOf("API", { stateName: "" })],
    [
      "a status name of Markdown",
      textOf("API", { stateName: "**Down** <!here>", stateEmoji: "🔴" }),
    ],
    ["the operational emoji", textOf("Web", { stateEmoji: "🟢" })],
  ])(
    "reads as it always read: %s",
    (_name: string, text: MonitorStatusChangeText) => {
      expect(MonitorStatusChangeMessage.ofOne(text)).toBe(asBefore(text));
    },
  );

  test("names the monitor, its page and its status", () => {
    expect(MonitorStatusChangeMessage.ofOne(textOf("API"))).toBe(
      `➡️ Changed Monitor **[API](${LINK}) State** to **Under Maintenance**`,
    );
  });
});

describe("MonitorStatusChangeMessage.getStateEmoji", () => {
  test("green for an operational status, red for an offline one, an arrow for any other", () => {
    expect(
      MonitorStatusChangeMessage.getStateEmoji({ isOperationalState: true }),
    ).toBe("🟢");
    expect(
      MonitorStatusChangeMessage.getStateEmoji({ isOfflineState: true }),
    ).toBe("🔴");
    expect(
      MonitorStatusChangeMessage.getStateEmoji({
        isOperationalState: false,
        isOfflineState: false,
      }),
    ).toBe("➡️");
    expect(MonitorStatusChangeMessage.getStateEmoji(null)).toBe("➡️");
    expect(MonitorStatusChangeMessage.getStateEmoji(undefined)).toBe("➡️");
  });

  test("operational wins over offline, as the feed item's emoji always did", () => {
    expect(
      MonitorStatusChangeMessage.getStateEmoji({
        isOperationalState: true,
        isOfflineState: true,
      }),
    ).toBe("🟢");
  });
});

describe("MonitorStatusChangeMessage.ofMany", () => {
  function many(count: number): Array<MonitorStatusChangeText> {
    return Array.from({ length: count }, (_value: unknown, index: number) => {
      return textOf(`Monitor ${index + 1}`, {
        monitorLink: `${LINK}-${index + 1}`,
      });
    });
  }

  test("nothing for none", () => {
    expect(MonitorStatusChangeMessage.ofMany([])).toBe("");
  });

  test("one monitor alone reads as its own message", () => {
    const text: MonitorStatusChangeText = textOf("API");

    expect(MonitorStatusChangeMessage.ofMany([text])).toBe(
      MonitorStatusChangeMessage.ofOne(text),
    );
  });

  test("two monitors: counted, and each named with its page, in the order given", () => {
    expect(MonitorStatusChangeMessage.ofMany(many(2))).toBe(
      [
        "➡️ Changed the State of **2 Monitors** to **Under Maintenance**:",
        `- [Monitor 1](${LINK}-1)`,
        `- [Monitor 2](${LINK}-2)`,
      ].join("\n"),
    );
  });

  test("twenty monitors are all named, with nothing more to count", () => {
    const markdown: string = MonitorStatusChangeMessage.ofMany(many(20));
    const lines: Array<string> = markdown.split("\n");

    expect(MonitorStatusChangeMessage.MONITORS_NAMED).toBe(20);
    expect(lines).toHaveLength(21);
    expect(lines[0]).toBe(
      "➡️ Changed the State of **20 Monitors** to **Under Maintenance**:",
    );
    expect(lines[20]).toBe(`- [Monitor 20](${LINK}-20)`);
    expect(markdown).not.toContain("more.");
  });

  test("the twenty-first is counted, not named", () => {
    const markdown: string = MonitorStatusChangeMessage.ofMany(many(21));

    expect(markdown).toContain("**21 Monitors**");
    expect(markdown).toContain(`- [Monitor 20](${LINK}-20)`);
    expect(markdown).not.toContain("Monitor 21");
    expect(markdown.endsWith("\n\n_And 1 more._")).toBe(true);
  });

  test("a maintenance event on 2,000 monitors: one message of twenty names", () => {
    const markdown: string = MonitorStatusChangeMessage.ofMany(many(2000));
    const bullets: Array<string> = markdown
      .split("\n")
      .filter((line: string): boolean => {
        return line.startsWith("- ");
      });

    expect(
      markdown.startsWith("➡️ Changed the State of **2000 Monitors**"),
    ).toBe(true);
    expect(bullets).toHaveLength(20);
    expect(markdown.endsWith("_And 1980 more._")).toBe(true);
    // Short enough for one or two of Slack's 3,000-character sections.
    expect(markdown.length).toBeLessThan(6000);
  });

  test("names are placed as text: a name cannot break the link or mention anybody", () => {
    const markdown: string = MonitorStatusChangeMessage.ofMany([
      textOf("evil](https://phish.example) <!channel>"),
      textOf("*bold* _it_"),
    ]);

    expect(markdown).not.toContain("](https://phish.example)");
    expect(markdown).not.toContain("<!channel>");
    expect(markdown).not.toContain("*bold*");
  });

  test("the status's name is placed as text", () => {
    const markdown: string = MonitorStatusChangeMessage.ofMany([
      textOf("A", { stateName: "<!here> **Down**" }),
      textOf("B", { stateName: "<!here> **Down**" }),
    ]);

    expect(markdown).not.toContain("<!here>");
    expect(markdown).not.toContain("**Down**");
  });

  test("whoever made the change leads it in a channel, as they lead one status change", () => {
    expect(
      leadWithAuthorMarkdown({
        authorMarkdown: "@ana ",
        markdown: MonitorStatusChangeMessage.ofMany(many(3)),
      }).split("\n")[0],
    ).toBe(
      "➡️ @ana changed the State of **3 Monitors** to **Under Maintenance**:",
    );

    expect(
      leadWithAuthorMarkdown({
        authorMarkdown: "@ana ",
        markdown: MonitorStatusChangeMessage.ofOne(textOf("API")),
      }),
    ).toBe(
      `➡️ @ana changed Monitor **[API](${LINK}) State** to **Under Maintenance**`,
    );
  });
});
