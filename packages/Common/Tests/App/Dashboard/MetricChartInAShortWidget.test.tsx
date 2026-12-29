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
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import * as React from "react";
import type {
  Chart,
  ComponentProps as ChartGroupProps,
} from "../../../UI/Components/Charts/ChartGroup/ChartGroup";
import SeriesPoint from "../../../UI/Components/Charts/Types/SeriesPoints";
import { Translator } from "../../../Types/Translator";
import {
  dashboardTranslator,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";

/*
 * A METRIC CHART IN A SHORT WIDGET (issue #22008).
 *
 * A chart of three series in a widget as large as it is added, 408 by 230
 * pixels on a laptop, drew the search for a series, their sort, how many of
 * them to draw and a chip for each - and no plot: the controls had taken
 * all of the height, and with a row more they still left it a few pixels.
 * A widget cannot grow, and can be made smaller still, so there the series
 * are one line under the plot: a dot and a name each, a press hiding one
 * and showing it again as a press on its chip does.
 *
 * MetricCharts is rendered for real here; only the chart group it hands its
 * charts to is a stand-in that keeps what it was handed and draws the
 * controls under each chart, as the real one does.
 */

const chartGroups: Array<ChartGroupProps> = [];

jest.mock("../../../UI/Components/Charts/ChartGroup/ChartGroup", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Components/Charts/ChartGroup/ChartGroup",
  ) as Record<string, unknown>;
  const ReactInMock: typeof React = jest.requireActual("react") as typeof React;

  return {
    ...actual,
    __esModule: true,
    default: (props: ChartGroupProps) => {
      chartGroups.push(props);
      return ReactInMock.createElement(
        "div",
        {},
        props.charts.map((chart: Chart) => {
          return ReactInMock.createElement(
            "div",
            { key: chart.id, "data-testid": "chart" },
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

import MetricCharts, {
  ComponentProps,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/MetricCharts";
import {
  SERIES_LEGEND_LINE_COUNT_TEST_ID,
  SERIES_LEGEND_LINE_TEST_ID,
  getSeriesLegendName,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/SeriesLegendLine";
import AggregatedResult from "../../../Types/BaseDatabase/AggregatedResult";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import MetricsAggregationType from "../../../Types/Metrics/MetricsAggregationType";
import MetricQueryConfigData from "../../../Types/Metrics/MetricQueryConfigData";
import MetricViewData from "../../../Types/Metrics/MetricViewData";

const WINDOW_START: Date = new Date("2026-11-12T10:00:00.000Z");
const WINDOW_END: Date = new Date("2026-11-12T11:00:00.000Z");
const GROUP_KEY: string = "service.name";
const SERVICES: Array<string> = ["checkout", "payments", "search"];

/*
 * The widget's own size, on a laptop: a chart as it is added is 6 columns by
 * 3 rows. One of 6 by 5 has room for the controls and a plot.
 */
const SHORT: Partial<ComponentProps> = {
  isCompact: true,
  hideCard: true,
  widgetWidthInPx: 408,
  widgetHeightInPx: 230,
};
const TALL: Partial<ComponentProps> = { ...SHORT, widgetHeightInPx: 390 };

function query(variable: string, legend: string): MetricQueryConfigData {
  return {
    metricAliasData: { metricVariable: variable, legend },
    metricQueryData: {
      filterData: {
        metricName: "http.server.request.count",
        attributes: {},
        aggegationType: MetricsAggregationType.Sum,
      },
      groupByAttributeKeys: [GROUP_KEY],
    },
  } as unknown as MetricQueryConfigData;
}

function result(
  services: Array<string>,
  extra: Partial<AggregatedResult> = {},
): AggregatedResult {
  return {
    data: services.flatMap((service: string, index: number) => {
      return [10, 30].map((minute: number) => {
        return {
          timestamp: new Date(WINDOW_START.getTime() + minute * 60_000),
          value: (index + 1) * 10 + minute,
          attributes: { [GROUP_KEY]: service },
        };
      });
    }),
    truncated: false,
    ...extra,
  } as unknown as AggregatedResult;
}

function chartsOf(
  size: Partial<ComponentProps>,
  results: Array<AggregatedResult> = [result(SERVICES)],
): React.ReactElement {
  return (
    <MetricCharts
      metricViewData={
        {
          queryConfigs: results.map(
            (_result: AggregatedResult, index: number) => {
              return query(["a", "b", "c"][index]!, `Requests ${index}`);
            },
          ),
          formulaConfigs: [],
          startAndEndDate: new InBetween<Date>(WINDOW_START, WINDOW_END),
        } as MetricViewData
      }
      metricResults={results}
      metricTypes={[]}
      {...size}
    />
  );
}

function lines(): Array<HTMLElement> {
  return screen.queryAllByTestId(SERIES_LEGEND_LINE_TEST_ID);
}

function namesOnLine(line: HTMLElement = lines()[0]!): Array<string> {
  return within(line)
    .getAllByRole("button")
    .filter((button: HTMLElement): boolean => {
      return button.hasAttribute("aria-pressed");
    })
    .map((button: HTMLElement): string => {
      return button.textContent || "";
    });
}

function drawnSeries(chartIndex: number = 0): Array<string> {
  return chartGroups[chartGroups.length - 1]!.charts[
    chartIndex
  ]!.props.data.map((series: SeriesPoint): string => {
    return series.seriesName;
  });
}

function searchBox(): HTMLElement | null {
  return screen.queryByRole("textbox", { name: "Filter series by name" });
}

async function inLanguage(language: string): Promise<void> {
  await act(async () => {
    await i18next.changeLanguage(language);
  });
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

beforeEach(async () => {
  chartGroups.length = 0;
  window.localStorage.clear();
  await inLanguage("en");
});

afterEach(() => {
  cleanup();
});

describe("a chart's series in a widget", () => {
  test("a tall one draws them as it did: a search, a sort and a chip each", () => {
    render(chartsOf(TALL));

    expect(searchBox()).toBeInTheDocument();
    expect(lines()).toHaveLength(0);
    expect(screen.getByText("Sort: Peak")).toBeInTheDocument();
  });

  test("so does a chart on a page, which has no size of its own", () => {
    render(chartsOf({}));

    expect(searchBox()).toBeInTheDocument();
    expect(lines()).toHaveLength(0);
  });

  test("a short one draws them on one line, and nothing else under its plot", () => {
    render(chartsOf(SHORT));

    expect(searchBox()).toBeNull();
    expect(lines()).toHaveLength(1);
    expect(screen.getByTestId("chart").childElementCount).toBe(1);
    expect(namesOnLine().sort()).toEqual(SERVICES);
    // Every series is drawn: the line leaves out controls, not data.
    expect(drawnSeries().sort()).toEqual(
      SERVICES.map((service: string): string => {
        return `${GROUP_KEY}=${service}`;
      }),
    );
  });

  test("the chart group is told the widget's size, so its title and its axes take less too", () => {
    render(chartsOf({ ...SHORT, isTitledByWidget: true }));

    const group: ChartGroupProps = chartGroups[chartGroups.length - 1]!;

    expect(group.hostHeightInPx).toBe(230);
    expect(group.hostWidthInPx).toBe(408);
    expect(group.isTitledByHost).toBe(true);
  });

  test("a chart of one series has no line: its title says what it draws", () => {
    render(chartsOf(SHORT, [result(["checkout"])]));

    expect(lines()).toHaveLength(0);
    expect(screen.getByTestId("chart")).toBeEmptyDOMElement();
    expect(drawnSeries()).toEqual([`${GROUP_KEY}=checkout`]);
  });

  test("two charts in one widget share its height: each is short where one alone was not", () => {
    render(chartsOf({ ...TALL, widgetWidthInPx: 728 }));
    expect(lines()).toHaveLength(0);

    cleanup();
    render(
      chartsOf({ ...TALL, widgetWidthInPx: 728 }, [
        result(SERVICES),
        result(SERVICES),
      ]),
    );
    expect(lines()).toHaveLength(2);
  });
});

describe("a press on the line", () => {
  test("hides a series, says so, and shows it again", () => {
    render(chartsOf(SHORT));

    const payments: () => HTMLElement = (): HTMLElement => {
      return screen.getByRole("button", { name: "payments" });
    };

    expect(payments()).toHaveAttribute("aria-pressed", "true");
    expect(payments()).toHaveAttribute(
      "title",
      "service.name=payments — click to hide",
    );

    fireEvent.click(payments());

    expect(drawnSeries()).not.toContain(`${GROUP_KEY}=payments`);
    expect(drawnSeries()).toHaveLength(2);
    // It keeps its place on the line, or nobody could bring it back.
    expect(payments()).toHaveAttribute("aria-pressed", "false");
    expect(payments()).toHaveAttribute(
      "title",
      "service.name=payments — click to show",
    );

    fireEvent.click(payments());
    expect(drawnSeries()).toHaveLength(3);
  });
});

/*
 * A widget is made shorter while its dashboard is edited, and a window is
 * made narrower at any time. What the reader had searched for or hidden
 * before is not left filtering a chart that no longer shows how.
 */
describe("a chart that becomes short", () => {
  test("a search typed before no longer filters it, and is back with its box", () => {
    const { rerender } = render(chartsOf(TALL));

    fireEvent.change(searchBox()!, { target: { value: "checkout" } });
    expect(drawnSeries()).toEqual([`${GROUP_KEY}=checkout`]);

    rerender(chartsOf(SHORT));
    expect(drawnSeries()).toHaveLength(3);

    rerender(chartsOf(TALL));
    expect(searchBox()).toHaveValue("checkout");
    expect(drawnSeries()).toEqual([`${GROUP_KEY}=checkout`]);
  });

  test("a series hidden before stays hidden, and the line is where it is shown again", () => {
    const { rerender } = render(chartsOf(TALL));

    fireEvent.click(
      screen.getAllByRole("button").find((button: HTMLElement): boolean => {
        return (
          button.hasAttribute("aria-pressed") &&
          (button.textContent || "").includes("payments")
        );
      })!,
    );
    expect(drawnSeries()).toHaveLength(2);

    rerender(chartsOf(SHORT));
    expect(drawnSeries()).toHaveLength(2);
    fireEvent.click(screen.getByRole("button", { name: "payments" }));
    expect(drawnSeries()).toHaveLength(3);
  });

  test("a chart left with one series never hides it: there is no line to bring it back from", () => {
    const { rerender } = render(chartsOf(SHORT));

    fireEvent.click(screen.getByRole("button", { name: "checkout" }));
    rerender(chartsOf(SHORT, [result(["checkout"])]));

    expect(lines()).toHaveLength(0);
    expect(drawnSeries()).toEqual([`${GROUP_KEY}=checkout`]);
  });
});

describe("a chart that does not draw all of its series", () => {
  const MANY: Array<string> = Array.from(
    { length: 12 },
    (_value: unknown, index: number): string => {
      return `service-${String.fromCharCode(97 + index)}`;
    },
  );

  test("the line says how many it names, the whole sentence under the pointer", () => {
    render(chartsOf(SHORT, [result(MANY)]));

    expect(namesOnLine()).toHaveLength(10);
    expect(drawnSeries()).toHaveLength(10);

    const count: HTMLElement = screen.getByTestId(
      SERIES_LEGEND_LINE_COUNT_TEST_ID,
    );

    expect(count).toHaveTextContent("10 of 12");
    expect(count).toHaveAttribute("title", "Showing top 10 of 12 series");
  });

  test("it says nothing of it where every series is named", () => {
    render(chartsOf(SHORT));
    expect(screen.queryByTestId(SERIES_LEGEND_LINE_COUNT_TEST_ID)).toBeNull();
  });

  test("data the server left out is marked, even under a single series", () => {
    render(
      chartsOf(SHORT, [
        result(["checkout"], { truncated: true } as Partial<AggregatedResult>),
      ]),
    );

    expect(lines()).toHaveLength(1);
    expect(
      within(lines()[0]!).getByRole("button", { name: /Series/ }),
    ).toBeInTheDocument();
  });
});

describe("what the line calls a series", () => {
  const nameOf: (
    seriesName: string,
    groupByKeys: Array<string>,
    language?: string,
  ) => string = (
    seriesName: string,
    groupByKeys: Array<string>,
    language: string = "en",
  ): string => {
    const translator: Translator = dashboardTranslator(language);

    return getSeriesLegendName({ seriesName, groupByKeys, translator });
  };

  test("its groups' values: every name would start with the same key", () => {
    expect(nameOf("service.name=checkout", ["service.name"])).toBe("checkout");
    expect(
      nameOf("service.name=checkout, cloud.region=eu-west-1", [
        "service.name",
        "cloud.region",
      ]),
    ).toBe("checkout, eu-west-1");
  });

  test("a bare number says nothing by itself, so its name stays whole", () => {
    for (const name of ["cpu=0", "status=500", "load=-1.5"]) {
      expect(nameOf(name, [name.split("=")[0]!])).toBe(name);
    }

    expect(nameOf("service.name=api, cpu=3", ["service.name", "cpu"])).toBe(
      "service.name=api, cpu=3",
    );
    // A version or a name that starts with a digit is no bare number.
    expect(nameOf("version=1.2.3", ["version"])).toBe("1.2.3");
    expect(nameOf("host=10.0.0.4", ["host"])).toBe("10.0.0.4");
  });

  test("a series that is not named by its groups keeps its name", () => {
    expect(nameOf("Requests", [])).toBe("Requests");
    expect(nameOf("p95 latency", ["service.name"])).toBe("p95 latency");
    expect(nameOf("Requests: service.name=checkout", ["service.name"])).toBe(
      "Requests: service.name=checkout",
    );
  });

  test("a group with no value reads as the reader's word for it", () => {
    expect(nameOf("service.name=(unset)", ["service.name"])).toBe("(unset)");
    expect(nameOf("service.name=(unset)", ["service.name"], "de")).toBe(
      readDashboardLocale("de")["(unset)"],
    );
  });

  test("the whole name is under the pointer", async () => {
    await inLanguage("de");
    render(chartsOf(SHORT, [result(["checkout", ""])]));

    const word: string = readDashboardLocale("de")["(unset)"]!;

    expect(namesOnLine().sort()).toEqual([word, "checkout"].sort());
    expect(
      screen.getByRole("button", { name: word }).getAttribute("title"),
    ).toContain(`${GROUP_KEY}=${word}`);
  });
});
