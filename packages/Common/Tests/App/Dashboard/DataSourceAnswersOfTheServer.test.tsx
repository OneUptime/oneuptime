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
import fs from "fs";
import path from "path";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * What each Data Source tile draws of the server's answers, for every kind
 * of data source (issue #18696).
 *
 * The answers are read from the file that the server's own test holds each
 * source to (rust/crates/ou-domain-platform/tests/integration/
 * data_source_answers.rs), so the two sides cannot drift apart: a field the
 * server names otherwise than the tiles read it fails there, and a field the
 * tiles read otherwise than the server names it fails here.
 *
 * Only the request and the chart's surface are stood in for. The reader
 * (DataSourceQueryUtil), the four tiles and the chart's series are the
 * Dashboard's own.
 */

const signedInPostMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<unknown>): unknown => {
        return signedInPostMock(...args);
      },
      getFriendlyErrorMessage: (err: Error): string => {
        return err.message;
      },
      getFriendlyMessage: (err: Error): string => {
        return err.message;
      },
    },
  };
});

const chartGroupMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Components/Charts/ChartGroup/ChartGroup", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../UI/Components/Charts/ChartGroup/ChartGroup",
  ) as Record<string, unknown>;
  const react: typeof React = jest.requireActual("react") as typeof React;

  return {
    ...actual,
    __esModule: true,
    default: (props: { charts: Array<unknown> }): React.ReactElement => {
      chartGroupMock(props);
      return react.createElement("div", { "data-testid": "chart-group" });
    },
  };
});

import DashboardDataSourceChartComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardDataSourceChartComponent";
import DashboardDataSourceGaugeComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardDataSourceGaugeComponent";
import DashboardDataSourceTableComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardDataSourceTableComponent";
import DashboardDataSourceValueComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardDataSourceValueComponent";
import {
  PublicDashboardContext,
  setPublicDashboardContext,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Utils/PublicDashboardContext";
import PromQLQueryUtil from "../../../../App/FeatureSet/Dashboard/src/Utils/PromQLQuery";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import { DataSourceValueReduce } from "../../../Types/Dashboard/DashboardComponents/DashboardDataSourceValueComponent";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import { DataSourceResultKind } from "../../../Types/DataSource/DataSourceQueryConfig";
import { getReaderNumberLocale } from "../../../Types/DateLanguage";
import { EMPTY_VALUE_MARK } from "../../../Types/EmptyValueMark";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import TimeRange from "../../../Types/Time/TimeRange";

interface AskedAndAnswered {
  query: string;
  answer: JSONObject;
}

interface PublicTile {
  componentType: DashboardComponentType;
  legend?: string;
  sort?: string;
  maxRows?: number;
  columns?: Array<JSONObject>;
  answer: JSONObject;
}

interface SourceOfTheReference {
  type: string;
  timeSeries: AskedAndAnswered;
  table: AskedAndAnswered;
  oneSeries?: AskedAndAnswered & { seriesLabels: JSONObject };
  publicTiles?: Array<PublicTile>;
}

const REFERENCE: {
  window: { startDate: string; endDate: string };
  sources: Array<SourceOfTheReference>;
} = JSON.parse(
  fs.readFileSync(
    path.join(
      __dirname,
      "../../../../../rust/crates/ou-domain-platform/tests/integration/fixtures/answers_of_data_sources.json",
    ),
    "utf8",
  ),
);

// A cell without a value.
const NONE: string = EMPTY_VALUE_MARK;

// A time as the table writes it for its reader.
const at: (time: string) => string = (time: string): string => {
  return new Date(`2026-12-${time}Z`).toLocaleString(getReaderNumberLocale());
};

// What a person reads on the four tiles of each kind of data source.
interface Drawn {
  // Each series of the chart by its name, with its points.
  series: Record<string, Array<[string, number]>>;
  // The largest number, as the value and the gauge write it.
  largest: string;
  headings: Array<string>;
  rows: Array<Array<string>>;
}

const DRAWN: Record<string, Drawn> = {
  Prometheus: {
    series: {
      "job=api, env=prod": [
        ["08:00:00.000", 1.5],
        ["08:40:00.000", 2],
        ["09:00:00.000", 2.25],
      ],
      "job=web, env=prod": [
        ["08:20:00.000", 0.5],
        ["09:00:00.000", 1000],
      ],
    },
    largest: "1K",
    headings: ["__name__", "job", "instance", "shard", "value", "timestamp"],
    rows: [
      ["up", "api", "web-01", NONE, "1", at("25T09:00:00")],
      ["up", "db", NONE, "1", NONE, at("25T09:00:00")],
      ["up", "cron", NONE, NONE, "0.25", at("25T09:00:00.25")],
    ],
  },
  Loki: {
    series: {
      "app=api": [
        ["08:00:00.000", 3],
        ["08:20:00.000", 4],
      ],
      "app=web": [["08:40:00.000", 1]],
    },
    largest: "4",
    headings: ["timestamp", "line", "app", "pod", "level"],
    rows: [
      [at("25T08:30:00"), "error: no answer", "api", "api-1", NONE],
      [at("25T08:30:00"), "error 500", "web", NONE, "error"],
      [at("25T08:10:00.25"), "error: too late", "api", "api-1", NONE],
    ],
  },
  Elasticsearch: {
    series: {
      "by_service=api": [
        ["08:00:00.000", 12.5],
        ["08:20:00.000", 2],
      ],
      "by_service=web": [["08:40:00.000", 7]],
    },
    largest: "12.5",
    headings: [
      "_id",
      "_index",
      "@timestamp",
      "message",
      "took",
      "http",
      "retried",
      "tags",
    ],
    rows: [
      [
        "a1",
        "logs-1",
        "2026-12-25T08:59:01.000Z",
        "no answer",
        "30",
        '{"status":502}',
        "true",
        NONE,
      ],
      [
        "a2",
        "logs-1",
        "2026-12-25T08:58:01.000Z",
        "too late",
        "12.5",
        NONE,
        NONE,
        '["slow"]',
      ],
    ],
  },
  "REST API": {
    series: {
      "series=eu, currency=EUR": [["08:00:00.000", 12]],
      "series=us, currency=USD": [["08:20:00.000", 7.5]],
      "series=eu, currency=(unset)": [["08:40:00.000", 9]],
    },
    largest: "12",
    headings: [
      "number",
      "total",
      "items",
      "paid",
      "placed_at",
      "customer",
      "note",
      "tags",
    ],
    rows: [
      [
        "A-1001",
        "129.9",
        "3",
        "true",
        "2026-12-25T08:12:00Z",
        '{"name":"Ada"}',
        NONE,
        NONE,
      ],
      [
        "A-1002",
        "10",
        "1",
        "false",
        "2026-12-25T08:14:00Z",
        '{"name":"Bob"}',
        NONE,
        '["gift"]',
      ],
    ],
  },
  PostgreSQL: {
    series: {
      "region=eu, late=1": [["08:00:00.000", 7.5]],
      "region=us, late=0": [["08:20:00.000", 3]],
      "region=eu, late=2": [["08:40:00.500", 12.25]],
    },
    largest: "12.3",
    headings: [
      "host",
      "requests",
      "total",
      "price",
      "healthy",
      "seen_at",
      "day",
      "more",
      "exit_code",
    ],
    rows: [
      [
        "web-01",
        "12",
        "56",
        "7.50",
        "true",
        at("25T08:12:30.25"),
        at("24T00:00:00"),
        '{"ports":[80,443]}',
        NONE,
      ],
      [
        "web-02",
        "3",
        "9",
        "0.5",
        "false",
        at("25T08:13:00"),
        at("25T00:00:00"),
        NONE,
        "1",
      ],
    ],
  },
  ClickHouse: {
    series: {
      "region=eu, late=0": [["08:00:00.000", 0]],
      "region=us, late=1": [["08:20:00.000", 1.5]],
      "region=eu, late=2": [["08:40:00.000", 3]],
      "region=us, late=3": [["09:00:00.000", 4.5]],
    },
    largest: "4.5",
    headings: [
      "host",
      "requests",
      "price",
      "seen_at",
      "healthy",
      "ports",
      "exit_code",
    ],
    rows: [
      [
        "web-01",
        "12",
        "7.25",
        "2026-12-25 08:12:30.250",
        "1",
        "[80,443]",
        NONE,
      ],
      [
        "web-02",
        "1,212",
        "7.25",
        "2026-12-25 08:12:30.250",
        "0",
        "[80,443]",
        "1",
      ],
    ],
  },
  MySQL: {
    series: {
      "region=eu": [
        ["08:00:00.000", 7.5],
        ["08:40:00.500", 12.25],
      ],
      "region=us": [["08:20:00.000", 3]],
    },
    largest: "12.3",
    headings: [
      "host",
      "requests",
      "total",
      "price",
      "load",
      "seen_at",
      "day",
      "more",
      "exit_code",
    ],
    rows: [
      [
        "web-01",
        "12",
        "56",
        "7.50",
        "0.25",
        at("25T08:12:30"),
        at("24T00:00:00"),
        '{"ports":[80,443]}',
        NONE,
      ],
      [
        "web-02",
        "1,203",
        "9",
        "0.50",
        "1.5",
        at("25T08:13:00"),
        at("25T00:00:00"),
        NONE,
        "1",
      ],
    ],
  },
  "Microsoft SQL Server": {
    series: {
      "region=eu": [
        ["08:00:00.000", 7],
        ["08:40:00.000", 12],
      ],
      "region=us": [["08:20:00.000", 3]],
    },
    largest: "12",
    headings: [
      "host",
      "requests",
      "total",
      "load",
      "seen_at",
      "day",
      "healthy",
      "id",
      "exit_code",
    ],
    rows: [
      [
        "web-01",
        "12",
        "56",
        "0.25",
        at("25T08:12:30"),
        at("24T00:00:00"),
        "true",
        "6F9619FF-8B86-D011-B42D-00CF4FC964FF",
        NONE,
      ],
      [
        "web-02",
        "1,203",
        "9",
        "1.5",
        at("25T08:13:00"),
        at("25T00:00:00"),
        "false",
        NONE,
        "1",
      ],
    ],
  },
  "oneuptime-metrics": {
    series: {
      "env=prod, service=basket": [
        ["08:00:00.000", 2.5],
        ["09:00:00.000", 2.5],
      ],
      "env=prod, service=checkout": [
        ["08:00:00.000", 10],
        ["09:00:00.000", 12],
      ],
    },
    largest: "12",
    headings: ["env", "service", "value", "timestamp"],
    rows: [
      ["prod", "basket", "2.5", at("25T09:00:00")],
      ["prod", "checkout", "12", at("25T09:00:00")],
    ],
  },
};

const COMPONENT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);

