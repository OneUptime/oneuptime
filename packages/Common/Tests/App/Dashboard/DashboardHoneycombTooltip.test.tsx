import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock, SpyInstance } from "jest-mock";
import fs from "fs";
import path from "path";
import React, { ReactElement } from "react";
import {
  act,
  cleanup,
  fireEvent,
  render,
  RenderResult,
  waitFor,
  within,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import DashboardMonitorListComponentElement, {
  ComponentProps as MonitorListProps,
  getMonitorListHoneycombLegend,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardMonitorListComponent";
import DashboardResourceHoneycomb, {
  getHoneycombTooltipContainer,
  HONEYCOMB_FOCUS_RING,
  HONEYCOMB_FOCUS_RING_TEST_ID,
  HONEYCOMB_LEGEND_ITEM_TEST_ID,
  HONEYCOMB_LEGEND_TEST_ID,
  HONEYCOMB_ROW_BREAK_TEST_ID,
  HONEYCOMB_TILE_TEST_ID,
  HONEYCOMB_TOOLTIP_TEST_ID,
  HoneycombLegendItem,
  HoneycombTile,
  getHoneycombFocusRingPoints,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardResourceHoneycomb";
import { getGlobalTranslator } from "../../../UI/Utils/TranslateTemplate";
import { DashboardBaseComponentProps } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardBaseComponent";
import { setPublicDashboardContext } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Utils/PublicDashboardContext";
import { AppLinkAsTextContext } from "../../../../App/FeatureSet/Dashboard/src/Components/AppLink/AppLinkAsText";
import Route from "../../../Types/API/Route";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import { Gray500 } from "../../../Types/BrandColors";
import Color from "../../../Types/Color";
import DashboardViewConfig from "../../../Types/Dashboard/DashboardViewConfig";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import TimeRange from "../../../Types/Time/TimeRange";
import DashboardMonitorListComponentUtil from "../../../Utils/Dashboard/Components/DashboardMonitorListComponent";
import { escapeRegExp } from "../../../Utils/RegExpEscape";
import {
  DASHBOARD_LANGUAGES,
  isWordedInDashboardLocale,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";
import { LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME } from "../../../UI/Utils/LineDirection";

/*
 * A HONEYCOMB TILE'S TOOLTIP, ON A DASHBOARD (issue #6966).
 *
 * A list widget drawn as a honeycomb says what a tile is only in the tooltip
 * under the pointer: its name, its status and its details. Since #6953 a
 * monitor whose monitoring is off is a gray tile, and the Monitor List's
 * honeycomb has no legend, so the tooltip is the only place that says gray
 * means Disabled.
 *
 * The tooltip is position:fixed, at the tile's viewport coordinates. Every
 * widget's card on a board is overflow-hidden and transformed
 * (DashboardBaseComponent: scale(1) when still), and a transform makes the
 * card the containing block of a fixed descendant - so a tooltip drawn
 * inside the card was placed against the card and cut off by it: nobody
 * saw it. It is drawn outside the card: on the page's body, or on the
 * full-screen element while the board is in full screen (the browser then
 * draws nothing outside that element).
 *
 * Drawn here through the real Monitor List widget, in a card shaped like the
 * board's, with ModelAPI stubbed to hand over the monitors. jsdom has no
 * layout, so what is held is where the tooltip is in the document - the
 * thing the browser's clipping follows - and what it says.
 */

type ListRequest = {
  query: JSONObject;
  limit: number;
  skip: number;
  select: JSONObject;
  sort: JSONObject;
};

type ListResponse = { data: Array<Monitor>; count: number };

const listMock: Mock<(request: ListRequest) => Promise<ListResponse>> =
  jest.fn<(request: ListRequest) => Promise<ListResponse>>();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (request: ListRequest) => {
        return listMock(request);
      },
    },
  };
});

const PROJECT_ID: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return PROJECT_ID;
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      getFriendlyErrorMessage: (error: Error) => {
        return error.message;
      },
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AppLink/AppLink",
  () => {
    return {
      __esModule: true,
      default: (props: { children: React.ReactNode }) => {
        return <span>{props.children}</span>;
      },
    };
  },
);

jest.mock("../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap", () => {
  return {
    __esModule: true,
    default: {},
    RouteUtil: {
      populateRouteParams: () => {
        return {
          toString: () => {
            return "/dashboard/monitors/view";
          },
        };
      },
    },
  };
});

const RED: string = "#ef4444";
const GREEN: string = "#10b981";

// A widget that draws through one of the two list bases.
const LIST_BASE_PATTERN: RegExp = /<Dashboard(Model)?ResourceListBase\b/;

