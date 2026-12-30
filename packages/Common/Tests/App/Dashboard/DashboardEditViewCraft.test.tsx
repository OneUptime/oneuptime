import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import React, { act } from "react";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import DashboardMode from "../../../Types/Dashboard/DashboardMode";
import DashboardViewConfig, {
  AutoRefreshInterval,
} from "../../../Types/Dashboard/DashboardViewConfig";
import DefaultDashboardSize from "../../../Types/Dashboard/DashboardSize";
import TimeRange from "../../../Types/Time/TimeRange";
import RangeStartAndEndDateTime from "../../../Types/Time/RangeStartAndEndDateTime";
import DashboardTextComponentUtil from "../../../Utils/Dashboard/Components/DashboardTextComponent";
import {
  Translator,
  createTranslator,
  DEFAULT_LANGUAGE,
} from "../../../Types/Translator";
import LeaveGuard from "../../../UI/Utils/LeaveGuard";
import UnsavedChanges from "../../../UI/Utils/NewVersion/UnsavedChanges";
import Toast from "../../../UI/Utils/Toast";
import PlatformUtil from "../../../UI/Utils/Platform";
import {
  getDashboardHistoryShortcutAction,
  getDashboardHistoryShortcutLabels,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Utils/DashboardHistoryShortcuts";
import DashboardBaseComponentElement, {
  WIDGET_DELETE_BUTTON_TEST_ID,
  WIDGET_DRAG_BAR_TEST_ID,
  WIDGET_DUPLICATE_BUTTON_TEST_ID,
  WIDGET_EDIT_BUTTON_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardBaseComponent";
import AddWidgetModal from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Toolbar/AddWidgetModal";
import BlankCanvasElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Canvas/BlankCanvas";
import BlankCanvasStarterWidgets, {
  BLANK_CANVAS_STARTER_PRESETS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Canvas/BlankCanvasStarterWidgets";
import DashboardToolbar, {
  CountdownCircle,
  DASHBOARD_REFRESH_NOW_BUTTON_TEST_ID,
  formatCountdownRemaining,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Toolbar/DashboardToolbar";
import DashboardViewer from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/DashboardView";

jest.setTimeout(120000);

const mockGetItem: jest.Mock<(...args: any) => any> = jest.fn() as jest.Mock<
  (...args: any) => any
>;
const mockUpdateById: jest.Mock<(...args: any) => any> = jest.fn() as jest.Mock<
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
        return mockGetItem(...args);
      },
      updateById: (...args: Array<any>) => {
        return mockUpdateById(...args);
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

const DASHBOARD_ID: string = "88888888-8888-4888-8888-888888888888";

const RANGE: RangeStartAndEndDateTime = {
  range: TimeRange.PAST_ONE_HOUR,
};

function makeTextWidget(
  id: string,
  text: string,
): ReturnType<typeof DashboardTextComponentUtil.getDefaultComponent> {
  return {
    ...DashboardTextComponentUtil.getDefaultComponent(),
    componentId: new ObjectID(id),
    arguments: {
      ...DashboardTextComponentUtil.getDefaultComponent().arguments,
      text,
    },
  };
}

function makeConfig(
  components: DashboardViewConfig["components"],
): DashboardViewConfig {
  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    heightInDashboardUnits: DefaultDashboardSize.heightInDashboardUnits,
  };
}

class ResizeObserverStub {
  public observe(): void {
    return undefined;
  }
  public unobserve(): void {
    return undefined;
  }
  public disconnect(): void {
    return undefined;
  }
}

beforeEach(() => {
  if (typeof globalThis.ResizeObserver === "undefined") {
    (
      globalThis as unknown as { ResizeObserver: typeof ResizeObserverStub }
    ).ResizeObserver = ResizeObserverStub;
  }
  window.localStorage.clear();
  LeaveGuard.reset();
  UnsavedChanges.reset();
  jest.spyOn(Toast, "success").mockImplementation(() => {
    return "";
  });
  jest.spyOn(Toast, "error").mockImplementation(() => {
    return "";
  });
});

function makeShortcutKeyEvent(opts: {
  key: string;
  metaKey: boolean;
  ctrlKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
  target: EventTarget | null;
}): KeyboardEvent {
  const event: KeyboardEvent = new KeyboardEvent("keydown", {
    key: opts.key,
    metaKey: opts.metaKey,
    ctrlKey: opts.ctrlKey,
    shiftKey: opts.shiftKey,
    altKey: opts.altKey,
  });
  Object.defineProperty(event, "target", {
    value: opts.target,
    configurable: true,
  });
  return event;
}

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  jest.useRealTimers();
});

describe("DashboardHistoryShortcuts extended edit shortcuts", () => {
  test("maps Cmd/Ctrl+S to save, Cmd/Ctrl+D to duplicate, and Delete/Backspace to delete", () => {
    expect(
      getDashboardHistoryShortcutAction(
        makeShortcutKeyEvent({
          key: "s",
          metaKey: true,
          ctrlKey: false,
          shiftKey: false,
          altKey: false,
          target: null,
        }),
      ),
    ).toBe("save");

    expect(
      getDashboardHistoryShortcutAction(
        makeShortcutKeyEvent({
          key: "S",
          metaKey: false,
          ctrlKey: true,
          shiftKey: false,
          altKey: false,
          target: null,
        }),
      ),
    ).toBe("save");

    expect(
      getDashboardHistoryShortcutAction(
        makeShortcutKeyEvent({
          key: "d",
          metaKey: true,
          ctrlKey: false,
          shiftKey: false,
          altKey: false,
          target: null,
        }),
      ),
    ).toBe("duplicate");

    expect(
      getDashboardHistoryShortcutAction(
        makeShortcutKeyEvent({
          key: "D",
          metaKey: false,
          ctrlKey: true,
          shiftKey: false,
          altKey: false,
          target: null,
        }),
      ),
    ).toBe("duplicate");

    expect(
      getDashboardHistoryShortcutAction(
        makeShortcutKeyEvent({
          key: "Delete",
          metaKey: false,
          ctrlKey: false,
          shiftKey: false,
          altKey: false,
          target: null,
        }),
      ),
    ).toBe("delete");

    expect(
      getDashboardHistoryShortcutAction(
        makeShortcutKeyEvent({
          key: "Backspace",
          metaKey: false,
          ctrlKey: false,
          shiftKey: false,
          altKey: false,
          target: null,
        }),
      ),
    ).toBe("delete");
  });

  test("ignores Delete/Backspace when focus is in an input, textarea, contenteditable, or open modal dialog", () => {
    const input: HTMLInputElement = document.createElement("input");
    const textarea: HTMLTextAreaElement = document.createElement("textarea");
    const editable: HTMLDivElement = document.createElement("div");
    editable.setAttribute("contenteditable", "true");
    document.body.appendChild(input);
    document.body.appendChild(textarea);
    document.body.appendChild(editable);

    for (const target of [input, textarea, editable]) {
      expect(
        getDashboardHistoryShortcutAction(
          makeShortcutKeyEvent({
            key: "Backspace",
            metaKey: false,
            ctrlKey: false,
            shiftKey: false,
            altKey: false,
            target,
          }),
        ),
      ).toBeNull();

      expect(
        getDashboardHistoryShortcutAction(
          makeShortcutKeyEvent({
            key: "d",
            metaKey: true,
            ctrlKey: false,
            shiftKey: false,
            altKey: false,
            target,
          }),
        ),
      ).toBeNull();
    }

    // Open modal dialog blocks Delete/Backspace and Cmd+D.
    const dialog: HTMLDivElement = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    dialog.setAttribute("aria-modal", "true");
    document.body.appendChild(dialog);

    expect(
      getDashboardHistoryShortcutAction(
        makeShortcutKeyEvent({
          key: "Delete",
          metaKey: false,
          ctrlKey: false,
          shiftKey: false,
          altKey: false,
          target: document.body,
        }),
      ),
    ).toBeNull();

    expect(
      getDashboardHistoryShortcutAction(
        makeShortcutKeyEvent({
          key: "d",
          metaKey: true,
          ctrlKey: false,
          shiftKey: false,
          altKey: false,
          target: document.body,
        }),
      ),
    ).toBeNull();

    // Modified Delete/Backspace is also ignored.
    dialog.remove();
    expect(
      getDashboardHistoryShortcutAction(
        makeShortcutKeyEvent({
          key: "Backspace",
          metaKey: true,
          ctrlKey: false,
          shiftKey: false,
          altKey: false,
          target: document.body,
        }),
      ),
    ).toBeNull();

    input.remove();
    textarea.remove();
    editable.remove();
  });

  test("returns platform-appropriate save and duplicate shortcut labels", () => {
    const spy: SpyInstance<typeof PlatformUtil.isApplePlatform> = jest.spyOn(
      PlatformUtil,
      "isApplePlatform",
    );

    spy.mockReturnValue(true);
    expect(getDashboardHistoryShortcutLabels()).toEqual({
      undo: "⌘Z",
      redo: "⇧⌘Z",
      save: "⌘S",
      duplicate: "⌘D",
      saveAriaKeyShortcut: "Meta+S",
    });

    spy.mockReturnValue(false);
    expect(getDashboardHistoryShortcutLabels()).toEqual({
      undo: "Ctrl+Z",
      redo: "Ctrl+Shift+Z",
      save: "Ctrl+S",
      duplicate: "Ctrl+D",
      saveAriaKeyShortcut: "Control+S",
    });
  });
});

describe("DashboardBaseComponent drag-bar Duplicate and Delete quick actions", () => {
  test("renders Duplicate and Delete buttons beside Edit in edit mode and stops drag propagation", () => {
    const onSelect: Mock = jest.fn();
    const onEdit: Mock = jest.fn();
    const onDuplicate: Mock = jest.fn();
    const onDelete: Mock = jest.fn();
    const onParentPointerDown: Mock = jest.fn();

    const widget: ReturnType<
      typeof DashboardTextComponentUtil.getDefaultComponent
    > = makeTextWidget(
      "11111111-1111-4111-8111-111111111111",
      "Latency overview",
    );
    const config: DashboardViewConfig = makeConfig([widget]);

    render(
      <div onPointerDown={onParentPointerDown}>
        <DashboardBaseComponentElement
          key={widget.componentId.toString()}
          componentId={widget.componentId}
          dashboardViewConfig={config}
          isEditMode={true}
          isSelected={true}
          onComponentUpdate={() => {}}
          totalCurrentDashboardWidthInPx={1200}
          dashboardCanvasTopInPx={0}
          dashboardCanvasLeftInPx={0}
          dashboardCanvasWidthInPx={1200}
          dashboardCanvasHeightInPx={800}
          metricTypes={[]}
          dndActiveMode={null}
          isAnyGestureActive={false}
          onMovePointerDown={() => {}}
          onResizePointerDown={() => {}}
          onClick={onSelect}
          onEditWidgetClick={onEdit}
          onDuplicateWidgetClick={onDuplicate}
          onDeleteWidgetClick={onDelete}
          dashboardStartAndEndDate={RANGE}
          dashboardComponentWidthInPx={400}
          dashboardComponentHeightInPx={200}
          refreshTick={0}
        />
      </div>,
    );

    const duplicateBtn: HTMLElement = screen.getByTestId(
      WIDGET_DUPLICATE_BUTTON_TEST_ID,
    );
    const deleteBtn: HTMLElement = screen.getByTestId(
      WIDGET_DELETE_BUTTON_TEST_ID,
    );
    const editBtn: HTMLElement = screen.getByTestId(WIDGET_EDIT_BUTTON_TEST_ID);

    expect(duplicateBtn).toHaveAttribute("aria-label", "Duplicate widget");
    expect(deleteBtn).toHaveAttribute("aria-label", "Delete widget");
    expect(editBtn).toHaveAttribute("aria-label", "Edit widget");

    fireEvent.pointerDown(duplicateBtn);
    fireEvent.click(duplicateBtn);
    expect(onDuplicate).toHaveBeenCalledTimes(1);
    expect(onParentPointerDown).not.toHaveBeenCalled();
    expect(onSelect).not.toHaveBeenCalled();

    fireEvent.pointerDown(deleteBtn);
    fireEvent.click(deleteBtn);
    expect(onDelete).toHaveBeenCalledTimes(1);
    expect(onParentPointerDown).not.toHaveBeenCalled();
    expect(onSelect).not.toHaveBeenCalled();
  });

  test("hides quick-action buttons in view mode", () => {
    const widget: ReturnType<
      typeof DashboardTextComponentUtil.getDefaultComponent
    > = makeTextWidget(
      "11111111-1111-4111-8111-111111111111",
      "Latency overview",
    );
    const config: DashboardViewConfig = makeConfig([widget]);

    render(
      <DashboardBaseComponentElement
        key={widget.componentId.toString()}
        componentId={widget.componentId}
        dashboardViewConfig={config}
        isEditMode={false}
        isSelected={false}
        onComponentUpdate={() => {}}
        totalCurrentDashboardWidthInPx={1200}
        dashboardCanvasTopInPx={0}
        dashboardCanvasLeftInPx={0}
        dashboardCanvasWidthInPx={1200}
        dashboardCanvasHeightInPx={800}
        metricTypes={[]}
        dndActiveMode={null}
        isAnyGestureActive={false}
        onMovePointerDown={() => {}}
        onResizePointerDown={() => {}}
        onClick={() => {}}
        onDuplicateWidgetClick={() => {}}
        onDeleteWidgetClick={() => {}}
        dashboardStartAndEndDate={RANGE}
        dashboardComponentWidthInPx={400}
        dashboardComponentHeightInPx={200}
        refreshTick={0}
      />,
    );

    expect(
      screen.queryByTestId(WIDGET_DUPLICATE_BUTTON_TEST_ID),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId(WIDGET_DELETE_BUTTON_TEST_ID),
    ).not.toBeInTheDocument();
  });
});

describe("AddWidgetModal miniature SVG visual previews", () => {
  test("renders theme-safe decorative SVG previews on core visualization cards", () => {
    render(
      <AddWidgetModal onAddComponentClick={() => {}} onClose={() => {}} />,
    );

    const expectedKinds: Array<[DashboardComponentType, string]> = [
      [DashboardComponentType.Chart, "line"],
      [DashboardComponentType.LogChart, "bar"],
      [DashboardComponentType.Gauge, "gauge"],
      [DashboardComponentType.Value, "kpi"],
      [DashboardComponentType.LogStream, "logs"],
      [DashboardComponentType.TraceList, "trace"],
      [DashboardComponentType.Table, "table"],
    ];

    for (const [type, kind] of expectedKinds) {
      const preview: HTMLElement = screen.getByTestId(`widget-preview-${type}`);
      expect(preview).toHaveAttribute("data-preview-kind", kind);
      expect(preview).toHaveAttribute("aria-hidden", "true");
      expect(preview.querySelector("svg")).toBeInTheDocument();
    }
  });
});

describe("BlankCanvas starter presets and Start from a template", () => {
  test("renders 5 one-click starter cards and Start from a template for editors", () => {
    const onQuickAddWidget: Mock = jest.fn();
    const onStartFromTemplateClick: Mock = jest.fn();

    render(
      <BlankCanvasElement
        isEditMode={false}
        onAddWidgetClick={() => {}}
        starterWidgets={
          <BlankCanvasStarterWidgets onQuickAddWidget={onQuickAddWidget} />
        }
        onStartFromTemplateClick={onStartFromTemplateClick}
      />,
    );

    expect(BLANK_CANVAS_STARTER_PRESETS).toHaveLength(5);

    const templateBtn: HTMLElement = screen.getByRole("button", {
      name: "Start from a template",
    });
    fireEvent.click(templateBtn);
    expect(onStartFromTemplateClick).toHaveBeenCalledTimes(1);

    for (const preset of BLANK_CANVAS_STARTER_PRESETS) {
      const card: HTMLElement = screen.getByTestId(
        `dashboard-blank-canvas-starter-${preset.componentType}`,
      );
      expect(card).toBeInTheDocument();
    }

    fireEvent.click(
      screen.getByTestId(
        `dashboard-blank-canvas-starter-${DashboardComponentType.Chart}`,
      ),
    );
    expect(onQuickAddWidget).toHaveBeenCalledWith(DashboardComponentType.Chart);
  });

  test("renders no starter cards or template button for read-only viewers", () => {
    render(<BlankCanvasElement isEditMode={false} />);

    expect(screen.queryByRole("button")).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("dashboard-blank-canvas-starters"),
    ).not.toBeInTheDocument();
  });
});

