import React from "react";
import { StyleSheet } from "react-native";
import { render, screen, fireEvent } from "@testing-library/react-native";
import { describe, expect, test, jest as jestGlobal } from "@jest/globals";
import OverrideCard from "./OverrideCard";
import { ThemeProvider } from "../theme";
import { darkColors, lightColors } from "../theme/colors";
import { radius } from "../theme/tokens";
import type { OnCallOverrideItem } from "../api/types";

let mockColorScheme: "light" | "dark" = "light";

jest.mock("react-native/Libraries/Utilities/useColorScheme", () => {
  return {
    __esModule: true,
    default: (): "light" | "dark" => {
      return mockColorScheme;
    },
  };
});

/*
 * The direction of an override is the fact that matters, and it is the fact a
 * two-column layout loses: "Priya's pages → you" and "your pages → Priya" look
 * the same at a glance and mean opposite things. Somebody who reads it the
 * wrong way goes to bed believing they are covered when they are the cover.
 *
 * So these tests assert the SENTENCE, in both directions, from both ends.
 */

const ME: string = "user-me";
const TEAMMATE: string = "user-teammate";
const NOW: number = new Date(2026, 2, 3, 12, 0, 0, 0).getTime();

function override(
  overrides: Partial<OnCallOverrideItem> = {},
): OnCallOverrideItem {
  return {
    _id: "override-1",
    projectId: "project-1",
    projectName: "Acme",
    overrideUser: { _id: ME, name: "Ada" },
    routeAlertsToUser: { _id: TEAMMATE, name: "Priya" },
    onCallDutyPolicy: null,
    startsAt: new Date(2026, 2, 3, 9, 0).toISOString(),
    endsAt: new Date(2026, 2, 3, 18, 0).toISOString(),
    createdAt: new Date(2026, 2, 3, 8, 0).toISOString(),
    ...overrides,
  };
}

describe("OverrideCard direction", () => {
  test("reads as 'Your pages go to X' when the reader is being covered", async (): Promise<void> => {
    await render(
      <OverrideCard
        override={override()}
        state="active"
        currentUserId={ME}
        now={NOW}
      />,
    );

    expect(screen.getByText("Your pages go to Priya")).toBeTruthy();
  });

  test("an override that names nobody to cover reads as a skip, from either side", async (): Promise<void> => {
    await render(
      <OverrideCard
        override={override({ routeAlertsToUser: null })}
        state="active"
        currentUserId={ME}
        now={NOW}
      />,
    );

    expect(
      screen.getByText("Your turns go to the next person in the rotation"),
    ).toBeTruthy();
    expect(screen.queryByText(/Nobody/)).toBeNull();

    await render(
      <OverrideCard
        override={override({
          overrideUser: { _id: TEAMMATE, name: "Priya" },
          routeAlertsToUser: null,
        })}
        state="upcoming"
        currentUserId={ME}
        now={NOW}
      />,
    );

    expect(
      screen.getByText("Priya's turns go to the next person in the rotation"),
    ).toBeTruthy();
  });

  test('reads as "X\'s pages go to you" when the reader is the cover', async (): Promise<void> => {
    await render(
      <OverrideCard
        override={override({
          overrideUser: { _id: TEAMMATE, name: "Priya" },
          routeAlertsToUser: { _id: ME, name: "Ada" },
        })}
        state="active"
        currentUserId={ME}
        now={NOW}
      />,
    );

    expect(screen.getByText("Priya's pages go to you")).toBeTruthy();
  });

  test("names both people when the reader is neither of them", async (): Promise<void> => {
    await render(
      <OverrideCard
        override={override({
          overrideUser: { _id: "user-a", name: "Priya" },
          routeAlertsToUser: { _id: "user-b", name: "Sam" },
        })}
        state="active"
        currentUserId={ME}
        now={NOW}
      />,
    );

    expect(screen.getByText("Priya's pages go to Sam")).toBeTruthy();
  });

  test("falls back to the email, then to a placeholder, for an unnamed user", async (): Promise<void> => {
    await render(
      <OverrideCard
        override={override({
          overrideUser: { _id: "user-a", email: "priya@example.com" },
          routeAlertsToUser: { _id: "user-b" },
        })}
        state="active"
        currentUserId={ME}
        now={NOW}
      />,
    );

    expect(
      screen.getByText("priya@example.com's pages go to Unnamed user"),
    ).toBeTruthy();
  });
});

