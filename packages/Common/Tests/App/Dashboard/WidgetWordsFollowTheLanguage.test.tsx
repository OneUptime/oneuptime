// UX rule: Docs/ux/README.md#in-every-language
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
import { act, cleanup, render, screen } from "@testing-library/react";
import fs from "fs";
import i18next from "i18next";
import path from "path";
import * as React from "react";
import { initReactI18next } from "react-i18next";
import ts from "typescript";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { followLanguageForDates } from "../../../UI/Utils/DateDisplayLanguage";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";

/*
 * A WIDGET FOLLOWS A LANGUAGE PICKED WHILE ITS BOARD IS OPEN (#22102).
 *
 * A public dashboard's visitor picks a language in its toolbar, and the
 * board, which may not refresh for minutes, or ever, has to change with it.
 * A widget is drawn again then if it reads the reader's language: a Log
 * Chart did not. And what it keeps between two drawings (useMemo) is made
 * again only for what the memo names: a Table's times went on saying
 * "Dec 30, 2026" on a German board, and a Data Source Chart "Query 1".
 *
 * So a memo that words something names the language too, or leaves the words
 * to where they are drawn. The lists are held to the same, one by one, by
 * DashboardListWidgetWords.test.tsx.
 */

const fetchResultsMock: MockFunction = getJestMockFunction();
const fetchTimeSeriesMock: MockFunction = getJestMockFunction();
const apiPostMock: MockFunction = getJestMockFunction();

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

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Utils/DataSourceQuery",
  () => {
    return {
      __esModule: true,
      default: {
        fetchTimeSeries: (...args: Array<unknown>) => {
          return fetchTimeSeriesMock(...args);
        },
        getAttributeKeys: () => {
          return [];
        },
      },
    };
  },
);

// What the chart is handed: each query's name in its legend.
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/MetricCharts",
  () => {
    const react: typeof React = jest.requireActual("react") as typeof React;

    return {
      __esModule: true,
      default: (props: {
        metricViewData: {
          queryConfigs: Array<{ metricAliasData: { legend?: string } }>;
        };
      }): React.ReactElement => {
        return react.createElement(
          "ul",
          null,
          props.metricViewData.queryConfigs.map(
            (
              query: { metricAliasData: { legend?: string } },
              index: number,
            ) => {
              return react.createElement(
                "li",
                { key: index },
                query.metricAliasData.legend,
              );
            },
          ),
        );
      },
    };
  },
);

// recharts lays out nothing in jsdom: its two axes say their first tick.
jest.mock("recharts", () => {
  const react: typeof React = jest.requireActual("react") as typeof React;

  const drawsChildren: (props: {
    children?: React.ReactNode;
  }) => React.ReactElement = (props: {
    children?: React.ReactNode;
  }): React.ReactElement => {
    return react.createElement("div", null, props.children);
  };
  const nothing: () => null = (): null => {
    return null;
  };

  return {
    __esModule: true,
    ResponsiveContainer: drawsChildren,
    BarChart: drawsChildren,
    LineChart: drawsChildren,
    AreaChart: drawsChildren,
    XAxis: (props: { tickFormatter: (time: string) => string }) => {
      return react.createElement(
        "span",
        { "data-testid": "time-tick" },
        props.tickFormatter("2026-12-28T10:15:00.000Z"),
      );
    },
    YAxis: (props: { tickFormatter: (value: number) => string }) => {
      return react.createElement(
        "span",
        { "data-testid": "value-tick" },
        props.tickFormatter(120),
      );
    },
    Bar: nothing,
    Line: nothing,
    Area: nothing,
    CartesianGrid: nothing,
    Tooltip: nothing,
    ReferenceArea: nothing,
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<unknown>) => {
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
      getCommonHeaders: () => {
        return {};
      },
    },
  };
});

import DashboardDataSourceChartComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardDataSourceChartComponent";
import DashboardLogChartComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardLogChartComponent";
import DashboardTableComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardTableComponent";
import { DashboardBaseComponentProps } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardBaseComponent";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import DashboardChartType from "../../../Types/Dashboard/Chart/ChartType";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import DashboardDataSourceChartComponent from "../../../Types/Dashboard/DashboardComponents/DashboardDataSourceChartComponent";
import DashboardLogChartComponent from "../../../Types/Dashboard/DashboardComponents/DashboardLogChartComponent";
import DashboardTableComponent, {
  TableColumnKind,
} from "../../../Types/Dashboard/DashboardComponents/DashboardTableComponent";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import MetricsAggregationType from "../../../Types/Metrics/MetricsAggregationType";
import ObjectID from "../../../Types/ObjectID";
import TimeRange from "../../../Types/Time/TimeRange";

