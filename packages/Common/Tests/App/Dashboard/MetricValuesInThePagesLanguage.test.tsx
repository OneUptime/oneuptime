// UX rule: Docs/ux/README.md#numbers-dates-and-plurals
import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen, within } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import React, { ReactElement } from "react";
import { I18nextProvider } from "react-i18next";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

// The charts a metric chart hands its group: their axes are what is read.
const mockChartGroup: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Components/Charts/ChartGroup/ChartGroup", () => {
  return {
    ...(jest.requireActual(
      "../../../UI/Components/Charts/ChartGroup/ChartGroup",
    ) as Record<string, unknown>),
    __esModule: true,
    default: (props: { charts: Array<unknown> }): null => {
      mockChartGroup(props);
      return null;
    },
  };
});

import { formatChartValue } from "../../../../App/FeatureSet/Dashboard/src/Components/AIChat/Widgets/ChartWidget";
import MetricCharts from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/MetricCharts";
import MetricRow from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/MetricRow";
import DatabaseMonitorView from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/SummaryView/DatabaseMonitorView";
import { VMwareHostNetworkAdaptersCard } from "../../../../App/FeatureSet/Dashboard/src/Components/VMware/Host/VMwareHostDeviceTables";
import MetricType from "../../../Models/DatabaseModels/MetricType";
import AggregatedResult from "../../../Types/BaseDatabase/AggregatedResult";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import { setDateDisplayLanguage } from "../../../Types/DateLanguage";
import MetricsAggregationType from "../../../Types/Metrics/MetricsAggregationType";
import MetricViewData from "../../../Types/Metrics/MetricViewData";
import DatabaseMonitorResponse from "../../../Types/Monitor/DatabaseMonitor/DatabaseMonitorResponse";
import {
  DatabaseMetricDefinition,
  DatabaseMetricGroup,
  getDatabaseMetricByMetricType,
} from "../../../Types/Monitor/DatabaseMetricCatalog";
import { MonitorEvaluationSeriesRow } from "../../../Types/Monitor/MonitorEvaluationSummary";
import MonitorMetricType from "../../../Types/Monitor/MonitorMetricType";
import ObjectID from "../../../Types/ObjectID";
import ProbeMonitorResponse from "../../../Types/Probe/ProbeMonitorResponse";
import { createTranslator } from "../../../Types/Translator";
import { Chart } from "../../../UI/Components/Charts/ChartGroup/ChartGroup";
import YAxis from "../../../UI/Components/Charts/Types/YAxis/YAxis";
import MonitorSeriesTableUtil from "../../../Utils/Monitor/MonitorSeriesTableUtil";
import ValueFormatter from "../../../Utils/ValueFormatter";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";

/*
 * A METRIC'S VALUE IS IN THE PAGE'S LANGUAGE WHEREVER IT STANDS (#22160).
 *
 * ValueFormatter wrote English unless its caller named a language. The
 * charts and the dashboards' tiles did, and the callers that did not read
 * "1.54 MB" on a German page and in Latin digits on a Persian one: the list
 * of metrics, the charts Ask AI draws, a Database Health check's summary
 * and an ESXi host's adapters and disks. It writes the page's language now
 * when nothing else is said, as every date and figure does, so each of them
 * is drawn here as the page draws it. English reads as it always did.
 */

const NB: string = "\u00A0";

const LANGUAGES: ReadonlyArray<string> = ["en", "de", "ar", "fa"];

const dashboardI18n: i18n = createInstance();

beforeAll(async () => {
  await dashboardI18n.init({
    lng: "en",
    fallbackLng: "en",
    resources: Object.fromEntries(
      LANGUAGES.map(
        (
          language: string,
        ): [string, { translation: Record<string, string> }] => {
          return [language, { translation: readDashboardLocale(language) }];
        },
      ),
    ),
    interpolation: { escapeValue: false },
  });
});

afterEach(() => {
  cleanup();
  setDateDisplayLanguage("en");
});

// What `write` gives on a page in each language, as the Dashboard sets one up.
async function inEveryLanguage(
  write: () => string,
): Promise<Record<string, string>> {
  const written: Record<string, string> = {};

  for (const language of LANGUAGES) {
    setDateDisplayLanguage(language);
    await dashboardI18n.changeLanguage(language);
    written[language] = write();
    cleanup();
  }

  setDateDisplayLanguage("en");

  return written;
}

function draw(element: ReactElement): void {
  render(
    <I18nextProvider i18n={dashboardI18n}>
      <MemoryRouter>{element}</MemoryRouter>
    </I18nextProvider>,
  );
}

