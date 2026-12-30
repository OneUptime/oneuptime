import React from "react";
import { StyleSheet, Text } from "react-native";
import { render, screen, fireEvent } from "@testing-library/react-native";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  test,
  jest,
} from "@jest/globals";
import AsyncStorage from "@react-native-async-storage/async-storage";
import {
  CommanderActionGrid,
  PAGE_AGAIN_ACTION_MIN_WIDTH,
  RESPONSE_ACTION_HEIGHT,
  RESPONSE_ACTION_MIN_WIDTH,
  ResponseActions,
  ResponseDetailHeader,
  ResponseDetailSkeleton,
  ResponseGuidance,
  ResponseInfoRow,
  ResponseSection,
  describeResponseAge,
  formatResponseTimestamp,
  getResponseStage,
  getResponseStageAppearance,
  type ResponseAction,
  type ResponseStage,
} from "./ResponseDetailLayout";
import { ThemeProvider, darkColors, lightColors } from "../theme";
import { radius, typography } from "../theme/tokens";

let mockSystemScheme: "light" | "dark" | null = "light";

/*
 * react-native exposes useColorScheme through a getter, which cannot be spied
 * on, so the module behind it is replaced instead.
 */
jest.mock("react-native/Libraries/Utilities/useColorScheme", () => {
  return {
    __esModule: true,
    default: (): "light" | "dark" | null => {
      return mockSystemScheme;
    },
  };
});

type Rendered = ReturnType<typeof screen.getByText>;

function flat(element: Rendered): Record<string, unknown> {
  return StyleSheet.flatten(element.props.style) as Record<string, unknown>;
}

const NOW: number = Date.parse("2026-09-14T12:00:00.000Z");

