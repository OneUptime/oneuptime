import React from "react";
import { StyleSheet } from "react-native";
import {
  render,
  screen,
  fireEvent,
  within,
} from "@testing-library/react-native";
import { describe, expect, test } from "@jest/globals";
import RosterScheduleCard, { getInitials } from "./RosterScheduleCard";
import { ThemeProvider } from "../theme";
import { darkColors, lightColors } from "../theme/colors";
import { radius, spacing } from "../theme/tokens";
import { formatShiftWindow } from "../utils/duration";
import type { ProjectOnCallScheduleItem } from "../api/types";

let mockColorScheme: "light" | "dark" = "light";

jest.mock("react-native/Libraries/Utilities/useColorScheme", () => {
  return {
    __esModule: true,
    default: (): "light" | "dark" => {
      return mockColorScheme;
    },
  };
});

const NOW: number = new Date("2026-09-10T09:00:00Z").getTime();
function roster(covered: boolean): ProjectOnCallScheduleItem {
  return {
    projectId: "production",
    projectName: "Production",
    item: {
      _id: "schedule",
      name: "Primary response",
      currentUserOnRoster: covered ? { _id: "me", name: "Sam" } : null,
      nextUserOnRoster: { _id: "priya", name: "Priya" },
      rosterStartAt: "2026-09-10T08:00:00Z",
      rosterHandoffAt: covered ? "2026-09-10T16:00:00Z" : null,
      rosterNextStartAt: "2026-09-10T16:00:00Z",
      rosterNextHandoffAt: null,
    },
  };
}