describe("OverrideCard state", () => {
  test("an active override is labelled in effect and counts down to its end", async (): Promise<void> => {
    await render(
      <OverrideCard
        override={override()}
        state="active"
        currentUserId={ME}
        now={NOW}
      />,
    );

    expect(screen.getByText("In effect")).toBeTruthy();
    expect(screen.getByText(/ends in 6h/)).toBeTruthy();
  });

  test("a scheduled override does not claim to be running", async (): Promise<void> => {
    await render(
      <OverrideCard
        override={override()}
        state="upcoming"
        currentUserId={ME}
        now={NOW}
      />,
    );

    expect(screen.getByText("Scheduled")).toBeTruthy();
    expect(screen.queryByText(/ends in/)).toBeNull();
  });

  test("a project-wide override says so rather than leaving the scope blank", async (): Promise<void> => {
    /*
     * "All on-call policies" is a much stronger statement than an empty scope
     * line, and it is the scope the app actually creates.
     */
    await render(
      <OverrideCard
        override={override()}
        state="active"
        currentUserId={ME}
        now={NOW}
      />,
    );

    expect(screen.getByText("All on-call policies")).toBeTruthy();
    expect(screen.queryByText(/Acme/)).toBeNull();
  });

  test("a policy-scoped override names the policy", async (): Promise<void> => {
    await render(
      <OverrideCard
        override={override({
          onCallDutyPolicy: { _id: "policy-1", name: "Database" },
        })}
        state="active"
        currentUserId={ME}
        now={NOW}
      />,
    );

    expect(screen.getByText("Database")).toBeTruthy();
  });

  // #16273: the other schedules still page the person away.
  test("an override for one schedule names it, and never reads as every policy", async (): Promise<void> => {
    await render(
      <OverrideCard
        override={override({
          onCallDutyPolicyScheduleId: "schedule-1",
          onCallDutyPolicySchedule: { _id: "schedule-1", name: "Secondary" },
        })}
        state="active"
        currentUserId={ME}
        now={NOW}
      />,
    );

    expect(screen.getByText("Only on the schedule Secondary")).toBeTruthy();
    expect(screen.queryByText("All on-call policies")).toBeNull();
  });
});

describe("OverrideCard cancelling", () => {
  test("offers cancel on an override that is still doing something", async (): Promise<void> => {
    const onCancel: (item: OnCallOverrideItem) => void = jestGlobal.fn();

    await render(
      <OverrideCard
        override={override()}
        state="active"
        currentUserId={ME}
        now={NOW}
        onCancel={onCancel}
      />,
    );

    await fireEvent.press(screen.getByTestId("override-cancel-override-1"));

    expect(onCancel).toHaveBeenCalledTimes(1);
  });

  test("does not offer cancel on an override that has already ended", async (): Promise<void> => {
    /*
     * Cancelling something that is already over does nothing but invite the
     * confirmation dialog, and a destructive-looking button that changes
     * nothing teaches people to ignore destructive buttons.
     */
    const onCancel: (item: OnCallOverrideItem) => void = jestGlobal.fn();

    await render(
      <OverrideCard
        override={override()}
        state="past"
        currentUserId={ME}
        now={NOW}
        onCancel={onCancel}
      />,
    );

    expect(screen.queryByTestId("override-cancel-override-1")).toBeNull();
  });

  test("shows no cancel control at all when the screen passes no handler", async (): Promise<void> => {
    await render(
      <OverrideCard
        override={override()}
        state="active"
        currentUserId={ME}
        now={NOW}
      />,
    );

    expect(screen.queryByTestId("override-cancel-override-1")).toBeNull();
  });

  test("a cancelling override announces progress and cannot submit the action twice", async (): Promise<void> => {
    const onCancel: jest.Mock = jest.fn();
    await render(
      <OverrideCard
        override={override()}
        state="active"
        currentUserId={ME}
        now={NOW}
        onCancel={onCancel}
        isCancelling
      />,
    );
    const control: ReturnType<typeof screen.getByTestId> = screen.getByTestId(
      "override-cancel-override-1",
    );
    expect(control).toHaveStyle({ minHeight: 48 });
    expect(screen.getByRole("button").props.accessibilityState.disabled).toBe(
      true,
    );
    expect(screen.getByRole("button").props.accessibilityState.busy).toBe(true);
    expect(control.props.accessibilityState).toEqual({
      disabled: true,
      busy: true,
    });
    await fireEvent.press(control);
    expect(onCancel).not.toHaveBeenCalled();
  });
});

