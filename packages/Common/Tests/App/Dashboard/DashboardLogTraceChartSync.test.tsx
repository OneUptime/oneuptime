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
import React from "react";
import ObjectID from "../../../Types/ObjectID";
import TimeRange from "../../../Types/Time/TimeRange";
import RangeStartAndEndDateTime from "../../../Types/Time/RangeStartAndEndDateTime";
import DashboardChartType from "../../../Types/Dashboard/Chart/ChartType";
import DashboardLogChartComponent from "../../../Types/Dashboard/DashboardComponents/DashboardLogChartComponent";
import DashboardTraceChartComponent from "../../../Types/Dashboard/DashboardComponents/DashboardTraceChartComponent";
import DashboardViewConfig from "../../../Types/Dashboard/DashboardViewConfig";
import DefaultDashboardSize from "../../../Types/Dashboard/DashboardSize";
import DashboardLogChartComponentUtil from "../../../Utils/Dashboard/Components/DashboardLogChartComponent";
import DashboardTraceChartComponentUtil from "../../../Utils/Dashboard/Components/DashboardTraceChartComponent";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import DashboardLogChartComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardLogChartComponent";
import DashboardTraceChartComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardTraceChartComponent";

const mockApiPost: jest.Mock<(...args: any) => any> = jest.fn() as jest.Mock<
  (...args: any) => any
>;

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<any>) => {
        return mockApiPost(...args);
      },
      getFriendlyErrorMessage: (err: Error) => {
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
    },
  };
});

jest.mock("recharts", () => {
  const reactModule: typeof React = jest.requireActual("react") as typeof React;
  const makeChartStub: (
    kind: string,
  ) => (props: {
    syncId?: string;
    children?: React.ReactNode;
  }) => React.ReactElement = (kind: string) => {
    return (props: { syncId?: string; children?: React.ReactNode }) => {
      return reactModule.createElement(
        "div",
        {
          "data-testid": `recharts-${kind}`,
          "data-sync-id": props.syncId ?? "",
          "data-has-sync-id": props.syncId !== undefined ? "true" : "false",
        },
        props.children,
      );
    };
  };

  return {
    __esModule: true,
    ResponsiveContainer: (props: { children?: React.ReactNode }) => {
      return reactModule.createElement("div", null, props.children);
    },
    BarChart: makeChartStub("bar"),
    LineChart: makeChartStub("line"),
    AreaChart: makeChartStub("area"),
    Bar: () => {
      return null;
    },
    Line: () => {
      return null;
    },
    Area: () => {
      return null;
    },
    CartesianGrid: () => {
      return null;
    },
    XAxis: () => {
      return null;
    },
    YAxis: () => {
      return null;
    },
    Tooltip: () => {
      return null;
    },
    ReferenceArea: () => {
      return null;
    },
  };
});

const RANGE: RangeStartAndEndDateTime = {
  range: TimeRange.PAST_ONE_HOUR,
};

const EMPTY_VIEW_CONFIG: DashboardViewConfig = {
  _type: ObjectType.DashboardViewConfig,
  components: [],
  heightInDashboardUnits: DefaultDashboardSize.heightInDashboardUnits,
};

beforeEach(() => {
  mockApiPost.mockReset();
});

afterEach(() => {
  cleanup();
});

