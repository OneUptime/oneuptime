import React from "react";
import { Alert, Linking, StyleSheet } from "react-native";
import {
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react-native";
import { describe, expect, jest, test } from "@jest/globals";
import PostmortemSection from "./PostmortemSection";
import { lightColors } from "../theme";
import { writeDay } from "../utils/date";
import type {
  IncidentPostmortem,
  PostmortemActionItem,
} from "../api/incidentPostmortem";

/*
 * An incident's postmortem on its page. It is what the team learned and
 * what it promised to fix, read by whoever picks the follow-up work up:
 * so the section has to say where the write-up stands, show enough of it
 * to be useful without burying the rest of the page, and make clear what
 * is still owed, by whom and by when.
 */

const NOW: Date = new Date("2026-09-20T12:00:00Z");

function postmortem(
  overrides: Partial<IncidentPostmortem> = {},
): IncidentPostmortem {
  return {
    note: "## Summary\n\nThe connection pool was exhausted.",
    status: {
      _id: "status-draft",
      name: "Draft",
      color: { r: 245, g: 158, b: 11 },
      isDraftStatus: true,
    },
    postedAt: null,
    showOnStatusPage: false,
    ...overrides,
  };
}

function item(overrides: Partial<PostmortemActionItem>): PostmortemActionItem {
  return {
    _id: "item",
    title: "An action item",
    status: "Open",
    priority: null,
    ownerUser: null,
    dueDate: null,
    link: null,
    closedAt: null,
    ...overrides,
  };
}

const ITEMS: Array<PostmortemActionItem> = [
  item({
    _id: "late",
    title: "Alert on pool saturation",
    ownerUser: { _id: "user-priya", name: "Priya Shah" },
    dueDate: "2026-09-15T00:00:00Z",
  }),
  item({
    _id: "mine",
    title: "Load test checkout",
    ownerUser: { _id: "user-alex", name: "Alex Morgan" },
    dueDate: "2026-09-28T00:00:00Z",
  }),
  item({
    _id: "done",
    title: "Raise the pool limit",
    status: "Done",
    ownerUser: { _id: "user-jordan", email: "jordan@example.test" },
    closedAt: "2026-09-12T10:00:00Z",
  }),
];

function textOf(testID: string): string {
  const flatten: (node: unknown) => string = (node: unknown): string => {
    if (typeof node === "string") {
      return node;
    }
    if (Array.isArray(node)) {
      return node.map(flatten).join("");
    }
    const children: unknown = (node as { props?: { children?: unknown } })
      ?.props?.children;
    return children === undefined ? "" : flatten(children);
  };
  return flatten(screen.getByTestId(testID).props.children);
}

describe("PostmortemSection", () => {
  test("draws nothing until something is written or owed", async () => {
    await render(
      <PostmortemSection
        postmortem={postmortem({ note: "   " })}
        actionItems={[]}
        now={NOW}
      />,
    );

    expect(screen.queryByTestId("postmortem-section")).toBeNull();
  });

  test("says where the write-up stands and renders it as markdown", async () => {
    await render(
      <PostmortemSection
        postmortem={postmortem()}
        actionItems={null}
        now={NOW}
      />,
    );

    expect(screen.getByRole("header", { name: "Postmortem" })).toBeTruthy();
    expect(
      within(screen.getByTestId("postmortem-status")).getByText("Draft"),
    ).toBeTruthy();
    expect(screen.getByText("Summary")).toBeTruthy();
    expect(screen.queryByText(/##/)).toBeNull();
    // Unpublished, and without action items there is no list to draw.
    expect(screen.queryByTestId("postmortem-published")).toBeNull();
    expect(screen.queryByTestId("postmortem-action-items")).toBeNull();
  });

  test("tells the reader when it is on the status page", async () => {
    await render(
      <PostmortemSection
        postmortem={postmortem({
          showOnStatusPage: true,
          postedAt: "2026-09-12T10:00:00Z",
        })}
        actionItems={null}
        now={NOW}
      />,
    );

    expect(screen.getByTestId("postmortem-published")).toHaveTextContent(
      `On the status page since ${writeDay(new Date("2026-09-12T10:00:00Z"))}`,
    );
  });

  test("shows the opening of a long write-up, and the rest on request", async () => {
    const closing: string =
      "The last paragraph, which only the full read shows.";
    const note: string = [
      "The first paragraph sets the scene. ".repeat(8).trim(),
      "The second paragraph goes on. ".repeat(8).trim(),
      closing,
    ].join("\n\n");

    await render(
      <PostmortemSection
        postmortem={postmortem({ note })}
        actionItems={null}
        now={NOW}
      />,
    );

    expect(screen.queryByText(closing)).toBeNull();
    await fireEvent.press(
      screen.getByRole("button", { name: "Read the full postmortem" }),
    );
    expect(screen.getByText(closing)).toBeTruthy();

    await fireEvent.press(
      screen.getByRole("button", { name: "Show less of the postmortem" }),
    );
    expect(screen.queryByText(closing)).toBeNull();
  });

  test("a short write-up has nothing to expand", async () => {
    await render(
      <PostmortemSection
        postmortem={postmortem()}
        actionItems={null}
        now={NOW}
      />,
    );

    expect(screen.queryByTestId("postmortem-note-toggle")).toBeNull();
  });

  test("lists the action items with who owns them and when they are due", async () => {
    await render(
      <PostmortemSection
        postmortem={postmortem()}
        actionItems={ITEMS}
        currentUserId="user-alex"
        now={NOW}
      />,
    );

    expect(textOf("postmortem-progress")).toBe("1 of 3 done · 1 overdue");

    const late: ReturnType<typeof screen.getByTestId> = screen.getByTestId(
      "postmortem-action-item-late",
    );
    const lateDay: string = writeDay(new Date("2026-09-15T00:00:00Z"));
    expect(within(late).getByText("Alert on pool saturation")).toBeTruthy();
    expect(late).toHaveTextContent(`Priya Shah · Overdue, due ${lateDay}`, {
      exact: false,
    });
    expect(within(late).getByText(` · Overdue, due ${lateDay}`)).toHaveStyle({
      color: lightColors.statusError,
    });

    // The reader's own item says so.
    expect(screen.getByTestId("postmortem-action-item-mine")).toHaveTextContent(
      `You · Due ${writeDay(new Date("2026-09-28T00:00:00Z"))}`,
      { exact: false },
    );
    // A closed item says how it was closed; an owner with no name shows their email.
    expect(screen.getByTestId("postmortem-action-item-done")).toHaveTextContent(
      "jordan@example.test · Done",
      { exact: false },
    );
  });

  test("reads each item as one sentence to a screen reader", async () => {
    await render(
      <PostmortemSection
        postmortem={postmortem()}
        actionItems={[
          ITEMS[0]!,
          item({ _id: "nobody", title: "Write the runbook" }),
        ]}
        now={NOW}
      />,
    );

    expect(
      screen.getByTestId("postmortem-action-item-late").props
        .accessibilityLabel,
    ).toBe(
      `Alert on pool saturation. To Do. Owner: Priya Shah. Overdue, due ${writeDay(
        new Date("2026-09-15T00:00:00Z"),
      )}`,
    );
    expect(
      screen.getByTestId("postmortem-action-item-nobody").props
        .accessibilityLabel,
    ).toBe("Write the runbook. To Do. No owner");
  });

  test("says how much an item matters in words, and nothing where nobody said", async () => {
    await render(
      <PostmortemSection
        postmortem={postmortem()}
        actionItems={[
          { ...ITEMS[1]!, priority: "High" },
          item({ _id: "nobody", title: "Write the runbook" }),
        ]}
        now={NOW}
      />,
    );

    const day: string = writeDay(new Date("2026-09-28T00:00:00Z"));
    const pressing: ReturnType<typeof screen.getByTestId> = screen.getByTestId(
      "postmortem-action-item-mine",
    );
    expect(pressing).toHaveTextContent(
      `High priority · Alex Morgan · Due ${day}`,
      { exact: false },
    );
    expect(pressing.props.accessibilityLabel).toBe(
      `Load test checkout. To Do. High priority. Owner: Alex Morgan. Due ${day}`,
    );
    expect(
      screen.getByTestId("postmortem-action-item-nobody"),
    ).not.toHaveTextContent("priority", { exact: false });
  });

  test("opens an item's ticket from a link of its own, beside the item and not inside it", async () => {
    const openURL: jest.SpiedFunction<typeof Linking.openURL> = jest
      .spyOn(Linking, "openURL")
      .mockResolvedValue(true);

    await render(
      <PostmortemSection
        postmortem={postmortem()}
        actionItems={[
          item({
            _id: "tracked",
            title: "Alert on pool saturation",
            link: "https://acme.atlassian.net/browse/OPS-1234",
          }),
          item({ _id: "untracked", title: "Write the runbook" }),
        ]}
        now={NOW}
      />,
    );

    const link: ReturnType<typeof screen.getByRole> = screen.getByRole("link", {
      name: "acme.atlassian.net/browse/OPS-1234",
    });
    // A screen reader reads the item as one, and could not reach a link in it.
    expect(
      within(screen.getByTestId("postmortem-action-item-tracked")).queryByText(
        "acme.atlassian.net/browse/OPS-1234",
      ),
    ).toBeNull();
    // A long address stays on its line, and keeps the ticket's number.
    expect(
      within(link).getByText("acme.atlassian.net/browse/OPS-1234").props,
    ).toMatchObject({ numberOfLines: 1, ellipsizeMode: "middle" });
    expect(
      screen.queryByTestId("postmortem-action-item-link-untracked"),
    ).toBeNull();

    await fireEvent.press(link);
    expect(openURL).toHaveBeenCalledWith(
      "https://acme.atlassian.net/browse/OPS-1234",
    );
    openURL.mockRestore();
  });

  test("says so when nothing on the phone opens the ticket", async () => {
    const openURL: jest.SpiedFunction<typeof Linking.openURL> = jest
      .spyOn(Linking, "openURL")
      .mockRejectedValue(new Error("No app"));
    const alert: jest.SpiedFunction<typeof Alert.alert> = jest
      .spyOn(Alert, "alert")
      .mockImplementation((): void => {});

    await render(
      <PostmortemSection
        postmortem={postmortem()}
        actionItems={[item({ _id: "tracked", link: "https://acme.test/7" })]}
        now={NOW}
      />,
    );
    await fireEvent.press(
      screen.getByTestId("postmortem-action-item-link-tracked"),
    );

    expect(alert).toHaveBeenCalledWith(
      "Could not open link",
      "Nothing on this device could open that link.",
    );
    openURL.mockRestore();
    alert.mockRestore();
  });

  test("shows the first five items, and all of them on request", async () => {
    const many: Array<PostmortemActionItem> = Array.from(
      { length: 7 },
      (_: unknown, index: number) => {
        return item({ _id: `item-${index}`, title: `Item ${index + 1}` });
      },
    );

    await render(
      <PostmortemSection
        postmortem={postmortem()}
        actionItems={many}
        now={NOW}
      />,
    );

    expect(screen.queryByText("Item 6")).toBeNull();
    await fireEvent.press(
      screen.getByRole("button", { name: "Show all 7 action items" }),
    );
    expect(screen.getByText("Item 7")).toBeTruthy();
  });

  test("shows owed items even before anything is written", async () => {
    await render(
      <PostmortemSection
        postmortem={postmortem({ note: "" })}
        actionItems={[ITEMS[1]!]}
        now={NOW}
      />,
    );

    expect(screen.getByText("Nothing written yet.")).toBeTruthy();
    expect(screen.getByText("Load test checkout")).toBeTruthy();
  });

  test("opens the write-up on the web, where it is edited", async () => {
    const onOpenOnWeb: jest.Mock = jest.fn();
    await render(
      <PostmortemSection
        postmortem={postmortem()}
        actionItems={null}
        now={NOW}
        onOpenOnWeb={onOpenOnWeb}
      />,
    );

    await fireEvent.press(
      screen.getByRole("button", { name: "Open in Browser" }),
    );
    expect(onOpenOnWeb).toHaveBeenCalledTimes(1);
  });

  test("a done item's mark is the only colour on a finished list", async () => {
    await render(
      <PostmortemSection
        postmortem={postmortem()}
        actionItems={[ITEMS[2]!]}
        now={NOW}
      />,
    );

    expect(textOf("postmortem-progress")).toBe("1 of 1 done");
    expect(
      StyleSheet.flatten(
        within(screen.getByTestId("postmortem-action-item-done")).getByText(
          "Raise the pool limit",
        ).props.style,
      ).color,
    ).toBe(lightColors.textSecondary);
  });
});