type OverrideState = "active" | "upcoming" | "past";
type OverridePillToken =
  | "statusSuccessBg"
  | "statusInfoBg"
  | "backgroundTertiary";

const OVERRIDE_STATE_CASES: Array<[OverrideState, string, OverridePillToken]> =
  [
    ["active", "In effect", "statusSuccessBg"],
    ["upcoming", "Scheduled", "statusInfoBg"],
    ["past", "Ended", "backgroundTertiary"],
  ];

describe("OverrideCard presentation", () => {
  test.each(OVERRIDE_STATE_CASES)(
    "a %s override leads with a '%s' status pill",
    async (
      state: OverrideState,
      label: string,
      token: OverridePillToken,
    ): Promise<void> => {
      await render(
        <OverrideCard
          override={override()}
          state={state}
          currentUserId={ME}
          now={NOW}
        />,
      );

      expect(screen.getByText(label)).toBeTruthy();
      expect(flatStyle("override-status-override-1").backgroundColor).toBe(
        lightColors[token],
      );
    },
  );

  test("live overrides sit on an elevated card; ended ones are outlined", async (): Promise<void> => {
    const view: Awaited<ReturnType<typeof render>> = await render(
      <OverrideCard
        override={override()}
        state="active"
        currentUserId={ME}
        now={NOW}
      />,
    );
    const live: Record<string, unknown> = flatStyle("override-card-override-1");
    expect(live.backgroundColor).toBe(lightColors.backgroundElevated);
    expect(live.borderRadius).toBe(radius.lg);
    expect(live.boxShadow).toBeTruthy();

    await view.rerender(
      <OverrideCard
        override={override()}
        state="past"
        currentUserId={ME}
        now={NOW}
      />,
    );
    const ended: Record<string, unknown> = flatStyle(
      "override-card-override-1",
    );
    expect(ended.backgroundColor).toBe(lightColors.backgroundElevated);
    expect(ended.borderRadius).toBe(radius.lg);
    expect(ended.boxShadow).toBeUndefined();
    expect(screen.getByText("Your pages go to Priya")).toHaveStyle({
      color: lightColors.textSecondary,
    });
  });
});

describe("OverrideCard cancel flow", () => {
  test("the cancel control is labelled, destructive and names the arrangement", async (): Promise<void> => {
    const onCancel: jest.Mock = jest.fn();
    const item: OnCallOverrideItem = override({
      onCallDutyPolicy: { _id: "policy-1", name: "Database" },
    });

    await render(
      <OverrideCard
        override={item}
        state="upcoming"
        currentUserId={ME}
        now={NOW}
        onCancel={onCancel}
      />,
    );

    expect(screen.getByText("Cancel override")).toHaveStyle({
      color: lightColors.actionDestructive,
    });
    const control: HostElement = screen.getByRole("button", {
      name: "Cancel override: Your pages go to Priya",
    });
    expect(control.props.accessibilityState).toEqual({
      disabled: false,
      busy: false,
    });

    await fireEvent.press(control);

    expect(onCancel).toHaveBeenCalledTimes(1);
    expect(onCancel.mock.calls[0]?.[0]).toBe(item);
  });

  test("while cancelling, the label gives way to progress", async (): Promise<void> => {
    await render(
      <OverrideCard
        override={override()}
        state="active"
        currentUserId={ME}
        now={NOW}
        onCancel={jest.fn()}
        isCancelling
      />,
    );

    expect(screen.queryByText("Cancel override")).toBeNull();
    expect(flatStyle("override-cancel-override-1").opacity).toBe(0.5);
  });

  test("dark mode uses the dark status and destructive tokens", async (): Promise<void> => {
    mockColorScheme = "dark";
    try {
      await render(
        <ThemeProvider>
          <OverrideCard
            override={override()}
            state="active"
            currentUserId={ME}
            now={NOW}
            onCancel={jest.fn()}
          />
        </ThemeProvider>,
      );

      expect(flatStyle("override-card-override-1").backgroundColor).toBe(
        darkColors.backgroundElevated,
      );
      expect(flatStyle("override-status-override-1").backgroundColor).toBe(
        darkColors.statusSuccessBg,
      );
      expect(screen.getByText("Cancel override")).toHaveStyle({
        color: darkColors.actionDestructive,
      });
      expect(screen.getByText("Your pages go to Priya")).toHaveStyle({
        color: darkColors.textPrimary,
      });
    } finally {
      mockColorScheme = "light";
    }
  });
});