describe("Cross-signal hover crosshair syncId forwarding", () => {
  test.each([
    [DashboardChartType.Bar, "bar"],
    [DashboardChartType.Line, "line"],
    [DashboardChartType.Area, "area"],
  ])(
    "DashboardLogChartComponent forwards chartSyncId to Recharts %s chart",
    async (chartType: DashboardChartType, expectedStub: string) => {
      mockApiPost.mockResolvedValue(
        new HTTPResponse<JSONObject>(
          200,
          {
            buckets: [
              {
                time: "2026-06-15T11:00:00.000Z",
                severity: "Error",
                count: 12,
              },
            ],
          } as unknown as JSONObject,
          {},
        ),
      );

      const component: DashboardLogChartComponent = {
        ...DashboardLogChartComponentUtil.getDefaultComponent(),
        arguments: {
          ...DashboardLogChartComponentUtil.getDefaultComponent().arguments,
          chartType,
        },
      };

      const { rerender } = render(
        <DashboardLogChartComponentElement
          key="log-chart-1"
          componentId={new ObjectID("11111111-1111-4111-8111-111111111111")}
          component={component}
          isEditMode={false}
          isSelected={false}
          onComponentUpdate={() => {}}
          totalCurrentDashboardWidthInPx={1200}
          dashboardCanvasTopInPx={0}
          dashboardCanvasLeftInPx={0}
          dashboardCanvasWidthInPx={1200}
          dashboardCanvasHeightInPx={800}
          dashboardViewConfig={EMPTY_VIEW_CONFIG}
          metricTypes={[]}
          dashboardStartAndEndDate={RANGE}
          dashboardComponentWidthInPx={400}
          dashboardComponentHeightInPx={220}
          refreshTick={0}
          chartSyncId="dashboard-sync-abc"
        />,
      );

      await waitFor(() => {
        const chart: HTMLElement = screen.getByTestId(
          `recharts-${expectedStub}`,
        );
        expect(chart).toHaveAttribute("data-sync-id", "dashboard-sync-abc");
        expect(chart).toHaveAttribute("data-has-sync-id", "true");
      });

      // Omitting chartSyncId omits syncId completely (never passes empty string).
      rerender(
        <DashboardLogChartComponentElement
          key="log-chart-1"
          componentId={new ObjectID("11111111-1111-4111-8111-111111111111")}
          component={component}
          isEditMode={false}
          isSelected={false}
          onComponentUpdate={() => {}}
          totalCurrentDashboardWidthInPx={1200}
          dashboardCanvasTopInPx={0}
          dashboardCanvasLeftInPx={0}
          dashboardCanvasWidthInPx={1200}
          dashboardCanvasHeightInPx={800}
          dashboardViewConfig={EMPTY_VIEW_CONFIG}
          metricTypes={[]}
          dashboardStartAndEndDate={RANGE}
          dashboardComponentWidthInPx={400}
          dashboardComponentHeightInPx={220}
          refreshTick={0}
        />,
      );

      expect(screen.getByTestId(`recharts-${expectedStub}`)).toHaveAttribute(
        "data-has-sync-id",
        "false",
      );
    },
  );

  test.each([
    [
      "count",
      [{ time: "2026-06-15T11:00:00.000Z", value: 42, groupValues: {} }],
      undefined,
      "bar",
    ],
    [
      "p95Duration",
      [{ time: "2026-06-15T11:00:00.000Z", value: 120, groupValues: {} }],
      undefined,
      "area",
    ],
    [
      "p95Duration",
      [
        {
          time: "2026-06-15T11:00:00.000Z",
          groupValues: { service: "checkout" },
          value: 120,
        },
        {
          time: "2026-06-15T11:00:00.000Z",
          groupValues: { service: "payments" },
          value: 90,
        },
      ],
      "service",
      "line",
    ],
  ])(
    "DashboardTraceChartComponent (%s) forwards chartSyncId to Recharts %s chart",
    async (
      metric: string,
      rows: Array<Record<string, unknown>>,
      groupByAttribute: string | undefined,
      expectedStub: string,
    ) => {
      mockApiPost.mockResolvedValue(
        new HTTPResponse<JSONObject>(
          200,
          { data: rows } as unknown as JSONObject,
          {},
        ),
      );

      const component: DashboardTraceChartComponent = {
        ...DashboardTraceChartComponentUtil.getDefaultComponent(),
        arguments: {
          ...DashboardTraceChartComponentUtil.getDefaultComponent().arguments,
          metric: metric as DashboardTraceChartComponent["arguments"]["metric"],
          groupByAttribute,
        },
      };

      const { rerender } = render(
        <DashboardTraceChartComponentElement
          key="trace-chart-1"
          componentId={new ObjectID("22222222-2222-4222-8222-222222222222")}
          component={component}
          isEditMode={false}
          isSelected={false}
          onComponentUpdate={() => {}}
          totalCurrentDashboardWidthInPx={1200}
          dashboardCanvasTopInPx={0}
          dashboardCanvasLeftInPx={0}
          dashboardCanvasWidthInPx={1200}
          dashboardCanvasHeightInPx={800}
          dashboardViewConfig={EMPTY_VIEW_CONFIG}
          metricTypes={[]}
          dashboardStartAndEndDate={RANGE}
          dashboardComponentWidthInPx={400}
          dashboardComponentHeightInPx={220}
          refreshTick={0}
          chartSyncId="dashboard-sync-xyz"
        />,
      );

      await waitFor(() => {
        const chart: HTMLElement = screen.getByTestId(
          `recharts-${expectedStub}`,
        );
        expect(chart).toHaveAttribute("data-sync-id", "dashboard-sync-xyz");
        expect(chart).toHaveAttribute("data-has-sync-id", "true");
      });

      // Omitting chartSyncId omits syncId completely.
      rerender(
        <DashboardTraceChartComponentElement
          key="trace-chart-1"
          componentId={new ObjectID("22222222-2222-4222-8222-222222222222")}
          component={component}
          isEditMode={false}
          isSelected={false}
          onComponentUpdate={() => {}}
          totalCurrentDashboardWidthInPx={1200}
          dashboardCanvasTopInPx={0}
          dashboardCanvasLeftInPx={0}
          dashboardCanvasWidthInPx={1200}
          dashboardCanvasHeightInPx={800}
          dashboardViewConfig={EMPTY_VIEW_CONFIG}
          metricTypes={[]}
          dashboardStartAndEndDate={RANGE}
          dashboardComponentWidthInPx={400}
          dashboardComponentHeightInPx={220}
          refreshTick={0}
        />,
      );

      expect(screen.getByTestId(`recharts-${expectedStub}`)).toHaveAttribute(
        "data-has-sync-id",
        "false",
      );
    },
  );
});