describe("Roster coverage cards", () => {
  test("keeps the current responder distinct from the next responder", async (): Promise<void> => {
    await render(
      <RosterScheduleCard entry={roster(true)} currentUserId="me" now={NOW} />,
    );
    expect(screen.getByText("Sam")).toBeTruthy();
    expect(screen.getByText(/Next: Priya/)).toBeTruthy();
    expect(screen.getByText("You")).toBeTruthy();
    expect(screen.getByText("Handoff")).toBeTruthy();
    expect(screen.queryByText("Production")).toBeNull();
  });

  /*
   * "Next: Priya · Today 4:00 PM" said when her turn begins and not until
   * when, which the web's "Up next" card says too (#22204).
   */
  test("says from when until when the next responder is on call", async (): Promise<void> => {
    const entry: ProjectOnCallScheduleItem = roster(true);
    entry.item.rosterNextHandoffAt = "2026-09-11T16:00:00Z";

    await render(
      <RosterScheduleCard entry={entry} currentUserId="me" now={NOW} />,
    );

    const next: ReturnType<typeof screen.getByTestId> = screen.getByTestId(
      "roster-next-schedule",
    );
    const turn: string | null = formatShiftWindow(
      entry.item.rosterNextStartAt,
      entry.item.rosterNextHandoffAt,
      NOW,
    );

    expect(within(next).getByText("Next: Priya")).toBeTruthy();
    // Both ends of it, as the app's other shift cards write them.
    expect(turn).toMatch(/\d.* → .*\d/);
    expect(within(next).getByText(turn!)).toBeTruthy();
  });

  test("says the half of the next turn that is known, and only the name where neither is", async (): Promise<void> => {
    const entry: ProjectOnCallScheduleItem = roster(true);
    const view: Awaited<ReturnType<typeof render>> = await render(
      <RosterScheduleCard entry={entry} currentUserId="me" now={NOW} />,
    );

    // A rotation nobody takes over from: it begins, and has no end.
    expect(
      within(screen.getByTestId("roster-next-schedule")).getByText(
        /^From .*\d/,
      ),
    ).toBeTruthy();

    await view.rerender(
      <RosterScheduleCard
        entry={{
          ...entry,
          item: { ...entry.item, rosterNextStartAt: null },
        }}
        currentUserId="me"
        now={NOW}
      />,
    );

    const next: ReturnType<typeof screen.getByTestId> = screen.getByTestId(
      "roster-next-schedule",
    );

    expect(within(next).getByText("Next: Priya")).toBeTruthy();
    expect(within(next).queryByText(/From|Until|→/)).toBeNull();
  });

  test("does not count a future responder as current coverage", async (): Promise<void> => {
    await render(
      <RosterScheduleCard entry={roster(false)} currentUserId="me" now={NOW} />,
    );
    expect(screen.getByText("Nobody on call")).toBeTruthy();
    expect(screen.getByText(/Next: Priya/)).toBeTruthy();
    expect(screen.queryByText("You")).toBeNull();
    expect(screen.queryByText("Handoff")).toBeNull();
    /*
     * A gap is marked by more than its words: the coverage panel turns the
     * warning tint and the card border picks up the warning colour.
     */
    expect(screen.getByText("Coverage gap")).toBeTruthy();
    expect(screen.getByTestId("roster-coverage-schedule")).toHaveStyle({
      backgroundColor: lightColors.statusWarningBg,
    });
    // The coverage panel says it; the card around it stays a plain card.
    expect(screen.getByTestId("roster-card-schedule")).toHaveStyle({
      borderColor: lightColors.borderSubtle,
    });
  });

  test("a covered schedule shows who is on call now on a neutral panel", async (): Promise<void> => {
    await render(
      <RosterScheduleCard entry={roster(true)} currentUserId="me" now={NOW} />,
    );
    expect(screen.getByText("On call now")).toBeTruthy();
    expect(screen.queryByText("Coverage gap")).toBeNull();
    expect(screen.getByText("S")).toBeTruthy();
    expect(screen.getByTestId("roster-coverage-schedule")).toHaveStyle({
      backgroundColor: lightColors.backgroundTertiary,
    });
    expect(screen.getByTestId("roster-card-schedule")).toHaveStyle({
      borderColor: lightColors.borderSubtle,
    });
  });

  test("the card keeps its elevated surface and radius", async (): Promise<void> => {
    await render(
      <RosterScheduleCard entry={roster(true)} currentUserId="me" now={NOW} />,
    );
    const style: Record<string, unknown> = StyleSheet.flatten(
      screen.getByTestId("roster-card-schedule").props.style,
    ) as Record<string, unknown>;
    expect(style.backgroundColor).toBe(lightColors.backgroundElevated);
    expect(style.borderRadius).toBe(radius.lg);
    expect(style.padding).toBe(spacing.lg);
  });

  test("shares the specific schedule through a labelled 48-point control", async (): Promise<void> => {
    const onShare: jest.Mock = jest.fn();
    const entry: ProjectOnCallScheduleItem = roster(true);
    await render(
      <RosterScheduleCard
        entry={entry}
        currentUserId="me"
        now={NOW}
        onShareCalendar={onShare}
      />,
    );
    expect(screen.getByTestId("roster-share-schedule")).toHaveStyle({
      width: 48,
      height: 48,
    });
    await fireEvent.press(
      screen.getByRole("button", {
        name: "Share team calendar link for Primary response",
      }),
    );
    expect(onShare).toHaveBeenCalledWith(entry);
  });

  test("announces an in-progress share and prevents duplicate requests", async (): Promise<void> => {
    const onShare: jest.Mock = jest.fn();
    await render(
      <RosterScheduleCard
        entry={roster(true)}
        currentUserId="me"
        now={NOW}
        onShareCalendar={onShare}
        isSharingCalendar
      />,
    );
    expect(screen.getByTestId("roster-share-schedule")).toBeDisabled();
    expect(
      screen.getByRole("button", {
        name: "Share team calendar link for Primary response",
      }).props.accessibilityState.disabled,
    ).toBe(true);
    expect(
      screen.getByRole("button", {
        name: "Share team calendar link for Primary response",
      }).props.accessibilityState.busy,
    ).toBe(true);
    expect(
      screen.getByTestId("roster-share-schedule").props.accessibilityState.busy,
    ).toBe(true);
    await fireEvent.press(screen.getByTestId("roster-share-schedule"));
    expect(onShare).not.toHaveBeenCalled();
  });

  test("expands schedule details on tap and offers Cover for me / Take over / Cover gap shortcuts", async (): Promise<void> => {
    const onArrangeCover: jest.Mock = jest.fn();
    const myEntry: ProjectOnCallScheduleItem = roster(true);
    myEntry.item.currentUserOnRoster = {
      _id: "me",
      name: "Sam",
      email: "sam@example.com",
    };

    const view: Awaited<ReturnType<typeof render>> = await render(
      <RosterScheduleCard
        entry={myEntry}
        currentUserId="me"
        now={NOW}
        onArrangeCover={onArrangeCover}
      />,
    );

    expect(screen.queryByTestId("roster-details-schedule")).toBeNull();
    await fireEvent.press(screen.getByTestId("roster-details-toggle-schedule"));
    expect(screen.getByTestId("roster-details-schedule")).toBeTruthy();
    expect(screen.getByText("sam@example.com")).toBeTruthy();

    expect(screen.getByText("Cover for me")).toBeTruthy();
    await fireEvent.press(screen.getByTestId("roster-cover-schedule"));
    expect(onArrangeCover).toHaveBeenCalledWith(myEntry, "cover-me");

    // Teammate on call -> Take over
    onArrangeCover.mockClear();
    const teammateEntry: ProjectOnCallScheduleItem = roster(true);
    teammateEntry.item.currentUserOnRoster = { _id: "priya", name: "Priya" };
    await view.rerender(
      <RosterScheduleCard
        entry={teammateEntry}
        currentUserId="me"
        now={NOW}
        onArrangeCover={onArrangeCover}
      />,
    );
    expect(screen.getByText("Take over")).toBeTruthy();
    await fireEvent.press(screen.getByTestId("roster-cover-schedule"));
    expect(onArrangeCover).toHaveBeenCalledWith(teammateEntry, "take-over");

    // Coverage gap -> Cover gap
    onArrangeCover.mockClear();
    const gapEntry: ProjectOnCallScheduleItem = roster(false);
    await view.rerender(
      <RosterScheduleCard
        entry={gapEntry}
        currentUserId="me"
        now={NOW}
        onArrangeCover={onArrangeCover}
      />,
    );
    expect(screen.getByText("Cover gap")).toBeTruthy();
    await fireEvent.press(screen.getByTestId("roster-cover-schedule"));
    expect(onArrangeCover).toHaveBeenCalledWith(gapEntry, "take-over");
  });
});

