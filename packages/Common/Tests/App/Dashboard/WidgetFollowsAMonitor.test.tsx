import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  RenderResult,
  act,
  cleanup,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A WIDGET THAT FOLLOWS A MONITOR (issue #16498).
 *
 * A Value or a chart widget can follow one monitor: while that monitor is
 * not operational the widget says its status, in its color, and it goes back
 * by itself once the monitor recovers. What it must never do is keep saying
 * "Offline" of a monitor nobody checks any more: one that was deleted,
 * archived or turned off holds the last status it had, for good. Of those
 * the widget says nothing, and shows its own value.
 *
 * Each of the four widgets is drawn here by its real host. The reads of
 * monitors are answered by a stand-in for the server that keeps monitors as
 * OneUptime does, with every flag, and applies the filter it is sent: it
 * knows each field by name, so a filter the widget stopped sending, or sent
 * under another name, changes what is drawn. What the public route answers
 * is public_dashboard_lists_pg.rs's to hold.
 */

const fetchResultsMock: MockFunction = getJestMockFunction();
const fetchTimeSeriesMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();

const PROJECT_ID: string = "10000000-0000-4000-8000-000000016498";

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/Utils/Metrics",
  () => {
    return {
      __esModule: true,
      default: {
        fetchResults: (...args: Array<any>) => {
          return fetchResultsMock(...args);
        },
        clearQueryTopNOverridesForScope: () => {
          return undefined;
        },
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Utils/DataSourceQuery",
  () => {
    return {
      __esModule: true,
      default: {
        fetchTimeSeries: (...args: Array<any>) => {
          return fetchTimeSeriesMock(...args);
        },
        fetchPublicTimeSeries: (...args: Array<any>) => {
          return fetchTimeSeriesMock(...args);
        },
        getAttributeKeys: () => {
          return [];
        },
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/Utils/UseEventTimeReferenceLines",
  () => {
    return {
      __esModule: true,
      default: () => {
        return { lines: [], markerCount: 0 };
      },
    };
  },
);

// The plot is not under test: the heading above it is.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/MetricCharts",
  () => {
    const react: typeof React = jest.requireActual("react") as typeof React;

    return {
      __esModule: true,
      default: () => {
        return react.createElement("div", { "data-testid": "metric-charts" });
      },
    };
  },
);

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return "10000000-0000-4000-8000-000000016498";
      },
    },
  };
});

import DashboardChartComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardChartComponent";
import DashboardDataSourceChartComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardDataSourceChartComponent";
import DashboardDataSourceValueComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardDataSourceValueComponent";
import DashboardValueComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardValueComponent";
import { DashboardBaseComponentProps } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardBaseComponent";
import { FOLLOWED_STATUS_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardMetricChartHeading";
import {
  VALUE_WIDGET_NUMBER_TEST_ID,
  VALUE_WIDGET_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/ValueWidgetView";
import {
  PublicDashboardContext,
  setPublicDashboardContext,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Utils/PublicDashboardContext";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import Color from "../../../Types/Color";
import DashboardChartType from "../../../Types/Dashboard/Chart/ChartType";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import DashboardBaseComponent from "../../../Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardViewConfig from "../../../Types/Dashboard/DashboardViewConfig";
import { PROJECT_METRICS_DATA_SOURCE_ID } from "../../../Types/DataSource/ProjectMetricsDataSource";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import MetricsAggregationType from "../../../Types/Metrics/MetricsAggregationType";
import ObjectID from "../../../Types/ObjectID";
import RangeStartAndEndDateTime from "../../../Types/Time/RangeStartAndEndDateTime";
import TimeRange from "../../../Types/Time/TimeRange";

const COMPONENT_ID: ObjectID = new ObjectID(
  "c0000000-0000-4000-8000-000000016498",
);
const DASHBOARD_ID: string = "d0000000-0000-4000-8000-000000016498";
const MONITOR_ID: string = "a0000000-0000-4000-8000-000000016498";
const OTHER_MONITOR_ID: string = "a0000000-0000-4000-8000-000000016499";

const RANGE_START: Date = new Date("2026-12-29T09:00:00.000Z");

const RANGE: RangeStartAndEndDateTime = {
  range: TimeRange.CUSTOM,
  startAndEndDate: new InBetween<Date>(
    RANGE_START,
    new Date("2026-12-29T10:00:00.000Z"),
  ),
};

const VIEW_CONFIG: DashboardViewConfig = {
  _type: ObjectType.DashboardViewConfig,
  components: [],
  heightInDashboardUnits: 60,
};

// A monitor as the server keeps it.
interface StoredMonitor {
  _id: string;
  projectId: string;
  isArchived: boolean;
  disableActiveMonitoring: boolean;
  isDeleted: boolean;
  currentMonitorStatus: {
    projectId: string;
    name: string;
    color: string;
    isOperationalState: boolean;
  };
}

const OFFLINE: StoredMonitor["currentMonitorStatus"] = {
  projectId: PROJECT_ID,
  name: "Offline",
  color: "#e03131",
  isOperationalState: false,
};

const OPERATIONAL: StoredMonitor["currentMonitorStatus"] = {
  projectId: PROJECT_ID,
  name: "Operational",
  color: "#2f9e44",
  isOperationalState: true,
};

let monitors: Array<StoredMonitor> = [];
let isServerDown: boolean = false;

function keep(changes: Partial<StoredMonitor>): void {
  const id: string = changes._id || MONITOR_ID;
  const kept: StoredMonitor = monitors.find(
    (monitor: StoredMonitor): boolean => {
      return monitor._id === id;
    },
  ) || {
    _id: id,
    projectId: PROJECT_ID,
    isArchived: false,
    disableActiveMonitoring: false,
    isDeleted: false,
    currentMonitorStatus: OPERATIONAL,
  };

  monitors = [
    ...monitors.filter((monitor: StoredMonitor): boolean => {
      return monitor._id !== id;
    }),
    { ...kept, ...changes },
  ];
}

function fits(record: Record<string, unknown>, query: JSONObject): boolean {
  return Object.entries(query).every(
    ([field, wanted]: [string, unknown]): boolean => {
      if (!(field in record)) {
        throw new Error(`The server keeps no ${field} of a monitor.`);
      }

      const kept: unknown = record[field];

      return kept !== null && typeof kept === "object"
        ? fits(kept as Record<string, unknown>, wanted as JSONObject)
        : String(kept) === String(wanted);
    },
  );
}

/*
 * What the widget may read of a monitor: its status's name and color. The
 * model is made of the fields asked for, so one it draws without asking for
 * would be missing.
 */
function answer(select: JSONObject): Monitor {
  expect(select).toEqual({ currentMonitorStatus: { name: true, color: true } });

  const status: MonitorStatus = new MonitorStatus();
  status.name = OFFLINE.name;
  status.color = new Color(OFFLINE.color);

  const monitor: Monitor = new Monitor();
  monitor.currentMonitorStatus = status;

  return monitor;
}

type WidgetKind = "Value" | "Data Source Value" | "Chart" | "Data Source Chart";

const WIDGETS: ReadonlyArray<WidgetKind> = [
  "Value",
  "Data Source Value",
  "Chart",
  "Data Source Chart",
];

const isValueWidget: (kind: WidgetKind) => boolean = (
  kind: WidgetKind,
): boolean => {
  return kind === "Value" || kind === "Data Source Value";
};

const METRIC_QUERY: JSONObject = {
  metricAliasData: { metricVariable: "a" },
  metricQueryData: {
    filterData: {
      metricName: "firewall.interface.utilization",
      aggegationType: MetricsAggregationType.Avg,
    },
  },
};

const DATA_SOURCE_QUERY: JSONObject = {
  id: "q1",
  dataSourceId: PROJECT_METRICS_DATA_SOURCE_ID,
  query: "max(firewall_interface_utilization)",
};

function baseProps(refreshTick: number): DashboardBaseComponentProps {
  return {
    componentId: COMPONENT_ID,
    isEditMode: false,
    isSelected: false,
    key: "follows-a-monitor",
    onComponentUpdate: (): void => {
      // Neither widget writes back through this.
    },
    totalCurrentDashboardWidthInPx: 1200,
    dashboardCanvasTopInPx: 0,
    dashboardCanvasLeftInPx: 0,
    dashboardCanvasWidthInPx: 1200,
    dashboardCanvasHeightInPx: 900,
    dashboardComponentHeightInPx: 260,
    dashboardComponentWidthInPx: 420,
    dashboardViewConfig: VIEW_CONFIG,
    dashboardStartAndEndDate: RANGE,
    metricTypes: [],
    refreshTick: refreshTick,
    dashboardId: DASHBOARD_ID,
  };
}

function element(
  kind: WidgetKind,
  data: { statusMonitorId: unknown; refreshTick?: number | undefined },
): React.ReactElement {
  const component: (
    type: DashboardComponentType,
    settings: JSONObject,
  ) => DashboardBaseComponent = (
    type: DashboardComponentType,
    settings: JSONObject,
  ): DashboardBaseComponent => {
    return {
      _type: ObjectType.DashboardComponent,
      componentId: COMPONENT_ID,
      componentType: type,
      topInDashboardUnits: 0,
      leftInDashboardUnits: 0,
      widthInDashboardUnits: 6,
      heightInDashboardUnits: 3,
      minWidthInDashboardUnits: 1,
      minHeightInDashboardUnits: 1,
      arguments: { ...settings, statusMonitorId: data.statusMonitorId },
    } as unknown as DashboardBaseComponent;
  };
  const props: DashboardBaseComponentProps = baseProps(data.refreshTick || 0);

  switch (kind) {
    case "Value":
      return (
        <DashboardValueComponentElement
          {...props}
          component={
            component(DashboardComponentType.Value, {
              title: "Core uplink",
              metricQueryConfig: METRIC_QUERY,
            }) as any
          }
        />
      );
    case "Data Source Value":
      return (
        <DashboardDataSourceValueComponentElement
          {...props}
          component={
            component(DashboardComponentType.DataSourceValue, {
              title: "Core uplink",
              query: DATA_SOURCE_QUERY,
            }) as any
          }
        />
      );
    case "Chart":
      return (
        <DashboardChartComponentElement
          {...props}
          component={
            component(DashboardComponentType.Chart, {
              chartTitle: "Core uplink",
              chartType: DashboardChartType.Line,
              metricQueryConfigs: [METRIC_QUERY],
            }) as any
          }
        />
      );
    case "Data Source Chart":
      return (
        <DashboardDataSourceChartComponentElement
          {...props}
          component={
            component(DashboardComponentType.DataSourceChart, {
              chartTitle: "Core uplink",
              chartType: DashboardChartType.Line,
              queries: [DATA_SOURCE_QUERY],
            }) as any
          }
        />
      );
  }
}

// The widget's own value: 42, or its plot.
async function showsItsOwnValue(kind: WidgetKind): Promise<void> {
  if (isValueWidget(kind)) {
    await waitFor(() => {
      expect(screen.getByTestId(VALUE_WIDGET_NUMBER_TEST_ID)).toHaveTextContent(
        /^42(\.0+)?$/,
      );
    });
  } else {
    expect(await screen.findByTestId("metric-charts")).toBeInTheDocument();
    expect(await screen.findByText("Core uplink")).toBeInTheDocument();
  }

  await waitFor(() => {
    expect(screen.queryByText("Offline")).not.toBeInTheDocument();
  });
}

// "Offline", and beside it what the widget shows of its own.
async function saysOffline(kind: WidgetKind): Promise<void> {
  if (isValueWidget(kind)) {
    await waitFor(() => {
      expect(screen.getByTestId(VALUE_WIDGET_NUMBER_TEST_ID)).toHaveTextContent(
        /^Offline\s?42(\.0+)?$/,
      );
    });
    return;
  }

  expect(await screen.findByTestId(FOLLOWED_STATUS_TEST_ID)).toHaveTextContent(
    /^Offline$/,
  );
  expect(await screen.findByTestId("metric-charts")).toBeInTheDocument();
}

// The reads it waits for: another refresh reads the monitor again.
async function readAgain(
  result: RenderResult,
  kind: WidgetKind,
  data: { statusMonitorId?: unknown; refreshTick: number },
): Promise<void> {
  const reads: number = getListMock.mock.calls.length;

  await act(async () => {
    result.rerender(
      element(kind, {
        statusMonitorId: data.statusMonitorId ?? MONITOR_ID,
        refreshTick: data.refreshTick,
      }),
    );
  });
  await waitFor(() => {
    expect(getListMock.mock.calls.length).toBeGreaterThan(reads);
  });
}

beforeEach(() => {
  monitors = [];
  isServerDown = false;

  const points: Array<{ timestamp: Date; value: number }> = [0, 20, 40].map(
    (minute: number) => {
      return {
        timestamp: new Date(RANGE_START.getTime() + minute * 60 * 1000),
        value: 42,
        attributes: {},
      };
    },
  );

  fetchResultsMock.mockReset();
  fetchResultsMock.mockImplementation(async () => {
    return [{ data: points }];
  });
  fetchTimeSeriesMock.mockReset();
  fetchTimeSeriesMock.mockImplementation(async () => {
    return { data: points, truncated: false };
  });
  getListMock.mockReset();
  getListMock.mockImplementation(
    async (request: {
      modelType: unknown;
      query: JSONObject;
      select: JSONObject;
      limit: number;
    }) => {
      expect(request.modelType).toBe(Monitor);

      if (isServerDown) {
        throw new Error("The server cannot be reached.");
      }

      const data: Array<Monitor> = monitors
        .filter((monitor: StoredMonitor): boolean => {
          return (
            !monitor.isDeleted &&
            fits(monitor as unknown as Record<string, unknown>, request.query)
          );
        })
        .slice(0, request.limit)
        .map((): Monitor => {
          return answer(request.select);
        });

      return { data, count: data.length, skip: 0, limit: request.limit };
    },
  );
});

afterEach(() => {
  cleanup();
  setPublicDashboardContext(null);
});

describe.each(WIDGETS)(
  "a %s widget that follows a monitor",
  (kind: WidgetKind) => {
    test("says its status while it is down, and goes back by itself once it recovers", async () => {
      keep({ currentMonitorStatus: OFFLINE });

      const result: RenderResult = render(
        element(kind, { statusMonitorId: MONITOR_ID }),
      );

      await saysOffline(kind);

      keep({ currentMonitorStatus: OPERATIONAL });
      await readAgain(result, kind, { refreshTick: 1 });
      await showsItsOwnValue(kind);

      keep({ currentMonitorStatus: OFFLINE });
      await readAgain(result, kind, { refreshTick: 2 });
      await saysOffline(kind);
    });

    /*
     * What became of it while its status was Offline, which it holds for good:
     * nothing checks it any more.
     */
    test.each([
      ["deleted", { isDeleted: true }],
      ["archived", { isArchived: true }],
      ["turned off", { disableActiveMonitoring: true }],
    ] as Array<[string, Partial<StoredMonitor>]>)(
      "that is %s: it shows its own value, never a stale Offline",
      async (_what: string, becomes: Partial<StoredMonitor>) => {
        keep({ currentMonitorStatus: OFFLINE });

        const result: RenderResult = render(
          element(kind, { statusMonitorId: MONITOR_ID }),
        );

        await saysOffline(kind);

        // On a board that is open: at its next refresh.
        keep(becomes);
        await readAgain(result, kind, { refreshTick: 1 });
        await showsItsOwnValue(kind);

        // And on one opened after.
        cleanup();
        render(element(kind, { statusMonitorId: MONITOR_ID }));
        await waitFor(() => {
          expect(getListMock.mock.calls.length).toBe(3);
        });
        await showsItsOwnValue(kind);
      },
    );

    test("that was never there, or is another project's: it shows its own value", async () => {
      keep({
        projectId: "10000000-0000-4000-8000-000000099999",
        currentMonitorStatus: OFFLINE,
      });
      render(element(kind, { statusMonitorId: MONITOR_ID }));
      await showsItsOwnValue(kind);

      cleanup();
      render(element(kind, { statusMonitorId: OTHER_MONITOR_ID }));
      await showsItsOwnValue(kind);
    });

    test("keeps what the last read said when one fails, and believes the next that answers", async () => {
      keep({ currentMonitorStatus: OFFLINE });

      const result: RenderResult = render(
        element(kind, { statusMonitorId: MONITOR_ID }),
      );

      await saysOffline(kind);

      isServerDown = true;
      keep({ isArchived: true });
      await readAgain(result, kind, { refreshTick: 1 });
      await saysOffline(kind);

      isServerDown = false;
      await readAgain(result, kind, { refreshTick: 2 });
      await showsItsOwnValue(kind);
    });

    test("whose first read fails: it shows its own value", async () => {
      isServerDown = true;
      keep({ currentMonitorStatus: OFFLINE });
      render(element(kind, { statusMonitorId: MONITOR_ID }));
      await showsItsOwnValue(kind);
    });

    test("another one picked: nothing of the first is said of it", async () => {
      keep({ currentMonitorStatus: OFFLINE });
      keep({ _id: OTHER_MONITOR_ID, currentMonitorStatus: OPERATIONAL });

      const result: RenderResult = render(
        element(kind, { statusMonitorId: MONITOR_ID }),
      );

      await saysOffline(kind);
      await readAgain(result, kind, {
        statusMonitorId: OTHER_MONITOR_ID,
        refreshTick: 0,
      });
      await showsItsOwnValue(kind);
    });

    test("on a public dashboard asks by itself alone, and draws a status that names no monitor", async () => {
      setPublicDashboardContext({
        dashboardId: new ObjectID(DASHBOARD_ID),
        apiUrl: {
          toString: (): string => {
            return "http://localhost/public-dashboard-api";
          },
        },
        apiClient: {},
      } as unknown as PublicDashboardContext);
      getListMock.mockImplementation(async (request: JSONObject) => {
        return {
          data: [answer(request["select"] as JSONObject)],
          count: 1,
          skip: 0,
          limit: 1,
        };
      });

      // What the server sends the page in the id's place.
      render(element(kind, { statusMonitorId: "followed" }));
      await waitFor(() => {
        expect(screen.getAllByText("Offline").length).toBeGreaterThan(0);
      });

      const options: {
        overrideRequestUrl: unknown;
        additionalRequestBody: any;
      } = (getListMock.mock.calls[0]![0] as { requestOptions: any })
        .requestOptions;

      expect(String(options.overrideRequestUrl)).toBe(
        `http://localhost/public-dashboard-api/resource-list/${DASHBOARD_ID}/monitor-status`,
      );
      expect(options.additionalRequestBody["componentId"]).toBe(
        COMPONENT_ID.toString(),
      );
      expect(JSON.stringify(options.additionalRequestBody)).not.toContain(
        "followed",
      );
    });
  },
);

describe("a widget that follows no monitor", () => {
  test.each(WIDGETS)("%s: nothing is asked for", async (kind: WidgetKind) => {
    for (const none of [undefined, null, "", "  "]) {
      cleanup();
      render(element(kind, { statusMonitorId: none }));
      await showsItsOwnValue(kind);
    }

    expect(getListMock).not.toHaveBeenCalled();
  });
});

describe("the first draw of a Value widget that follows a monitor", () => {
  test("waits for the status: no number in its everyday look that then turns red", async () => {
    let settle: (data: unknown) => void = (): void => {
      // Set by the read below.
    };

    keep({ currentMonitorStatus: OFFLINE });
    getListMock.mockImplementation(() => {
      return new Promise((resolve: (data: unknown) => void) => {
        settle = resolve;
      });
    });
    render(element("Value", { statusMonitorId: MONITOR_ID }));
    await waitFor(() => {
      expect(fetchResultsMock).toHaveBeenCalled();
    });
    await act(async () => {
      await Promise.resolve();
    });

    expect(screen.getByTestId(VALUE_WIDGET_TEST_ID)).toHaveAttribute(
      "data-state",
      "loading",
    );

    await act(async () => {
      settle({
        data: [answer({ currentMonitorStatus: { name: true, color: true } })],
        count: 1,
        skip: 0,
        limit: 1,
      });
    });
    await saysOffline("Value");
  });
});
