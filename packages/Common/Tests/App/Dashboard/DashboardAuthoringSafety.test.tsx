import "@testing-library/jest-dom";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import React, { act } from "react";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import DashboardViewConfig, {
  DashboardVersionSnapshot,
} from "../../../Types/Dashboard/DashboardViewConfig";
import DashboardVariable, {
  DashboardVariableType,
} from "../../../Types/Dashboard/DashboardVariable";
import { DashboardRowHeight } from "../../../Types/Dashboard/DashboardRowHeight";
import DefaultDashboardSize from "../../../Types/Dashboard/DashboardSize";
import TimeRange from "../../../Types/Time/TimeRange";
import RangeStartAndEndDateTime from "../../../Types/Time/RangeStartAndEndDateTime";
import DashboardTextComponentUtil from "../../../Utils/Dashboard/Components/DashboardTextComponent";
import RememberedChoice from "../../../UI/Utils/RememberedChoice";
import Toast from "../../../UI/Utils/Toast";
import LeaveGuard from "../../../UI/Utils/LeaveGuard";
import UnsavedChanges from "../../../UI/Utils/NewVersion/UnsavedChanges";
import {
  MAX_DASHBOARD_HISTORY_STEPS,
  MAX_DASHBOARD_VERSION_SNAPSHOTS,
  appendDashboardVersionSnapshot,
  canRedoDashboardEditHistory,
  canUndoDashboardEditHistory,
  createDashboardEditHistory,
  describeDashboardConfigChanges,
  formatDashboardConfigChange,
  pushDashboardEditHistory,
  redoDashboardEditHistory,
  restoreDashboardVersionSnapshot,
  undoDashboardEditHistory,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Utils/DashboardEditHistory";
import { getDashboardHistoryShortcutAction } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Utils/DashboardHistoryShortcuts";
import {
  DASHBOARD_SAVE_CONFLICT_OVERWRITE_TEST_ID,
  DASHBOARD_SAVE_CONFLICT_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/DashboardSaveConflictModal";
import { DASHBOARD_VERSION_HISTORY_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/DashboardVersionHistoryPanel";

jest.setTimeout(120000);

const DASHBOARD_ID: string = "77777777-7777-4777-8777-777777777777";

const serverState: {
  dashboardViewConfig: JSONObject | null;
  updatedAt: Date;
} = {
  dashboardViewConfig: null,
  updatedAt: new Date("2026-06-01T10:00:00.000Z"),
};

const getItemMock: jest.Mock<(...args: any) => any> = jest.fn() as jest.Mock<
  (...args: any) => any
>;
const updateByIdMock: jest.Mock<(...args: any) => any> = jest.fn() as jest.Mock<
  (...args: any) => any
>;

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return ["ProjectAdmin"];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<any>) => {
        return getItemMock(...args);
      },
      updateById: (...args: Array<any>) => {
        return updateByIdMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      getFriendlyErrorMessage: (err: Error) => {
        return err.message;
      },
      getFriendlyMessage: (err: Error) => {
        return err.message;
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/Utils/Metrics",
  () => {
    return {
      __esModule: true,
      default: {
        loadAllMetricsTypes: () => {
          return Promise.resolve({ metricTypes: [], telemetryAttributes: [] });
        },
        getTelemetryAttributes: () => {
          return Promise.resolve([]);
        },
        getTelemetryAttributeValues: () => {
          return Promise.resolve([]);
        },
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Canvas/Index",
  () => {
    const reactModule: typeof React = jest.requireActual(
      "react",
    ) as typeof React;
    return {
      __esModule: true,
      getDashboardWidgetBoxId: (id: string): string => {
        return `dashboard-component-${id}`;
      },
      default: (props: {
        isEditMode?: boolean | undefined;
        dashboardStartAndEndDate: RangeStartAndEndDateTime;
        variables?: Array<DashboardVariable> | undefined;
        dashboardViewConfig: DashboardViewConfig;
        onDashboardViewConfigChange: (config: DashboardViewConfig) => void;
      }) => {
        return reactModule.createElement(
          "div",
          {
            "data-testid": "canvas-stub",
            "data-is-edit-mode": props.isEditMode ? "true" : "false",
            "data-widget-count": String(
              props.dashboardViewConfig.components.length,
            ),
            "data-range": props.dashboardStartAndEndDate.range,
            "data-selected-var": props.variables?.[0]?.selectedValue || "",
          },
          reactModule.createElement(
            "button",
            {
              type: "button",
              "data-testid": "canvas-delete-first",
              onClick: () => {
                props.onDashboardViewConfigChange({
                  ...props.dashboardViewConfig,
                  components: props.dashboardViewConfig.components.slice(1),
                });
              },
            },
            "Delete first",
          ),
        );
      },
    };
  },
);

import DashboardViewer from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/DashboardView";

function makeTextWidget(
  text: string,
): ReturnType<typeof DashboardTextComponentUtil.getDefaultComponent> {
  const widget: ReturnType<
    typeof DashboardTextComponentUtil.getDefaultComponent
  > = DashboardTextComponentUtil.getDefaultComponent();
  widget.arguments = {
    text,
    isBold: false,
    isItalic: false,
    isUnderline: false,
  };
  return widget;
}

function makeBoardConfig(options?: {
  widgets?: Array<ReturnType<typeof makeTextWidget>>;
  variables?: Array<DashboardVariable>;
  versionHistory?: Array<DashboardVersionSnapshot>;
}): DashboardViewConfig {
  return {
    _type: ObjectType.DashboardViewConfig,
    components: options?.widgets || [makeTextWidget("Initial Widget")],
    heightInDashboardUnits: DefaultDashboardSize.heightInDashboardUnits,
    ...(options?.variables ? { variables: options.variables } : {}),
    ...(options?.versionHistory
      ? { versionHistory: options.versionHistory }
      : {}),
  };
}

async function settle(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 6; i++) {
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 0);
      });
    }
  });
}