describe("a metric's newest value in the list of metrics", () => {
  // The value as its row draws it, and the side it is read from.
  function rowValue(metric: {
    unit: string;
    value: number;
    suffix?: string | undefined;
  }): string {
    draw(
      <MetricRow
        metric={{ name: "acme.metric", unit: metric.unit } as MetricType}
        sparklinePoints={[]}
        lastValue={metric.value}
        valueSuffix={metric.suffix}
      />,
    );

    const value: HTMLElement = screen.getByTestId("metric-row-value-number");

    return `${value.getAttribute("dir")}: ${value.textContent}`;
  }

  test("bytes keep their unit, and are read from the left", async () => {
    expect(
      await inEveryLanguage((): string => {
        return rowValue({ unit: "By", value: 1536000 });
      }),
    ).toEqual({
      en: `ltr: 1.54${NB}MB`,
      de: `ltr: 1,54${NB}MB`,
      ar: `ltr: 1.54${NB}MB`,
      fa: `ltr: ۱٫۵۴${NB}MB`,
    });
  });

  test("a rate keeps its slash", async () => {
    expect(
      await inEveryLanguage((): string => {
        return rowValue({ unit: "", value: 12.5, suffix: "/s" });
      }),
    ).toEqual({
      en: "ltr: 12.5/s",
      de: "ltr: 12,5/s",
      ar: "ltr: 12.5/s",
      fa: "ltr: ۱۲٫۵/s",
    });
  });

  test("a big number, a span of time and a unit's name are in the reader's words, read from the right in Arabic and Persian", async () => {
    expect(
      await inEveryLanguage((): string => {
        return rowValue({ unit: "", value: 1234567 });
      }),
    ).toEqual({
      en: "ltr: 1.23M",
      de: `ltr: 1,23${NB}Mio.`,
      ar: `rtl: 1.23${NB}مليون`,
      fa: `rtl: ۱٫۲۳${NB}میلیون`,
    });
    expect(
      await inEveryLanguage((): string => {
        return rowValue({ unit: "s", value: 5400 });
      }),
    ).toEqual({
      en: `ltr: 1.5${NB}hours`,
      de: `ltr: 1,5${NB}Stunden`,
      ar: `rtl: 1.5${NB}ساعة`,
      fa: `rtl: ۱٫۵${NB}ساعت`,
    });
    expect(
      await inEveryLanguage((): string => {
        return rowValue({ unit: "Count", value: 65 });
      }),
    ).toEqual({
      en: `ltr: 65${NB}Count`,
      de: `ltr: 65${NB}Anzahl`,
      ar: `rtl: 65${NB}العدد`,
      fa: `rtl: ۶۵${NB}تعداد`,
    });
  });
});

/*
 * A page's own formatter writes its figure in English and the metric chart
 * puts it in the reader's digits. One that writes with ValueFormatter writes
 * the page's language by itself, and German's "12.350" - twelve thousand -
 * put in German digits a second time read "12,350", twelve and a third.
 */
describe("a page's own figure on a metric chart", () => {
  function axisWrites(
    formatter: (value: number) => string,
    value: number,
  ): string {
    draw(
      <MetricCharts
        metricViewData={
          {
            queryConfigs: [
              {
                metricAliasData: {
                  metricVariable: "a",
                  title: "acme.metric",
                  legend: "acme.metric",
                  legendUnit: "",
                },
                metricQueryData: {
                  filterData: {
                    metricName: "acme.metric",
                    aggegationType: MetricsAggregationType.Avg,
                  },
                },
                yAxisValueFormatter: formatter,
              },
            ],
            formulaConfigs: [],
            startAndEndDate: new InBetween<Date>(
              new Date("2026-11-18T10:00:00.000Z"),
              new Date("2026-11-18T11:00:00.000Z"),
            ),
          } as unknown as MetricViewData
        }
        metricResults={[
          {
            data: [
              { timestamp: new Date("2026-11-18T10:00:00.000Z"), value: value },
              { timestamp: new Date("2026-11-18T10:30:00.000Z"), value: value },
            ],
          } as unknown as AggregatedResult,
        ]}
        metricTypes={[]}
      />,
    );

    const calls: Array<Array<unknown>> = mockChartGroup.mock.calls;
    const [chart] = (calls[calls.length - 1]![0] as { charts: Array<Chart> })
      .charts;
    const yAxis: YAxis = (chart!.props as unknown as { yAxis: YAxis }).yAxis;

    return yAxis.options.formatter(value);
  }

  test("is put in the reader's digits once, whatever it writes with", async () => {
    const written: Record<string, string> = {
      en: "12.35K",
      de: "12,35K",
      ar: "12.35K",
      fa: "۱۲٫۳۵K",
    };

    expect(
      await inEveryLanguage((): string => {
        return axisWrites((value: number): string => {
          return ValueFormatter.formatValue(value, "");
        }, 12345);
      }),
    ).toEqual(written);
    expect(
      await inEveryLanguage((): string => {
        return axisWrites((value: number): string => {
          return `${(value / 1000).toFixed(2)}K`;
        }, 12345);
      }),
    ).toEqual(written);
  });

  test("a rate of bytes, as VMware's charts write theirs", async () => {
    expect(
      await inEveryLanguage((): string => {
        return axisWrites((value: number): string => {
          return ValueFormatter.formatValue(value, "By/s");
        }, 1_500_000);
      }),
    ).toEqual({
      en: `1.5${NB}MB/s`,
      de: `1,5${NB}MB/s`,
      ar: `1.5${NB}MB/s`,
      fa: `۱٫۵${NB}MB/s`,
    });
  });
});