beforeEach(async () => {
  mockSystemScheme = "light";
  await AsyncStorage.clear();
  jest.spyOn(Date, "now").mockReturnValue(NOW);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("The detail header", () => {
  test("the problem is a readable heading with server-defined state and severity names", async () => {
    await render(
      <ResponseDetailHeader
        title="Checkout unavailable"
        kind="Incident"
        number="INC-42"
        state="Investigating"
        stateColor="#FACC15"
        severity="Urgent"
      />,
    );
    expect(
      screen.getByRole("header", { name: "Checkout unavailable" }),
    ).toHaveStyle({
      fontSize: typography.title.fontSize,
      lineHeight: typography.title.lineHeight,
      color: lightColors.textPrimary,
    });
    /*
     * What the record is, in plain secondary words: the title is the one
     * thing on the header that should catch the eye.
     */
    expect(screen.getByText("Incident")).toHaveStyle({
      color: lightColors.textSecondary,
    });
    expect(
      StyleSheet.flatten(screen.getByText("Incident").props.style)
        .textTransform,
    ).toBeUndefined();
    expect(screen.getByText("INC-42")).toHaveStyle({
      color: lightColors.textSecondary,
    });
    expect(screen.getByText("Investigating")).toHaveStyle({
      color: lightColors.textPrimary,
      fontWeight: "600",
    });
    expect(screen.getByText("Urgent")).toHaveStyle({
      color: lightColors.severityCritical,
    });
    expect(screen.getByTestId("detail-severity-pill")).toHaveStyle({
      backgroundColor: lightColors.severityCriticalBg,
    });
  });

  test("CommanderActionGrid renders accessible action tiles and fires presses", async () => {
    const onState: jest.Mock = jest.fn();
    const onOwners: jest.Mock = jest.fn();

    await render(
      <CommanderActionGrid
        testID="test-commander-grid"
        items={[
          {
            testID: "tile-state",
            label: "State",
            accessibilityLabel: "Change state",
            icon: "swap-horizontal-outline",
            onPress: onState,
          },
          {
            testID: "tile-owners",
            label: "Owners",
            accessibilityLabel: "Manage owners",
            icon: "people-outline",
            disabled: true,
            onPress: onOwners,
          },
        ]}
      />,
    );

    expect(screen.getByTestId("test-commander-grid")).toBeTruthy();
    for (const name of ["Change state", "Manage owners"]) {
      expect(screen.getByRole("button", { name })).toHaveStyle({
        minHeight: 68,
        borderColor: lightColors.borderSubtle,
        backgroundColor: lightColors.backgroundElevated,
      });
    }
    await fireEvent.press(screen.getByRole("button", { name: "Change state" }));
    await fireEvent.press(
      screen.getByRole("button", { name: "Manage owners" }),
    );
    expect(onState).toHaveBeenCalledTimes(1);
    expect(onOwners).not.toHaveBeenCalled();
  });

  // A resolved alert episode has four: it is not offered Change State.
  test.each([
    { tiles: 3, perRow: 3 },
    { tiles: 4, perRow: 2 },
    { tiles: 5, perRow: 3 },
    { tiles: 6, perRow: 3 },
  ])(
    "CommanderActionGrid draws $tiles tiles $perRow to a row, so none is alone in the last",
    async ({ tiles, perRow }: { tiles: number; perRow: number }) => {
      const names: Array<string> = Array.from(
        { length: tiles },
        (_value: unknown, index: number): string => {
          return `Action ${index + 1}`;
        },
      );

      await render(
        <CommanderActionGrid
          items={names.map((name: string) => {
            return {
              label: name,
              accessibilityLabel: name,
              icon: "people-outline" as const,
              onPress: jest.fn(),
            };
          })}
        />,
      );

      for (const name of names) {
        const basis: number = parseFloat(
          String(flat(screen.getByRole("button", { name }))["flexBasis"]),
        );
        expect(Math.floor(100 / basis)).toBe(perRow);
      }
      expect(tiles % perRow).not.toBe(1);
    },
  );

  test("the state pill carries the server colour as a dot, not as text colour", async () => {
    await render(
      <ResponseDetailHeader
        title="Checkout unavailable"
        kind="Incident"
        state="Investigating"
        stateColor="#facc15"
      />,
    );
    expect(screen.getByTestId("detail-state-dot")).toHaveStyle({
      backgroundColor: "#facc15",
      width: 8,
      height: 8,
    });
    expect(screen.getByTestId("detail-state-pill")).toHaveStyle({
      backgroundColor: lightColors.backgroundElevated,
      borderColor: lightColors.borderSubtle,
      borderRadius: radius.pill,
    });
  });

  test("each fact renders once, so rows elsewhere can repeat a kind or state", async () => {
    await render(
      <ResponseDetailHeader
        title="Checkout API"
        kind="Website"
        state="Operational"
        stateColor="#16a34a"
      />,
    );
    expect(screen.getAllByText("Website")).toHaveLength(1);
    expect(screen.getAllByText("Operational")).toHaveLength(1);
  });

  test("an optional meta line says how long the response has been open", async () => {
    await render(
      <ResponseDetailHeader
        title="Checkout unavailable"
        kind="Incident"
        stateColor="#FFFFFF"
        meta="Declared 2h ago"
      />,
    );
    expect(screen.getByText("Declared 2h ago")).toHaveStyle({
      color: lightColors.textTertiary,
    });
  });

  test("missing status metadata never invents a healthy state", async () => {
    await render(
      <ResponseDetailHeader
        title="New monitor"
        kind="API"
        stateColor="#FFFFFF"
      />,
    );
    expect(screen.queryByText(/healthy|operational|resolved/i)).toBeNull();
    expect(screen.queryByTestId("detail-state-pill")).toBeNull();
    expect(screen.queryByTestId("detail-severity-pill")).toBeNull();
    expect(screen.getByRole("header", { name: "New monitor" })).toBeTruthy();
  });
});

describe("Response guidance", () => {
  const stageCases: Array<[boolean, boolean, ResponseStage]> = [
    [false, false, "open"],
    [false, true, "acknowledged"],
    [true, false, "resolved"],
    [true, true, "resolved"],
  ];

  test.each(stageCases)(
    "resolved=%s acknowledged=%s is the %s stage",
    (isResolved: boolean, isAcknowledged: boolean, stage: ResponseStage) => {
      expect(getResponseStage(isResolved, isAcknowledged)).toBe(stage);
    },
  );

  test("a reader paged only as an observer is at the observer stage - unless it is resolved, or they are paged again as a responder", () => {
    expect(getResponseStage(false, false, false, true)).toBe("observer");
    expect(getResponseStage(false, true, false, true)).toBe("observer");
    expect(getResponseStage(true, true, false, true)).toBe("resolved");
    expect(getResponseStage(false, true, true, true)).toBe("pagedAgain");
  });

  /*
   * Somebody asked for the reader by hand - a page sent from a chat, a policy
   * started by hand - about a record somebody else acknowledged: they have a
   * page to answer, as when paged again, but they never took it, so it is
   * not "again" (#7596).
   */
  test("a reader somebody asked for about an acknowledged record is paged to help - not paged again", () => {
    expect(getResponseStage(false, true, true, false, true)).toBe(
      "pagedToHelp",
    );
    expect(getResponseStage(false, true, true, false, false)).toBe(
      "pagedAgain",
    );
    // Paged as a responder too, beside an observer's page.
    expect(getResponseStage(false, true, true, true, true)).toBe("pagedToHelp");
    // Nothing to answer once it is resolved, nor before it is acknowledged.
    expect(getResponseStage(true, true, true, false, true)).toBe("resolved");
    expect(getResponseStage(false, false, true, false, true)).toBe("open");
    expect(getResponseStageAppearance("pagedToHelp")).toEqual({
      tone: "warning",
      icon: "alarm-outline",
      title: "You're being paged",
    });
    expect(getResponseStageAppearance("pagedAgain").title).toBe(
      "You're being paged again",
    );
  });

  test("the observer stage says FYI (observer), in the server's words, as information - not a warning", () => {
    expect(getResponseStageAppearance("observer")).toEqual({
      tone: "info",
      icon: "eye-outline",
      title: "FYI (observer)",
    });
  });

  test("each stage has its own title, and none reuses a server state name", () => {
    const titles: string[] = (
      ["open", "acknowledged", "resolved"] as const
    ).map((stage: "open" | "acknowledged" | "resolved") => {
      return getResponseStageAppearance(stage).title;
    });
    expect(titles).toEqual([
      "Needs a responder",
      "Response in progress",
      "Response complete",
    ]);
    for (const title of titles) {
      expect(title).not.toMatch(/^(Acknowledged|Resolved|Created)$/);
    }
  });

  const toneCases: Array<[ResponseStage, string]> = [
    ["open", lightColors.statusWarningBg],
    ["acknowledged", lightColors.statusInfoBg],
    ["resolved", lightColors.statusSuccessBg],
  ];

  test.each(toneCases)(
    "the %s stage tints its icon with the matching status tokens",
    async (stage: ResponseStage, background: string) => {
      await render(
        <ResponseGuidance
          {...getResponseStageAppearance(stage)}
          message="What to do next."
        />,
      );
      expect(screen.getByTestId("response-guidance-icon")).toHaveStyle({
        backgroundColor: background,
      });
    },
  );

  test("the title and message are announced politely and sit on a card", async () => {
    await render(
      <ResponseGuidance
        {...getResponseStageAppearance("open")}
        message="Acknowledge to let your team know you are responding."
      />,
    );
    const message: Rendered = screen.getByText(
      "Acknowledge to let your team know you are responding.",
    );
    expect(message).toHaveStyle({ color: lightColors.textSecondary });
    expect(
      screen.getByTestId("response-guidance-content").props
        .accessibilityLiveRegion,
    ).toBe("polite");
    expect(screen.getByText("Needs a responder")).toHaveStyle({
      color: lightColors.textPrimary,
      fontSize: typography.headline.fontSize,
    });
    expect(screen.getByTestId("response-guidance")).toHaveStyle({
      backgroundColor: lightColors.backgroundElevated,
      borderRadius: radius.lg,
      borderColor: lightColors.borderSubtle,
    });
    expect(screen.queryByRole("alert")).toBeNull();
  });

  test("actions passed as children render inside the card", async () => {
    await render(
      <ResponseGuidance {...getResponseStageAppearance("open")} message="Next">
        <ResponseActions
          actions={[
            {
              label: "Acknowledge",
              accessibilityLabel: "Acknowledge incident",
              onPress: jest.fn<() => void>(),
              primary: true,
            },
          ]}
          busy={false}
          style={{ marginBottom: 0 }}
        />
      </ResponseGuidance>,
    );
    expect(
      screen.getByRole("button", { name: "Acknowledge incident" }),
    ).toBeTruthy();
  });
});

describe("Response actions", () => {
  test("two large actions have explicit names and distinct primary emphasis", async () => {
    const acknowledge: jest.Mock<() => void> = jest.fn<() => void>();
    const resolve: jest.Mock<() => void> = jest.fn<() => void>();
    const actions: ResponseAction[] = [
      {
        label: "Acknowledge",
        accessibilityLabel: "Acknowledge incident",
        onPress: acknowledge,
        primary: true,
        icon: "eye-outline",
      },
      {
        label: "Resolve",
        accessibilityLabel: "Resolve incident",
        onPress: resolve,
        icon: "checkmark-circle-outline",
      },
    ];
    await render(<ResponseActions actions={actions} busy={false} />);
    expect(
      screen.getByRole("button", { name: "Acknowledge incident" }),
    ).toHaveStyle({
      minHeight: RESPONSE_ACTION_HEIGHT,
      minWidth: RESPONSE_ACTION_MIN_WIDTH,
      borderRadius: radius.md,
      backgroundColor: lightColors.actionPrimary,
    });
    expect(screen.getByText("Acknowledge")).toHaveStyle({
      color: lightColors.textInverse,
    });
    expect(
      StyleSheet.flatten(
        screen.getByRole("button", { name: "Acknowledge incident" }).props
          .style,
      ).boxShadow,
    ).toBeUndefined();
    expect(RESPONSE_ACTION_HEIGHT).toBeGreaterThanOrEqual(48);
    expect(
      screen.getByRole("button", { name: "Resolve incident" }),
    ).toHaveStyle({
      minHeight: RESPONSE_ACTION_HEIGHT,
      backgroundColor: lightColors.backgroundElevated,
      borderColor: lightColors.borderDefault,
      borderWidth: 1,
    });
    expect(screen.getByText("Resolve")).toHaveStyle({
      color: lightColors.textPrimary,
    });
    await fireEvent.press(
      screen.getByRole("button", { name: "Acknowledge incident" }),
    );
    await fireEvent.press(
      screen.getByRole("button", { name: "Resolve incident" }),
    );
    expect(acknowledge).toHaveBeenCalledTimes(1);
    expect(resolve).toHaveBeenCalledTimes(1);
  });

  test("the actions stack on a cover screen, and a label is never shrunk into two lines", async () => {
    /*
     * Each action takes half the card's inner width (the window less 74
     * points) less half the 12-point gap, and stacks once that is under the
     * minimum: on a 344-point cover screen and a 360-point phone, not on a
     * 390-point iPhone.
     */
    const besideEachOther: (windowWidth: number) => boolean = (
      windowWidth: number,
    ): boolean => {
      return (windowWidth - 74 - 12) / 2 >= RESPONSE_ACTION_MIN_WIDTH;
    };
    expect(besideEachOther(344)).toBe(false);
    expect(besideEachOther(360)).toBe(false);
    expect(besideEachOther(390)).toBe(true);
    expect(besideEachOther(412)).toBe(true);

    await render(
      <ResponseActions
        actions={[
          {
            label: "Acknowledge",
            accessibilityLabel: "Acknowledge incident",
            onPress: jest.fn<() => void>(),
            primary: true,
            icon: "eye-outline",
          },
        ]}
        busy={false}
      />,
    );
    /*
     * Yoga shrinks a label that may shrink, and iOS and Android then break a
     * one-word label across lines. Browsers never shrink a word below its own
     * width, so only this test can see it.
     */
    expect(flat(screen.getByText("Acknowledge")).flexShrink ?? 0).toBe(0);
  });

  test("paged again, Acknowledge again takes a row of its own on a phone, and Resolve and Escalate share the next one where two fit", async () => {
    /*
     * "Acknowledge again" is two words, which a narrow row breaks across two
     * lines on a phone and in a browser alike. Its icon, words and padding
     * take about 208 points, so that one action asks for
     * PAGE_AGAIN_ACTION_MIN_WIDTH, and Resolve and Escalate keep the row's
     * own minimum. The row wraps as flexbox does: each line takes the
     * actions, in order, that fit the card's inner width (the window less 74
     * points) at their minimum, with 12 points between two.
     */
    const actionsPerRow: (
      windowWidth: number,
      minimums: Array<number>,
    ) => Array<number> = (
      windowWidth: number,
      minimums: Array<number>,
    ): Array<number> => {
      const inner: number = windowWidth - 74;
      const rows: Array<number> = [];
      let used: number = 0;
      for (const minimum of minimums) {
        const last: number = rows.length - 1;
        if (last >= 0 && used + 12 + minimum <= inner) {
          rows[last] = (rows[last] ?? 0) + 1;
          used += 12 + minimum;
        } else {
          rows.push(1);
          used = minimum;
        }
      }
      return rows;
    };
    const pagedAgain: Array<number> = [
      PAGE_AGAIN_ACTION_MIN_WIDTH,
      RESPONSE_ACTION_MIN_WIDTH,
      RESPONSE_ACTION_MIN_WIDTH,
    ];
    // The narrowest phones: a row each, the card's width, never a broken label.
    for (const phone of [320, 344, 360, 375]) {
      expect([phone, actionsPerRow(phone, pagedAgain)]).toEqual([
        phone,
        [1, 1, 1],
      ]);
    }
    // Every other phone: Acknowledge again filled across the card, the two others under it.
    for (const phone of [390, 393, 412, 430, 440]) {
      expect([phone, actionsPerRow(phone, pagedAgain)]).toEqual([
        phone,
        [1, 2],
      ]);
    }
    // A tablet: all three in one row.
    expect(actionsPerRow(768, pagedAgain)).toEqual([3]);
    expect(PAGE_AGAIN_ACTION_MIN_WIDTH).toBeGreaterThanOrEqual(208);

    await render(
      <ResponseActions
        actions={[
          {
            label: "Acknowledge again",
            accessibilityLabel: "Acknowledge this incident again",
            onPress: jest.fn<() => void>(),
            primary: true,
            icon: "eye-outline",
            minWidth: PAGE_AGAIN_ACTION_MIN_WIDTH,
          },
          {
            label: "Resolve",
            accessibilityLabel: "Resolve incident",
            onPress: jest.fn<() => void>(),
            icon: "checkmark-circle-outline",
          },
          {
            label: "Escalate",
            accessibilityLabel: "Escalate this incident",
            onPress: jest.fn<() => void>(),
            icon: "arrow-up-circle-outline",
          },
        ]}
        busy={false}
      />,
    );
    expect(
      screen.getByRole("button", { name: "Acknowledge this incident again" }),
    ).toHaveStyle({ minWidth: PAGE_AGAIN_ACTION_MIN_WIDTH });
    for (const name of ["Resolve incident", "Escalate this incident"]) {
      expect(screen.getByRole("button", { name })).toHaveStyle({
        minWidth: RESPONSE_ACTION_MIN_WIDTH,
      });
    }
    expect(flat(screen.getByText("Acknowledge again")).flexShrink ?? 0).toBe(0);
  });

  test("an action's own minimum never narrows a row that asks for more", async () => {
    // A screen whose labels need more than an action's own minimum keeps its row's.
    await render(
      <ResponseActions
        actions={[
          {
            label: "Acknowledge again",
            accessibilityLabel: "Acknowledge this incident again",
            onPress: jest.fn<() => void>(),
            primary: true,
            minWidth: PAGE_AGAIN_ACTION_MIN_WIDTH,
          },
          {
            label: "Escalate",
            accessibilityLabel: "Escalate this incident",
            onPress: jest.fn<() => void>(),
          },
        ]}
        busy={false}
        minWidth={PAGE_AGAIN_ACTION_MIN_WIDTH + 16}
      />,
    );
    for (const name of [
      "Acknowledge this incident again",
      "Escalate this incident",
    ]) {
      expect(screen.getByRole("button", { name })).toHaveStyle({
        minWidth: PAGE_AGAIN_ACTION_MIN_WIDTH + 16,
      });
    }
  });

  test("a caller can drop the bottom margin when actions sit inside a card", async () => {
    await render(
      <ResponseActions
        actions={[
          {
            label: "Resolve",
            accessibilityLabel: "Resolve incident",
            onPress: jest.fn<() => void>(),
          },
        ]}
        busy={false}
        style={{ marginBottom: 0 }}
      />,
    );
    expect(flat(screen.getByTestId("response-actions")).marginBottom).toBe(0);
  });

  test("busy actions cannot send duplicate mutations and announce their progress", async () => {
    const onPress: jest.Mock<() => void> = jest.fn<() => void>();
    await render(
      <ResponseActions
        actions={[
          {
            label: "Resolve",
            accessibilityLabel: "Resolve episode",
            busyAccessibilityLabel: "Resolve episode, state change in progress",
            onPress,
            primary: true,
          },
        ]}
        busy
      />,
    );
    const button: Rendered = screen.getByRole("button", {
      name: "Resolve episode, state change in progress",
    });
    expect(button).toBeDisabled();
    expect(button.props.accessibilityState).toMatchObject({ busy: true });
    expect(screen.getByRole("button").props.accessibilityState.disabled).toBe(
      true,
    );
    expect(screen.getByRole("button").props.accessibilityState.busy).toBe(true);
    expect(screen.queryByText("Resolve")).toBeNull();
    await fireEvent.press(button);
    expect(onPress).not.toHaveBeenCalled();
  });
});

describe("Sections and rows", () => {
  test("context sits in a named section card with aligned label and value columns", async () => {
    await render(
      <ResponseSection title="Details">
        <ResponseInfoRow
          label="Monitor"
          value="Checkout API — Europe production"
        />
      </ResponseSection>,
    );
    expect(screen.getByRole("header", { name: "Details" })).toBeTruthy();
    expect(screen.getByText("Monitor")).toHaveStyle({
      width: 96,
      flexShrink: 0,
      color: lightColors.textSecondary,
    });
    expect(screen.getByText("Checkout API — Europe production")).toHaveStyle({
      flex: 1,
      lineHeight: typography.subhead.lineHeight,
      color: lightColors.textPrimary,
    });
  });

  test("the section card keeps its surface, radius and hairline border", async () => {
    await render(
      <ResponseSection title="Root Cause">
        <Text>Disk filled</Text>
      </ResponseSection>,
    );
    expect(screen.getByTestId("response-section-card")).toHaveStyle({
      backgroundColor: lightColors.backgroundElevated,
      borderRadius: radius.lg,
      borderWidth: 1,
      borderColor: lightColors.borderSubtle,
    });
  });

  test("rows after the first are separated by a hairline", async () => {
    await render(
      <ResponseSection title="Details">
        <ResponseInfoRow label="Created" value="Today" />
        <ResponseInfoRow label="Monitor" value="Checkout" />
      </ResponseSection>,
    );
    const rows: Rendered[] = screen.container.queryAll((node: Rendered) => {
      return (
        node.type === "View" &&
        flat(node).borderTopColor === lightColors.borderSubtle
      );
    });
    expect(rows).toHaveLength(2);
    expect(flat(rows[0]).borderTopWidth).toBe(0);
    expect(flat(rows[1]).borderTopWidth).toBe(1);
    expect(flat(rows[1]).borderTopColor).toBe(lightColors.borderSubtle);
  });

  test("a section can show a count beside its title", async () => {
    await render(
      <ResponseSection title="Activity Feed" count={4}>
        <Text>Entry</Text>
      </ResponseSection>,
    );
    expect(screen.getByText("4")).toBeTruthy();
  });
});

describe("Loading placeholder", () => {
  test("announces progress with the same label every list uses", async () => {
    await render(<ResponseDetailSkeleton />);
    expect(screen.getByLabelText("Loading content")).toBeTruthy();
    expect(screen.getByRole("progressbar")).toBeTruthy();
  });
});

describe("Timestamps", () => {
  test("a response time pairs relative and absolute time", () => {
    const label: string = formatResponseTimestamp("2026-09-14T10:00:00.000Z");
    expect(label).toMatch(/^2h ago · /);
    expect(label).toMatch(/2026/);
  });

  test("a missing time is a single em dash, not a sentence about nothing", () => {
    expect(formatResponseTimestamp(undefined as unknown as string)).toBe("—");
    expect(formatResponseTimestamp("not a date")).toBe("—");
  });

  test("the header age line is left off when there is no usable time", () => {
    expect(describeResponseAge("Declared", "2026-09-14T11:30:00.000Z")).toBe(
      "Declared 30m ago",
    );
    expect(describeResponseAge("Created", undefined)).toBeUndefined();
  });
});

describe("Dark mode", () => {
  beforeEach(() => {
    mockSystemScheme = "dark";
  });

  test("the header, guidance, actions and section cards use the dark palette", async () => {
    await render(
      <ThemeProvider>
        <ResponseDetailHeader
          title="Checkout unavailable"
          kind="Incident"
          number="INC-42"
          state="Investigating"
          stateColor="#facc15"
          severity="Urgent"
        />
        <ResponseGuidance
          {...getResponseStageAppearance("acknowledged")}
          message="Resolve it once recovery is confirmed."
        >
          <ResponseActions
            actions={[
              {
                label: "Resolve",
                accessibilityLabel: "Resolve incident",
                onPress: jest.fn<() => void>(),
                primary: true,
              },
            ]}
            busy={false}
            style={{ marginBottom: 0 }}
          />
        </ResponseGuidance>
        <ResponseSection title="Details">
          <ResponseInfoRow label="Created" value="Today" />
        </ResponseSection>
      </ThemeProvider>,
    );

    expect(
      screen.getByRole("header", { name: "Checkout unavailable" }),
    ).toHaveStyle({ color: darkColors.textPrimary });
    expect(screen.getByTestId("detail-state-pill")).toHaveStyle({
      backgroundColor: darkColors.backgroundElevated,
      borderColor: darkColors.borderSubtle,
    });
    expect(screen.getByTestId("response-guidance")).toHaveStyle({
      backgroundColor: darkColors.backgroundElevated,
    });
    expect(screen.getByTestId("response-guidance-icon")).toHaveStyle({
      backgroundColor: darkColors.statusInfoBg,
    });
    expect(
      screen.getByRole("button", { name: "Resolve incident" }),
    ).toHaveStyle({ backgroundColor: darkColors.actionPrimary });
    expect(screen.getByText("Resolve")).toHaveStyle({
      color: darkColors.textInverse,
    });
    expect(screen.getByTestId("response-section-card")).toHaveStyle({
      backgroundColor: darkColors.backgroundElevated,
      borderColor: darkColors.borderSubtle,
      borderRadius: radius.lg,
    });
    expect(screen.getByText("Created")).toHaveStyle({
      color: darkColors.textSecondary,
    });
  });

  test("the loading placeholder draws its blocks from the dark palette", async () => {
    await render(
      <ThemeProvider>
        <ResponseDetailSkeleton />
      </ThemeProvider>,
    );
    const blocks: Rendered[] = screen.container.queryAll((node: Rendered) => {
      return (
        node.type === "View" &&
        flat(node).backgroundColor === darkColors.backgroundTertiary
      );
    });
    expect(blocks.length).toBeGreaterThan(5);
    const lightBlocks: Rendered[] = screen.container.queryAll(
      (node: Rendered) => {
        return (
          node.type === "View" &&
          flat(node).backgroundColor === lightColors.backgroundTertiary
        );
      },
    );
    expect(lightBlocks).toHaveLength(0);
  });
});
