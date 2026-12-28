import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A VALUE AND A GAUGE WIDGET WRITE THEIR NUMBER AS ITS QUERY'S DISPLAY
 * SETTINGS SAY (#20443).
 *
 * The metrics read converts the values to the unit picked for the query, and
 * both widgets wrote the metric's own unit after them: 85 ms of a metric in
 * seconds read "1.42 min". And "Convert to per-second rate" was offered to a
 * Value widget and did nothing.
 */

const fetchResultsMock: MockFunction = getJestMockFunction();

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/Utils/Metrics",
  () => {
    return {
      __esModule: true,
      default: {
        fetchResults: (...args: Array<unknown>) => {
          return fetchResultsMock(...args);
        },
      },
    };
  },
);

import { DashboardBaseComponentProps } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardBaseComponent";
import DashboardGaugeComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardGaugeComponent";
import DashboardValueComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardValueComponent";
import { GAUGE_VALUE_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/GaugeWidgetView";
import { VALUE_WIDGET_NUMBER_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/ValueWidgetView";
import MetricType from "../../../Models/DatabaseModels/MetricType";
import AggregatedResult from "../../../Types/BaseDatabase/AggregatedResult";
import AggregationInterval from "../../../Types/BaseDatabase/AggregationInterval";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import DashboardGaugeComponent from "../../../Types/Dashboard/DashboardComponents/DashboardGaugeComponent";
import DashboardValueComponent from "../../../Types/Dashboard/DashboardComponents/DashboardValueComponent";
import { ObjectType } from "../../../Types/JSON";
import MetricQueryConfigData from "../../../Types/Metrics/MetricQueryConfigData";
import MetricsAggregationType from "../../../Types/Metrics/MetricsAggregationType";
import ObjectID from "../../../Types/ObjectID";
import TimeRange from "../../../Types/Time/TimeRange";

const COMPONENT_ID: ObjectID = new ObjectID(
  "20443000-0000-4000-8000-000000020443",
);

const LATENCY: string = "http.server.request.duration";

function hostProps(): DashboardBaseComponentProps {
  const latency: MetricType = new MetricType();
  latency.name = LATENCY;
  latency.unit = "s";

  return {
    componentId: COMPONENT_ID,
    isEditMode: false,
    isSelected: false,
    key: "metric-widget",
    onComponentUpdate: (): void => {
      // The widget never writes back through this.
    },
    totalCurrentDashboardWidthInPx: 1200,
    dashboardCanvasTopInPx: 0,
    dashboardCanvasLeftInPx: 0,
    dashboardCanvasWidthInPx: 1200,
    dashboardCanvasHeightInPx: 800,
    dashboardComponentHeightInPx: 320,
    dashboardComponentWidthInPx: 480,
    dashboardViewConfig: {
      _type: ObjectType.DashboardViewConfig,
      components: [],
      heightInDashboardUnits: 60,
    },
    dashboardStartAndEndDate: {
      range: TimeRange.CUSTOM,
      startAndEndDate: new InBetween<Date>(
        new Date("2026-11-11T09:00:00.000Z"),
        new Date("2026-11-11T10:00:00.000Z"),
      ),
    },
    metricTypes: [latency],
    refreshTick: 0,
    variables: undefined,
  } as DashboardBaseComponentProps;
}

function query(data: {
  aggregation: MetricsAggregationType;
  unit?: string | undefined;
  isPerSecond?: boolean | undefined;
}): MetricQueryConfigData {
  return {
    metricAliasData: { metricVariable: "a", legendUnit: data.unit },
    metricQueryData: {
      filterData: {
        metricName: LATENCY,
        aggegationType: data.aggregation,
      },
    },
    transformAsRate: data.isPerSecond,
  } as unknown as MetricQueryConfigData;
}

function widget(
  type: DashboardComponentType,
  queryConfig: MetricQueryConfigData,
): Record<string, unknown> {
  return {
    _type: ObjectType.DashboardComponent,
    componentId: COMPONENT_ID,
    componentType: type,
    topInDashboardUnits: 0,
    leftInDashboardUnits: 0,
    widthInDashboardUnits: 4,
    heightInDashboardUnits: 3,
    minWidthInDashboardUnits: 1,
    minHeightInDashboardUnits: 1,
    arguments: {
      title: "Requests",
      gaugeTitle: "Requests",
      metricQueryConfig: queryConfig,
    },
  };
}

function answer(result: AggregatedResult): void {
  fetchResultsMock.mockImplementation(() => {
    return Promise.resolve([result]);
  });
}

// The number a Value widget writes, with its unit after one space.
async function valueWritten(
  queryConfig: MetricQueryConfigData,
): Promise<string> {
  render(
    <DashboardValueComponentElement
      {...hostProps()}
      component={
        widget(
          DashboardComponentType.Value,
          queryConfig,
        ) as unknown as DashboardValueComponent
      }
    />,
  );

  const number: HTMLElement = await screen.findByTestId(
    VALUE_WIDGET_NUMBER_TEST_ID,
  );

  return number.title.replace(/\s/g, " ");
}

beforeEach(() => {
  fetchResultsMock.mockReset();
});

afterEach(() => {
  cleanup();
});

describe("a widget of one number writes it as its query's Display Settings say", () => {
  // 85 ms, as the read has converted it to the unit that was picked.
  const latency: AggregatedResult = {
    data: [{ timestamp: new Date("2026-11-11T09:10:00.000Z"), value: 85 }],
  };

  test("a Value widget, in the unit picked for the query", async () => {
    answer(latency);

    expect(
      await valueWritten(
        query({ aggregation: MetricsAggregationType.Avg, unit: "ms" }),
      ),
    ).toBe("85 ms");
  });

  test("a Gauge, in the unit picked for the query", async () => {
    answer(latency);

    render(
      <DashboardGaugeComponentElement
        {...hostProps()}
        component={
          widget(
            DashboardComponentType.Gauge,
            query({ aggregation: MetricsAggregationType.Avg, unit: "ms" }),
          ) as unknown as DashboardGaugeComponent
        }
      />,
    );

    expect(await screen.findByTestId(GAUGE_VALUE_TEST_ID)).toHaveTextContent(
      /^85\s*ms$/,
    );
  });

  test("with no unit picked, in the metric's own", async () => {
    answer({
      data: [{ timestamp: new Date("2026-11-11T09:10:00.000Z"), value: 0.085 }],
    });

    expect(
      await valueWritten(query({ aggregation: MetricsAggregationType.Avg })),
    ).toBe("85 ms");
  });

  test("a Value widget, per second", async () => {
    answer({
      data: [
        { timestamp: new Date("2026-11-11T09:40:00.000Z"), value: 5400 },
        { timestamp: new Date("2026-11-11T09:10:00.000Z"), value: 1800 },
      ],
      measuredPer: AggregationInterval.Minute,
    });

    expect(
      await valueWritten(
        query({
          aggregation: MetricsAggregationType.Count,
          unit: "req/s",
          isPerSecond: true,
        }),
      ),
    ).toBe("2 req/s");
  });

  test("a Value widget, per second, where nothing was counted", async () => {
    answer({ data: [], measuredPer: AggregationInterval.Minute });

    expect(
      await valueWritten(
        query({
          aggregation: MetricsAggregationType.Count,
          unit: "req/s",
          isPerSecond: true,
        }),
      ),
    ).toBe("0 req/s");
  });
});
