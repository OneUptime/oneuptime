// UX rule: Docs/ux/README.md#in-every-language
import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import * as React from "react";
import { Chart } from "../../../UI/Components/Charts/ChartGroup/ChartGroup";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";

/*
 * A CHART'S UNIT, WHERE SOMEONE TYPED IT (#22102).
 *
 * A dashboard's chart says its unit above its plot, in the reader's words:
 * "Stunden" for hours. A unit someone typed in the widget's settings was
 * looked up the same way, so a chart of open tickets, its unit "Open", said
 * "Öffnen" on a German board: the Dashboard's word for the button that
 * opens something. What the owner typed reads as typed now. A unit of
 * measure is still the reader's, because the chart scales its figures in it.
 *
 * MetricCharts is rendered for real; only the chart group it hands its
 * charts to is a stand-in, which draws the row the unit is in.
 */

jest.mock("../../../UI/Components/Charts/ChartGroup/ChartGroup", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Components/Charts/ChartGroup/ChartGroup",
  ) as Record<string, unknown>;
  const ReactInMock: typeof React = jest.requireActual("react") as typeof React;

  return {
    ...actual,
    __esModule: true,
    default: (props: { charts: Array<Chart> }) => {
      return ReactInMock.createElement(
        "div",
        { "data-testid": "chart-group" },
        props.charts.map((chart: Chart) => {
          return ReactInMock.createElement(
            "div",
            { key: chart.id },
            chart.seriesControls || null,
          );
        }),
      );
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/Utils/Metrics",
  () => {
    return {
      __esModule: true,
      default: {
        fetchExemplars: () => {
          return new Promise(() => {
            // Never settles: exemplars are not what this suite reads.
          });
        },
        setQueryTopNOverride: () => {
          return undefined;
        },
        getQueryConfigTopNKey: (
          _queryConfig: unknown,
          index: number,
          scope?: string,
        ) => {
          return `${scope || ""}:${index}`;
        },
        clearQueryTopNOverridesForScope: () => {
          return undefined;
        },
        serializeAttributeFiltersForKey: (attributes: unknown) => {
          return JSON.stringify(attributes || {});
        },
      },
      DEFAULT_TOP_N_SERIES: 10,
      SHOW_ALL_SERIES_TOP_N: 10_000,
      sanitizeAttributeFilters: (attributes: unknown) => {
        return attributes;
      },
    };
  },
);

import MetricCharts from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/MetricCharts";
import AggregatedResult from "../../../Types/BaseDatabase/AggregatedResult";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import MetricsAggregationType from "../../../Types/Metrics/MetricsAggregationType";
import MetricQueryConfigData from "../../../Types/Metrics/MetricQueryConfigData";
import MetricViewData from "../../../Types/Metrics/MetricViewData";
import MetricType from "../../../Models/DatabaseModels/MetricType";

const WINDOW_START: Date = new Date("2026-11-12T10:00:00.000Z");
const WINDOW_END: Date = new Date("2026-11-12T11:00:00.000Z");
const METRIC_NAME: string = "helpdesk.tickets";

function viewOf(unit: string | undefined): MetricViewData {
  return {
    queryConfigs: [
      {
        metricAliasData: {
          metricVariable: "a",
          legend: "Tickets",
          legendUnit: unit,
        },
        metricQueryData: {
          filterData: {
            metricName: METRIC_NAME,
            attributes: {},
            aggegationType: MetricsAggregationType.Sum,
          },
        },
      } as unknown as MetricQueryConfigData,
    ],
    formulaConfigs: [],
    startAndEndDate: new InBetween<Date>(WINDOW_START, WINDOW_END),
  } as MetricViewData;
}

const RESULT: AggregatedResult = {
  data: [
    { timestamp: new Date("2026-11-12T10:10:00.000Z"), value: 40 },
    { timestamp: new Date("2026-11-12T10:30:00.000Z"), value: 70 },
  ],
  truncated: false,
} as unknown as AggregatedResult;

// The metric as it was sent, with the unit its sender gave it.
function metricTypeWith(unit: string): MetricType {
  const metricType: MetricType = new MetricType();
  metricType.name = METRIC_NAME;
  metricType.unit = unit;
  return metricType;
}

async function drawChart(data: {
  language: string;
  // The widget's unit, over its metric's.
  unit: string | undefined;
  metricUnit: string;
  isOnADashboard: boolean;
}): Promise<void> {
  cleanup();

  await act(async () => {
    await i18next.changeLanguage(data.language);
  });

  render(
    <MetricCharts
      metricViewData={viewOf(data.unit)}
      metricResults={[RESULT]}
      metricTypes={[metricTypeWith(data.metricUnit)]}
      {...(data.isOnADashboard ? { areUnitsTyped: true } : {})}
    />,
  );
}

// The unit's name in the row above the plot, a text of its own there.
function unitNamed(name: string): HTMLElement | null {
  return screen.queryByText(name);
}

beforeAll(async () => {
  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: { translation: readDashboardLocale("en") },
      de: { translation: readDashboardLocale("de") },
    },
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
});

afterEach(() => {
  cleanup();
});

describe("a chart's unit on a German board", () => {
  test("a word someone typed reads as typed, though the Dashboard has a word for it", async () => {
    expect(readDashboardLocale("de")["Open"]).toBe("Öffnen");

    await drawChart({
      language: "de",
      unit: "Open",
      metricUnit: "1",
      isOnADashboard: true,
    });

    expect(unitNamed("Open")).toBeInTheDocument();
    expect(unitNamed("Öffnen")).not.toBeInTheDocument();
  });

  test("a unit of measure someone typed is the reader's, as its figures are", async () => {
    await drawChart({
      language: "de",
      unit: "hours",
      metricUnit: "1",
      isOnADashboard: true,
    });

    expect(unitNamed("Stunden")).toBeInTheDocument();
  });

  /*
   * Picking a metric fills its unit in, and OneUptime's own metrics carry
   * plain words ("requests"): those are the product's to say.
   */
  test("the metric's own unit is the reader's, whether the widget holds it or not", async () => {
    for (const unit of ["requests", undefined]) {
      await drawChart({
        language: "de",
        unit,
        metricUnit: "requests",
        isOnADashboard: true,
      });

      expect(unitNamed("Anfragen")).toBeInTheDocument();
      expect(unitNamed("requests")).not.toBeInTheDocument();
    }
  });

  test("a page of the product's own charts says every unit in the reader's words", async () => {
    await drawChart({
      language: "de",
      unit: "requests",
      metricUnit: "",
      isOnADashboard: false,
    });

    expect(unitNamed("Anfragen")).toBeInTheDocument();
  });
});

test("an English board reads what was typed, as it always did", async () => {
  await drawChart({
    language: "en",
    unit: "Open",
    metricUnit: "1",
    isOnADashboard: true,
  });

  expect(unitNamed("Open")).toBeInTheDocument();
});