describe("DashboardToolbar inline time range, manual refresh & CountdownCircle", () => {
  test("renders inline TimeRangePickerDropdown with step buttons, Refresh now button, and Save shortcut hint", () => {
    const onRefreshClick: Mock = jest.fn();
    const config: DashboardViewConfig = makeConfig([
      makeTextWidget("22222222-2222-4222-8222-222222222222", "Status"),
    ]);

    const { rerender } = render(
      <DashboardToolbar
        dashboardMode={DashboardMode.View}
        dashboardName="API Overview"
        dashboardViewConfig={config}
        isSaving={false}
        canEditDashboard={true}
        startAndEndDate={RANGE}
        onStartAndEndDateChange={() => {}}
        defaultTimeRange={TimeRange.PAST_ONE_DAY}
        isOnDefaultTimeRange={false}
        onDefaultTimeRangeSelect={() => {}}
        autoRefreshInterval={AutoRefreshInterval.OFF}
        onAutoRefreshIntervalChange={() => {}}
        onRefreshClick={onRefreshClick}
        onEditClick={() => {}}
        onSaveClick={() => {}}
        onCancelEditClick={() => {}}
        onFullScreenClick={() => {}}
        onAddComponentClick={() => {}}
      />,
    );

    // Inline picker + step buttons are present.
    expect(
      screen.getByTestId("dashboard-time-range-button"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("dashboard-time-range-step-backward"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("dashboard-time-range-step-forward"),
    ).toBeInTheDocument();

    // Manual Refresh now button sits beside Auto-refresh and invokes onRefreshClick.
    const refreshBtn: HTMLElement = screen.getByTestId(
      DASHBOARD_REFRESH_NOW_BUTTON_TEST_ID,
    );
    expect(refreshBtn).toHaveAttribute("aria-label", "Refresh now");
    fireEvent.click(refreshBtn);
    expect(onRefreshClick).toHaveBeenCalledTimes(1);

    // In Edit mode with unsaved changes, Save Changes shows visual shortcut hint cleanly.
    rerender(
      <DashboardToolbar
        dashboardMode={DashboardMode.Edit}
        dashboardName="API Overview"
        dashboardViewConfig={config}
        isSaving={false}
        hasUnsavedChanges={true}
        canEditDashboard={true}
        startAndEndDate={RANGE}
        onStartAndEndDateChange={() => {}}
        autoRefreshInterval={AutoRefreshInterval.OFF}
        onAutoRefreshIntervalChange={() => {}}
        onRefreshClick={onRefreshClick}
        onEditClick={() => {}}
        onSaveClick={() => {}}
        onCancelEditClick={() => {}}
        onFullScreenClick={() => {}}
        onAddComponentClick={() => {}}
      />,
    );

    const saveBtn: HTMLElement = screen.getByRole("button", {
      name: "Save Changes",
    });
    expect(saveBtn).toHaveAttribute("aria-keyshortcuts");
    expect(saveBtn.querySelector("[data-shortcut-hint]")).toBeInTheDocument();
  });

  test("formatCountdownRemaining writes compact minutes above 60s and seconds at or below 60s", () => {
    const translator: Translator = createTranslator(
      undefined,
      DEFAULT_LANGUAGE,
    );

    expect(formatCountdownRemaining(900, translator)).toBe("15m");
    expect(formatCountdownRemaining(899, translator)).toBe("14m");
    expect(formatCountdownRemaining(300, translator)).toBe("5m");
    expect(formatCountdownRemaining(61, translator)).toBe("1m");
    expect(formatCountdownRemaining(60, translator)).toBe("60s");
    expect(formatCountdownRemaining(45, translator)).toBe("45s");
    expect(formatCountdownRemaining(1, translator)).toBe("1s");
  });

  test("CountdownCircle uses a visibility-aware 1s tick with zero requestAnimationFrame calls", () => {
    jest.useFakeTimers();
    const rafSpy: SpyInstance<typeof window.requestAnimationFrame> = jest.spyOn(
      window,
      "requestAnimationFrame",
    );

    let visibility: DocumentVisibilityState = "visible";
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      get: () => {
        return visibility;
      },
    });

    render(
      <CountdownCircle
        durationMs={15 * 60 * 1000}
        size={18}
        strokeWidth={2}
        label="15m"
        isRefreshing={false}
      />,
    );

    const countdown: HTMLElement = screen.getByTestId(
      "dashboard-auto-refresh-countdown",
    );
    expect(countdown).toHaveTextContent("15m");
    expect(rafSpy).not.toHaveBeenCalled();

    // Advance 1s: drops to 14m (899s -> 14m) instead of 3-digit "899".
    act(() => {
      jest.advanceTimersByTime(1000);
    });
    expect(countdown).toHaveTextContent("14m");
    expect(rafSpy).not.toHaveBeenCalled();

    // Hide the tab: countdown pauses and does not keep ticking while hidden.
    visibility = "hidden";
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
      jest.advanceTimersByTime(120_000);
    });
    expect(countdown).toHaveTextContent("14m");

    // Restore visibility descriptor.
    visibility = "visible";
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
  });
});

