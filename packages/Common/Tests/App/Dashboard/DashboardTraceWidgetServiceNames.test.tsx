import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * What the trace widgets call the services they are split by (issue #18126).
 *
 * The server answers a split by service with the services' IDs, and the Traces
 * page names them. The Trace Table widget "Services Overview" of a template,
 * and a Trace Chart by service, drew the IDs.
 *
 * Both widgets are mounted for real against a mocked analytics endpoint and a
 * mocked list of services. recharts is replaced by probes that print what each
 * Bar is handed (jsdom has no layout to draw a chart in).
 */

const apiPostMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();

/*
 * The arrow wrappers are load bearing: jest.mock is hoisted above the
 * compiled requires, so the mock variables above are still unassigned when
 * the factories run.
 */
jest.mock("recharts", () => {
  const ReactInFactory: typeof React = jest.requireActual(
    "react",
  ) as typeof React;

  const box: (props: any) => React.ReactElement = (
    props: any,
  ): React.ReactElement => {
    return ReactInFactory.createElement("div", {}, props.children);
  };

  const nothing: () => null = (): null => {
    return null;
  };

  return {
    __esModule: true,
    ResponsiveContainer: box,
    BarChart: box,
    LineChart: box,
    AreaChart: box,
    Bar: (props: any): React.ReactElement => {
      return ReactInFactory.createElement("span", {
        "data-testid": "chart-bar",
        "data-key": props.dataKey,
        "data-name": props.name,
      });
    },
    Line: nothing,
    Area: nothing,
    CartesianGrid: nothing,
    XAxis: nothing,
    YAxis: nothing,
    Tooltip: nothing,
    ReferenceArea: nothing,
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<any>) => {
        return apiPostMock(...args);
      },
      getFriendlyErrorMessage: (error: Error) => {
        return error.message;
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
      getCommonHeaders: () => {
        return {};
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return "11111111-1111-4111-8111-111111111111";
      },
    },
  };
});

import DashboardTraceChartComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardTraceChartComponent";
import DashboardTraceTableComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardTraceTableComponent";
import { DashboardBaseComponentProps } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardBaseComponent";
import { getDashboardWidgetSortHeaderTestId } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardWidgetSortCopy";
import Service from "../../../Models/DatabaseModels/Service";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import DashboardTraceChartComponent from "../../../Types/Dashboard/DashboardComponents/DashboardTraceChartComponent";
import DashboardTraceTableComponent from "../../../Types/Dashboard/DashboardComponents/DashboardTraceTableComponent";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import RangeStartAndEndDateTime from "../../../Types/Time/RangeStartAndEndDateTime";
import TimeRange from "../../../Types/Time/TimeRange";
import TelemetryEntityNameResolver from "../../../UI/Utils/Telemetry/TelemetryEntityNames";

const CHECKOUT: string = "aaaaaaaa-0000-4000-8000-000000000001";
const PAYMENT: string = "aaaaaaaa-0000-4000-8000-000000000002";
// The other service that is called "payment".
const OLD_PAYMENT: string = "bbbbbbbb-0000-4000-8000-000000000003";
const DELETED: string = "cccccccc-0000-4000-8000-000000000004";

const NAMES: Record<string, string> = {
  [CHECKOUT]: "checkout",
  [PAYMENT]: "payment",
  [OLD_PAYMENT]: "payment",
};

const COMPONENT_ID: ObjectID = new ObjectID(
  "c0000000-0000-4000-8000-0000000000bb",
);

const DASHBOARD_RANGE: RangeStartAndEndDateTime = {
  range: TimeRange.CUSTOM,
  startAndEndDate: new InBetween<Date>(
    new Date("2026-10-19T10:00:00.000Z"),
    new Date("2026-10-19T11:00:00.000Z"),
  ),
};

const FIRST_BAR: string = "2026-10-19T10:00:00.000Z";
const SECOND_BAR: string = "2026-10-19T10:01:00.000Z";

type BasePropsFunction = () => DashboardBaseComponentProps;