const TILES: Record<string, React.FunctionComponent<any>> = {
  [DashboardComponentType.DataSourceChart]:
    DashboardDataSourceChartComponentElement,
  [DashboardComponentType.DataSourceValue]:
    DashboardDataSourceValueComponentElement,
  [DashboardComponentType.DataSourceGauge]:
    DashboardDataSourceGaugeComponentElement,
  [DashboardComponentType.DataSourceTable]:
    DashboardDataSourceTableComponentElement,
};

// Draws one tile of a dashboard, and answers its container.
const draw: (
  componentType: DashboardComponentType,
  args: JSONObject,
) => HTMLElement = (
  componentType: DashboardComponentType,
  args: JSONObject,
): HTMLElement => {
  return render(
    React.createElement(TILES[componentType]!, {
      componentId: COMPONENT_ID,
      isEditMode: false,
      isSelected: false,
      onComponentUpdate: (): void => {},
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
          new Date(REFERENCE.window.startDate),
          new Date(REFERENCE.window.endDate),
        ),
      },
      metricTypes: [],
      refreshTick: 0,
      variables: undefined,
      component: {
        _type: ObjectType.DashboardComponent,
        componentId: COMPONENT_ID,
        componentType: componentType,
        topInDashboardUnits: 0,
        leftInDashboardUnits: 0,
        widthInDashboardUnits: 8,
        heightInDashboardUnits: 6,
        minWidthInDashboardUnits: 4,
        minHeightInDashboardUnits: 3,
        arguments: args,
      },
    }),
  ).container;
};

// The series on the chart by their names, each point with the time of its day.
const drawnSeries: () => Promise<Drawn["series"]> = async (): Promise<
  Drawn["series"]
> => {
  await screen.findByTestId("chart-group");
  const drawn: Drawn["series"] = {};
  const { charts } = chartGroupMock.mock.lastCall![0] as {
    charts: Array<{
      props: {
        data: Array<{
          seriesName: string;
          data: Array<{ x: Date; y: number }>;
        }>;
      };
    }>;
  };

  for (const series of charts.flatMap((chart: (typeof charts)[number]) => {
    return chart.props.data;
  })) {
    drawn[series.seriesName] = series.data.map(
      (point: { x: Date; y: number }): [string, number] => {
        return [point.x.toISOString().slice("2026-12-25T".length, -1), point.y];
      },
    );
  }

  return drawn;
};