async function renderBoard(): Promise<void> {
  render(<DashboardViewer dashboardId={new ObjectID(DASHBOARD_ID)} />);
  await waitFor(() => {
    expect(screen.getByTestId("canvas-stub")).toBeInTheDocument();
  });
  await settle();
}

async function enterEditMode(): Promise<void> {
  await act(async () => {
    fireEvent.click(screen.getByTestId("dashboard-edit-button"));
  });
  await settle();
}

beforeEach(() => {
  window.localStorage.clear();
  RememberedChoice.clearHeldForThisPage();
  LeaveGuard.reset();
  UnsavedChanges.reset();
  Toast.dismissAll();
  window.history.replaceState({}, "", `/dashboard/${DASHBOARD_ID}`);

  serverState.dashboardViewConfig = JSON.parse(
    JSON.stringify(makeBoardConfig()),
  ) as JSONObject;
  serverState.updatedAt = new Date("2026-06-01T10:00:00.000Z");

  getItemMock.mockReset();
  updateByIdMock.mockReset();

  getItemMock.mockImplementation(() => {
    return Promise.resolve({
      dashboardViewConfig: JSON.parse(
        JSON.stringify(serverState.dashboardViewConfig),
      ),
      name: "Production Overview",
      description: "",
      updatedAt: new Date(serverState.updatedAt.getTime()),
    });
  });

  updateByIdMock.mockImplementation((options: any) => {
    serverState.dashboardViewConfig = JSON.parse(
      JSON.stringify(options.data.dashboardViewConfig),
    ) as JSONObject;
    serverState.updatedAt = new Date(serverState.updatedAt.getTime() + 60000);
    return Promise.resolve({});
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("DashboardEditHistory pure utilities", () => {
  test("pushes distinct states, skips duplicates, bounds past stack, and undoes/redoes cleanly", () => {
    const first: DashboardViewConfig = makeBoardConfig({
      widgets: [makeTextWidget("One")],
    });
    let history: ReturnType<typeof createDashboardEditHistory> =
      createDashboardEditHistory(first);

    expect(canUndoDashboardEditHistory(history)).toBe(false);
    expect(canRedoDashboardEditHistory(history)).toBe(false);

    // Duplicate config should not push a redundant history entry.
    history = pushDashboardEditHistory(history, first);
    expect(canUndoDashboardEditHistory(history)).toBe(false);

    const second: DashboardViewConfig = {
      ...first,
      components: [...first.components, makeTextWidget("Two")],
    };
    history = pushDashboardEditHistory(history, second);
    expect(canUndoDashboardEditHistory(history)).toBe(true);
    expect(history.present.components).toHaveLength(2);

    history = undoDashboardEditHistory(history);
    expect(history.present.components).toHaveLength(1);
    expect(canUndoDashboardEditHistory(history)).toBe(false);
    expect(canRedoDashboardEditHistory(history)).toBe(true);

    history = redoDashboardEditHistory(history);
    expect(history.present.components).toHaveLength(2);
    expect(canRedoDashboardEditHistory(history)).toBe(false);

    // Push past MAX_DASHBOARD_HISTORY_STEPS and verify stack remains bounded.
    for (let i: number = 0; i < MAX_DASHBOARD_HISTORY_STEPS + 10; i++) {
      history = pushDashboardEditHistory(history, {
        ...first,
        heightInDashboardUnits: 60 + i + 1,
      });
    }
    expect(history.past.length).toBeLessThanOrEqual(
      MAX_DASHBOARD_HISTORY_STEPS,
    );
  });

  test("appends bounded version snapshots and restores an earlier snapshot cleanly", () => {
    const v1Board: DashboardViewConfig = makeBoardConfig({
      widgets: [makeTextWidget("Alpha")],
    });
    const v2Board: DashboardViewConfig = {
      ...v1Board,
      components: [...v1Board.components, makeTextWidget("Beta")],
    };

    let saved: DashboardViewConfig = appendDashboardVersionSnapshot({
      previousConfig: v1Board,
      nextConfig: v2Board,
      savedAt: "2026-06-01T10:05:00.000Z",
    });

    // First versioned save captures previous board (v1) + current board (v2).
    expect(saved.versionHistory).toHaveLength(2);
    expect(saved.versionHistory![0]!.versionNumber).toBe(2);
    expect(saved.versionHistory![1]!.versionNumber).toBe(1);

    const restored: DashboardViewConfig = restoreDashboardVersionSnapshot(
      saved,
      saved.versionHistory![1]!,
    );
    expect(restored.components).toHaveLength(1);
    expect(restored.versionHistory).toHaveLength(2);

    // Cap snapshots at MAX_DASHBOARD_VERSION_SNAPSHOTS.
    for (let i: number = 0; i < MAX_DASHBOARD_VERSION_SNAPSHOTS + 5; i++) {
      saved = appendDashboardVersionSnapshot({
        previousConfig: saved,
        nextConfig: {
          ...saved,
          heightInDashboardUnits: 70 + i,
        },
      });
    }
    expect(saved.versionHistory!.length).toBeLessThanOrEqual(
      MAX_DASHBOARD_VERSION_SNAPSHOTS,
    );
  });

  test("describes widget additions, removals, edits, and default changes", () => {
    const base: DashboardViewConfig = makeBoardConfig({
      widgets: [makeTextWidget("Summary")],
    });
    const next: DashboardViewConfig = {
      ...base,
      components: [makeTextWidget("Latency")],
      timeRange: TimeRange.PAST_ONE_DAY,
    };

    const changes: ReturnType<typeof describeDashboardConfigChanges> =
      describeDashboardConfigChanges(base, next);
    expect(
      changes.map(
        (c: ReturnType<typeof describeDashboardConfigChanges>[number]) => {
          return c.kind;
        },
      ),
    ).toEqual(expect.arrayContaining(["added", "removed", "timeRange"]));
  });

  test("describes a new row height, and none where the board is drawn as it was (issue #22008)", () => {
    const base: DashboardViewConfig = makeBoardConfig({
      widgets: [makeTextWidget("Summary")],
    });
    const compact: DashboardViewConfig = {
      ...base,
      rowHeight: DashboardRowHeight.Compact,
    };
    const changes: ReturnType<typeof describeDashboardConfigChanges> =
      describeDashboardConfigChanges(base, compact);

    expect(changes).toEqual([{ kind: "rowHeight" }]);
    expect(formatDashboardConfigChange(changes[0]!)).toBe("Updated row height");

    // Standard by name is what a dashboard that names none is drawn with.
    expect(
      describeDashboardConfigChanges(base, {
        ...base,
        rowHeight: DashboardRowHeight.Standard,
      }),
    ).toEqual([]);
  });

  test("keyboard shortcut helper maps Cmd/Ctrl+Z and Shift+Z / Ctrl+Y and ignores text inputs", () => {
    expect(
      getDashboardHistoryShortcutAction(
        new KeyboardEvent("keydown", { key: "z", ctrlKey: true }),
      ),
    ).toBe("undo");
    expect(
      getDashboardHistoryShortcutAction(
        new KeyboardEvent("keydown", {
          key: "z",
          ctrlKey: true,
          shiftKey: true,
        }),
      ),
    ).toBe("redo");
    expect(
      getDashboardHistoryShortcutAction(
        new KeyboardEvent("keydown", { key: "y", ctrlKey: true }),
      ),
    ).toBe("redo");

    const input: HTMLInputElement = document.createElement("input");
    const inputEvent: KeyboardEvent = new KeyboardEvent("keydown", {
      key: "z",
      ctrlKey: true,
    });
    Object.defineProperty(inputEvent, "target", { value: input });
    expect(getDashboardHistoryShortcutAction(inputEvent)).toBeNull();
  });
});

describe("DashboardViewer authoring safety & live edit toolbar", () => {
  test("Undo and Redo restore an accidentally deleted widget via toolbar buttons and keyboard shortcuts", async () => {
    await renderBoard();
    await enterEditMode();

    expect(screen.getByTestId("canvas-stub")).toHaveAttribute(
      "data-widget-count",
      "1",
    );
    expect(screen.getByTestId("dashboard-undo-button")).toBeDisabled();

    // Delete the widget on the canvas.
    await act(async () => {
      fireEvent.click(screen.getByTestId("canvas-delete-first"));
    });
    await settle();

    expect(screen.getByTestId("canvas-stub")).toHaveAttribute(
      "data-widget-count",
      "0",
    );
    expect(screen.getByTestId("dashboard-undo-button")).toBeEnabled();

    // Click Undo -> widget comes right back.
    await act(async () => {
      fireEvent.click(screen.getByTestId("dashboard-undo-button"));
    });
    await settle();

    expect(screen.getByTestId("canvas-stub")).toHaveAttribute(
      "data-widget-count",
      "1",
    );
    expect(screen.getByTestId("dashboard-redo-button")).toBeEnabled();

    // Keyboard Ctrl+Shift+Z -> redoes the deletion; Ctrl+Z -> undoes it again.
    await act(async () => {
      window.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "z",
          ctrlKey: true,
          shiftKey: true,
        }),
      );
    });
    await settle();
    expect(screen.getByTestId("canvas-stub")).toHaveAttribute(
      "data-widget-count",
      "0",
    );

    await act(async () => {
      window.dispatchEvent(
        new KeyboardEvent("keydown", { key: "z", ctrlKey: true }),
      );
    });
    await settle();
    expect(screen.getByTestId("canvas-stub")).toHaveAttribute(
      "data-widget-count",
      "1",
    );
  });

  test("detects concurrent saves and lets the editor Reload Latest or Overwrite with Mine", async () => {
    await renderBoard();
    await enterEditMode();

    // Local editor adds a widget.
    await act(async () => {
      fireEvent.click(screen.getByTitle("Add Widget"));
    });
    await act(async () => {
      fireEvent.click(
        screen.getByTestId(`widget-card-${DashboardComponentType.Text}`),
      );
    });
    await settle();
    expect(screen.getByTestId("canvas-stub")).toHaveAttribute(
      "data-widget-count",
      "2",
    );

    // Meanwhile, a teammate saves a newer version on the server.
    const teammateBoard: DashboardViewConfig = makeBoardConfig({
      widgets: [
        makeTextWidget("Teammate Widget A"),
        makeTextWidget("Teammate Widget B"),
        makeTextWidget("Teammate Widget C"),
      ],
    });
    serverState.dashboardViewConfig = JSON.parse(
      JSON.stringify(teammateBoard),
    ) as JSONObject;
    serverState.updatedAt = new Date("2026-06-01T10:15:00.000Z");

    // Attempt to Save Changes -> conflict modal opens without calling updateById.
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Save Changes" }));
    });
    await settle();

    expect(updateByIdMock).not.toHaveBeenCalled();
    expect(
      screen.getByTestId(DASHBOARD_SAVE_CONFLICT_TEST_ID),
    ).toBeInTheDocument();

    // Choosing Overwrite with Mine writes our 2-widget board and preserves theirs in versionHistory.
    await act(async () => {
      fireEvent.click(
        screen.getByTestId(DASHBOARD_SAVE_CONFLICT_OVERWRITE_TEST_ID),
      );
    });
    await settle();

    expect(updateByIdMock).toHaveBeenCalledTimes(1);
    const written: DashboardViewConfig = updateByIdMock.mock.calls[0]![0].data
      .dashboardViewConfig as DashboardViewConfig;
    expect(written.components).toHaveLength(2);
    expect((written.versionHistory || []).length).toBeGreaterThanOrEqual(2);
    expect(
      screen.queryByTestId(DASHBOARD_SAVE_CONFLICT_TEST_ID),
    ).not.toBeInTheDocument();
  });

  test("Version History panel previews and restores an earlier saved snapshot", async () => {
    const v1Config: DashboardViewConfig = makeBoardConfig({
      widgets: [makeTextWidget("Original Only")],
    });
    const v2Config: DashboardViewConfig = {
      ...v1Config,
      components: [...v1Config.components, makeTextWidget("Added Later")],
    };
    const withHistory: DashboardViewConfig = appendDashboardVersionSnapshot({
      previousConfig: v1Config,
      nextConfig: v2Config,
      savedAt: "2026-06-01T09:50:00.000Z",
    });

    serverState.dashboardViewConfig = JSON.parse(
      JSON.stringify(withHistory),
    ) as JSONObject;

    await renderBoard();
    expect(screen.getByTestId("canvas-stub")).toHaveAttribute(
      "data-widget-count",
      "2",
    );

    // Open Version History from ⋯ menu in View mode.
    await act(async () => {
      fireEvent.click(screen.getByLabelText("More dashboard options"));
    });
    await act(async () => {
      fireEvent.click(screen.getByText("Version History"));
    });
    await settle();

    expect(
      screen.getByTestId(DASHBOARD_VERSION_HISTORY_TEST_ID),
    ).toBeInTheDocument();

    // Preview Version 1 and restore it.
    await act(async () => {
      fireEvent.click(screen.getByTestId("dashboard-version-preview-button-1"));
    });
    await settle();

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Restore Version" }));
    });
    await settle();

    expect(screen.getByTestId("canvas-stub")).toHaveAttribute(
      "data-is-edit-mode",
      "true",
    );
    expect(screen.getByTestId("canvas-stub")).toHaveAttribute(
      "data-widget-count",
      "1",
    );
  });

  test("Time Range picker and Dashboard Variables stay live while in Edit mode", async () => {
    const envVar: DashboardVariable = {
      id: "var-env",
      name: "env",
      label: "Environment",
      type: DashboardVariableType.CustomList,
      customListValues: "prod,staging",
      selectedValue: "prod",
    };

    serverState.dashboardViewConfig = JSON.parse(
      JSON.stringify(makeBoardConfig({ variables: [envVar] })),
    ) as JSONObject;

    await renderBoard();
    await enterEditMode();

    // Time range picker is still visible and usable in Edit mode!
    const timePickerButton: HTMLElement = screen.getByRole("button", {
      name: TimeRange.PAST_ONE_HOUR,
    });
    expect(timePickerButton).toBeInTheDocument();

    await act(async () => {
      fireEvent.click(timePickerButton);
    });
    const rail: HTMLElement = screen.getByRole("radiogroup", {
      name: "Time range",
    });
    await act(async () => {
      fireEvent.click(within(rail).getByText(TimeRange.PAST_ONE_WEEK));
    });
    await settle();

    expect(screen.getByTestId("canvas-stub")).toHaveAttribute(
      "data-range",
      TimeRange.PAST_ONE_WEEK,
    );
    // Dashboard variable selector is also rendered live in Edit mode!
    expect(screen.getByText("Environment")).toBeInTheDocument();
  });
});
