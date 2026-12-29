import { describe, expect, test } from "@jest/globals";
import {
  ACTION_ITEM_PRIORITY_NAMES,
  ACTION_ITEM_STATUS_NAMES,
  actionItemLinkText,
  isActionItemClosed,
  isActionItemOverdue,
  orderActionItems,
  parseActionItemPriority,
  parseActionItemStatus,
  previewMarkdown,
  readActionItemLink,
  summarizeActionItems,
  type ActionItemForOrdering,
} from "./postmortem";

const NOW: Date = new Date("2026-09-20T12:00:00Z");

describe("action item statuses", () => {
  test("read the way the Dashboard names them", () => {
    expect(ACTION_ITEM_STATUS_NAMES).toEqual({
      Open: "To Do",
      Done: "Done",
      WontDo: "Won't Do",
    });
  });

  test("a status this build does not know reads as still owed", () => {
    expect(parseActionItemStatus("Done")).toBe("Done");
    expect(parseActionItemStatus("WontDo")).toBe("WontDo");
    expect(parseActionItemStatus("Open")).toBe("Open");
    expect(parseActionItemStatus("InReview")).toBe("Open");
    expect(parseActionItemStatus(undefined)).toBe("Open");
  });

  test("Done and Won't Do both close an item", () => {
    expect(isActionItemClosed("Done")).toBe(true);
    expect(isActionItemClosed("WontDo")).toBe(true);
    expect(isActionItemClosed("Open")).toBe(false);
  });
});

describe("action item priorities", () => {
  test("read the way the Dashboard names them", () => {
    expect(ACTION_ITEM_PRIORITY_NAMES).toEqual({
      High: "High priority",
      Medium: "Medium priority",
      Low: "Low priority",
    });
  });

  test("an item nobody gave one has none, nor one this build does not know", () => {
    expect(parseActionItemPriority("High")).toBe("High");
    expect(parseActionItemPriority("Medium")).toBe("Medium");
    expect(parseActionItemPriority("Low")).toBe("Low");
    expect(parseActionItemPriority(null)).toBeNull();
    expect(parseActionItemPriority(undefined)).toBeNull();
    expect(parseActionItemPriority("")).toBeNull();
    expect(parseActionItemPriority("Critical")).toBeNull();
  });
});

describe("action item links", () => {
  test("a web address, in either form the API sends one", () => {
    expect(readActionItemLink("https://acme.atlassian.net/browse/OPS-1")).toBe(
      "https://acme.atlassian.net/browse/OPS-1",
    );
    expect(
      readActionItemLink({
        _type: "URL",
        value: "http://tracker.acme.test/7",
      }),
    ).toBe("http://tracker.acme.test/7");
  });

  test("anything else is no link, so the phone never opens it", () => {
    for (const value of [
      null,
      undefined,
      "",
      "OPS-1234",
      "tel:+15555550100",
      "javascript:alert(1)",
      "oneuptime://incidents/1",
      { _type: "URL", value: null },
      { href: "https://acme.test" },
    ]) {
      expect(readActionItemLink(value)).toBeNull();
    }
  });

  test("is shown as its address, without the scheme every link has", () => {
    expect(actionItemLinkText("https://acme.atlassian.net/browse/OPS-1")).toBe(
      "acme.atlassian.net/browse/OPS-1",
    );
    expect(actionItemLinkText("HTTP://tracker.acme.test/")).toBe(
      "tracker.acme.test",
    );
  });
});

describe("isActionItemOverdue", () => {
  test("an open item is overdue once its whole due day has passed", () => {
    // Due on the 19th: overdue from the start of the 20th, not during the 19th.
    expect(
      isActionItemOverdue({
        status: "Open",
        dueDate: "2026-09-19T00:00:00Z",
        now: new Date("2026-09-19T23:59:00Z"),
      }),
    ).toBe(false);
    expect(
      isActionItemOverdue({
        status: "Open",
        dueDate: "2026-09-19T00:00:00Z",
        now: new Date("2026-09-20T00:00:00Z"),
      }),
    ).toBe(true);
  });

  test("a closed item, or one without a due date, is never overdue", () => {
    expect(
      isActionItemOverdue({
        status: "Done",
        dueDate: "2026-09-01T00:00:00Z",
        now: NOW,
      }),
    ).toBe(false);
    expect(
      isActionItemOverdue({ status: "Open", dueDate: null, now: NOW }),
    ).toBe(false);
    expect(
      isActionItemOverdue({ status: "Open", dueDate: "not a date", now: NOW }),
    ).toBe(false);
  });
});