// A fixed layer, drawn by a class name or by a style.
const FIXED_CLASS_PATTERN: RegExp = /className=["{`][^"}`]*\bfixed\b/;
const FIXED_STYLE_PATTERN: RegExp = /position:\s*["']fixed["']/;

const dashboardViewConfig: DashboardViewConfig = {
  _type: ObjectType.DashboardViewConfig,
  components: [],
  heightInDashboardUnits: 12,
};

function honeycombProps(): MonitorListProps {
  const component: MonitorListProps["component"] =
    DashboardMonitorListComponentUtil.getDefaultComponent();
  component.arguments = {
    title: "Monitors",
    maxRows: 25,
    viewMode: "honeycomb",
  } as MonitorListProps["component"]["arguments"];

  const base: Omit<DashboardBaseComponentProps, "componentId"> & {
    componentId: ObjectID;
  } = {
    componentId: component.componentId,
    key: component.componentId.toString(),
    isEditMode: false,
    isSelected: false,
    onComponentUpdate: () => {},
    totalCurrentDashboardWidthInPx: 1280,
    dashboardCanvasTopInPx: 0,
    dashboardCanvasLeftInPx: 0,
    dashboardCanvasWidthInPx: 1280,
    dashboardCanvasHeightInPx: 800,
    dashboardComponentHeightInPx: 320,
    dashboardComponentWidthInPx: 480,
    dashboardViewConfig,
    dashboardStartAndEndDate: { range: TimeRange.PAST_ONE_HOUR },
    metricTypes: [],
    refreshTick: 0,
    variables: [],
    dashboardId: "d0000000-0000-4000-8000-000000000066",
  };

  return { ...base, component };
}

function monitor(data: {
  name: string;
  status: string;
  color: string;
  monitorType: MonitorType;
  disableActiveMonitoring: boolean;
  priority?: number | undefined;
}): Monitor {
  const value: Monitor = new Monitor();
  value._id = ObjectID.generate().toString();
  value.name = data.name;
  value.monitorType = data.monitorType;
  value.disableActiveMonitoring = data.disableActiveMonitoring;

  const status: MonitorStatus = new MonitorStatus();
  status.name = data.status;
  status.color = Color.fromString(data.color);
  if (data.priority !== undefined) {
    status.priority = data.priority;
  }
  value.currentMonitorStatus = status;

  return value;
}

/*
 * The board from the issue: an Offline monitor whose monitoring is turned
 * off - a gray tile - beside two that are checked.
 */
const MONITORS: Array<Monitor> = [
  monitor({
    name: "checkout",
    status: "Offline",
    color: RED,
    monitorType: MonitorType.Website,
    disableActiveMonitoring: true,
  }),
  monitor({
    name: "search",
    status: "Offline",
    color: RED,
    monitorType: MonitorType.Ping,
    disableActiveMonitoring: false,
  }),
  monitor({
    name: "api",
    status: "Operational",
    color: GREEN,
    monitorType: MonitorType.API,
    disableActiveMonitoring: false,
  }),
];

const CARD_TEST_ID: string = "widget-card";

/*
 * A widget's card as the board draws it (DashboardBaseComponent): it clips
 * what overflows it, and it is transformed - scale(1) when still - which
 * makes it the containing block of a fixed descendant.
 */
function InCard(props: { children: React.ReactNode }): ReactElement {
  return (
    <div
      data-testid={CARD_TEST_ID}
      className="overflow-hidden"
      style={{ transform: "scale(1)", overflow: "hidden" }}
    >
      {props.children}
    </div>
  );
}

function card(): HTMLElement {
  return document.querySelector(
    `[data-testid="${CARD_TEST_ID}"]`,
  ) as HTMLElement;
}

function tiles(): Array<HTMLElement> {
  return Array.from(
    document.querySelectorAll<HTMLElement>(
      `[data-testid="${HONEYCOMB_TILE_TEST_ID}"]`,
    ),
  );
}

// The legend under the tiles, as it reads: each entry's words and dot.
function legendEntries(): Array<{ label: string; color: string }> {
  return Array.from(
    document.querySelectorAll<HTMLElement>(
      `[data-testid="${HONEYCOMB_LEGEND_ITEM_TEST_ID}"]`,
    ),
  ).map((entry: HTMLElement): { label: string; color: string } => {
    const dot: HTMLElement = entry.querySelector("span") as HTMLElement;

    return {
      label: (entry.textContent || "").trim(),
      color: dot.style.backgroundColor,
    };
  });
}

function openTooltips(): Array<HTMLElement> {
  return Array.from(
    document.querySelectorAll<HTMLElement>(
      `[data-testid="${HONEYCOMB_TOOLTIP_TEST_ID}"]`,
    ),
  );
}

function openTooltip(): HTMLElement {
  const tooltips: Array<HTMLElement> = openTooltips();
  expect(tooltips).toHaveLength(1);
  return tooltips[0]!;
}

// The value beside a label in the tooltip's rows ("Status", "Type").
function valueBeside(tooltip: HTMLElement, label: string): string {
  const labelElement: HTMLElement = within(tooltip).getByText(label);
  return labelElement.nextElementSibling?.textContent || "";
}

// The [x, y] corners an SVG points attribute lists.
function pointsOf(points: string): Array<[number, number]> {
  return points
    .trim()
    .split(/\s+/)
    .map((pair: string): [number, number] => {
      const [x, y] = pair.split(",");
      return [Number(x), Number(y)];
    });
}

// How far a point is from the line through two others.
function distanceToLine(
  point: [number, number],
  from: [number, number],
  to: [number, number],
): number {
  const dx: number = to[0] - from[0];
  const dy: number = to[1] - from[1];
  const cross: number = dx * (point[1] - from[1]) - dy * (point[0] - from[0]);
  return Math.abs(cross) / Math.hypot(dx, dy);
}

function toRgb(hex: string): string {
  const value: number = parseInt(hex.slice(1), 16);
  return `rgb(${(value >> 16) & 255}, ${(value >> 8) & 255}, ${value & 255})`;
}

async function drawBoard(wrap?: (node: ReactElement) => ReactElement): Promise<{
  rendered: RenderResult;
}> {
  const widget: ReactElement = (
    <InCard>
      <DashboardMonitorListComponentElement {...honeycombProps()} />
    </InCard>
  );

  const rendered: RenderResult = render(wrap ? wrap(widget) : widget);

  await waitFor(() => {
    expect(tiles()).toHaveLength(MONITORS.length);
  });

  return { rendered };
}

// The honeycomb watches its width; jsdom has no layout to report.
class StillResizeObserver {
  public observe(): void {
    return;
  }

  public unobserve(): void {
    return;
  }

  public disconnect(): void {
    return;
  }
}

let originalResizeObserver: PropertyDescriptor | undefined;
let fullscreenElement: Element | null = null;

/*
 * jsdom has no Fullscreen API: document.fullscreenElement is what the
 * browser reports while an element is in full screen, so the test sets it.
 */
function enterFullscreen(element: Element): void {
  fullscreenElement = element;
  act(() => {
    document.dispatchEvent(new Event("fullscreenchange"));
  });
}

function leaveFullscreen(): void {
  fullscreenElement = null;
  act(() => {
    document.dispatchEvent(new Event("fullscreenchange"));
  });
}

beforeEach(() => {
  listMock.mockReset();
  listMock.mockResolvedValue({ data: MONITORS, count: MONITORS.length });
  window.localStorage.clear();
  setPublicDashboardContext(null);

  originalResizeObserver = Object.getOwnPropertyDescriptor(
    window,
    "ResizeObserver",
  );
  Object.defineProperty(window, "ResizeObserver", {
    configurable: true,
    writable: true,
    value: StillResizeObserver,
  });

  fullscreenElement = null;
  Object.defineProperty(document, "fullscreenElement", {
    configurable: true,
    get: (): Element | null => {
      return fullscreenElement;
    },
  });
});

afterEach(() => {
  cleanup();
  window.localStorage.clear();
  setPublicDashboardContext(null);

  if (originalResizeObserver) {
    Object.defineProperty(window, "ResizeObserver", originalResizeObserver);
  } else {
    delete (window as unknown as { ResizeObserver?: unknown }).ResizeObserver;
  }

  fullscreenElement = null;
  delete (document as unknown as { fullscreenElement?: unknown })
    .fullscreenElement;

  // A full-screen element a test appended by hand.
  document.body.innerHTML = "";
});

describe("the tooltip is drawn outside the widget's card", () => {
  test("pointing at the gray tile draws its tooltip on the page's body, not in the card that would cut it off", async () => {
    await drawBoard();

    // The monitor whose monitoring is off: the gray tile, first in list order.
    expect(tiles()[0]!.style.backgroundColor).toBe(toRgb(Gray500.toString()));
    expect(openTooltips()).toHaveLength(0);

    fireEvent.mouseEnter(tiles()[0]!);

    const tooltip: HTMLElement = openTooltip();
    expect(tooltip.parentElement).toBe(document.body);
    expect(card().contains(tooltip)).toBe(false);
    // Still a layer nothing under the pointer reaches, over the widgets.
    expect(tooltip).toHaveClass("fixed", "z-50", "pointer-events-none");
    expect(tooltip).toHaveAttribute("role", "tooltip");
  });

  test("it says what the gray tile is: its name, Disabled, its details and that it opens", async () => {
    await drawBoard();

    fireEvent.mouseEnter(tiles()[0]!);

    const tooltip: HTMLElement = openTooltip();
    expect(within(tooltip).getByText("checkout")).toBeInTheDocument();
    expect(valueBeside(tooltip, "Status")).toBe("Disabled");
    expect(valueBeside(tooltip, "Type")).toBe(MonitorType.Website);
    expect(within(tooltip).getByText("Click to open")).toBeInTheDocument();
    // The status its last check left is not what it says.
    expect(tooltip).not.toHaveTextContent("Offline");
    // Its dot is the tile's gray.
    expect(
      (tooltip.querySelector("span.rounded-full") as HTMLElement).style
        .backgroundColor,
    ).toBe(toRgb(Gray500.toString()));
  });

  test("a checked monitor's tile says its own status, beside the gray one", async () => {
    await drawBoard();

    fireEvent.mouseEnter(tiles()[1]!);
    let tooltip: HTMLElement = openTooltip();
    expect(within(tooltip).getByText("search")).toBeInTheDocument();
    expect(valueBeside(tooltip, "Status")).toBe("Offline");
    expect(valueBeside(tooltip, "Type")).toBe(MonitorType.Ping);
    fireEvent.mouseLeave(tiles()[1]!);

    fireEvent.mouseEnter(tiles()[2]!);
    tooltip = openTooltip();
    expect(within(tooltip).getByText("api")).toBeInTheDocument();
    expect(valueBeside(tooltip, "Status")).toBe("Operational");
    expect(valueBeside(tooltip, "Type")).toBe(MonitorType.API);
    expect(tooltip.parentElement).toBe(document.body);
  });

  test("one tooltip at a time, gone when the pointer leaves the tile", async () => {
    await drawBoard();

    fireEvent.mouseEnter(tiles()[0]!);
    fireEvent.mouseLeave(tiles()[0]!);
    expect(openTooltips()).toHaveLength(0);

    fireEvent.mouseEnter(tiles()[1]!);
    fireEvent.mouseEnter(tiles()[2]!);
    expect(openTooltips()).toHaveLength(1);
    expect(within(openTooltip()).getByText("api")).toBeInTheDocument();
  });

  test("taking the widget off the board takes its open tooltip with it", async () => {
    const { rendered } = await drawBoard();

    fireEvent.mouseEnter(tiles()[0]!);
    expect(openTooltips()).toHaveLength(1);

    rendered.unmount();

    expect(openTooltips()).toHaveLength(0);
  });

  /*
   * Viewport coordinates are what the tooltip is placed by, and they hold
   * only outside a transformed card: the tile's place in the window, the
   * tooltip centred over it, kept inside the window, and under the tile
   * when there is no room above it.
   */
  test.each([
    {
      where: "in the middle of the window",
      rect: { left: 600, top: 300, width: 40, height: 46 },
      expected: { left: 500, top: 292, isAbove: true },
    },
    {
      where: "at the window's right edge",
      rect: { left: 1000, top: 300, width: 40, height: 46 },
      // 1024 wide, 240 across, 8 from the edge.
      expected: { left: 776, top: 292, isAbove: true },
    },
    {
      where: "at the window's left edge",
      rect: { left: 0, top: 300, width: 40, height: 46 },
      expected: { left: 8, top: 292, isAbove: true },
    },
    {
      where: "with no room above it",
      rect: { left: 600, top: 40, width: 40, height: 46 },
      // Below the tile: 40 + 46 + 8.
      expected: { left: 500, top: 94, isAbove: false },
    },
  ])(
    "a tile $where: the tooltip sits where the tile is in the window",
    async ({
      rect,
      expected,
    }: {
      rect: { left: number; top: number; width: number; height: number };
      expected: { left: number; top: number; isAbove: boolean };
    }) => {
      await drawBoard();

      const tile: HTMLElement = tiles()[0]!;
      jest.spyOn(tile, "getBoundingClientRect").mockReturnValue({
        ...rect,
        x: rect.left,
        y: rect.top,
        right: rect.left + rect.width,
        bottom: rect.top + rect.height,
        toJSON: (): JSONObject => {
          return {};
        },
      } as DOMRect);

      expect(window.innerWidth).toBe(1024);

      fireEvent.mouseEnter(tile);

      const tooltip: HTMLElement = openTooltip();
      expect(tooltip.style.left).toBe(`${expected.left}px`);
      // Above the tile it hangs from its lower edge, whatever its height becomes.
      expect(tooltip.style.top).toBe(`${expected.top}px`);
      expect(tooltip.style.transform).toBe(
        expected.isAbove ? "translateY(-100%)" : "",
      );
      expect(tooltip.style.width).toBe("240px");
    },
  );
});

describe("while the board is in full screen", () => {
  /*
   * DashboardView puts its canvas in full screen with requestFullscreen,
   * and the browser then draws only that element's subtree: a tooltip on
   * the body would be in the document and drawn nowhere.
   */
  test("the tooltip is drawn on the full-screen element, still outside the card", async () => {
    const canvas: HTMLDivElement = document.createElement("div");
    canvas.setAttribute("data-testid", "dashboard-canvas");
    document.body.appendChild(canvas);

    render(
      <InCard>
        <DashboardMonitorListComponentElement {...honeycombProps()} />
      </InCard>,
      { container: canvas },
    );
    await waitFor(() => {
      expect(tiles()).toHaveLength(MONITORS.length);
    });

    enterFullscreen(canvas);

    fireEvent.mouseEnter(tiles()[0]!);

    const tooltip: HTMLElement = openTooltip();
    expect(tooltip.parentElement).toBe(canvas);
    expect(card().contains(tooltip)).toBe(false);
    expect(valueBeside(tooltip, "Status")).toBe("Disabled");
  });

  test("entering full screen closes an open tooltip; the next one is drawn on the full-screen element", async () => {
    const canvas: HTMLDivElement = document.createElement("div");
    document.body.appendChild(canvas);

    render(
      <InCard>
        <DashboardMonitorListComponentElement {...honeycombProps()} />
      </InCard>,
      { container: canvas },
    );
    await waitFor(() => {
      expect(tiles()).toHaveLength(MONITORS.length);
    });

    fireEvent.mouseEnter(tiles()[0]!);
    expect(openTooltip().parentElement).toBe(document.body);

    enterFullscreen(canvas);

    // The tooltip on the body would not be drawn in full screen: it closed.
    expect(openTooltips()).toHaveLength(0);

    fireEvent.mouseEnter(tiles()[0]!);
    expect(openTooltip().parentElement).toBe(canvas);
  });

  test("leaving full screen closes it too, and the next one is on the body again", async () => {
    const canvas: HTMLDivElement = document.createElement("div");
    document.body.appendChild(canvas);

    render(
      <InCard>
        <DashboardMonitorListComponentElement {...honeycombProps()} />
      </InCard>,
      { container: canvas },
    );
    await waitFor(() => {
      expect(tiles()).toHaveLength(MONITORS.length);
    });

    enterFullscreen(canvas);
    fireEvent.mouseEnter(tiles()[0]!);
    expect(openTooltip().parentElement).toBe(canvas);

    leaveFullscreen();
    expect(openTooltips()).toHaveLength(0);

    fireEvent.mouseEnter(tiles()[0]!);
    expect(openTooltip().parentElement).toBe(document.body);
  });

  test("a honeycomb taken off the board stops listening for full screen", async () => {
    const addSpy: SpyInstance<typeof document.addEventListener> = jest.spyOn(
      document,
      "addEventListener",
    );
    const removeSpy: SpyInstance<typeof document.removeEventListener> =
      jest.spyOn(document, "removeEventListener");

    function fullscreenListeners(
      spy:
        | SpyInstance<typeof document.addEventListener>
        | SpyInstance<typeof document.removeEventListener>,
    ): Array<unknown> {
      return spy.mock.calls
        .filter((call: Array<unknown>): boolean => {
          return call[0] === "fullscreenchange";
        })
        .map((call: Array<unknown>): unknown => {
          return call[1];
        });
    }

    try {
      const { rendered } = await drawBoard();

      // The honeycomb's effects run once its tiles are in the document.
      await waitFor(() => {
        expect(fullscreenListeners(addSpy)).toHaveLength(1);
      });
      expect(fullscreenListeners(removeSpy)).toHaveLength(0);

      rendered.unmount();

      // The very listener it added, and no other.
      expect(fullscreenListeners(removeSpy)).toEqual(
        fullscreenListeners(addSpy),
      );
    } finally {
      addSpy.mockRestore();
      removeSpy.mockRestore();
    }
  });
});

/*
 * A TILE REACHED WITH THE KEYBOARD. A tile that opens a page is a button in
 * the Tab order, and a keyboard reader moving through the tiles got no
 * tooltip - it opened under the pointer only - and no sign of where the
 * focus was: the tile is clipped to its hexagon, which clips any outline
 * drawn on it too. A row of colors said nothing of which monitor was
 * which, nor that gray is Disabled. Now the tooltip opens on focus and
 * describes the tile, a ring is drawn round it, and Escape puts the tooltip
 * away (WCAG 1.4.13), whether the focus or the pointer opened it.
 */
describe("a tile reached with the keyboard", () => {
  function focusRings(): Array<SVGElement> {
    return Array.from(
      document.querySelectorAll<SVGElement>(
        `[data-testid="${HONEYCOMB_FOCUS_RING_TEST_ID}"]`,
      ),
    );
  }

  /*
   * jsdom matches :focus-visible only on an autofocus element, so a tile
   * focused here reads as one a click focused. A browser matches it on a
   * tile reached with Tab, which this says of the tile.
   */
  function focusWithKeyboard(tile: HTMLElement): void {
    jest
      .spyOn(tile, "matches")
      .mockImplementation((selector: string): boolean => {
        return selector === ":focus-visible"
          ? tile === document.activeElement
          : Element.prototype.matches.call(tile, selector);
      });

    act(() => {
      tile.focus();
    });
  }

  function focusWithClick(tile: HTMLElement): void {
    act(() => {
      tile.focus();
    });
  }

  function blur(tile: HTMLElement): void {
    act(() => {
      tile.blur();
    });
  }

  test("Tab to the gray tile opens its tooltip, as pointing at it does; Tab on opens the next one's, and leaving closes it", async () => {
    await drawBoard();

    const gray: HTMLElement = tiles()[0]!;
    focusWithKeyboard(gray);

    expect(document.activeElement).toBe(gray);
    let tooltip: HTMLElement = openTooltip();
    expect(within(tooltip).getByText("checkout")).toBeInTheDocument();
    expect(valueBeside(tooltip, "Status")).toBe("Disabled");
    // Outside the card, as the pointer's is.
    expect(tooltip.parentElement).toBe(document.body);

    focusWithKeyboard(tiles()[1]!);
    tooltip = openTooltip();
    expect(within(tooltip).getByText("search")).toBeInTheDocument();
    expect(valueBeside(tooltip, "Status")).toBe("Offline");

    blur(tiles()[1]!);
    expect(openTooltips()).toHaveLength(0);
  });

  test("a tile that opens a page is a button named for what it stands for, and its open tooltip describes it", async () => {
    await drawBoard();

    const gray: HTMLElement = tiles()[0]!;
    expect(gray).toHaveAttribute("role", "button");
    expect(gray).toHaveAttribute("tabindex", "0");
    expect(gray).toHaveAccessibleName("checkout");
    expect(gray).not.toHaveAttribute("aria-describedby");

    focusWithKeyboard(gray);

    const tooltip: HTMLElement = openTooltip();
    expect(tooltip.id).not.toBe("");
    expect(gray).toHaveAttribute("aria-describedby", tooltip.id);
    expect(document.getElementById(tooltip.id)).toBe(tooltip);
    expect(gray).toHaveAccessibleDescription(/Disabled/);
    // Only the tile it is open for.
    expect(tiles()[1]).not.toHaveAttribute("aria-describedby");

    blur(gray);
    expect(gray).not.toHaveAttribute("aria-describedby");
  });

  test("two honeycombs on a page describe their tiles with tooltips of their own", () => {
    const tile: (id: string, title: string) => HoneycombTile = (
      id: string,
      title: string,
    ): HoneycombTile => {
      return {
        id: id,
        status: "Running",
        color: GREEN,
        route: new Route(`/dashboard/pods/${id}`),
        tooltip: { title: title },
      };
    };

    render(
      <>
        <DashboardResourceHoneycomb tiles={[tile("a", "checkout-api")]} />
        <DashboardResourceHoneycomb tiles={[tile("b", "search-api")]} />
      </>,
    );

    focusWithKeyboard(tiles()[0]!);
    const first: string = openTooltip().id;
    focusWithKeyboard(tiles()[1]!);
    const second: string = openTooltip().id;

    expect(first).not.toBe("");
    expect(second).not.toBe("");
    expect(first).not.toBe(second);
    expect(tiles()[1]).toHaveAccessibleDescription(/search-api/);
  });

  test("a tile that opens nothing is no button: not named as one, not a stop for Tab", () => {
    render(
      <DashboardResourceHoneycomb
        tiles={[
          {
            id: "pod-1",
            status: "Running",
            color: GREEN,
            tooltip: { title: "checkout-api-7d9f8b6c4-x2x9z" },
          },
        ]}
      />,
    );

    const tile: HTMLElement = tiles()[0]!;
    expect(tile).not.toHaveAttribute("role");
    expect(tile).not.toHaveAttribute("tabindex");
    expect(tile).not.toHaveAttribute("aria-label");
    expect(tile).not.toHaveAttribute("aria-describedby");
  });

  test("Escape puts the tooltip away and leaves the focus, and its ring, on the tile", async () => {
    await drawBoard();

    const gray: HTMLElement = tiles()[0]!;
    focusWithKeyboard(gray);
    expect(openTooltips()).toHaveLength(1);

    fireEvent.keyDown(gray, { key: "Escape" });

    expect(openTooltips()).toHaveLength(0);
    expect(document.activeElement).toBe(gray);
    expect(focusRings()).toHaveLength(1);
    expect(gray).not.toHaveAttribute("aria-describedby");

    // Moving on opens the next tile's.
    focusWithKeyboard(tiles()[1]!);
    expect(within(openTooltip()).getByText("search")).toBeInTheDocument();
  });

  test("a pointer that passes over the tile with the focus leaves its tooltip open", async () => {
    await drawBoard();

    const gray: HTMLElement = tiles()[0]!;
    focusWithKeyboard(gray);
    fireEvent.mouseEnter(gray);
    fireEvent.mouseLeave(gray);

    expect(within(openTooltip()).getByText("checkout")).toBeInTheDocument();

    blur(gray);
    expect(openTooltips()).toHaveLength(0);
  });

  test("Escape puts away a tooltip the pointer opened too, other keys leave it, and the next hover opens it again", async () => {
    await drawBoard();

    fireEvent.mouseEnter(tiles()[2]!);
    fireEvent.keyDown(document.body, { key: "Shift" });
    expect(openTooltips()).toHaveLength(1);

    fireEvent.keyDown(document.body, { key: "Escape" });
    expect(openTooltips()).toHaveLength(0);

    fireEvent.mouseLeave(tiles()[2]!);
    fireEvent.mouseEnter(tiles()[2]!);
    expect(within(openTooltip()).getByText("api")).toBeInTheDocument();
  });

  test("only an open tooltip listens for Escape, and it stops when it closes", async () => {
    const addSpy: SpyInstance<typeof document.addEventListener> = jest.spyOn(
      document,
      "addEventListener",
    );
    const removeSpy: SpyInstance<typeof document.removeEventListener> =
      jest.spyOn(document, "removeEventListener");

    function keyListeners(
      spy:
        | SpyInstance<typeof document.addEventListener>
        | SpyInstance<typeof document.removeEventListener>,
    ): Array<unknown> {
      return spy.mock.calls
        .filter((call: Array<unknown>): boolean => {
          return call[0] === "keydown";
        })
        .map((call: Array<unknown>): unknown => {
          return call[1];
        });
    }

    try {
      await drawBoard();
      expect(keyListeners(addSpy)).toHaveLength(0);

      fireEvent.mouseEnter(tiles()[0]!);
      expect(keyListeners(addSpy)).toHaveLength(1);
      // Another tile's tooltip: the same listener goes on listening.
      fireEvent.mouseEnter(tiles()[1]!);
      expect(keyListeners(addSpy)).toHaveLength(1);

      fireEvent.mouseLeave(tiles()[1]!);
      expect(keyListeners(removeSpy)).toEqual(keyListeners(addSpy));
    } finally {
      addSpy.mockRestore();
      removeSpy.mockRestore();
    }
  });

  test("a tile with the keyboard's focus is ringed: a hexagon round it, outside its clip, in the theme's focus color, over the tiles beside it", async () => {
    await drawBoard();

    const gray: HTMLElement = tiles()[0]!;
    const box: HTMLElement = gray.parentElement as HTMLElement;
    expect(focusRings()).toHaveLength(0);
    expect(box.style.position).toBe("");
    expect(box.style.zIndex).toBe("");

    focusWithKeyboard(gray);

    expect(focusRings()).toHaveLength(1);
    const ring: SVGElement = focusRings()[0]!;
    // Beside the tile, not in it: the tile's clip-path would cut it away.
    expect(gray.style.clipPath).toContain("polygon(");
    expect(gray.contains(ring)).toBe(false);
    expect(ring.parentElement).toBe(box);
    expect(ring).toHaveAttribute("aria-hidden", "true");
    expect(ring).toHaveClass("pointer-events-none", "absolute");
    // The theme's focus color, which the dark theme sets lighter.
    const polygon: SVGPolygonElement = ring.querySelector(
      "polygon",
    ) as SVGPolygonElement;
    expect(polygon.style.stroke).toBe("var(--ou-chart-focus-ring, #4f46e5)");
    expect(polygon).toHaveAttribute("fill", "none");
    // Over the tiles beside it while it shows, and placed only then.
    expect(box.style.position).toBe("relative");
    expect(box.style.zIndex).toBe("1");

    blur(gray);

    expect(focusRings()).toHaveLength(0);
    expect(box.style.position).toBe("");
    expect(box.style.zIndex).toBe("");
  });

  /*
   * A resized window, the side menu folding beside the board, or a page
   * Chromium makes 1px wide for a moment to take its screenshot: the tiles
   * are cut into rows anew. A tile in another row used to be drawn again, so
   * the one a keyboard reader was on lost the focus, its ring and its place.
   */
  test("a new width cuts the tiles into rows anew, and leaves the focus and its ring on the tile", () => {
    let report: (width: number) => void = (): void => {
      throw new Error("The honeycomb does not watch its width.");
    };

    Object.defineProperty(window, "ResizeObserver", {
      configurable: true,
      writable: true,
      value: class extends StillResizeObserver {
        public constructor(callback: ResizeObserverCallback) {
          super();
          report = (width: number): void => {
            act(() => {
              callback(
                [{ contentRect: { width } } as ResizeObserverEntry],
                this as unknown as ResizeObserver,
              );
            });
          };
        }
      },
    });

    render(
      <DashboardResourceHoneycomb
        tiles={["a", "b", "c", "d", "e", "f", "g", "h"].map(
          (id: string): HoneycombTile => {
            return {
              id: id,
              status: "Running",
              color: GREEN,
              route: new Route(`/dashboard/pods/${id}`),
              tooltip: { title: `pod-${id}` },
            };
          },
        )}
      />,
    );

    // The tiles of each row, told apart by the line between two.
    const rows: () => Array<string> = (): Array<string> => {
      const found: Array<string> = [""];

      document
        .querySelectorAll<HTMLElement>(
          `[data-testid="${HONEYCOMB_TILE_TEST_ID}"], [data-testid="${HONEYCOMB_ROW_BREAK_TEST_ID}"]`,
        )
        .forEach((element: HTMLElement): void => {
          if (element.dataset["testid"] === HONEYCOMB_ROW_BREAK_TEST_ID) {
            found.push("");
          } else {
            found[found.length - 1] += element
              .getAttribute("aria-label")!
              .replace("pod-", "");
          }
        });

      return found;
    };

    report(380);
    expect(rows()).toEqual(["abcdef", "gh"]);

    const before: Array<HTMLElement> = tiles();
    const tile: HTMLElement = before[4]!;
    focusWithKeyboard(tile);
    expect(focusRings()).toHaveLength(1);

    for (const [width, cut] of [
      [1, ["a", "b", "c", "d", "e", "f", "g", "h"]],
      [180, ["abcd", "efg", "h"]],
      [380, ["abcdef", "gh"]],
    ] as Array<[number, Array<string>]>) {
      report(width);
      expect(rows()).toEqual(cut);
      expect(tiles()).toEqual(before);
      expect(document.activeElement).toBe(tile);
      expect(focusRings()).toHaveLength(1);
      expect(focusRings()[0]!.parentElement).toBe(tile.parentElement);
    }

    // A row sits over the one above, whichever tiles it holds now.
    expect(before[5]!.parentElement!.style.marginTop).toBe("0px");
    expect(parseFloat(before[6]!.parentElement!.style.marginTop)).toBeLessThan(
      0,
    );
  });

  test("a tile a click focuses opens its tooltip and draws no ring, and a pointer over it draws none either", async () => {
    await drawBoard();

    const gray: HTMLElement = tiles()[0]!;
    fireEvent.mouseEnter(gray);
    expect(focusRings()).toHaveLength(0);

    focusWithClick(gray);

    expect(openTooltips()).toHaveLength(1);
    expect(focusRings()).toHaveLength(0);
  });

  test("a browser that does not know :focus-visible rings every focus rather than none", async () => {
    await drawBoard();

    const gray: HTMLElement = tiles()[0]!;
    jest
      .spyOn(gray, "matches")
      .mockImplementation((selector: string): boolean => {
        if (selector === ":focus-visible") {
          throw new SyntaxError(`'${selector}' is not a valid selector`);
        }
        return Element.prototype.matches.call(gray, selector);
      });

    focusWithClick(gray);

    expect(focusRings()).toHaveLength(1);
  });

  /*
   * The ring is the tile's own hexagon grown evenly: every side the same
   * distance outside the tile's side across from it, and the whole line,
   * its half width included, inside the box it is drawn in.
   */
  test.each([28, 40, 56])(
    "round a %ipx tile, the ring's every side runs the same distance outside the tile's",
    (width: number) => {
      const height: number = width * 1.1547;
      const room: number = HONEYCOMB_FOCUS_RING.room;

      render(
        <svg>
          <polygon
            data-testid="ring-points"
            points={getHoneycombFocusRingPoints(width, height)}
          />
        </svg>,
      );

      const ring: Array<[number, number]> = pointsOf(
        document
          .querySelector('[data-testid="ring-points"]')!
          .getAttribute("points") || "",
      );
      // The tile's corners as its clip-path draws them, in the ring's box.
      const tile: Array<[number, number]> = [
        [room + width / 2, room],
        [room + width, room + height / 4],
        [room + width, room + (height * 3) / 4],
        [room + width / 2, room + height],
        [room, room + (height * 3) / 4],
        [room, room + height / 4],
      ];

      expect(ring).toHaveLength(6);

      for (let i: number = 0; i < 6; i++) {
        const from: [number, number] = ring[i]!;
        const to: [number, number] = ring[(i + 1) % 6]!;

        for (const corner of [tile[i]!, tile[(i + 1) % 6]!]) {
          expect(distanceToLine(corner, from, to)).toBeCloseTo(
            HONEYCOMB_FOCUS_RING.offset,
            1,
          );
        }
      }

      const half: number = HONEYCOMB_FOCUS_RING.width / 2;
      for (const [x, y] of ring) {
        expect(x).toBeGreaterThanOrEqual(half);
        expect(y).toBeGreaterThanOrEqual(half);
        expect(x).toBeLessThanOrEqual(width + room * 2 - half);
        expect(y).toBeLessThanOrEqual(height + room * 2 - half);
      }
    },
  );

  test("the ring drawn round a focused tile is that ring, in a box the tile's size plus its room", async () => {
    render(
      <DashboardResourceHoneycomb
        tiles={[
          {
            id: "pod-1",
            status: "Running",
            color: GREEN,
            route: new Route("/dashboard/pods/pod-1"),
            tooltip: { title: "checkout-api" },
          },
        ]}
      />,
    );

    const tile: HTMLElement = tiles()[0]!;
    focusWithKeyboard(tile);

    const ring: SVGElement = focusRings()[0]!;
    const width: number = parseFloat(tile.style.width);
    const height: number = parseFloat(tile.style.height);
    const room: number = HONEYCOMB_FOCUS_RING.room;

    expect(Number(ring.getAttribute("width"))).toBeCloseTo(width + room * 2);
    expect(Number(ring.getAttribute("height"))).toBeCloseTo(height + room * 2);
    expect(ring.style.left).toBe(`-${room}px`);
    expect(ring.style.top).toBe(`-${room}px`);
    expect(ring.querySelector("polygon")!.getAttribute("points")).toBe(
      getHoneycombFocusRingPoints(width, height),
    );
    expect(ring.querySelector("polygon")).toHaveAttribute(
      "stroke-width",
      String(HONEYCOMB_FOCUS_RING.width),
    );
  });

  /*
   * #7347: the tooltip a tile's focus opened said "Click to open" to a
   * reader who reached the tile with Tab, and opens it with Enter. Its
   * last line says how to open the tile the way it was reached: Press
   * Enter to open with the keyboard's focus; Click to open under the
   * pointer, and for the focus a click gives a tile.
   */
  describe("its tooltip says how to open it, the way it was reached", () => {
    const PRESS_ENTER: string = "Press Enter to open";
    const CLICK: string = "Click to open";

    test("the keyboard's focus: Press Enter to open, where Click to open was", async () => {
      await drawBoard();

      focusWithKeyboard(tiles()[0]!);

      const tooltip: HTMLElement = openTooltip();
      const hint: HTMLElement = within(tooltip).getByText(PRESS_ENTER);

      expect(within(tooltip).queryByText(CLICK)).toBeNull();
      // Its last line, under the details, drawn as Click to open is.
      expect(hint.parentElement?.lastElementChild).toBe(hint);
      expect(hint).toHaveClass(
        "text-xs",
        "text-gray-500",
        "border-t",
        "border-gray-100",
      );
    });

    test("a screen reader hears it: the tile's description says Press Enter to open", async () => {
      await drawBoard();

      const gray: HTMLElement = tiles()[0]!;
      focusWithKeyboard(gray);

      expect(gray).toHaveAccessibleDescription(/Press Enter to open/);
      expect(gray).not.toHaveAccessibleDescription(/Click to open/);
      // And still what the tile is: its name and its status.
      expect(gray).toHaveAccessibleDescription(/checkout/);
      expect(gray).toHaveAccessibleDescription(/Disabled/);
    });

    test("the pointer: Click to open, as it always said", async () => {
      await drawBoard();

      fireEvent.mouseEnter(tiles()[0]!);

      const tooltip: HTMLElement = openTooltip();
      expect(within(tooltip).getByText(CLICK)).toBeInTheDocument();
      expect(within(tooltip).queryByText(PRESS_ENTER)).toBeNull();
    });

    test("a focus a click gave: Click to open, the pointer's words", async () => {
      await drawBoard();

      focusWithClick(tiles()[0]!);

      const tooltip: HTMLElement = openTooltip();
      expect(within(tooltip).getByText(CLICK)).toBeInTheDocument();
      expect(within(tooltip).queryByText(PRESS_ENTER)).toBeNull();
    });

    test("Tab on, and every tile says Press Enter; the pointer on another, and it says Click", async () => {
      await drawBoard();

      focusWithKeyboard(tiles()[0]!);
      expect(within(openTooltip()).getByText(PRESS_ENTER)).toBeInTheDocument();

      focusWithKeyboard(tiles()[1]!);
      expect(within(openTooltip()).getByText("search")).toBeInTheDocument();
      expect(within(openTooltip()).getByText(PRESS_ENTER)).toBeInTheDocument();

      // The pointer's tooltip takes the place of the focus's.
      fireEvent.mouseEnter(tiles()[2]!);
      expect(within(openTooltip()).getByText("api")).toBeInTheDocument();
      expect(within(openTooltip()).getByText(CLICK)).toBeInTheDocument();
      expect(within(openTooltip()).queryByText(PRESS_ENTER)).toBeNull();
    });

    test("a tile put away with Escape and reached again with Tab says Press Enter again", async () => {
      await drawBoard();

      const gray: HTMLElement = tiles()[0]!;
      focusWithKeyboard(gray);
      fireEvent.keyDown(gray, { key: "Escape" });
      expect(openTooltips()).toHaveLength(0);

      blur(gray);
      focusWithKeyboard(gray);

      expect(within(openTooltip()).getByText(PRESS_ENTER)).toBeInTheDocument();
    });

    describe("in the reader's language", () => {
      const instances: Record<string, i18n> = {};

      beforeAll(async () => {
        for (const language of DASHBOARD_LANGUAGES) {
          const instance: i18n = createInstance();
          await instance.init({
            lng: language,
            resources: {
              [language]: { translation: readDashboardLocale(language) },
            },
            interpolation: { escapeValue: false },
            keySeparator: false,
            nsSeparator: false,
          });
          instances[language] = instance;
        }
      });

      function inLanguage(
        language: string,
      ): (node: ReactElement) => ReactElement {
        const wrapInLanguage: (node: ReactElement) => ReactElement = (
          node: ReactElement,
        ): ReactElement => {
          return (
            <I18nextProvider i18n={instances[language]!}>
              {node}
            </I18nextProvider>
          );
        };

        return wrapInLanguage;
      }

      test("on a German board: Zum Öffnen Enter drücken with the keyboard, Zum Öffnen klicken with the pointer", async () => {
        await drawBoard(inLanguage("de"));

        focusWithKeyboard(tiles()[0]!);
        expect(
          within(openTooltip()).getByText("Zum Öffnen Enter drücken"),
        ).toBeInTheDocument();
        expect(openTooltip()).not.toHaveTextContent("Zum Öffnen klicken");
        expect(openTooltip()).not.toHaveTextContent(PRESS_ENTER);

        blur(tiles()[0]!);
        fireEvent.mouseEnter(tiles()[1]!);
        expect(
          within(openTooltip()).getByText("Zum Öffnen klicken"),
        ).toBeInTheDocument();
        expect(openTooltip()).not.toHaveTextContent("Enter drücken");
      });

      test.each([...DASHBOARD_LANGUAGES])(
        "in %s: the Dashboard's words for each, never the English",
        async (language: string) => {
          const words: Record<string, string> = readDashboardLocale(language);
          const pressEnter: string = words[PRESS_ENTER]!;
          const click: string = words[CLICK]!;

          expect(isWordedInDashboardLocale(PRESS_ENTER, language)).toBe(true);
          expect(pressEnter).not.toBe(PRESS_ENTER);
          expect(pressEnter).not.toBe(click);

          await drawBoard(inLanguage(language));

          focusWithKeyboard(tiles()[0]!);
          expect(
            within(openTooltip()).getByText(pressEnter),
          ).toBeInTheDocument();
          expect(within(openTooltip()).queryByText(click)).toBeNull();
          expect(tiles()[0]).toHaveAccessibleDescription(
            new RegExp(escapeRegExp(pressEnter)),
          );

          blur(tiles()[0]!);
          fireEvent.mouseEnter(tiles()[1]!);
          expect(within(openTooltip()).getByText(click)).toBeInTheDocument();
          expect(within(openTooltip()).queryByText(pressEnter)).toBeNull();
        },
      );
    });
  });
});

/*
 * A TILE'S LABEL, IN THE MIDDLE OF ITS TILE (#7092).
 *
 * A honeycomb tile's label was a plain span: on an Arabic or Persian board
 * an English name too long for its tile lost its start ("...api-7d9f8"),
 * and tiles whose names share their end looked alike. It is drawn as a
 * widget's line now (DashboardWidgetLine): an English label there reads
 * left to right, cut at its own end, and stays in the middle of its tile
 * (text-center: centred whichever way it reads, never moved to a side).
 * Words that read the board's way are drawn as they were.
 */
/*
 * On a public dashboard a tile opens nothing (#22101), so a tap on a phone is
 * for its tooltip: no pointer rests on the tile, and Chromium moves the one
 * it makes for the tap away again at once. The tooltip used to go with it.
 */
describe("a tile tapped where it opens nothing", () => {
  // What a browser makes of a tap, the pointer's leaving last.
  function tap(tile: HTMLElement): void {
    fireEvent.pointerDown(tile);
    fireEvent.mouseEnter(tile);
    act(() => {
      tile.focus();
    });
    fireEvent.click(tile);
    fireEvent.mouseLeave(tile);
  }

  function drawWhereLinksAreWords(): void {
    render(
      <AppLinkAsTextContext.Provider value={true}>
        <DashboardResourceHoneycomb
          tiles={["checkout", "search"].map((title: string): HoneycombTile => {
            return {
              id: title,
              status: "Offline",
              color: RED,
              route: new Route(`/dashboard/monitors/${title}`),
              tooltip: { title: title },
            };
          })}
        />
      </AppLinkAsTextContext.Provider>,
    );
  }

  test("the tap says what the tile is, a second one too, and a press beside it puts that away", () => {
    drawWhereLinksAreWords();

    const [first, second] = tiles() as [HTMLElement, HTMLElement];

    tap(first);
    expect(within(openTooltip()).getByText("checkout")).toBeInTheDocument();
    expect(openTooltip()).not.toHaveTextContent(/open/i);
    expect(first).toHaveAccessibleDescription(/Offline/);

    tap(first);
    expect(within(openTooltip()).getByText("checkout")).toBeInTheDocument();

    fireEvent.pointerDown(document.body);
    expect(openTooltips()).toHaveLength(0);

    tap(second);
    expect(within(openTooltip()).getByText("search")).toBeInTheDocument();
  });

  test("a press on another tile shows that one's alone", () => {
    drawWhereLinksAreWords();

    const [first, second] = tiles() as [HTMLElement, HTMLElement];

    tap(first);
    tap(second);

    expect(within(openTooltip()).getByText("search")).toBeInTheDocument();
    expect(first).not.toHaveAttribute("aria-describedby");
  });

  test("only an open tooltip listens for a press, and it stops when it closes", () => {
    const addSpy: SpyInstance<typeof document.addEventListener> = jest.spyOn(
      document,
      "addEventListener",
    );
    const removeSpy: SpyInstance<typeof document.removeEventListener> =
      jest.spyOn(document, "removeEventListener");

    function pressListeners(calls: Array<Array<unknown>>): Array<unknown> {
      return calls
        .filter((call: Array<unknown>): boolean => {
          return call[0] === "pointerdown" && call[2] === undefined;
        })
        .map((call: Array<unknown>): unknown => {
          return call[1];
        });
    }

    try {
      drawWhereLinksAreWords();
      expect(pressListeners(addSpy.mock.calls)).toHaveLength(0);

      tap(tiles()[0]!);
      expect(pressListeners(addSpy.mock.calls)).toHaveLength(1);

      fireEvent.pointerDown(document.body);
      expect(pressListeners(removeSpy.mock.calls)).toEqual(
        pressListeners(addSpy.mock.calls),
      );
    } finally {
      addSpy.mockRestore();
      removeSpy.mockRestore();
    }
  });
});

describe("a tile's label, in the middle of its tile", () => {
  const ENGLISH_LABEL: string = "checkout-api-7d9f8b6c4";
  const ARABIC_LABEL: string = "خادم الدفع";

  const instances: Record<string, i18n> = {};

  beforeAll(async () => {
    for (const language of ["ar", "de", "fa"]) {
      const instance: i18n = createInstance();
      await instance.init({
        lng: language,
        resources: {
          [language]: { translation: readDashboardLocale(language) },
        },
        interpolation: { escapeValue: false },
        keySeparator: false,
        nsSeparator: false,
      });
      instances[language] = instance;
    }
  });

  function drawLabelledTiles(language: string): void {
    const honeycomb: ReactElement = (
      <DashboardResourceHoneycomb
        tiles={[
          {
            id: "english",
            label: ENGLISH_LABEL,
            status: "Running",
            color: GREEN,
            tooltip: { title: ENGLISH_LABEL },
          },
          {
            id: "arabic",
            label: ARABIC_LABEL,
            status: "Running",
            color: GREEN,
            tooltip: { title: ARABIC_LABEL },
          },
        ]}
      />
    );

    render(
      language === "en" ? (
        honeycomb
      ) : (
        <I18nextProvider i18n={instances[language]!}>
          {honeycomb}
        </I18nextProvider>
      ),
    );
  }

  // The label a tile draws: the one line in its middle.
  function labelOf(index: number): HTMLElement {
    const label: HTMLElement | null = tiles()[index]!.querySelector("span");

    expect(label).not.toBeNull();

    return label as HTMLElement;
  }

  test.each(["ar", "fa"])(
    "on a %s board an English label reads left to right, cut at its own end, and stays in the middle of its tile",
    (language: string) => {
      drawLabelledTiles(language);

      const english: HTMLElement = labelOf(0);

      expect(english).toHaveTextContent(ENGLISH_LABEL);
      expect(english).toHaveAttribute("dir", "ltr");
      // Centred as it was: not moved to the tile's side.
      expect(english.className).toBe("truncate text-center");
      expect(english).not.toHaveClass(LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME);
      // As wide as the tile lets it be, and never in the pointer's way.
      expect(english.style.maxWidth).toMatch(/px$/);
      expect(english.style.pointerEvents).toBe("none");
    },
  );

  test("on an Arabic board an Arabic label is drawn as it was", () => {
    drawLabelledTiles("ar");

    const arabic: HTMLElement = labelOf(1);

    expect(arabic).toHaveTextContent(ARABIC_LABEL);
    expect(arabic).not.toHaveAttribute("dir");
    expect(arabic.className).toBe("truncate text-center");
  });

  test.each(["de", "en"])(
    "on a %s board an English label is drawn as it always was; an Arabic one reads right to left, still in the middle",
    (language: string) => {
      drawLabelledTiles(language);

      const english: HTMLElement = labelOf(0);
      const arabic: HTMLElement = labelOf(1);

      expect(english.tagName).toBe("SPAN");
      expect(english).not.toHaveAttribute("dir");
      expect(english.className).toBe("truncate text-center");
      expect(english.style.pointerEvents).toBe("none");

      expect(arabic).toHaveAttribute("dir", "rtl");
      expect(arabic).not.toHaveClass(LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME);
    },
  );

  test("a tile with no label draws an empty line, read the board's way", () => {
    render(
      <DashboardResourceHoneycomb
        tiles={[
          {
            id: "unlabelled",
            status: "Running",
            color: GREEN,
            tooltip: { title: "checkout-api" },
          },
        ]}
      />,
    );

    const label: HTMLElement = labelOf(0);

    expect(label).toBeEmptyDOMElement();
    expect(label).not.toHaveAttribute("dir");
  });
});

describe("getHoneycombTooltipContainer", () => {
  test("the page's body when nothing is in full screen", () => {
    expect(getHoneycombTooltipContainer()).toBe(document.body);
  });

  test("the full-screen element when there is one", () => {
    const canvas: HTMLDivElement = document.createElement("div");
    document.body.appendChild(canvas);
    fullscreenElement = canvas;

    expect(getHoneycombTooltipContainer()).toBe(canvas);
  });

  // An SVG or MathML element in full screen is not where a div is drawn.
  test("the body when what is in full screen is not an HTML element", () => {
    fullscreenElement = document.createElementNS(
      "http://www.w3.org/2000/svg",
      "svg",
    );

    expect(getHoneycombTooltipContainer()).toBe(document.body);
  });
});

describe("in the reader's language", () => {
  const instances: Record<string, i18n> = {};

  beforeAll(async () => {
    for (const language of DASHBOARD_LANGUAGES) {
      const instance: i18n = createInstance();
      await instance.init({
        lng: language,
        resources: {
          [language]: {
            translation: readDashboardLocale(language),
          },
        },
        interpolation: { escapeValue: false },
        keySeparator: false,
        nsSeparator: false,
      });
      instances[language] = instance;
    }
  });

  function inLanguage(language: string): (node: ReactElement) => ReactElement {
    const wrapInLanguage: (node: ReactElement) => ReactElement = (
      node: ReactElement,
    ): ReactElement => {
      return (
        <I18nextProvider i18n={instances[language]!}>{node}</I18nextProvider>
      );
    };

    return wrapInLanguage;
  }

  test("on a German board the gray tile says Deaktiviert, and its labels are German", async () => {
    await drawBoard(inLanguage("de"));

    fireEvent.mouseEnter(tiles()[0]!);

    const tooltip: HTMLElement = openTooltip();
    expect(tooltip.parentElement).toBe(document.body);
    expect(within(tooltip).getByText("checkout")).toBeInTheDocument();
    expect(valueBeside(tooltip, "Status")).toBe("Deaktiviert");
    expect(valueBeside(tooltip, "Typ")).toBe(MonitorType.Website);
    expect(within(tooltip).getByText("Zum Öffnen klicken")).toBeInTheDocument();
    expect(tooltip).not.toHaveTextContent("Disabled");
    expect(tooltip).not.toHaveTextContent("Click to open");
  });

  test.each([...DASHBOARD_LANGUAGES])(
    "in %s the gray tile's tooltip says the Dashboard's word for Disabled",
    async (language: string) => {
      const words: Record<string, string> = readDashboardLocale(language);
      const disabled: string = words["Disabled"]!;
      const status: string = words["Status"] || "Status";

      expect(disabled).toBeTruthy();
      expect(disabled).not.toBe("Disabled");

      await drawBoard(inLanguage(language));

      fireEvent.mouseEnter(tiles()[0]!);

      const tooltip: HTMLElement = openTooltip();
      expect(tooltip.parentElement).toBe(document.body);
      expect(valueBeside(tooltip, status)).toBe(disabled);
    },
  );
});

/*
 * Every honeycomb on a board is this one component: the Monitor List, the
 * Incident and Alert Lists, the Kubernetes, Docker and Podman lists, the SLO
 * List and the rest go through DashboardResourceListBase or
 * DashboardModelResourceListBase, which draw DashboardResourceHoneycomb. So
 * the tooltip is outside the card for all of them - unless a widget draws a
 * fixed layer of its own inside its card, which would be cut off the same
 * way. None does.
 */
describe("one tooltip for every honeycomb on a board", () => {
  const DASHBOARD_SRC: string = path.resolve(
    __dirname,
    "../../../../App/FeatureSet/Dashboard/src",
  );

  function read(relativePath: string): string {
    return fs.readFileSync(path.join(DASHBOARD_SRC, relativePath), "utf8");
  }

  function widgetSources(): Array<{ file: string; source: string }> {
    const directory: string = path.join(
      DASHBOARD_SRC,
      "Components/Dashboard/Components",
    );

    return fs
      .readdirSync(directory)
      .filter((file: string): boolean => {
        return file.endsWith(".tsx");
      })
      .map((file: string): { file: string; source: string } => {
        return {
          file,
          source: fs.readFileSync(path.join(directory, file), "utf8"),
        };
      });
  }

  function sourcesUnder(directory: string): Array<{
    file: string;
    source: string;
  }> {
    const found: Array<{ file: string; source: string }> = [];

    for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
      const full: string = path.join(directory, entry.name);

      if (entry.isDirectory()) {
        found.push(...sourcesUnder(full));
      } else if (entry.name.endsWith(".tsx")) {
        found.push({
          file: path.relative(DASHBOARD_SRC, full),
          source: fs.readFileSync(full, "utf8"),
        });
      }
    }

    return found;
  }

  test("DashboardResourceListBase is the one place a honeycomb is drawn, and the model list base draws through it", () => {
    const drawers: Array<string> = sourcesUnder(DASHBOARD_SRC)
      .filter(({ source }: { file: string; source: string }): boolean => {
        return source.includes("<DashboardResourceHoneycomb");
      })
      .map(({ file }: { file: string; source: string }): string => {
        return file;
      });

    expect(drawers).toEqual([
      path.join(
        "Components",
        "Dashboard",
        "Components",
        "DashboardResourceListBase.tsx",
      ),
    ]);

    expect(
      read("Components/Infrastructure/DashboardModelResourceListBase.tsx"),
    ).toContain("<DashboardResourceListBase");
  });

  test("every widget that hands over honeycomb tiles hands them to a list base", () => {
    const widgets: Array<{ file: string; source: string }> = sourcesUnder(
      DASHBOARD_SRC,
    ).filter(({ source }: { file: string; source: string }): boolean => {
      return source.includes("honeycombTiles={");
    });

    // The Monitor, Incident and Alert Lists, and the infrastructure lists.
    expect(widgets.length).toBeGreaterThan(10);

    for (const widget of widgets) {
      expect({
        file: widget.file,
        drawsThroughABase: LIST_BASE_PATTERN.test(widget.source),
      }).toEqual({ file: widget.file, drawsThroughABase: true });
    }
  });

  test("no widget draws a fixed layer inside its card but the honeycomb's portalled tooltip", () => {
    const withFixedLayer: Array<string> = widgetSources()
      .filter(({ source }: { file: string; source: string }): boolean => {
        return (
          FIXED_CLASS_PATTERN.test(source) || FIXED_STYLE_PATTERN.test(source)
        );
      })
      .map(({ file }: { file: string; source: string }): string => {
        return file;
      });

    expect(withFixedLayer).toEqual(["DashboardResourceHoneycomb.tsx"]);

    const honeycomb: string = read(
      "Components/Dashboard/Components/DashboardResourceHoneycomb.tsx",
    );
    expect(honeycomb).toContain("ReactDOM.createPortal(");
    expect(honeycomb).toContain("getHoneycombTooltipContainer(),");
  });

  test("a honeycomb drawn on its own, with no list around it, draws its tooltip outside its card too", () => {
    const TILES: Array<HoneycombTile> = [
      {
        id: "pod-1",
        status: "Running",
        color: GREEN,
        tooltip: {
          title: "checkout-api-7d9f8b6c4-x2x9z",
          details: [{ label: "Namespace", value: "payments" }],
        },
      },
    ];

    render(
      <InCard>
        <DashboardResourceHoneycomb tiles={TILES} />
      </InCard>,
    );

    fireEvent.mouseEnter(tiles()[0]!);

    const tooltip: HTMLElement = openTooltip();
    expect(tooltip.parentElement).toBe(document.body);
    expect(card().contains(tooltip)).toBe(false);
    expect(valueBeside(tooltip, "Namespace")).toBe("payments");
    // No page to open: nothing says it opens one.
    expect(within(tooltip).queryByText("Click to open")).toBeNull();
  });
});

/*
 * THE LEGEND UNDER THE TILES (issue #7344).
 *
 * A tooltip was the only place a gray tile said Disabled: a board on a wall
 * screen, where nobody hovers, showed gray tiles beside red and green ones
 * with nothing to say gray is neither an outage nor a state nobody knows.
 * The Monitor List's honeycomb now draws a legend: one entry per colour its
 * tiles show, in the words their tooltips say, worst first as Status sorts
 * the list, Disabled last and gray.
 */
describe("the legend under the tiles (issue #7344)", () => {
  test("on the board from the issue: Offline, Operational, then Disabled in gray - one entry per colour the tiles draw", async () => {
    await drawBoard();

    expect(legendEntries()).toEqual([
      { label: "Offline", color: toRgb(RED) },
      { label: "Operational", color: toRgb(GREEN) },
      { label: "Disabled", color: toRgb(Gray500.toString()) },
    ]);

    // Every colour a tile is drawn in has its entry.
    const tileColors: Set<string> = new Set<string>(
      tiles().map((tile: HTMLElement): string => {
        return tile.style.backgroundColor;
      }),
    );
    const legendColors: Set<string> = new Set<string>(
      legendEntries().map((entry: { color: string }): string => {
        return entry.color;
      }),
    );

    expect(legendColors).toEqual(tileColors);
  });

  test("an entry says what its tiles' tooltips say", async () => {
    await drawBoard();

    for (const tile of tiles()) {
      fireEvent.mouseEnter(tile);
      const status: string = valueBeside(openTooltip(), "Status");
      const color: string = tile.style.backgroundColor;
      fireEvent.mouseLeave(tile);

      expect(legendEntries()).toContainEqual({ label: status, color: color });
    }
  });

  test("it stays in view under the tiles, which scroll above it", async () => {
    await drawBoard();

    const legend: HTMLElement = document.querySelector(
      `[data-testid="${HONEYCOMB_LEGEND_TEST_ID}"]`,
    ) as HTMLElement;
    const firstTile: HTMLElement = tiles()[0]!;
    // The tiles' room: the box that scrolls them.
    let tilesRoom: HTMLElement | null = firstTile.parentElement;

    while (tilesRoom && !tilesRoom.className.includes("overflow-y-auto")) {
      tilesRoom = tilesRoom.parentElement;
    }

    expect(tilesRoom).not.toBeNull();
    expect(tilesRoom!.contains(legend)).toBe(false);
    expect(legend.parentElement).toBe(tilesRoom!.parentElement);
    expect(legend.className).toContain("shrink-0");
    // It wraps on a narrow widget or a phone, never past the card's edge.
    expect(legend.className).toContain("flex-wrap");
  });

  test("a monitor list drawn as a table has no legend", async () => {
    const props: MonitorListProps = honeycombProps();
    props.component.arguments = {
      ...props.component.arguments,
      viewMode: "list",
    } as MonitorListProps["component"]["arguments"];

    render(
      <InCard>
        <DashboardMonitorListComponentElement {...props} />
      </InCard>,
    );

    await waitFor(() => {
      expect(
        document.querySelectorAll("[data-testid='monitor-list-status']"),
      ).toHaveLength(MONITORS.length);
    });

    expect(
      document.querySelector(`[data-testid="${HONEYCOMB_LEGEND_TEST_ID}"]`),
    ).toBeNull();
  });

  describe("in the order Status sorts the list, worst first", () => {
    const translator: ReturnType<typeof getGlobalTranslator> =
      getGlobalTranslator();

    function labels(monitors: Array<Monitor>): Array<string> {
      return getMonitorListHoneycombLegend(monitors, translator).map(
        (item: HoneycombLegendItem): string => {
          return item.label;
        },
      );
    }

    test("by the statuses' priority, the highest first, and Disabled last whatever it was frozen at", () => {
      expect(
        labels([
          monitor({
            name: "a",
            status: "Operational",
            color: GREEN,
            monitorType: MonitorType.API,
            disableActiveMonitoring: false,
            priority: 1,
          }),
          monitor({
            name: "b",
            status: "Offline",
            color: RED,
            monitorType: MonitorType.API,
            disableActiveMonitoring: true,
            priority: 3,
          }),
          monitor({
            name: "c",
            status: "Degraded",
            color: "#f59e0b",
            monitorType: MonitorType.API,
            disableActiveMonitoring: false,
            priority: 2,
          }),
          monitor({
            name: "d",
            status: "Offline",
            color: RED,
            monitorType: MonitorType.API,
            disableActiveMonitoring: false,
            priority: 3,
          }),
          monitor({
            name: "e",
            status: "Operational",
            color: GREEN,
            monitorType: MonitorType.API,
            disableActiveMonitoring: false,
            priority: 1,
          }),
        ]),
      ).toEqual(["Offline", "Degraded", "Operational", "Disabled"]);
    });

    test("a status with no priority read comes after those with one, in the order its tiles do", () => {
      expect(
        labels([
          monitor({
            name: "a",
            status: "Paging",
            color: "#3b82f6",
            monitorType: MonitorType.API,
            disableActiveMonitoring: false,
          }),
          monitor({
            name: "b",
            status: "Operational",
            color: GREEN,
            monitorType: MonitorType.API,
            disableActiveMonitoring: false,
            priority: 1,
          }),
          monitor({
            name: "c",
            status: "Maintenance",
            color: "#6366f1",
            monitorType: MonitorType.API,
            disableActiveMonitoring: false,
          }),
        ]),
      ).toEqual(["Operational", "Paging", "Maintenance"]);
    });

    test("one entry per colour: two statuses of one name in two colours are two entries", () => {
      const legend: Array<HoneycombLegendItem> = getMonitorListHoneycombLegend(
        [
          monitor({
            name: "a",
            status: "Down",
            color: RED,
            monitorType: MonitorType.API,
            disableActiveMonitoring: false,
            priority: 3,
          }),
          monitor({
            name: "b",
            status: "Down",
            color: "#b91c1c",
            monitorType: MonitorType.API,
            disableActiveMonitoring: false,
            priority: 3,
          }),
          monitor({
            name: "c",
            status: "Down",
            color: RED,
            monitorType: MonitorType.API,
            disableActiveMonitoring: false,
            priority: 3,
          }),
        ],
        translator,
      );

      expect(legend).toHaveLength(2);
      expect(
        legend.every((item: HoneycombLegendItem): boolean => {
          return item.isLabelUserContent === true;
        }),
      ).toBe(true);
    });

    test("no tiles, no legend", () => {
      expect(getMonitorListHoneycombLegend([], translator)).toEqual([]);
    });
  });

  describe("in the reader's language", () => {
    const instances: Record<string, i18n> = {};

    beforeAll(async () => {
      for (const language of DASHBOARD_LANGUAGES) {
        const instance: i18n = createInstance();
        await instance.init({
          lng: language,
          resources: {
            [language]: {
              translation: readDashboardLocale(language),
            },
          },
          interpolation: { escapeValue: false },
          keySeparator: false,
          nsSeparator: false,
        });
        instances[language] = instance;
      }
    });

    function inLanguage(
      language: string,
    ): (node: ReactElement) => ReactElement {
      const wrapInLanguage: (node: ReactElement) => ReactElement = (
        node: ReactElement,
      ): ReactElement => {
        return (
          <I18nextProvider i18n={instances[language]!}>{node}</I18nextProvider>
        );
      };

      return wrapInLanguage;
    }

    test.each([...DASHBOARD_LANGUAGES])(
      "in %s the legend says the Dashboard's words, as the tiles' tooltips do",
      async (language: string) => {
        const words: Record<string, string> = readDashboardLocale(language);

        await drawBoard(inLanguage(language));

        expect(
          legendEntries().map((entry: { label: string }): string => {
            return entry.label;
          }),
        ).toEqual([
          words["Offline"] || "Offline",
          words["Operational"] || "Operational",
          words["Disabled"]!,
        ]);
        expect(words["Disabled"]).not.toBe("Disabled");
      },
    );

    test("a status the project named itself reads as written, never looked up again", async () => {
      // "Open" is a key of its own in Spanish ("Abrir"): a status named so stays "Open".
      expect(readDashboardLocale("es")["Open"]).toBeTruthy();
      expect(readDashboardLocale("es")["Open"]).not.toBe("Open");

      listMock.mockResolvedValue({
        data: [
          monitor({
            name: "search",
            status: "Open",
            color: RED,
            monitorType: MonitorType.API,
            disableActiveMonitoring: false,
          }),
        ],
        count: 1,
      });

      render(
        <I18nextProvider i18n={instances["es"]!}>
          <InCard>
            <DashboardMonitorListComponentElement {...honeycombProps()} />
          </InCard>
        </I18nextProvider>,
      );

      await waitFor(() => {
        expect(tiles()).toHaveLength(1);
      });

      expect(legendEntries()).toEqual([{ label: "Open", color: toRgb(RED) }]);
    });
  });
});