const COMPONENT_ID: ObjectID = new ObjectID(
  "c0000000-0000-4000-8000-000000022102",
);

// More than a day, so a chart's ticks say their date.
const BASE_PROPS: DashboardBaseComponentProps = {
  componentId: COMPONENT_ID,
  isEditMode: false,
  isSelected: false,
  key: "widget",
  onComponentUpdate: (): void => {
    // Nothing here is edited.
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
  dashboardStartAndEndDate: {
    range: TimeRange.CUSTOM,
    startAndEndDate: new InBetween<Date>(
      new Date("2026-12-23T00:00:00.000Z"),
      new Date("2026-12-30T00:00:00.000Z"),
    ),
  },
  metricTypes: [],
  refreshTick: 0,
};

function componentOf<Component>(
  componentType: DashboardComponentType,
  widgetArguments: JSONObject,
): Component {
  return {
    _type: ObjectType.DashboardComponent,
    componentId: COMPONENT_ID,
    componentType,
    topInDashboardUnits: 0,
    leftInDashboardUnits: 0,
    widthInDashboardUnits: 8,
    heightInDashboardUnits: 6,
    minWidthInDashboardUnits: 1,
    minHeightInDashboardUnits: 1,
    arguments: widgetArguments,
  } as unknown as Component;
}

async function switchTo(language: string): Promise<void> {
  await act(async () => {
    await i18next.changeLanguage(language);
  });
}

beforeAll(async () => {
  // As every page does: its dates and figures are in its language too.
  followLanguageForDates(i18next);

  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: { translation: readDashboardLocale("en") },
      de: { translation: readDashboardLocale("de") },
      fa: { translation: readDashboardLocale("fa") },
    },
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
});

beforeEach(async () => {
  fetchResultsMock.mockReset();
  fetchTimeSeriesMock.mockReset();
  apiPostMock.mockReset();
  window.localStorage.clear();
  await switchTo("en");
});

afterEach(() => {
  cleanup();
});

describe("a widget on a board that is open while its reader picks a language", () => {
  test("a Table says its rows' times in it, and reads nothing again", async () => {
    fetchResultsMock.mockResolvedValue([
      { data: [{ timestamp: "2026-12-30T01:43:24.000Z", value: 12 }] },
    ]);
    render(
      <DashboardTableComponentElement
        {...BASE_PROPS}
        component={componentOf<DashboardTableComponent>(
          DashboardComponentType.Table,
          {
            columns: [
              {
                id: "requests",
                variable: "a",
                header: "Requests",
                kind: TableColumnKind.Metric,
                metricName: "http.server.requests",
                aggregation: MetricsAggregationType.Sum,
              },
            ],
            maxRows: 25,
          },
        )}
      />,
    );

    const time: HTMLElement = (
      await screen.findByText(/^Dec 30, 2026/)
    ).closest("td") as HTMLElement;

    expect(time.title).toMatch(/^Dec 30, 2026/);

    await switchTo("de");
    expect(time).toHaveTextContent(/^30\. Dez\. 2026/);
    expect(time.title).toMatch(/^30\. Dez\. 2026/);

    await switchTo("fa");
    expect(time).toHaveTextContent(/^۳۰ دسامبر ۲۰۲۶/);
    expect(fetchResultsMock).toHaveBeenCalledTimes(1);
  });

  test("a Data Source Chart names a query that has no name in it", async () => {
    fetchTimeSeriesMock.mockResolvedValue({
      data: [{ timestamp: new Date("2026-12-30T01:43:24.000Z"), value: 1 }],
    });
    render(
      <DashboardDataSourceChartComponentElement
        {...BASE_PROPS}
        component={componentOf<DashboardDataSourceChartComponent>(
          DashboardComponentType.DataSourceChart,
          {
            queries: [
              { id: "one", dataSourceId: "prometheus", query: "up" },
              {
                id: "two",
                dataSourceId: "prometheus",
                query: "up",
                // Named by its owner, with a word the Dashboard has too.
                legend: "Open",
              },
            ],
          },
        )}
      />,
    );

    expect(await screen.findByText("Query 1")).toBeInTheDocument();

    await switchTo("de");
    expect(screen.getByText("Abfrage 1")).toBeInTheDocument();
    expect(screen.queryByText("Query 1")).not.toBeInTheDocument();
    expect(screen.getByText("Open")).toBeInTheDocument();
  });

  test("a Log Chart writes its ticks in it", async () => {
    apiPostMock.mockResolvedValue({
      data: {
        buckets: [
          { time: "2026-12-28T10:15:00.000Z", severity: "Error", count: 3 },
        ],
      },
    });
    render(
      <DashboardLogChartComponentElement
        {...BASE_PROPS}
        component={componentOf<DashboardLogChartComponent>(
          DashboardComponentType.LogChart,
          { title: "Errors", chartType: DashboardChartType.Bar },
        )}
      />,
    );

    expect(await screen.findByTestId("time-tick")).toHaveTextContent("Dec 28");
    expect(screen.getByTestId("value-tick")).toHaveTextContent("120");

    await switchTo("de");
    expect(screen.getByTestId("time-tick")).toHaveTextContent("28. Dez.");

    await switchTo("fa");
    expect(screen.getByTestId("value-tick")).toHaveTextContent("۱۲۰");
  });
});