type HostElement = ReturnType<typeof screen.getByTestId>;

function flatStyle(testID: string): Record<string, unknown> {
  return (StyleSheet.flatten(screen.getByTestId(testID).props.style) ??
    {}) as Record<string, unknown>;
}

/*
 * #7897: Edit on every override that has not ended, End now on one under
 * way. Each names the arrangement it acts on, and hands the card's own
 * override to the screen.
 */
describe("OverrideCard edit and End now", () => {
  test("Edit is offered while the override has not ended, never once it has", async (): Promise<void> => {
    const onEdit: jest.Mock = jestGlobal.fn() as unknown as jest.Mock;
    const live: OnCallOverrideItem = override();

    const rendered: Awaited<ReturnType<typeof render>> = await render(
      <OverrideCard
        override={live}
        state="upcoming"
        currentUserId={ME}
        now={NOW}
        onEdit={onEdit}
      />,
    );

    const edit: HostElement = screen.getByTestId("override-edit-override-1");

    expect(edit.props.accessibilityLabel).toBe(
      "Edit override: Your pages go to Priya",
    );

    await fireEvent.press(edit);

    expect(onEdit).toHaveBeenCalledWith(live);

    await rendered.rerender(
      <OverrideCard
        override={live}
        state="past"
        currentUserId={ME}
        now={NOW}
        onEdit={onEdit}
      />,
    );

    expect(screen.queryByTestId("override-edit-override-1")).toBeNull();
  });

  test("End now is offered on the override in force only", async (): Promise<void> => {
    const onEndNow: jest.Mock = jestGlobal.fn() as unknown as jest.Mock;
    const live: OnCallOverrideItem = override();

    const rendered: Awaited<ReturnType<typeof render>> = await render(
      <OverrideCard
        override={live}
        state="active"
        currentUserId={ME}
        now={NOW}
        onEndNow={onEndNow}
      />,
    );

    const endNow: HostElement = screen.getByTestId(
      "override-end-now-override-1",
    );

    expect(endNow.props.accessibilityLabel).toBe(
      "End override now: Your pages go to Priya",
    );
    expect(screen.getByText("End now")).toBeTruthy();

    await fireEvent.press(endNow);

    expect(onEndNow).toHaveBeenCalledWith(live);

    await rendered.rerender(
      <OverrideCard
        override={live}
        state="upcoming"
        currentUserId={ME}
        now={NOW}
        onEndNow={onEndNow}
      />,
    );

    expect(screen.queryByTestId("override-end-now-override-1")).toBeNull();
  });

  test("while ending, End now gives way to progress and cannot be pressed twice", async (): Promise<void> => {
    await render(
      <OverrideCard
        override={override()}
        state="active"
        currentUserId={ME}
        now={NOW}
        onEndNow={jestGlobal.fn() as unknown as () => void}
        isEnding={true}
      />,
    );

    expect(
      screen.getByTestId("override-end-now-override-1").props
        .accessibilityState,
    ).toEqual({ disabled: true, busy: true });
    expect(screen.queryByText("End now")).toBeNull();
  });
});

/*
 * #9883: an action the server would refuse the reader is not offered as a
 * control that fails; the card says why in its place - one line, the
 * reason for Edit and End now first, as both are edits of the override.
 */
