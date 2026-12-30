// UX rule: Docs/ux/README.md#empty-states-and-suggestions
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
 * WHY A WIDGET IS EMPTY (issue #22007).
 *
 * A Data Source widget whose query over the project's metrics comes back empty
 * says under "No data" why: a name that is no metric, a label it does not
 * have, or nothing in this time range. The server is asked only then - a query
 * with results costs nothing more - and never by a public dashboard, or about
 * another system's query.
 *
 * The four widgets are their real hosts, with the real client: the answers of
 * the queries and of the question are the stand-ins.
 */

const fetchTimeSeriesMock: MockFunction = getJestMockFunction();
const fetchTableMock: MockFunction = getJestMockFunction();
const postMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();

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
        fetchTable: (...args: Array<any>) => {
          return fetchTableMock(...args);
        },
        fetchPublicTable: (...args: Array<any>) => {
          return fetchTableMock(...args);
        },
        getAttributeKeys: () => {
          return [];
        },
      },
    };
  },
);

// The plot is not under test: what a chart without points draws is its own.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/MetricCharts",
  () => {
    const react: typeof React = jest.requireActual("react") as typeof React;
    const { default: NoDataMessage } = jest.requireActual(
      "../../../UI/Components/Charts/ChartGroup/NoDataMessage",
    ) as { default: React.FunctionComponent };

    return {
      __esModule: true,
      default: (props: { metricResults: Array<{ data: Array<unknown> }> }) => {
        const isEmpty: boolean = props.metricResults.every(
          (result: { data: Array<unknown> }): boolean => {
            return result.data.length === 0;
          },
        );

        return isEmpty
          ? react.createElement(NoDataMessage)
          : react.createElement("div", { "data-testid": "metric-charts" });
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

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<any>) => {
        return postMock(...args);
      },
      getFriendlyErrorMessage: (err: Error): string => {
        return err.message;
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: () => {
        return {};
      },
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
        return "10000000-0000-4000-8000-000000022007";
      },
    },
  };
});

import DashboardDataSourceChartComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardDataSourceChartComponent";
import DashboardDataSourceGaugeComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardDataSourceGaugeComponent";
import DashboardDataSourceTableComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardDataSourceTableComponent";
import DashboardDataSourceValueComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardDataSourceValueComponent";
import { DashboardBaseComponentProps } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardBaseComponent";
import { DASHBOARD_WIDGET_NO_DATA_REASON_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardWidgetSetupCopy";
import {
  PublicDashboardContext,
  setPublicDashboardContext,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Utils/PublicDashboardContext";
import { EmptyWidgetQuery } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Utils/UseWhyWidgetIsEmpty";
import { EMPTY_PROMQL_REASONS_KEPT_FOR_MS } from "../../../../App/FeatureSet/Dashboard/src/Utils/EmptyPromQLQuery";
import { CHART_NO_DATA_REASON_TEST_ID } from "../../../UI/Components/Charts/ChartGroup/NoDataMessage";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import Color from "../../../Types/Color";
import DashboardChartType from "../../../Types/Dashboard/Chart/ChartType";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import DashboardVariable, {
  DashboardVariableType,
} from "../../../Types/Dashboard/DashboardVariable";
import DashboardViewConfig from "../../../Types/Dashboard/DashboardViewConfig";
import { PROJECT_METRICS_DATA_SOURCE_ID } from "../../../Types/DataSource/ProjectMetricsDataSource";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import RangeStartAndEndDateTime from "../../../Types/Time/RangeStartAndEndDateTime";
import TimeRange from "../../../Types/Time/TimeRange";

const COMPONENT_ID: ObjectID = new ObjectID(
  "c0000000-0000-4000-8000-000000022007",
);
const CONNECTED_SOURCE_ID: string = "50000000-0000-4000-8000-000000022007";

const START: Date = new Date("2026-12-29T09:00:00.000Z");
const END: Date = new Date("2026-12-29T10:00:00.000Z");

const VIEW_CONFIG: DashboardViewConfig = {
  _type: ObjectType.DashboardViewConfig,
  components: [],
  heightInDashboardUnits: 60,
};

type WidgetKind = "Value" | "Gauge" | "Chart" | "Table";

const WIDGETS: ReadonlyArray<WidgetKind> = ["Value", "Gauge", "Chart", "Table"];

// The line of a widget that found nothing, which it has said all along.
const SAYS_NO_DATA: Record<WidgetKind, string> = {
  Value: "No data for the selected time range",
  Gauge: "No data for the selected time range",
  Chart: "No data available",
  Table: "No rows returned.",
};

const UNKNOWN_METRIC: JSONObject = {
  kind: "UnknownMetric",
  metric: "http_requsts_total",
  suggestions: ["http_requests_total"],
};

const UNKNOWN_METRIC_SAID: string =
  "There is no metric called http_requsts_total. Did you mean http_requests_total?";

/*
 * What was asked is kept for the page's life, so each test has a query of its
 * own: a test number in a label.
 */
let testNumber: number = 0;
let query: string = "";

interface Drawing {
  queries?: Array<{ query: string; dataSourceId?: string }>;
  settings?: JSONObject;
  variables?: Array<DashboardVariable>;
  refreshTick?: number;
  onEmptyQueriesChange?: (
    emptyQueries: ReadonlyArray<EmptyWidgetQuery>,
  ) => void;
  range?: RangeStartAndEndDateTime;
}

function element(kind: WidgetKind, drawing: Drawing = {}): React.ReactElement {
  const queries: Array<JSONObject> = (drawing.queries || [{ query }]).map(
    (
      item: { query: string; dataSourceId?: string },
      index: number,
    ): JSONObject => {
      return {
        id: `q${index + 1}`,
        dataSourceId: item.dataSourceId || PROJECT_METRICS_DATA_SOURCE_ID,
        query: item.query,
      };
    },
  );
  const component: (
    type: DashboardComponentType,
    settings: JSONObject,
  ) => any = (type: DashboardComponentType, settings: JSONObject): any => {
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
      arguments: { ...settings, ...drawing.settings },
    };
  };
  const props: DashboardBaseComponentProps = {
    componentId: COMPONENT_ID,
    isEditMode: false,
    isSelected: false,
    key: "why-empty",
    onComponentUpdate: (): void => {
      // None of the four writes back through this.
    },
    totalCurrentDashboardWidthInPx: 1200,
    dashboardCanvasTopInPx: 0,
    dashboardCanvasLeftInPx: 0,
    dashboardCanvasWidthInPx: 1200,
    dashboardCanvasHeightInPx: 900,
    dashboardComponentHeightInPx: 260,
    dashboardComponentWidthInPx: 420,
    dashboardViewConfig: VIEW_CONFIG,
    dashboardStartAndEndDate: drawing.range || {
      range: TimeRange.CUSTOM,
      startAndEndDate: new InBetween<Date>(START, END),
    },
    metricTypes: [],
    refreshTick: drawing.refreshTick || 0,
    variables: drawing.variables,
    onWidgetEmptyQueriesChange: drawing.onEmptyQueriesChange,
  };

  switch (kind) {
    case "Value":
      return (
        <DashboardDataSourceValueComponentElement
          {...props}
          component={component(DashboardComponentType.DataSourceValue, {
            title: "Requests",
            query: queries[0]!,
          })}
        />
      );
    case "Gauge":
      return (
        <DashboardDataSourceGaugeComponentElement
          {...props}
          component={component(DashboardComponentType.DataSourceGauge, {
            gaugeTitle: "Requests",
            query: queries[0]!,
          })}
        />
      );
    case "Chart":
      return (
        <DashboardDataSourceChartComponentElement
          {...props}
          component={component(DashboardComponentType.DataSourceChart, {
            chartTitle: "Requests",
            chartType: DashboardChartType.Line,
            queries,
          })}
        />
      );
    case "Table":
      return (
        <DashboardDataSourceTableComponentElement
          {...props}
          component={component(DashboardComponentType.DataSourceTable, {
            tableTitle: "Requests",
            query: queries[0]!,
          })}
        />
      );
  }
}

function reasonDrawn(): string | null {
  const line: HTMLElement | null =
    screen.queryByTestId(DASHBOARD_WIDGET_NO_DATA_REASON_TEST_ID) ||
    screen.queryByTestId(CHART_NO_DATA_REASON_TEST_ID);

  return line ? line.textContent : null;
}

function asked(): Array<JSONObject> {
  return postMock.mock.calls.map((call: Array<any>): JSONObject => {
    expect(call[0].url.toString()).toMatch(
      /\/telemetry\/metrics\/explain-empty-query$/,
    );

    return call[0].data as JSONObject;
  });
}

function answerWith(...reasons: Array<JSONObject>): void {
  postMock.mockImplementation(async () => {
    return new HTTPResponse<JSONObject>(200, { reasons }, {});
  });
}

const POINTS: Array<JSONObject> = [
  { timestamp: START, value: 42, attributes: {} } as unknown as JSONObject,
];

function answerQueries(data: { isEmpty: (query: string) => boolean }): void {
  const isEmptyFor: (request: any) => boolean = (request: any): boolean => {
    return data.isEmpty(request.queryConfig?.query ?? "");
  };

  fetchTimeSeriesMock.mockImplementation(async (request: any) => {
    return { data: isEmptyFor(request) ? [] : POINTS, truncated: false };
  });
  fetchTableMock.mockImplementation(async (request: any) => {
    return isEmptyFor(request)
      ? { columns: [], rows: [] }
      : {
          columns: [{ key: "value", type: "number" }],
          rows: [{ value: 42 }],
        };
  });
}

// Until its query is answered, and what follows from the answer is drawn.
async function drawn(result: RenderResult): Promise<RenderResult> {
  await waitFor(() => {
    expect(
      fetchTimeSeriesMock.mock.calls.length + fetchTableMock.mock.calls.length,
    ).toBeGreaterThan(0);
  });
  await act(async () => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  });

  return result;
}