const WIDGETS_DIRECTORY: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components",
);

/*
 * What words something: a look-up, a date's or a figure's writer. A name
 * only: what a helper of another name words is not seen.
 */
const WORDS_SOMETHING: RegExp =
  /^(translat\w+|formatReader\w+|formatLog\w+|toLocale(Date|Time)?String|getDashboard(DateTime|\w+Labels?)|getDateAs\w+|fromNow)$/;

// What a dependency says it by: `translator.language`, or a language.
const NAMES_THE_LANGUAGE: RegExp = /translator|language/i;

const USE_MEMO: RegExp = /^(React\.)?useMemo$/;

// The words a memo keeps past a switch: "<line>: <what words it>".
function wordsKept(fileName: string, source: string): Array<string> {
  const file: ts.SourceFile = ts.createSourceFile(
    fileName,
    source,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TSX,
  );
  const found: Array<string> = [];

  const wordsIn: (node: ts.Node) => Set<string> = (
    node: ts.Node,
  ): Set<string> => {
    const words: Set<string> = new Set<string>();
    const visit: (child: ts.Node) => void = (child: ts.Node): void => {
      if (ts.isIdentifier(child) && WORDS_SOMETHING.test(child.text)) {
        words.add(child.text);
      }
      ts.forEachChild(child, visit);
    };

    visit(node);

    return words;
  };

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isCallExpression(node) &&
      USE_MEMO.test(node.expression.getText(file)) &&
      !NAMES_THE_LANGUAGE.test(node.arguments[1]?.getText(file) || "")
    ) {
      const words: Set<string> = wordsIn(node.arguments[0]!);

      if (words.size > 0) {
        const line: number =
          file.getLineAndCharacterOfPosition(node.getStart(file)).line + 1;
        found.push(`${line}: ${Array.from(words).join(", ")}`);
      }
    }

    ts.forEachChild(node, visit);
  };

  visit(file);

  return found;
}

describe("what a widget keeps between two drawings", () => {
  test("negative control: a memo that words something and names no language is found", () => {
    expect(
      wordsKept(
        "Widget.tsx",
        "const rows = useMemo(() => {\n  return sites.map((site) => translator.translateText(site.state));\n}, [sites]);",
      ),
    ).toEqual(["1: translator, translateText"]);
    expect(
      wordsKept(
        "Widget.tsx",
        "const rows = React.useMemo(() => getDashboardDateTime(time), [time]);",
      ),
    ).toEqual(["1: getDashboardDateTime"]);
  });

  test("one that names it, or words nothing, is not", () => {
    expect(
      wordsKept(
        "Widget.tsx",
        "const line = useMemo(() => describe(sites, translator), [sites, translator.language]);\nconst sum = useMemo(() => add(sites), [sites]);",
      ),
    ).toEqual([]);
  });

  test("no widget keeps words in a language its reader has left", () => {
    const kept: Array<string> = fs
      .readdirSync(WIDGETS_DIRECTORY)
      .filter((name: string): boolean => {
        return name.endsWith(".tsx");
      })
      .flatMap((name: string): Array<string> => {
        return wordsKept(
          name,
          fs.readFileSync(path.join(WIDGETS_DIRECTORY, name), "utf8"),
        ).map((words: string): string => {
          return `${name}:${words}`;
        });
      });

    /*
     * Not empty? Name `translator.language` in the memo's dependencies, or
     * keep only the data in it and word it where it is drawn.
     */
    expect(kept).toEqual([]);
  });
});
