import {
  ACTION_ITEM_MONITOR_QUERY_PARAM,
  ActionItemDueState,
  getActionItemDueState,
  getActionItemLinkText,
  getActionItemLinkTextParts,
  getActionItemMonitorName,
  getActionItemProgress,
  getUntrackedNoteItems,
  POSTMORTEM_ACTION_ITEM_SELECT,
  POSTMORTEM_ACTION_ITEM_TITLE_LIMIT,
  readActionItemLink,
  readNewActionItemTitle,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/ActionItems/PostmortemActionItemsModel";
import {
  POSTMORTEM_ACTION_ITEM_PRIORITY_COLORS,
  POSTMORTEM_ACTION_ITEM_PRIORITY_OPTIONS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/ActionItems/PostmortemActionItemPriorityPill";
import {
  POSTMORTEM_ACTION_ITEM_STATUS_COLORS,
  POSTMORTEM_ACTION_ITEM_STATUS_OPTIONS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/ActionItems/PostmortemActionItemsTable";
import IncidentPostmortemActionItem from "../../../Models/DatabaseModels/IncidentPostmortemActionItem";
import URL from "../../../Types/API/URL";
import {
  Gray500,
  Green,
  Orange500,
  Yellow,
  Yellow500,
} from "../../../Types/BrandColors";
import ColumnLength from "../../../Types/Database/ColumnLength";
import PostmortemActionItemPriority from "../../../Types/Incident/PostmortemActionItemPriority";
import PostmortemActionItemStatus from "../../../Types/Incident/PostmortemActionItemStatus";
import { describe, expect, test } from "@jest/globals";

/*
 * A postmortem's action items as the Postmortem page and Incidents > Action
 * Items read them (#6801): how many are done, what a new one's title is,
 * which of the note's items are not tracked yet, when one is overdue, what a
 * monitor made for one is called, where one is tracked, and how the
 * statuses and the priorities are named and coloured.
 */

function item(
  overrides: Partial<IncidentPostmortemActionItem>,
): IncidentPostmortemActionItem {
  return Object.assign(new IncidentPostmortemActionItem(), overrides);
}

describe("how many are done", () => {
  test("counts the done ones of those still meant to be done", () => {
    expect(
      getActionItemProgress([
        item({ status: PostmortemActionItemStatus.Done }),
        item({ status: PostmortemActionItemStatus.Open }),
        item({ status: PostmortemActionItemStatus.Open }),
      ]),
    ).toEqual({ done: 1, total: 3 });
  });

  test("an item the team decided not to do is counted neither way", () => {
    expect(
      getActionItemProgress([
        item({ status: PostmortemActionItemStatus.Done }),
        item({ status: PostmortemActionItemStatus.WontDo }),
      ]),
    ).toEqual({ done: 1, total: 1 });
  });

  test("none, of none", () => {
    expect(getActionItemProgress([])).toEqual({ done: 0, total: 0 });
  });
});

describe("a new action item's title", () => {
  test("is one line, trimmed", () => {
    expect(readNewActionItemTitle("  Alert on\n pool  usage ")).toBe(
      "Alert on pool usage",
    );
  });

  test("is nothing when empty or longer than an item keeps", () => {
    expect(readNewActionItemTitle("   ")).toBeNull();
    expect(
      readNewActionItemTitle(
        "x".repeat(POSTMORTEM_ACTION_ITEM_TITLE_LIMIT + 1),
      ),
    ).toBeNull();
    expect(POSTMORTEM_ACTION_ITEM_TITLE_LIMIT).toBe(ColumnLength.LongText);
  });
});

describe("where an item's work is tracked", () => {
  const TICKET: string = "https://tracker.example.com/browse/OPS-1234";

  // The same cases as the server's reader has (typed_values/address.rs).
  test.each([
    [TICKET, TICKET],
    [` ${TICKET} `, TICKET],
    [URL.fromString(TICKET), TICKET],
    ["HTTP://tracker/browse/OPS-1", "http://tracker/browse/OPS-1"],
    ["tracker.example.com/browse/OPS-1234", TICKET],
  ])(
    "is the http or https address of it: %s",
    (value: unknown, address: string) => {
      expect(readActionItemLink(value)?.toString()).toBe(address);
    },
  );

  test.each([
    undefined,
    null,
    "",
    "  ",
    "OPS-1234",
    "tracker",
    "not an address",
    "https://",
    "javascript:alert(1)",
    "ftp://tracker.example.com/OPS-1234",
    "mailto:ops@example.com",
    "tel:+15555550123",
    URL.fromStringLenient("https://-tracker.example.com/OPS-1"),
  ])("is nothing for what no page is at: %s", (value: unknown) => {
    expect(readActionItemLink(value)).toBeNull();
  });

  test("is shown by its address, without the scheme every link has", () => {
    expect(getActionItemLinkText(URL.fromString(TICKET))).toBe(
      "tracker.example.com/browse/OPS-1234",
    );
    expect(getActionItemLinkText(URL.fromString("http://tracker.lan"))).toBe(
      "tracker.lan",
    );
  });

  test.each([
    [
      "acme.atlassian.net/browse/OPS-1234",
      "acme.atlassian.net/browse",
      "/OPS-1234",
    ],
    [
      "github.com/acme/payments/issues/482",
      "github.com/acme/payments/issues",
      "/482",
    ],
    // Too long an end to be a ticket's number: cut where the line ends.
    [
      "acme.service-now.com/problem_task.do?sys_id=9d385017c611228701d22104cc95c371",
      "acme.service-now.com/problem_task.do?sys_id=9d385017c611228701d22104cc95c371",
      "",
    ],
    ["tracker.lan", "tracker.lan", ""],
  ])(
    "gives up its middle where the line is short, not the ticket's number: %s",
    (text: string, start: string, end: string) => {
      expect(getActionItemLinkTextParts(text)).toEqual({ start, end });
    },
  );
});

describe("the note's items not tracked yet", () => {
  const NOTE: string = `## Action Items
- [x] Increase the pool
- [ ] Alert on pool usage`;

  test("are the ones no action item has the title of", () => {
    expect(
      getUntrackedNoteItems(NOTE, [item({ title: "increase the pool" })]),
    ).toEqual([{ title: "Alert on pool usage", isDone: false }]);
  });

  test("are none for a note with no action items, or none written", () => {
    expect(getUntrackedNoteItems("## Impact\nNone.", [])).toEqual([]);
    expect(getUntrackedNoteItems(undefined, [])).toEqual([]);
  });
});

describe("when one is due", () => {
  // Due on 20 November in UTC: the day is over at midnight.
  const due: Date = new Date("2026-11-20T00:00:00.000Z");

  test("an open item is due until its day is over, then overdue", () => {
    expect(
      getActionItemDueState(
        item({ status: PostmortemActionItemStatus.Open, dueDate: due }),
        new Date("2026-11-20T23:00:00.000Z"),
      ),
    ).toBe(ActionItemDueState.Due);
    expect(
      getActionItemDueState(
        item({ status: PostmortemActionItemStatus.Open, dueDate: due }),
        new Date("2026-11-21T00:00:00.000Z"),
      ),
    ).toBe(ActionItemDueState.Overdue);
  });

  test("a closed item, or one with no due date, says nothing", () => {
    const late: Date = new Date("2027-01-01T00:00:00.000Z");

    expect(
      getActionItemDueState(
        item({ status: PostmortemActionItemStatus.Done, dueDate: due }),
        late,
      ),
    ).toBe(ActionItemDueState.None);
    expect(
      getActionItemDueState(
        item({ status: PostmortemActionItemStatus.Open }),
        late,
      ),
    ).toBe(ActionItemDueState.None);
  });
});

describe("a monitor made for an item", () => {
  test("is named after it, within what a monitor's name holds", () => {
    expect(getActionItemMonitorName(" Alert on\npool usage ")).toBe(
      "Alert on pool usage",
    );

    const long: string = getActionItemMonitorName("y".repeat(300));

    expect(long.length).toBe(ColumnLength.ShortText);
    expect(long.endsWith("…")).toBe(true);
  });

  test("Create Monitor carries the item by one query parameter", () => {
    expect(ACTION_ITEM_MONITOR_QUERY_PARAM).toBe("postmortemActionItemId");
  });
});

describe("what the page reads of each item", () => {
  test("its owner, who closed it, its monitor and its code task, by name", () => {
    expect(POSTMORTEM_ACTION_ITEM_SELECT).toMatchObject({
      title: true,
      status: true,
      priority: true,
      dueDate: true,
      link: true,
      closedAt: true,
      codeTaskId: true,
      ownerUser: { name: true, email: true, profilePictureId: true },
      closedByUser: { name: true, email: true },
      monitor: { name: true },
    });
  });
});

describe("the list's statuses", () => {
  test("are offered in their order, by the names people read", () => {
    expect(POSTMORTEM_ACTION_ITEM_STATUS_OPTIONS).toEqual([
      { label: "To Do", value: PostmortemActionItemStatus.Open },
      { label: "Done", value: PostmortemActionItemStatus.Done },
      { label: "Won't Do", value: PostmortemActionItemStatus.WontDo },
    ]);
  });

  test("open waits in yellow, done is green, won't do is quiet", () => {
    expect(POSTMORTEM_ACTION_ITEM_STATUS_COLORS).toEqual({
      [PostmortemActionItemStatus.Open]: Yellow,
      [PostmortemActionItemStatus.Done]: Green,
      [PostmortemActionItemStatus.WontDo]: Gray500,
    });
  });
});

describe("the priorities", () => {
  test("are offered the most pressing first, by the names people read, each with its dot", () => {
    expect(POSTMORTEM_ACTION_ITEM_PRIORITY_OPTIONS).toEqual([
      {
        label: "High",
        value: PostmortemActionItemPriority.High,
        color: Orange500,
      },
      {
        label: "Medium",
        value: PostmortemActionItemPriority.Medium,
        color: Yellow500,
      },
      {
        label: "Low",
        value: PostmortemActionItemPriority.Low,
        color: Gray500,
      },
    ]);
    expect(Object.keys(POSTMORTEM_ACTION_ITEM_PRIORITY_COLORS)).toEqual(
      Object.values(PostmortemActionItemPriority),
    );
  });
});