// The big number on a value or a gauge.
const drawnNumber: (container: HTMLElement) => Promise<string> = async (
  container: HTMLElement,
): Promise<string> => {
  return waitFor((): string => {
    const number: Element | null = container.querySelector(
      "div.font-bold.tabular-nums",
    );
    expect(number).not.toBeNull();
    return (number!.textContent || "").trim();
  });
};

// The headings and the cells of a table.
const drawnTable: (
  container: HTMLElement,
) => Promise<Pick<Drawn, "headings" | "rows">> = async (
  container: HTMLElement,
): Promise<Pick<Drawn, "headings" | "rows">> => {
  await screen.findAllByRole("columnheader");
  // As it is seen: an empty cell's dash is read out as "Not set".
  const textOf: (cell: Element) => string = (cell: Element): string => {
    const seen: Element = cell.cloneNode(true) as Element;

    seen.querySelectorAll(".sr-only").forEach((hidden: Element): void => {
      hidden.remove();
    });

    return (seen.textContent || "").trim();
  };

  return {
    headings: Array.from(container.querySelectorAll("thead th")).map(textOf),
    rows: Array.from(container.querySelectorAll("tbody tr")).map(
      (row: Element): Array<string> => {
        return Array.from(row.querySelectorAll("td")).map(textOf);
      },
    ),
  };
};

beforeEach(() => {
  jest.clearAllMocks();
});

afterEach(() => {
  cleanup();
  setPublicDashboardContext(null);
});

describe.each(
  REFERENCE.sources.map(
    (source: SourceOfTheReference): [string, SourceOfTheReference] => {
      return [source.type, source];
    },
  ),
)("the tiles of %s", (type: string, source: SourceOfTheReference) => {
  const drawn: Drawn = DRAWN[type]!;

  beforeEach(() => {
    signedInPostMock.mockImplementation((request: unknown): unknown => {
      const { data } = request as { data: JSONObject };
      const asked: AskedAndAnswered =
        data["resultKind"] === DataSourceResultKind.Table
          ? source.table
          : source.timeSeries;
      expect(data["query"]).toBe(asked.query);
      return Promise.resolve(
        new HTTPResponse<JSONObject>(
          200,
          { resultKind: data["resultKind"]!, result: asked.answer },
          {},
        ),
      );
    });
  });

  const query: (asked: AskedAndAnswered) => JSONObject = (
    asked: AskedAndAnswered,
  ): JSONObject => {
    return { dataSourceId: "the-data-source", query: asked.query };
  };

  test("a chart draws each series by its labels, at its times", async () => {
    draw(DashboardComponentType.DataSourceChart, {
      queries: [query(source.timeSeries)],
    });

    expect(await drawnSeries()).toEqual(drawn.series);
  });

  test.each([
    DashboardComponentType.DataSourceValue,
    DashboardComponentType.DataSourceGauge,
  ])("%s draws its number", async (componentType: DashboardComponentType) => {
    const container: HTMLElement = draw(componentType, {
      query: query(source.timeSeries),
      reduce: DataSourceValueReduce.Max,
    });

    expect(await drawnNumber(container)).toBe(drawn.largest);
  });

  test("a table draws its headings and every cell", async () => {
    const container: HTMLElement = draw(
      DashboardComponentType.DataSourceTable,
      { query: query(source.table) },
    );

    expect(await drawnTable(container)).toEqual({
      headings: drawn.headings,
      rows: drawn.rows,
    });
  });
});

// This project's own metrics, which more than the tiles read.
const metrics: SourceOfTheReference = REFERENCE.sources.find(
  (source: SourceOfTheReference): boolean => {
    return Boolean(source.publicTiles);
  },
)!;