const baseProps: BasePropsFunction = (): DashboardBaseComponentProps => {
  return {
    componentId: COMPONENT_ID,
    isEditMode: false,
    isSelected: false,
    key: "trace-widget",
    onComponentUpdate: (): void => {
      // Neither widget writes back through this.
    },
    totalCurrentDashboardWidthInPx: 1200,
    dashboardCanvasTopInPx: 0,
    dashboardCanvasLeftInPx: 0,
    dashboardCanvasWidthInPx: 1200,
    dashboardCanvasHeightInPx: 800,
    dashboardComponentHeightInPx: 400,
    dashboardComponentWidthInPx: 800,
    dashboardViewConfig: {
      _type: ObjectType.DashboardViewConfig,
      components: [],
      heightInDashboardUnits: 60,
    },
    dashboardStartAndEndDate: DASHBOARD_RANGE,
    metricTypes: [],
    refreshTick: 0,
  };
};

type RenderSplitFunction = (groupByAttribute: string) => void;

const renderTable: RenderSplitFunction = (groupByAttribute: string): void => {
  const component: DashboardTraceTableComponent = {
    _type: ObjectType.DashboardComponent,
    componentId: COMPONENT_ID,
    componentType: DashboardComponentType.TraceTable,
    topInDashboardUnits: 0,
    leftInDashboardUnits: 0,
    widthInDashboardUnits: 6,
    heightInDashboardUnits: 5,
    minWidthInDashboardUnits: 4,
    minHeightInDashboardUnits: 3,
    arguments: { title: "Services Overview", groupByAttribute },
  };

  render(
    <DashboardTraceTableComponentElement
      {...baseProps()}
      component={component}
    />,
  );
};

const renderChart: RenderSplitFunction = (groupByAttribute: string): void => {
  const component: DashboardTraceChartComponent = {
    _type: ObjectType.DashboardComponent,
    componentId: COMPONENT_ID,
    componentType: DashboardComponentType.TraceChart,
    topInDashboardUnits: 0,
    leftInDashboardUnits: 0,
    widthInDashboardUnits: 6,
    heightInDashboardUnits: 4,
    minWidthInDashboardUnits: 3,
    minHeightInDashboardUnits: 3,
    arguments: { metric: "count", groupByAttribute },
  };

  render(
    <DashboardTraceChartComponentElement
      {...baseProps()}
      component={component}
    />,
  );
};

type AnswerFunction = (key: string, values: Array<string>) => void;

// The rows of a table split by `key`, the busiest value first.
const answerTable: AnswerFunction = (
  key: string,
  values: Array<string>,
): void => {
  apiPostMock.mockImplementation(async () => {
    return {
      data: {
        data: values.map((value: string, index: number): JSONObject => {
          return {
            groupValues: { [key]: value },
            count: 100 - index,
            errorCount: 0,
            avgDurationMs: 12,
            p50DurationMs: 10,
            p90DurationMs: 20,
            p95DurationMs: 25,
            p99DurationMs: 30,
            minDurationMs: 1,
            maxDurationMs: 40,
          };
        }),
      },
    };
  });
};

// Two bars of each value.
const answerChart: AnswerFunction = (
  key: string,
  values: Array<string>,
): void => {
  apiPostMock.mockImplementation(async () => {
    return {
      data: {
        data: [FIRST_BAR, SECOND_BAR].flatMap(
          (time: string): Array<JSONObject> => {
            return values.map((value: string): JSONObject => {
              return { time, value: 5, groupValues: { [key]: value } };
            });
          },
        ),
      },
    };
  });
};

type TextsFunction = () => Array<string>;

// What the table calls each row: the cell after the row's number.
const groupCells: TextsFunction = (): Array<string> => {
  return Array.from(document.querySelectorAll("tbody tr")).map(
    (row: Element): string => {
      return (row.querySelectorAll("td")[1]?.textContent || "").trim();
    },
  );
};

// What the legend calls each line, in order.
const legend: TextsFunction = (): Array<string> => {
  return Array.from(
    document.querySelectorAll('span[style*="background-color"]'),
  ).map((swatch: Element): string => {
    return swatch.parentElement?.textContent || "";
  });
};

// Each bar the chart is made of, as "key: name in the tooltip".
const bars: TextsFunction = (): Array<string> => {
  return screen.getAllByTestId("chart-bar").map((bar: HTMLElement): string => {
    return `${bar.getAttribute("data-key")}: ${bar.getAttribute("data-name")}`;
  });
};