describe("a value on a chart Ask AI draws", () => {
  test("on the axis and in the tooltip", async () => {
    expect(
      await inEveryLanguage((): string => {
        return formatChartValue(2600, "ms");
      }),
    ).toEqual({
      en: `2.6${NB}s`,
      de: `2,6${NB}s`,
      ar: `2.6${NB}s`,
      fa: `۲٫۶${NB}s`,
    });
    expect(
      await inEveryLanguage((): string => {
        return formatChartValue(12.5, "%", { step: 2.5, largestTick: 15 });
      }),
    ).toEqual({
      en: "12.5%",
      de: `12,5${NB}%`,
      ar: "12.5\u200E%\u200E",
      fa: "۱۲٫۵٪",
    });
  });
});

describe("a Database Health check's summary", () => {
  test("a metric it collected", async () => {
    const size: DatabaseMetricDefinition = getDatabaseMetricByMetricType(
      MonitorMetricType.DatabaseSizeBytes,
    ) as DatabaseMetricDefinition;

    expect(
      await inEveryLanguage((): string => {
        draw(
          <DatabaseMonitorView
            probeMonitorResponse={
              {
                projectId: new ObjectID("11111111-1111-4111-8111-111111111111"),
                databaseMonitorResponse: {
                  isOnline: true,
                  responseTimeInMs: 12,
                  failureCause: "",
                  metrics: { [size.metricType]: 73_400_320 },
                  collectedGroups: [DatabaseMetricGroup.Storage],
                  unavailableGroups: [],
                } as unknown as DatabaseMonitorResponse,
              } as unknown as ProbeMonitorResponse
            }
          />,
        );

        const name: string = dashboardI18n.t(size.friendlyName);
        const row: HTMLElement | null = screen.getByText(name).closest("tr");

        return within(row!).getAllByRole("cell")[1]!.textContent || "";
      }),
    ).toEqual({
      en: `73.4${NB}MB`,
      de: `73,4${NB}MB`,
      ar: `73.4${NB}MB`,
      fa: `۷۳٫۴${NB}MB`,
    });
  });
});

describe("an ESXi host's network adapters", () => {
  test("what each receives", async () => {
    expect(
      await inEveryLanguage((): string => {
        draw(
          <VMwareHostNetworkAdaptersCard
            adapters={[
              {
                name: "vmnic0",
                receivedBytesPerSecond: 1_250_000,
                sentBytesPerSecond: null,
                packetsPerSecond: null,
                errorsPerSecond: null,
                dropsPerSecond: null,
              },
            ]}
          />,
        );

        return screen.getAllByText(/MB\/s/)[0]!.textContent || "";
      }),
    ).toEqual({
      en: `1.25${NB}MB/s`,
      de: `1,25${NB}MB/s`,
      ar: `1.25${NB}MB/s`,
      fa: `۱٫۲۵${NB}MB/s`,
    });
  });
});

describe("a monitor's series and their values", () => {
  test("a span of time is in the reader's words, as its chart writes it", () => {
    const row: MonitorEvaluationSeriesRow = {
      fingerprint: "a",
      labels: {},
      value: 5400,
      unit: "s",
    } as unknown as MonitorEvaluationSeriesRow;

    expect(
      Object.fromEntries(
        LANGUAGES.map((language: string): [string, string | null] => {
          return [
            language,
            MonitorSeriesTableUtil.getValueText({
              row: row,
              translator: createTranslator(undefined, language),
            }),
          ];
        }),
      ),
    ).toEqual({
      en: `1.5${NB}hours`,
      de: `1,5${NB}Stunden`,
      ar: `1.5${NB}ساعة`,
      fa: `۱٫۵${NB}ساعت`,
    });
  });
});