test("a PromQL monitor's chart reads the one series that opened its incident", async () => {
  const { answer, query, seriesLabels } = metrics.oneSeries!;
  signedInPostMock.mockImplementation((request: unknown): unknown => {
    expect((request as { data: JSONObject }).data["seriesLabels"]).toEqual(
      seriesLabels,
    );
    return Promise.resolve(
      new HTTPResponse<JSONObject>(200, { result: answer }, {}),
    );
  });

  expect(
    await PromQLQueryUtil.queryMonitorRange({
      query,
      startDate: new Date(REFERENCE.window.startDate),
      endDate: new Date(REFERENCE.window.endDate),
      seriesLabels,
    }),
  ).toEqual({
    series: [
      {
        labels: { env: "prod", service: "checkout" },
        points: [
          { timestampMs: Date.parse("2026-12-25T08:00:00Z"), value: 10 },
          { timestampMs: Date.parse("2026-12-25T09:00:00Z"), value: 12 },
        ],
      },
    ],
    isCut: false,
  });
});

describe("the tiles of a public dashboard", () => {
  // What the page is served of a tile, and what a visitor then reads on it.
  const drawPublic: (tile: PublicTile) => HTMLElement = (
    tile: PublicTile,
  ): HTMLElement => {
    setPublicDashboardContext({
      dashboardId: new ObjectID("33333333-3333-4333-8333-333333333333"),
      apiUrl: {
        toString: (): string => {
          return "http://localhost/public-dashboard-api";
        },
      },
      postJSON: (): unknown => {
        return Promise.resolve(
          new HTTPResponse<JSONObject>(200, { result: tile.answer }, {}),
        );
      },
      apiClient: {},
    } as unknown as PublicDashboardContext);

    const query: JSONObject = {
      dataSourceId: "oneuptime-metrics",
      ...(tile.legend ? { legend: tile.legend } : {}),
    };
    const args: JSONObject =
      tile.componentType === DashboardComponentType.DataSourceChart
        ? { queries: [query] }
        : { query, reduce: DataSourceValueReduce.Max };

    return draw(tile.componentType, {
      ...args,
      ...(tile.maxRows ? { maxRows: tile.maxRows } : {}),
      // The page is served nothing of a hidden column (sanitize_widget_arguments).
      ...(tile.columns
        ? {
            columns: tile.columns.filter((column: JSONObject): boolean => {
              return column["isHidden"] !== true;
            }),
          }
        : {}),
    });
  };

  const tilesOf: (
    componentType: DashboardComponentType,
  ) => Array<PublicTile> = (
    componentType: DashboardComponentType,
  ): Array<PublicTile> => {
    return metrics.publicTiles!.filter((tile: PublicTile): boolean => {
      return tile.componentType === componentType;
    });
  };

  test("a chart names its series by all labels, or as its legend says", async () => {
    const names: Array<Array<string>> = [];

    for (const tile of tilesOf(DashboardComponentType.DataSourceChart)) {
      drawPublic(tile);
      names.push(Object.keys(await drawnSeries()));
      cleanup();
    }

    expect(names).toEqual([
      ["env=prod, service=basket", "env=prod, service=checkout"],
      ["basket in prod", "checkout in prod"],
      ["basket", "checkout"],
    ]);
  });

  test("a value and a gauge draw their number", async () => {
    for (const tile of [
      ...tilesOf(DashboardComponentType.DataSourceValue),
      ...tilesOf(DashboardComponentType.DataSourceGauge),
    ]) {
      expect(await drawnNumber(drawPublic(tile))).toBe("12");
      cleanup();
    }
  });

  test("a table draws the rows that the server chose for it", async () => {
    const services: Array<Array<string>> = [];

    for (const tile of tilesOf(DashboardComponentType.DataSourceTable).filter(
      (tile: PublicTile): boolean => {
        return !tile.columns;
      },
    )) {
      const { headings, rows } = await drawnTable(drawPublic(tile));
      expect(headings).toEqual(["env", "service", "value", "timestamp"]);
      services.push(
        rows.map((row: Array<string>): string => {
          return `${row[1]} ${row[2]}`;
        }),
      );
      cleanup();
    }

    expect(services).toEqual([
      ["basket 2.5", "checkout 12"],
      ["checkout 12"],
      ["basket 2.5", "checkout 12"],
    ]);
  });

  test("a table sorted by a column it hides draws the server's order, and nothing of that column", async () => {
    const [tile] = tilesOf(DashboardComponentType.DataSourceTable).filter(
      (tile: PublicTile): boolean => {
        return Boolean(tile.columns);
      },
    );

    expect(await drawnTable(drawPublic(tile!))).toEqual({
      headings: ["Service", "env"],
      rows: [["checkout", "prod"]],
    });
    expect(JSON.stringify(tile!.answer)).not.toContain("value");
  });
});