beforeEach(() => {
  TelemetryEntityNameResolver.clearCache();
  window.localStorage.clear();
  getListMock.mockImplementation(
    async (request: { modelType: unknown; query: { _id: unknown } }) => {
      if (request.modelType !== Service) {
        return { data: [], count: 0 };
      }

      // Every service there is; the lookup keeps those it asked for.
      const services: Array<Service> = Object.keys(NAMES).map(
        (id: string): Service => {
          const service: Service = new Service();
          service.id = new ObjectID(id);
          service.name = NAMES[id]!;
          return service;
        },
      );

      return { data: services, count: services.length };
    },
  );
});

afterEach(() => {
  cleanup();
  jest.clearAllMocks();
});

describe("a trace table by service", () => {
  test("says the services' names, and the ID of one that is gone", async () => {
    answerTable("primaryEntityId", [CHECKOUT, DELETED, PAYMENT]);
    renderTable("primaryEntityId");

    await screen.findByText("checkout");
    expect(groupCells()).toEqual(["checkout", DELETED, "payment"]);
    expect(screen.queryByText(CHECKOUT)).not.toBeInTheDocument();

    // The split holds services only, so no other table is asked.
    expect(getListMock).toHaveBeenCalledTimes(1);
    expect(
      (getListMock.mock.calls[0]![0] as { modelType: unknown }).modelType,
    ).toBe(Service);
  });

  test("tells two services of one name apart", async () => {
    answerTable("primaryEntityId", [PAYMENT, CHECKOUT, OLD_PAYMENT]);
    renderTable("primaryEntityId");

    await screen.findByText("checkout");
    expect(groupCells()).toEqual([
      "payment (Service · aaaaaaaa)",
      "checkout",
      "payment (Service · bbbbbbbb)",
    ]);
  });

  test("shows the IDs when the services cannot be read", async () => {
    getListMock.mockImplementation(async () => {
      throw new Error("forbidden");
    });
    answerTable("primaryEntityId", [CHECKOUT, PAYMENT]);
    renderTable("primaryEntityId");

    await screen.findByText(CHECKOUT);
    await waitFor(() => {
      expect(getListMock).toHaveBeenCalled();
    });
    expect(groupCells()).toEqual([CHECKOUT, PAYMENT]);
    expect(screen.queryByText("forbidden")).not.toBeInTheDocument();
  });

  test("does not sort by its service column, which the server knows by ID only", async () => {
    answerTable("primaryEntityId", [CHECKOUT, PAYMENT]);
    renderTable("primaryEntityId");

    await screen.findByText("checkout");
    expect(screen.getByText("Service")).toBeInTheDocument();
    expect(
      screen.queryByTestId(getDashboardWidgetSortHeaderTestId("group")),
    ).not.toBeInTheDocument();
    expect(
      screen.getByTestId(getDashboardWidgetSortHeaderTestId("count")),
    ).toBeInTheDocument();
  });

  test("leaves the names of any other split as the server answers them", async () => {
    // The server names hosts by itself, and a host that is gone has its ID.
    answerTable("hostId", ["web-1", CHECKOUT]);
    renderTable("hostId");

    await screen.findByText("web-1");
    expect(groupCells()).toEqual(["web-1", CHECKOUT]);
    expect(getListMock).not.toHaveBeenCalled();
  });
});

describe("a trace chart by service", () => {
  test("names its lines, in the legend and in the tooltip, and keeps them by ID", async () => {
    answerChart("primaryEntityId", [CHECKOUT, PAYMENT, DELETED, OLD_PAYMENT]);
    renderChart("primaryEntityId");

    await screen.findByText("checkout");
    expect(legend()).toEqual([
      "checkout",
      "payment (Service · aaaaaaaa)",
      DELETED,
      "payment (Service · bbbbbbbb)",
    ]);
    expect(bars()).toEqual([
      `${CHECKOUT}: checkout`,
      `${PAYMENT}: payment (Service · aaaaaaaa)`,
      `${DELETED}: ${DELETED}`,
      `${OLD_PAYMENT}: payment (Service · bbbbbbbb)`,
    ]);
  });

  test("leaves the names of any other split as the server answers them", async () => {
    answerChart("url.host", ["api.example.com", "www.example.com"]);
    renderChart("url.host");

    await screen.findByText("api.example.com");
    expect(legend()).toEqual(["api.example.com", "www.example.com"]);
    expect(getListMock).not.toHaveBeenCalled();
  });
});