describe("getInitials", () => {
  test("uses the first letters of the first two words of a name", () => {
    expect(getInitials("Priya Rao")).toBe("PR");
    expect(getInitials("ada lovelace byron")).toBe("AL");
    expect(getInitials("Sam")).toBe("S");
  });

  test("uses the first character of an email address", () => {
    expect(getInitials("sam@example.com")).toBe("S");
  });

  test("never renders an empty avatar", () => {
    expect(getInitials("   ")).toBe("?");
  });
});

describe("Roster coverage cards in dark mode", () => {
  test("a coverage gap uses the dark warning tokens", async (): Promise<void> => {
    mockColorScheme = "dark";
    try {
      await render(
        <ThemeProvider>
          <RosterScheduleCard
            entry={roster(false)}
            currentUserId="me"
            now={NOW}
          />
        </ThemeProvider>,
      );
      expect(screen.getByTestId("roster-card-schedule")).toHaveStyle({
        backgroundColor: darkColors.backgroundElevated,
        borderColor: darkColors.borderSubtle,
      });
      expect(screen.getByTestId("roster-coverage-schedule")).toHaveStyle({
        backgroundColor: darkColors.statusWarningBg,
      });
      expect(screen.getByText("Nobody on call")).toHaveStyle({
        color: darkColors.statusWarning,
      });
    } finally {
      mockColorScheme = "light";
    }
  });
});
