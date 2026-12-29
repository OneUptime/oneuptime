import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock } from "jest-mock";
import {
  cleanup,
  render,
  RenderResult,
  screen,
  waitFor,
} from "@testing-library/react";
import React, { FunctionComponent, ReactElement } from "react";
import { DashboardBaseComponentProps } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardBaseComponent";
import { DashboardWidgetRoomProvider } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardWidgetRoom";
import { setPublicDashboardContext } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Utils/PublicDashboardContext";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import DashboardBaseComponent from "../../../Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import {
  ClockWidgetFace,
  ClockWidgetHourFormat,
} from "../../../Types/Dashboard/DashboardComponents/DashboardClockComponent";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import TimeRange from "../../../Types/Time/TimeRange";
import Timezone from "../../../Types/Timezone";
import { getWidgetMinimumSize } from "../../../Types/Dashboard/DashboardWidgetMinimumSize";
import { LEGEND_LINE_CLASS_NAME } from "../../../UI/Components/Charts/ChartGroup/ChartRoom";

/*
 * WIDGETS AS SMALL AS THEY CAN BE MADE (issue #22008).
 *
 * A list, a log stream or a map can be three columns wide and two rows tall:
 * 199 by 150 pixels on a laptop, beside the side menu. Drawn as it was in a
 * widget six times that, one had room for its title, wrapped over three
 * lines, and no row; its first column was a date and a time, and what
 * happened then was out of sight. Each widget is drawn for real here at that
 * size and at the one it is added with; what each part of it does is in
 * DashboardSmallWidgetParts, and packages/E2E/DashboardWidgetSizes measures
 * them in a browser.
 */

type ListRequest = { query: JSONObject; limit: number };
type ListResponse = { data: Array<JSONObject>; count: number };
type ListMock = Mock<(request: ListRequest) => Promise<ListResponse>>;

const listMock: ListMock =
  jest.fn<(request: ListRequest) => Promise<ListResponse>>();
const analyticsListMock: ListMock =
  jest.fn<(request: ListRequest) => Promise<ListResponse>>();
const apiPostMock: Mock<() => Promise<unknown>> =
  jest.fn<() => Promise<unknown>>();

// Lazy dereference: jest.mock factories are hoisted above these assignments.
jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: () => {
        return {};
      },
      getList: (request: ListRequest) => {
        return listMock(request);
      },
    },
  };
});

jest.mock("../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (request: ListRequest) => {
        return analyticsListMock(request);
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: () => {
        return apiPostMock();
      },
      getFriendlyErrorMessage: (error: Error) => {
        return error.message;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        const { default: ObjectIDType } = jest.requireActual(
          "../../../Types/ObjectID",
        ) as { default: new (id: string) => unknown };
        return new ObjectIDType("44444444-4444-4444-8444-444444444444");
      },
    },
  };
});

// The map's land outlines: none, and nothing to fetch.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NetworkSite/Geo/WorldGeometry",
  () => {
    return {
      __esModule: true,
      getCachedGeometryFeatures: () => {
        return [];
      },
      loadGeometryFeatures: () => {
        return Promise.resolve([]);
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/AppLink/AppLink",
  () => {
    return {
      __esModule: true,
      default: (props: { children: React.ReactNode }) => {
        return React.createElement("a", {}, props.children);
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
            return "/dashboard/resource";
          },
        };
      },
    },
  };
});

// The clock's own tick, held still so its lines can be read.
jest.mock("../../../UI/Utils/UseClockTick", () => {
  return {
    __esModule: true,
    default: (): Date => {
      return new Date("2026-11-12T21:05:07.000Z");
    },
  };
});