describe("DashboardViewer end-to-end edit velocity & empty board flows", () => {
  /*
   * jsdom lays nothing out: every widget would be 0px wide, and one that
   * narrow has no room on its bar for Delete and Duplicate (issue #22008).
   * The board of a laptop, beside the side menu.
   */
  beforeEach(() => {
    jest.spyOn(Element.prototype, "clientWidth", "get").mockReturnValue(947);
  });

  function setupMockDashboard(config: DashboardViewConfig): void {
    mockGetItem.mockReset();
    mockUpdateById.mockReset();
    mockGetItem.mockResolvedValue({
      name: "Service Health",
      description: "Core KPIs",
      dashboardViewConfig: config as unknown as JSONObject,
      updatedAt: new Date("2026-06-01T10:00:00.000Z"),
    });
    mockUpdateById.mockResolvedValue({
      data: {
        updatedAt: new Date("2026-06-01T10:05:00.000Z"),
      },
    });
  }

  test("clicking a starter widget card on an empty board adds it in edit mode and opens settings", async () => {
    setupMockDashboard(makeConfig([]));

    render(<DashboardViewer dashboardId={new ObjectID(DASHBOARD_ID)} />);

    const starterCard: HTMLElement = await screen.findByTestId(
      `dashboard-blank-canvas-starter-${DashboardComponentType.Value}`,
    );

    fireEvent.click(starterCard);

    // Enters edit mode with Save Changes visible and settings dialog open.
    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: "Save Changes" }),
      ).toBeInTheDocument();
    });

    expect(await screen.findByRole("dialog")).toBeInTheDocument();
  });

  test("Start from a template on an empty board populates the canvas in place in edit mode", async () => {
    setupMockDashboard(makeConfig([]));

    render(<DashboardViewer dashboardId={new ObjectID(DASHBOARD_ID)} />);

    const startTemplateBtn: HTMLElement = await screen.findByRole("button", {
      name: "Start from a template",
    });

    fireEvent.click(startTemplateBtn);

    const dialog: HTMLElement = await screen.findByRole("dialog");
    expect(
      within(dialog).getByText("Start from a template"),
    ).toBeInTheDocument();

    // Pick the first template option in the listbox, then click "Use this template".
    const templateOptions: Array<HTMLElement> =
      within(dialog).getAllByRole("option");
    expect(templateOptions.length).toBeGreaterThan(0);
    fireEvent.click(templateOptions[0]!);

    const useTemplateBtn: HTMLElement = await within(dialog).findByRole(
      "button",
      {
        name: "Use this template",
      },
    );
    fireEvent.click(useTemplateBtn);

    // Modal closes, board enters edit mode with Save Changes and widgets from the template.
    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: "Save Changes" }),
      ).toBeInTheDocument();
    });
    expect(
      screen.queryByTestId("dashboard-blank-canvas-starters"),
    ).not.toBeInTheDocument();
  });

  test("inline Delete is immediately undoable via Cmd+Z, Cmd+D duplicates, and Cmd+S saves", async () => {
    const widget: ReturnType<
      typeof DashboardTextComponentUtil.getDefaultComponent
    > = makeTextWidget("33333333-3333-4333-8333-333333333333", "Checkout SLO");
    setupMockDashboard(makeConfig([widget]));

    render(<DashboardViewer dashboardId={new ObjectID(DASHBOARD_ID)} />);

    await screen.findByText("Checkout SLO");

    // Read, a widget has no bar.
    expect(screen.queryByTestId(WIDGET_DRAG_BAR_TEST_ID)).toBeNull();

    // Enter Edit mode.
    fireEvent.click(screen.getByTestId("dashboard-edit-button"));
    await screen.findByRole("button", { name: "Save Changes" });

    // The page hands its board the catalog's names: the bar says what the widget is.
    expect(screen.getByTestId(WIDGET_DRAG_BAR_TEST_ID)).toHaveTextContent(
      /^Text$/,
    );

    // Inline Delete removes widget immediately with NO confirmation dialog.
    fireEvent.click(screen.getByTestId(WIDGET_DELETE_BUTTON_TEST_ID));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(screen.queryByText("Checkout SLO")).not.toBeInTheDocument();

    // Cmd+Z restores the deleted widget immediately.
    fireEvent.keyDown(window, { key: "z", metaKey: true });
    await screen.findByText("Checkout SLO");

    // Inline Duplicate creates a second copy immediately.
    fireEvent.click(screen.getByTestId(WIDGET_DUPLICATE_BUTTON_TEST_ID));
    expect(screen.getAllByText("Checkout SLO")).toHaveLength(2);

    // Cmd+D duplicates the currently selected widget and prevents browser bookmark default.
    const dupEvent: KeyboardEvent = new KeyboardEvent("keydown", {
      key: "d",
      metaKey: true,
      bubbles: true,
      cancelable: true,
    });
    act(() => {
      window.dispatchEvent(dupEvent);
    });
    expect(dupEvent.defaultPrevented).toBe(true);
    expect(screen.getAllByText("Checkout SLO")).toHaveLength(3);

    // Delete key deletes the currently selected widget (no modal open).
    fireEvent.keyDown(window, { key: "Delete" });
    expect(screen.getAllByText("Checkout SLO")).toHaveLength(2);

    // Cmd+S triggers save when unsaved changes exist.
    const saveEvent: KeyboardEvent = new KeyboardEvent("keydown", {
      key: "s",
      metaKey: true,
      bubbles: true,
      cancelable: true,
    });
    act(() => {
      window.dispatchEvent(saveEvent);
    });
    expect(saveEvent.defaultPrevented).toBe(true);

    await waitFor(() => {
      expect(mockUpdateById).toHaveBeenCalledTimes(1);
    });
  });
});