beforeEach(() => {
  testNumber += 1;
  query = `sum(rate(http_requsts_total{test="${testNumber}"}[5m]))`;

  fetchTimeSeriesMock.mockReset();
  fetchTableMock.mockReset();
  postMock.mockReset();
  getListMock.mockReset();
  answerQueries({
    isEmpty: (): boolean => {
      return true;
    },
  });
  answerWith(UNKNOWN_METRIC);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  setPublicDashboardContext(null);
});

describe.each(WIDGETS)(
  "a %s widget whose query is empty",
  (kind: WidgetKind) => {
    test("says why, under the line that says it has no data", async () => {
      render(element(kind));

      await waitFor(() => {
        expect(reasonDrawn()).toBe(UNKNOWN_METRIC_SAID);
      });

      const line: HTMLElement = screen.getByText(SAYS_NO_DATA[kind]);
      const reason: HTMLElement = screen.getByText(UNKNOWN_METRIC_SAID);

      expect(
        line.compareDocumentPosition(reason) & Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
      // Gray, as it is no error.
      expect(reason.className).toContain("text-gray-500");
      expect(reason.className).not.toMatch(/red|amber|yellow/);
    });

    test("asks about the query as it ran, over the same time range, once", async () => {
      render(element(kind));
      await waitFor(() => {
        expect(reasonDrawn()).toBe(UNKNOWN_METRIC_SAID);
      });

      expect(asked()).toEqual([
        {
          query,
          startTime: START.toISOString(),
          endTime: END.toISOString(),
          // A table draws the values at the end of the range.
          ...(kind === "Table" ? { isInstant: true } : {}),
        },
      ]);
    });

    test("says the most serious reason alone", async () => {
      answerWith(UNKNOWN_METRIC, { kind: "NothingMatched" });
      render(element(kind));

      await waitFor(() => {
        expect(reasonDrawn()).toBe(UNKNOWN_METRIC_SAID);
      });
      expect(
        screen.queryByText(/The metrics and labels in this query exist/),
      ).toBeNull();
    });

    test("keeps its words while the board refreshes, and does not ask again", async () => {
      const result: RenderResult = render(element(kind));

      await waitFor(() => {
        expect(reasonDrawn()).toBe(UNKNOWN_METRIC_SAID);
      });

      for (const refreshTick of [1, 2, 3]) {
        const calls: number =
          fetchTimeSeriesMock.mock.calls.length +
          fetchTableMock.mock.calls.length;

        result.rerender(element(kind, { refreshTick }));
        // While the query runs again...
        expect(reasonDrawn()).toBe(UNKNOWN_METRIC_SAID);
        await waitFor(() => {
          expect(
            fetchTimeSeriesMock.mock.calls.length +
              fetchTableMock.mock.calls.length,
          ).toBeGreaterThan(calls);
        });
        await drawn(result);
        // ...and once it is answered.
        expect(reasonDrawn()).toBe(UNKNOWN_METRIC_SAID);
      }

      expect(asked()).toHaveLength(1);
    });

    test("says nothing more once the query has results", async () => {
      const result: RenderResult = render(element(kind));

      await waitFor(() => {
        expect(reasonDrawn()).toBe(UNKNOWN_METRIC_SAID);
      });

      answerQueries({
        isEmpty: (): boolean => {
          return false;
        },
      });
      result.rerender(element(kind, { refreshTick: 1 }));

      await waitFor(() => {
        expect(reasonDrawn()).toBeNull();
      });
      expect(screen.queryByText(SAYS_NO_DATA[kind])).toBeNull();
      expect(asked()).toHaveLength(1);
    });

    test("says that it has no data, as it did, where the server gives no reason", async () => {
      postMock.mockImplementation(async () => {
        return new HTTPErrorResponse(503, { message: "Try again." }, {});
      });

      await drawn(render(element(kind)));

      expect(screen.getByText(SAYS_NO_DATA[kind])).toBeInTheDocument();
      expect(asked()).toHaveLength(1);
      expect(reasonDrawn()).toBeNull();
      expect(screen.queryByText(/Try again/)).toBeNull();
    });

    test("asks nothing while there are results", async () => {
      answerQueries({
        isEmpty: (): boolean => {
          return false;
        },
      });

      const result: RenderResult = await drawn(render(element(kind)));

      result.rerender(element(kind, { refreshTick: 1 }));
      await drawn(result);

      expect(asked()).toEqual([]);
    });

    test("asks nothing about another system's query", async () => {
      await drawn(
        render(
          element(kind, {
            queries: [{ query, dataSourceId: CONNECTED_SOURCE_ID }],
          }),
        ),
      );

      expect(screen.getByText(SAYS_NO_DATA[kind])).toBeInTheDocument();
      expect(asked()).toEqual([]);
      expect(reasonDrawn()).toBeNull();
    });

    /*
     * The server would refuse a visitor anyway (promql_why_empty.rs): which
     * metrics and labels a project has is for its people.
     */
    test("asks nothing on a public dashboard, and says no more than that it has no data", async () => {
      setPublicDashboardContext({
        dashboardId: "d0000000-0000-4000-8000-000000022007",
      } as unknown as PublicDashboardContext);

      await drawn(render(element(kind)));

      expect(screen.getByText(SAYS_NO_DATA[kind])).toBeInTheDocument();
      expect(asked()).toEqual([]);
      expect(reasonDrawn()).toBeNull();
    });

    test("asks with the board's variables filled in, and tells the settings the query as it is written", async () => {
      const variables: Array<DashboardVariable> = [
        {
          id: "v1",
          name: "job",
          type: DashboardVariableType.TextInput,
          selectedValue: "checkout",
        } as DashboardVariable,
      ];
      const written: string = `up{job="{{job}}", test="${testNumber}"}`;
      const filled: string = `up{job="checkout", test="${testNumber}"}`;
      const told: Array<ReadonlyArray<EmptyWidgetQuery>> = [];

      render(
        element(kind, {
          queries: [{ query: written }],
          variables,
          onEmptyQueriesChange: (
            emptyQueries: ReadonlyArray<EmptyWidgetQuery>,
          ): void => {
            told.push(emptyQueries);
          },
        }),
      );

      await waitFor(() => {
        expect(asked()).toHaveLength(1);
      });
      expect(asked()[0]!["query"]).toBe(filled);
      expect(told[told.length - 1]).toEqual([
        {
          writtenQuery: written,
          ran: expect.objectContaining({
            query: filled,
            startDate: START,
            endDate: END,
          }),
        },
      ]);
    });

    test("a board that stays open asks again after five minutes, about the time it looks at then", async () => {
      let nowMs: number = Date.now();

      jest.spyOn(Date, "now").mockImplementation((): number => {
        return nowMs;
      });

      const rangeTo: (endMs: number) => RangeStartAndEndDateTime = (
        endMs: number,
      ): RangeStartAndEndDateTime => {
        return {
          range: TimeRange.CUSTOM,
          startAndEndDate: new InBetween<Date>(
            new Date(endMs - 60 * 60 * 1000),
            new Date(endMs),
          ),
        };
      };
      const firstEndMs: number = END.getTime();
      const result: RenderResult = render(
        element(kind, { range: rangeTo(firstEndMs) }),
      );

      await waitFor(() => {
        expect(reasonDrawn()).toBe(UNKNOWN_METRIC_SAID);
      });

      // The metric begins to arrive under its right name.
      let answer: () => void = (): void => {
        // Set when it is asked.
      };

      postMock.mockImplementation(() => {
        return new Promise((resolve: (value: unknown) => void) => {
          answer = (): void => {
            resolve(
              new HTTPResponse<JSONObject>(
                200,
                { reasons: [{ kind: "NothingMatched" }] },
                {},
              ),
            );
          };
        });
      });
      nowMs += EMPTY_PROMQL_REASONS_KEPT_FOR_MS;
      result.rerender(
        element(kind, {
          range: rangeTo(firstEndMs + EMPTY_PROMQL_REASONS_KEPT_FOR_MS),
          refreshTick: 1,
        }),
      );

      await waitFor(() => {
        expect(asked()).toHaveLength(2);
      });
      // What was said of the same query stands until it is answered.
      expect(reasonDrawn()).toBe(UNKNOWN_METRIC_SAID);

      await act(async () => {
        answer();
      });
      expect(reasonDrawn()).toMatch(
        /^The metrics and labels in this query exist, but it has no result/,
      );
      expect(asked()).toHaveLength(2);
    });
  },
);

describe("a widget that has something to show", () => {
  test("a chart with one series drawn explains no other query over it, and tells its settings", async () => {
    const other: string = `up{test="${testNumber}"}`;
    const told: Array<ReadonlyArray<EmptyWidgetQuery>> = [];

    answerQueries({
      isEmpty: (asked: string): boolean => {
        return asked === query;
      },
    });
    await drawn(
      render(
        element("Chart", {
          queries: [{ query: other }, { query }],
          onEmptyQueriesChange: (
            emptyQueries: ReadonlyArray<EmptyWidgetQuery>,
          ): void => {
            told.push(emptyQueries);
          },
        }),
      ),
    );

    expect(screen.getByTestId("metric-charts")).toBeInTheDocument();
    expect(asked()).toEqual([]);
    expect(
      told[told.length - 1]!.map((empty: EmptyWidgetQuery): string => {
        return empty.writtenQuery;
      }),
    ).toEqual([query]);
  });

  test("a chart with two empty queries explains the first", async () => {
    answerWith({ kind: "NoData", metric: "up" });
    render(
      element("Chart", {
        queries: [{ query: `up{test="${testNumber}"}` }, { query }],
      }),
    );

    await waitFor(() => {
      expect(reasonDrawn()).toBe(
        "up exists, but has no data in this time range.",
      );
    });
    expect(asked()).toHaveLength(1);
  });

  test("a value with words of its own for no data says those", async () => {
    await drawn(
      render(
        element("Value", {
          settings: {
            valueMappings: {
              mappings: [{ match: "NoData", text: "UNKNOWN" }],
            },
          },
        }),
      ),
    );

    expect(await screen.findByText("UNKNOWN")).toBeInTheDocument();
    expect(asked()).toEqual([]);
    expect(reasonDrawn()).toBeNull();
  });

  test("a value whose monitor is down says that", async () => {
    getListMock.mockImplementation(async () => {
      const status: MonitorStatus = new MonitorStatus();
      status.name = "Offline";
      status.color = new Color("#e03131");

      const monitor: Monitor = new Monitor();
      monitor.currentMonitorStatus = status;

      return { data: [monitor], count: 1, skip: 0, limit: 1 };
    });

    const result: RenderResult = render(
      element("Value", {
        settings: {
          statusMonitorId: "a0000000-0000-4000-8000-000000022007",
        },
      }),
    );

    expect(await screen.findByText("Offline")).toBeInTheDocument();
    await drawn(result);
    expect(reasonDrawn()).toBeNull();
  });
});