describe("orderActionItems", () => {
  test("puts what is owed first, soonest due on top, then closed items newest first", () => {
    const items: Array<ActionItemForOrdering & { id: string }> = [
      { id: "done-old", status: "Done", closedAt: "2026-09-12T10:00:00Z" },
      { id: "open-undated", status: "Open" },
      { id: "open-late", status: "Open", dueDate: "2026-09-30T00:00:00Z" },
      { id: "wontdo-new", status: "WontDo", closedAt: "2026-09-18T10:00:00Z" },
      { id: "open-soon", status: "Open", dueDate: "2026-09-15T00:00:00Z" },
    ];

    expect(
      orderActionItems(items).map((item: { id: string }) => {
        return item.id;
      }),
    ).toEqual([
      "open-soon",
      "open-late",
      "open-undated",
      "wontdo-new",
      "done-old",
    ]);
  });

  test("of items due the same day the one that matters most comes first, and one with no priority last", () => {
    const day: string = "2026-09-30T00:00:00Z";
    const items: Array<ActionItemForOrdering & { id: string }> = [
      { id: "undated-none", status: "Open" },
      { id: "undated-high", status: "Open", priority: "High" },
      { id: "day-none", status: "Open", dueDate: day, priority: null },
      { id: "day-low", status: "Open", dueDate: day, priority: "Low" },
      { id: "day-high", status: "Open", dueDate: day, priority: "High" },
      { id: "day-medium", status: "Open", dueDate: day, priority: "Medium" },
      {
        id: "sooner-low",
        status: "Open",
        dueDate: "2026-09-29T00:00:00Z",
        priority: "Low",
      },
      // Closed items are by when they were closed, whatever their priority.
      {
        id: "done-high",
        status: "Done",
        closedAt: "2026-09-11T10:00:00Z",
        priority: "High",
      },
      {
        id: "done-low",
        status: "Done",
        closedAt: "2026-09-12T10:00:00Z",
        priority: "Low",
      },
    ];

    expect(
      orderActionItems(items).map((item: { id: string }) => {
        return item.id;
      }),
    ).toEqual([
      "sooner-low",
      "day-high",
      "day-medium",
      "day-low",
      "day-none",
      "undated-high",
      "undated-none",
      "done-low",
      "done-high",
    ]);
  });

  test("keeps equal items in the order they came in, and leaves the input alone", () => {
    const items: Array<ActionItemForOrdering & { id: string }> = [
      { id: "a", status: "Open" },
      { id: "b", status: "Open" },
    ];

    expect(
      orderActionItems(items).map((item: { id: string }) => {
        return item.id;
      }),
    ).toEqual(["a", "b"]);
    expect(items[0]!.id).toBe("a");
  });
});

describe("summarizeActionItems", () => {
  test("counts closed items and the open ones past their due day", () => {
    expect(
      summarizeActionItems(
        [
          { status: "Done" },
          { status: "WontDo" },
          { status: "Open", dueDate: "2026-09-10T00:00:00Z" },
          { status: "Open", dueDate: "2026-09-30T00:00:00Z" },
          { status: "Open" },
        ],
        NOW,
      ),
    ).toEqual({ total: 5, closed: 2, overdue: 1 });
  });
});

describe("previewMarkdown", () => {
  test("keeps a short note whole", () => {
    expect(previewMarkdown("One paragraph.", 400)).toEqual({
      text: "One paragraph.",
      isTruncated: false,
    });
  });

  test("cuts between blocks, never inside one", () => {
    const note: string = [
      "## Summary",
      "",
      "Checkout slowed for 40 minutes.",
      "",
      "- First item",
      "- Second item",
      "",
      "A closing paragraph that is long enough to go over the budget.",
    ].join("\n");

    expect(previewMarkdown(note, 60)).toEqual({
      text: "## Summary\n\nCheckout slowed for 40 minutes.",
      isTruncated: true,
    });
  });

  test("does not end a cut preview on a heading with nothing under it", () => {
    const note: string = [
      "Checkout slowed for 40 minutes.",
      "",
      "## What went well",
      "",
      "The monitor paged within a minute, which is long enough to cut.",
    ].join("\n");

    expect(previewMarkdown(note, 60)).toEqual({
      text: "Checkout slowed for 40 minutes.",
      isTruncated: true,
    });
    // A note that is only a heading keeps it, and a whole note is not cut.
    expect(previewMarkdown("## Summary", 5).text).toBe("## Summary");
    expect(previewMarkdown("Intro.\n\n## End", 400).text).toBe(
      "Intro.\n\n## End",
    );
  });

  test("keeps the first block however long it is", () => {
    const paragraph: string = "word ".repeat(200).trim();

    expect(previewMarkdown(`${paragraph}\n\nSecond.`, 50)).toEqual({
      text: paragraph,
      isTruncated: true,
    });
  });

  test("treats a fenced code block as one block, blank lines and all", () => {
    const note: string = "Intro.\n\n```\nline one\n\nline two\n```\n\nAfter.";

    // "Intro." and the 26-character block fit in 35; "After." does not.
    expect(previewMarkdown(note, 35)).toEqual({
      text: "Intro.\n\n```\nline one\n\nline two\n```",
      isTruncated: true,
    });
  });

  test("reads Windows line endings and runs of blank lines as one break", () => {
    expect(previewMarkdown("First.\r\n\r\n\r\nSecond.", 400)).toEqual({
      text: "First.\n\nSecond.",
      isTruncated: false,
    });
  });
});