describe("OverrideCard locked actions", () => {
  const EDIT_REFUSAL: string =
    "This user override names someone who is not in a team that lets you manage their user overrides, so you can't change it. Ask someone who can manage every user override.";
  const DELETE_REFUSAL: string =
    "This user override names someone who is not in a team that lets you manage their user overrides, so you can't delete it. Ask someone who can manage every user override.";

  // A handler the card is given, whose calls nobody reads.
  const noop: jest.Mock = jestGlobal.fn() as unknown as jest.Mock;

  test("in force: Edit and End now give way to why, and nothing can be pressed", async (): Promise<void> => {
    const onEdit: jest.Mock = jestGlobal.fn() as unknown as jest.Mock;
    const onEndNow: jest.Mock = jestGlobal.fn() as unknown as jest.Mock;

    await render(
      <OverrideCard
        override={override()}
        state="active"
        currentUserId={ME}
        now={NOW}
        onEdit={onEdit}
        onEndNow={onEndNow}
        editLockedReason={EDIT_REFUSAL}
      />,
    );

    expect(screen.queryByTestId("override-edit-override-1")).toBeNull();
    expect(screen.queryByTestId("override-end-now-override-1")).toBeNull();
    expect(screen.getByTestId("override-locked-override-1")).toBeTruthy();
    expect(screen.getByText(EDIT_REFUSAL)).toBeTruthy();
    expect(screen.queryAllByRole("button")).toHaveLength(0);
    expect(onEdit).not.toHaveBeenCalled();
    expect(onEndNow).not.toHaveBeenCalled();
  });

  test("to come, both locked: one line, the edit's, in place of Edit and Cancel", async (): Promise<void> => {
    await render(
      <OverrideCard
        override={override()}
        state="upcoming"
        currentUserId={ME}
        now={NOW}
        onEdit={noop}
        onCancel={noop}
        editLockedReason={EDIT_REFUSAL}
        cancelLockedReason={DELETE_REFUSAL}
      />,
    );

    expect(screen.queryByTestId("override-edit-override-1")).toBeNull();
    expect(screen.queryByTestId("override-cancel-override-1")).toBeNull();
    expect(screen.getByText(EDIT_REFUSAL)).toBeTruthy();
    expect(screen.queryByText(DELETE_REFUSAL)).toBeNull();
  });

  test("Cancel alone locked: Edit stays, and the line says why Cancel is not there", async (): Promise<void> => {
    await render(
      <OverrideCard
        override={override()}
        state="upcoming"
        currentUserId={ME}
        now={NOW}
        onEdit={noop}
        onCancel={noop}
        cancelLockedReason={DELETE_REFUSAL}
      />,
    );

    expect(screen.getByTestId("override-edit-override-1")).toBeTruthy();
    expect(screen.queryByTestId("override-cancel-override-1")).toBeNull();
    expect(screen.getByText(DELETE_REFUSAL)).toBeTruthy();
  });

  test("a lock on an action the card does not offer says nothing", async (): Promise<void> => {
    const rendered: Awaited<ReturnType<typeof render>> = await render(
      <OverrideCard
        override={override()}
        state="active"
        currentUserId={ME}
        now={NOW}
        onEdit={noop}
        onEndNow={noop}
        cancelLockedReason={DELETE_REFUSAL}
      />,
    );

    // In force, the card offers no Cancel: its lock is no line.
    expect(screen.queryByTestId("override-locked-override-1")).toBeNull();
    expect(screen.getByTestId("override-edit-override-1")).toBeTruthy();

    await rendered.rerender(
      <OverrideCard
        override={override()}
        state="past"
        currentUserId={ME}
        now={NOW}
        onEdit={noop}
        editLockedReason={EDIT_REFUSAL}
      />,
    );

    // Ended, it offers nothing at all.
    expect(screen.queryByTestId("override-locked-override-1")).toBeNull();
  });

  test("the line is a lock and secondary words, readable in the dark theme too", async (): Promise<void> => {
    mockColorScheme = "dark";

    try {
      await render(
        <ThemeProvider>
          <OverrideCard
            override={override()}
            state="active"
            currentUserId={ME}
            now={NOW}
            onEdit={noop}
            editLockedReason={EDIT_REFUSAL}
          />
        </ThemeProvider>,
      );

      expect(screen.getByText(EDIT_REFUSAL)).toHaveStyle({
        color: darkColors.textSecondary,
      });
      expect(flatStyle("override-locked-override-1").flexDirection).toBe("row");
    } finally {
      mockColorScheme = "light";
    }
  });
});