import DashboardClockComponentElement, {
  CLOCK_DATE_TEST_ID,
  CLOCK_TIME_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardClockComponent";
import DashboardLogStreamComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardLogStreamComponent";
import DashboardMonitorListComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardMonitorListComponent";
import DashboardNetworkMapComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardNetworkMapComponent";
import {
  HONEYCOMB_LEGEND_ITEM_TEST_ID,
  HONEYCOMB_LEGEND_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardResourceHoneycomb";
import { RESOURCE_LIST_COUNT_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardResourceListBase";
import DashboardSecurityEventsListComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardSecurityEventsListComponent";
import DashboardTextComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardTextComponent";
import DashboardTraceTableComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardTraceTableComponent";
import { DASHBOARD_WIDGET_EMPTY_LINE_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardWidgetSetupCopy";

interface Size {
  widthInPx: number;
  heightInPx: number;
}

/*
 * On a laptop, beside the side menu: a list as it is added, the smallest one,
 * and one row of two columns, the smallest clock and text.
 */
const AS_ADDED: Size = { widthInPx: 408, heightInPx: 230 };
const SMALLEST: Size = { widthInPx: 199, heightInPx: 150 };
const SHORT: Size = { widthInPx: 408, heightInPx: 150 };
const ONE_ROW: Size = { widthInPx: 129, heightInPx: 70 };

const COMPONENT_ID: ObjectID = new ObjectID(
  "c0000000-0000-4000-8000-000000022008",
);
const TITLE: string = "Checkout and payments in Frankfurt, production only";

type WidgetElement = FunctionComponent<
  DashboardBaseComponentProps & { component: DashboardBaseComponent }
>;

function draw(data: {
  type: DashboardComponentType;
  // Each widget takes its own kind of component; this hands it its own.
  element: unknown;
  size: Size;
  args?: JSONObject | undefined;
  isEditMode?: boolean | undefined;
}): RenderResult {
  const Element: WidgetElement = data.element as WidgetElement;
  const widget: ReactElement = (
    <Element
      componentId={COMPONENT_ID}
      key="small-widget"
      isEditMode={Boolean(data.isEditMode)}
      isSelected={false}
      onComponentUpdate={(): void => {
        // A widget never writes back through this here.
      }}
      totalCurrentDashboardWidthInPx={947}
      dashboardCanvasTopInPx={0}
      dashboardCanvasLeftInPx={0}
      dashboardCanvasWidthInPx={947}
      dashboardCanvasHeightInPx={800}
      dashboardComponentHeightInPx={data.size.heightInPx}
      dashboardComponentWidthInPx={data.size.widthInPx}
      dashboardViewConfig={{
        _type: ObjectType.DashboardViewConfig,
        components: [],
        heightInDashboardUnits: 12,
      }}
      dashboardStartAndEndDate={{
        range: TimeRange.CUSTOM,
        startAndEndDate: new InBetween<Date>(
          new Date("2026-11-12T09:00:00.000Z"),
          new Date("2026-11-12T11:00:00.000Z"),
        ),
      }}
      metricTypes={[]}
      refreshTick={0}
      variables={[]}
      dashboardId="d0000000-0000-4000-8000-000000022008"
      component={
        {
          _type: ObjectType.DashboardComponent,
          componentId: COMPONENT_ID,
          componentType: data.type,
          topInDashboardUnits: 0,
          leftInDashboardUnits: 0,
          widthInDashboardUnits: 3,
          heightInDashboardUnits: 2,
          ...getWidgetMinimumSize(data.type),
          arguments: { title: TITLE, ...data.args },
        } as unknown as DashboardBaseComponent
      }
    />
  );

  return render(
    <DashboardWidgetRoomProvider {...data.size}>
      {widget}
    </DashboardWidgetRoomProvider>,
  );
}

function monitor(name: string, status: string): JSONObject {
  return {
    _id: ObjectID.generate().toString(),
    name,
    monitorType: "API",
    currentMonitorStatus: { name: status, color: { value: "#10b981" } },
  };
}

function listsAre(rows: Array<JSONObject>): void {
  listMock.mockResolvedValue({ data: rows, count: rows.length });
}

function analyticsAre(rows: Array<JSONObject>): void {
  analyticsListMock.mockResolvedValue({ data: rows, count: rows.length });
}

// jsdom measures nothing: a list drawn as tiles keeps the width it starts on.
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

const originalResizeObserver: PropertyDescriptor | undefined =
  Object.getOwnPropertyDescriptor(window, "ResizeObserver");

beforeEach(() => {
  Object.defineProperty(window, "ResizeObserver", {
    configurable: true,
    writable: true,
    value: StillResizeObserver,
  });
  listMock.mockReset();
  analyticsListMock.mockReset();
  apiPostMock.mockReset();
  listsAre([]);
  analyticsAre([]);
  window.localStorage.clear();
  setPublicDashboardContext(null);
  OneUptimeDate.setUserTimezone(Timezone.UTC);
});

afterEach(() => {
  cleanup();
  OneUptimeDate.setUserTimezone(null);

  if (originalResizeObserver) {
    Object.defineProperty(window, "ResizeObserver", originalResizeObserver);
  } else {
    delete (window as unknown as { ResizeObserver?: unknown }).ResizeObserver;
  }
});

describe("a list", () => {
  const drawList: (size: Size, args?: JSONObject) => RenderResult = (
    size: Size,
    args?: JSONObject,
  ): RenderResult => {
    return draw({
      type: DashboardComponentType.MonitorList,
      element: DashboardMonitorListComponentElement,
      size,
      args,
    });
  };

  test("as it is added: its title wraps, and its count is said in words", async () => {
    listsAre([
      monitor("checkout", "Operational"),
      monitor("search", "Offline"),
    ]);
    drawList(AS_ADDED);

    await screen.findByText("checkout");
    expect(screen.getByText(TITLE)).not.toHaveClass("truncate");
    expect(screen.getByTestId(RESOURCE_LIST_COUNT_TEST_ID)).toHaveTextContent(
      "2 monitors",
    );
    expect(screen.getByRole("table").className).not.toContain("[&_td]:py-1");
  });

  test("the smallest: a line for its title and its number, then its rows, closer together", async () => {
    listsAre([
      monitor("checkout", "Operational"),
      monitor("search", "Offline"),
    ]);
    drawList(SMALLEST);

    await screen.findByText("checkout");
    expect(screen.getByText("search")).toBeInTheDocument();

    const title: HTMLElement = screen.getByText(TITLE);

    expect(title).toHaveClass("truncate");
    expect(title).toHaveAttribute("title", TITLE);

    const count: HTMLElement = screen.getByTestId(RESOURCE_LIST_COUNT_TEST_ID);

    expect(count.textContent).toBe("2");
    expect(count).toHaveAttribute("title", "2 monitors");
    expect(screen.getByRole("table")).toHaveClass(
      "[&_td]:py-1",
      "[&_th]:whitespace-nowrap",
    );
  });

  /*
   * The columns' names are wider than a widget this narrow, and the sentence
   * was centred under all of them: out of sight, at the end of a scroll.
   */
  test("with nothing in it, a narrow one says so in the widget itself, with no columns over it", async () => {
    drawList(SMALLEST);

    expect(
      await screen.findByTestId(DASHBOARD_WIDGET_EMPTY_LINE_TEST_ID),
    ).toBeInTheDocument();
    expect(screen.queryByRole("table")).toBeNull();
  });

  test("with nothing in it, a wide one keeps its columns over the sentence", async () => {
    drawList(AS_ADDED);

    await waitFor(() => {
      expect(screen.getByRole("table")).toBeInTheDocument();
    });
    expect(screen.getAllByRole("columnheader").length).toBeGreaterThan(1);
  });

  test("as tiles: what each color means keeps to one line under them", async () => {
    listsAre([
      monitor("checkout", "Operational"),
      monitor("search", "Offline"),
    ]);
    drawList(SHORT, { viewMode: "honeycomb" });

    const legend: HTMLElement = await screen.findByTestId(
      HONEYCOMB_LEGEND_TEST_ID,
    );

    expect(legend.className).toContain(LEGEND_LINE_CLASS_NAME);
    expect(legend).not.toHaveClass("flex-wrap");

    for (const item of screen.getAllByTestId(HONEYCOMB_LEGEND_ITEM_TEST_ID)) {
      expect(item).toHaveClass("shrink-0");
    }

    cleanup();
    drawList(AS_ADDED, { viewMode: "honeycomb" });
    expect(await screen.findByTestId(HONEYCOMB_LEGEND_TEST_ID)).toHaveClass(
      "flex-wrap",
    );
  });
});

describe("a log stream", () => {
  const BODY: string = "Connection to db-primary refused after 3 retries";
  const log: (time: string) => JSONObject = (time: string): JSONObject => {
    return { time: new Date(time), severityText: "Error", body: BODY };
  };
  const drawLogs: (size: Size) => RenderResult = (size: Size): RenderResult => {
    return draw({
      type: DashboardComponentType.LogStream,
      element: DashboardLogStreamComponentElement,
      size,
    });
  };

  test("as it is added: the severity's word and the whole time before each line", async () => {
    analyticsAre([log("2026-11-12T10:04:00.000Z")]);
    drawLogs(AS_ADDED);

    expect(await screen.findByText(BODY)).toBeInTheDocument();
    expect(screen.getByText("ERRO")).toBeInTheDocument();
    expect(screen.getByText("Nov 12, 2026 10:04:00")).toBeInTheDocument();
    expect(screen.getByText("1 entry")).toBeInTheDocument();
  });

  test("the smallest: a dot, the time of day, and the line itself", async () => {
    analyticsAre([
      log("2026-11-12T10:04:00.000Z"),
      log("2026-11-12T10:03:00.000Z"),
    ]);
    drawLogs(SMALLEST);

    const lines: Array<HTMLElement> = await screen.findAllByText(BODY);

    expect(lines).toHaveLength(2);
    // Cut at the widget's edge, whole under the pointer.
    expect(lines[0]).toHaveClass("truncate");
    expect(lines[0]).toHaveAttribute("title", BODY);

    // The time of day, the date and the seconds under the pointer.
    const time: HTMLElement = screen.getByText("10:04");

    expect(time.getAttribute("title")).toContain("Nov 12, 2026");

    // The severity's word is for a screen reader and for the pointer.
    expect(screen.queryByText("ERRO")).toBeNull();
    for (const word of screen.getAllByText("Error")) {
      expect(word).toHaveClass("sr-only");
      expect(word.parentElement).toHaveAttribute("title", "Error");
    }

    expect(screen.getByText("2")).toHaveAttribute("title", "2 entries");
  });

  test("the smallest, over several days: each line says its day", async () => {
    analyticsAre([
      log("2026-11-12T10:04:00.000Z"),
      log("2026-11-02T10:03:00.000Z"),
    ]);
    drawLogs(SMALLEST);

    expect(await screen.findByText("12 Nov")).toBeInTheDocument();
    expect(screen.getByText("02 Nov")).toBeInTheDocument();
  });
});

describe("a list of security events", () => {
  const event: JSONObject = {
    time: new Date("2026-11-12T10:04:00.000Z"),
    severityName: "High",
    className: "Authentication",
    message: "Failed login for admin",
    principalHost: "bastion",
  };
  const firstCell: (container: HTMLElement) => HTMLElement = (
    container: HTMLElement,
  ): HTMLElement => {
    return container.querySelector("tbody td") as HTMLElement;
  };

  test("the time is its first column, so a narrow one says it short and keeps the event in sight", async () => {
    analyticsAre([event]);

    const narrow: RenderResult = draw({
      type: DashboardComponentType.SecurityEventsList,
      element: DashboardSecurityEventsListComponentElement,
      size: SMALLEST,
    });

    await waitFor(() => {
      expect(firstCell(narrow.container)).not.toBeNull();
    });
    expect(firstCell(narrow.container).textContent).toBe("10:04");
    expect(firstCell(narrow.container).getAttribute("title")).toContain(
      "Nov 12, 2026",
    );

    cleanup();

    const wide: RenderResult = draw({
      type: DashboardComponentType.SecurityEventsList,
      element: DashboardSecurityEventsListComponentElement,
      size: AS_ADDED,
    });

    await waitFor(() => {
      expect(firstCell(wide.container)).not.toBeNull();
    });
    expect(firstCell(wide.container).textContent).toContain("Nov 12, 2026");
  });
});

describe("a map of the network's sites", () => {
  const site: (
    name: string,
    latitude: number,
    status: "Operational" | "Degraded" | "Offline",
  ) => JSONObject = (
    name: string,
    latitude: number,
    status: "Operational" | "Degraded" | "Offline",
  ): JSONObject => {
    return {
      _id: ObjectID.generate().toString(),
      name,
      latitude,
      longitude: 4.9,
      currentMonitorStatus: {
        name: status,
        isOperationalState: status === "Operational",
        isOfflineState: status === "Offline",
      },
    };
  };
  const drawMap: (size: Size) => Promise<HTMLElement> = async (
    size: Size,
  ): Promise<HTMLElement> => {
    draw({
      type: DashboardComponentType.NetworkMap,
      element: DashboardNetworkMapComponentElement,
      size,
      args: { viewMode: "map", maxSites: 50 },
    });

    await waitFor(() => {
      expect(
        screen.getAllByTestId("network-map-widget-marker").length,
      ).toBeGreaterThan(0);
    });

    return screen.getByTestId("network-map-widget-summary");
  };

  test("as it is added: what is wrong with its sites, and what each color means under it", async () => {
    listsAre([
      site("Amsterdam", 52.37, "Offline"),
      site("Utrecht", 48.09, "Degraded"),
      site("Zwolle", 43.51, "Operational"),
    ]);

    const summary: HTMLElement = await drawMap(AS_ADDED);

    expect(summary.textContent).toBe("1 offline · 1 degraded");
    expect(screen.getByTestId("site-health-legend")).toHaveTextContent(
      "Operational",
    );
    expect(
      screen.getByTestId("network-map-widget-coverage"),
    ).toBeInTheDocument();
  });

  test("the smallest is all map: it says the worst of it, and leaves its legend out", async () => {
    listsAre([
      site("Amsterdam", 52.37, "Offline"),
      site("Utrecht", 48.09, "Degraded"),
      site("Zwolle", 43.51, "Operational"),
    ]);

    const summary: HTMLElement = await drawMap(SMALLEST);

    expect(summary.textContent).toBe("1 offline");
    expect(summary).toHaveAttribute("title", "1 offline · 1 degraded");
    expect(screen.queryByTestId("network-map-widget-coverage")).toBeNull();
    // No legend: a marker's own tooltip says its site's status.
    expect(screen.queryByTestId("site-health-legend")).toBeNull();
  });

  test("with one thing wrong the smallest one says it whole, once", async () => {
    listsAre([
      site("Utrecht", 48.09, "Degraded"),
      site("Zwolle", 43.51, "Operational"),
    ]);

    const summary: HTMLElement = await drawMap(SMALLEST);

    expect(summary.textContent).toBe("1 degraded");
    expect(summary).not.toHaveAttribute("title");
  });

  test("with every site up, the smallest one says how many there are", async () => {
    listsAre([site("Utrecht", 52.09, "Operational")]);

    const summary: HTMLElement = await drawMap(SMALLEST);

    expect(summary.textContent).toBe("1 site");
    expect(summary).not.toHaveAttribute("title");
  });
});

describe("a table of traces", () => {
  const drawTable: (size: Size) => Promise<Array<string>> = async (
    size: Size,
  ): Promise<Array<string>> => {
    apiPostMock.mockResolvedValue({
      data: {
        data: [
          {
            groupValues: { name: "POST /checkout" },
            count: 120,
            errorCount: 3,
            avgDurationMs: 12,
            p50DurationMs: 10,
            p90DurationMs: 20,
            p95DurationMs: 25,
            p99DurationMs: 30,
            minDurationMs: 1,
            maxDurationMs: 40,
          },
        ],
      },
    });
    draw({
      type: DashboardComponentType.TraceTable,
      element: DashboardTraceTableComponentElement,
      size,
      args: { groupByAttribute: "name" },
    });
    await screen.findByText("POST /checkout");

    return screen.getAllByRole("columnheader").map((header: HTMLElement) => {
      return header.textContent || "";
    });
  };

  test("a narrow one leaves out its rows' numbers: a row's place says the same", async () => {
    const wide: Array<string> = await drawTable(AS_ADDED);

    cleanup();

    const narrow: Array<string> = await drawTable(SMALLEST);

    expect(wide[0]).toBe("#");
    expect(narrow).toEqual(wide.slice(1));
    // As many cells as names: the figures stay under their own columns.
    expect(document.querySelectorAll("tbody tr td")).toHaveLength(
      narrow.length,
    );
  });

  test("a name cut to fit is whole under the pointer", async () => {
    await drawTable(SMALLEST);

    expect(screen.getByText("POST /checkout")).toHaveAttribute(
      "title",
      "POST /checkout",
    );
  });
});

describe("a clock", () => {
  const drawClock: (
    size: Size,
    options?: { face?: ClockWidgetFace; isEditMode?: boolean },
  ) => RenderResult = (
    size: Size,
    options: { face?: ClockWidgetFace; isEditMode?: boolean } = {},
  ): RenderResult => {
    return draw({
      type: DashboardComponentType.Clock,
      element: DashboardClockComponentElement,
      size,
      isEditMode: options.isEditMode,
      args: {
        timezone: "UTC",
        label: "Head office",
        hourFormat: ClockWidgetHourFormat.TwentyFourHour,
        clockFace: options.face ?? ClockWidgetFace.Digital,
        showDate: true,
      },
    });
  };

  test("as it is added: the place, the time and the date", () => {
    drawClock({ widthInPx: 269, heightInPx: 150 });

    expect(screen.getByText("Head office")).toBeInTheDocument();
    expect(screen.getByTestId(CLOCK_TIME_TEST_ID)).toHaveTextContent("21:05");
    expect(screen.getByTestId(CLOCK_DATE_TEST_ID)).toBeInTheDocument();
  });

  test("one row high: the time and the place, and no line cut in half", () => {
    drawClock(ONE_ROW);

    expect(screen.getByText("Head office")).toBeInTheDocument();
    expect(screen.getByTestId(CLOCK_TIME_TEST_ID)).toHaveTextContent("21:05");
    expect(screen.queryByTestId(CLOCK_DATE_TEST_ID)).toBeNull();
  });

  test("under its drag bar, one row high: the time alone, as the bar says the place", () => {
    drawClock(ONE_ROW, { isEditMode: true });

    expect(screen.queryByText("Head office")).toBeNull();
    expect(screen.getByTestId(CLOCK_TIME_TEST_ID)).toHaveTextContent("21:05");
  });

  test("a dial one row high has its place beside it, where there is no line under it", () => {
    const { container } = drawClock(ONE_ROW, { face: ClockWidgetFace.Analog });

    expect(screen.getByText("Head office")).toBeInTheDocument();
    expect(container.firstElementChild).not.toHaveClass("flex-col");

    cleanup();
    expect(
      drawClock(
        { widthInPx: 269, heightInPx: 230 },
        { face: ClockWidgetFace.Analog },
      ).container.firstElementChild,
    ).toHaveClass("flex-col");
  });
});

describe("a text", () => {
  test("keeps to one line, cut at its own end and whole under the pointer", () => {
    draw({
      type: DashboardComponentType.Text,
      element: DashboardTextComponentElement,
      size: ONE_ROW,
      args: { text: "Latency and errors of every service" },
    });

    const text: HTMLElement = screen.getByText(
      "Latency and errors of every service",
    );

    // The box around it lays its words out in a row, which draws no "...".
    expect(text).toHaveClass("truncate", "min-w-0");
    expect(text).toHaveAttribute(
      "title",
      "Latency and errors of every service",
    );
  });
});
