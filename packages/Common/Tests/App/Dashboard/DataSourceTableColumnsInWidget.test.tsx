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
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import * as React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A DATA SOURCE TABLE DRAWN BY ITS COLUMN SETTINGS (issue #22006).
 *
 * The rules are held one by one in
 * Tests/Utils/Dashboard/DataSourceTableColumns, and the settings themselves
 * in DataSourceTableColumnsEditor. Here is the widget people look at: which
 * columns it draws, in which order and under which names, how it writes
 * their values, and that a column nobody sees still sorts the rows.
 */

const fetchTableMock: MockFunction = getJestMockFunction();
const fetchPublicTableMock: MockFunction = getJestMockFunction();

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Utils/DataSourceQuery",
  () => {
    return {
      __esModule: true,
      default: {
        fetchTable: (...args: Array<any>) => {
          return fetchTableMock(...args);
        },
        fetchPublicTable: (...args: Array<any>) => {
          return fetchPublicTableMock(...args);
        },
      },
    };
  },
);

import { DashboardBaseComponentProps } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardBaseComponent";
import DashboardDataSourceTableComponentElement from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardDataSourceTableComponent";
import { getDashboardWidgetSortHeaderTestId } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/DashboardWidgetSortCopy";
import {
  PublicDashboardContext,
  setPublicDashboardContext,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Utils/PublicDashboardContext";
import EmptyPromQLQueryUtil from "../../../../App/FeatureSet/Dashboard/src/Utils/EmptyPromQLQuery";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import DashboardDataSourceTableComponent from "../../../Types/Dashboard/DashboardComponents/DashboardDataSourceTableComponent";
import {
  TableThresholdDirection,
  TableThresholdLevel,
  TableThresholdStyle,
} from "../../../Types/Dashboard/DashboardComponents/DashboardTableComponent";
import { DashboardValueMappingMatch } from "../../../Types/Dashboard/DashboardValueMapping";
import DashboardViewConfig from "../../../Types/Dashboard/DashboardViewConfig";
import { DashboardWidgetSortDirection } from "../../../Types/Dashboard/DashboardWidgetSort";
import DataSourceTableResult, {
  DataSourceTableColumnType,
} from "../../../Types/DataSource/DataSourceTableResult";
import { ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import RangeStartAndEndDateTime from "../../../Types/Time/RangeStartAndEndDateTime";
import TimeRange from "../../../Types/Time/TimeRange";
import { QUIET_DASH_TEXT } from "../../Helpers/QuietDash";

type WidgetArguments = DashboardDataSourceTableComponent["arguments"];

const DASHBOARD_ID: string = "d0000000-0000-4000-8000-000000022006";
const COMPONENT_ID: ObjectID = new ObjectID(
  "c0000000-0000-4000-8000-000000022006",
);

const RANGE: RangeStartAndEndDateTime = {
  range: TimeRange.CUSTOM,
  startAndEndDate: new InBetween<Date>(
    new Date("2026-12-29T09:00:00.000Z"),
    new Date("2026-12-29T10:00:00.000Z"),
  ),
};

const VIEW_CONFIG: DashboardViewConfig = {
  _type: ObjectType.DashboardViewConfig,
  components: [],
  heightInDashboardUnits: 60,
};

const READ_AT: string = "2026-12-29T10:00:00.000Z";

// What a PromQL query over ports answers: labels, the time it was read, the value.
const PORTS: DataSourceTableResult = {
  columns: [
    { key: "if", title: "if", type: DataSourceTableColumnType.Text },
    { key: "state", title: "state", type: DataSourceTableColumnType.Text },
    {
      key: "timestamp",
      title: "timestamp",
      type: DataSourceTableColumnType.Date,
      isQueryTime: true,
    },
    { key: "value", title: "value", type: DataSourceTableColumnType.Number },
  ],
  rows: [
    { if: "wan1", state: "up", timestamp: READ_AT, value: 41.23456 },
    { if: "lan2", state: "failed", timestamp: READ_AT, value: 101 },
    { if: "dmz", state: "up", timestamp: READ_AT, value: 88 },
    { if: "mgmt", state: null, timestamp: READ_AT, value: null },
  ],
  truncated: false,
};

function widget(
  settings: Partial<WidgetArguments> & { sort?: string | undefined } = {},
  props: Partial<DashboardBaseComponentProps> = {},
): React.ReactElement {
  return (
    <DashboardDataSourceTableComponentElement
      componentId={COMPONENT_ID}
      isEditMode={false}
      isSelected={false}
      key="ports"
      onComponentUpdate={(): void => {
        // The widget writes nothing back.
      }}
      totalCurrentDashboardWidthInPx={1200}
      dashboardCanvasTopInPx={0}
      dashboardCanvasLeftInPx={0}
      dashboardCanvasWidthInPx={1200}
      dashboardCanvasHeightInPx={900}
      dashboardComponentHeightInPx={420}
      dashboardComponentWidthInPx={820}
      dashboardViewConfig={VIEW_CONFIG}
      dashboardStartAndEndDate={RANGE}
      metricTypes={[]}
      refreshTick={0}
      dashboardId={DASHBOARD_ID}
      {...props}
      component={{
        _type: ObjectType.DashboardComponent,
        componentId: COMPONENT_ID,
        componentType: DashboardComponentType.DataSourceTable,
        topInDashboardUnits: 0,
        leftInDashboardUnits: 0,
        widthInDashboardUnits: 6,
        heightInDashboardUnits: 6,
        minWidthInDashboardUnits: 2,
        minHeightInDashboardUnits: 2,
        arguments: {
          tableTitle: "Ports",
          query: { id: "q1", dataSourceId: "oneuptime-metrics", query: "up" },
          ...settings,
        } as WidgetArguments,
      }}
    />
  );
}

async function draw(
  settings: Partial<WidgetArguments> & { sort?: string | undefined } = {},
  props: Partial<DashboardBaseComponentProps> = {},
): Promise<void> {
  render(widget(settings, props));
  await screen.findByRole("table");
}

function headers(): Array<string> {
  return screen
    .getAllByRole("columnheader")
    .map((header: HTMLElement): string => {
      return within(header).getByRole("button").textContent!.trim();
    });
}

function rows(): Array<Array<string>> {
  return screen
    .getAllByRole("row")
    .slice(1)
    .map((row: HTMLElement): Array<string> => {
      return within(row)
        .getAllByRole("cell")
        .map((cell: HTMLElement): string => {
          return cell.textContent!.trim();
        });
    });
}

function names(): Array<string> {
  return rows().map((row: Array<string>): string => {
    return row[0]!;
  });
}

function cellOf(name: string, place: number): HTMLElement {
  const row: HTMLElement = screen
    .getAllByRole("row")
    .find((candidate: HTMLElement): boolean => {
      return candidate.textContent!.includes(name);
    })!;

  return within(row).getAllByRole("cell")[place]!;
}

function clickHeader(key: string): void {
  fireEvent.click(screen.getByTestId(getDashboardWidgetSortHeaderTestId(key)));
}

beforeEach(() => {
  window.localStorage.clear();
  fetchTableMock.mockReset();
  fetchTableMock.mockImplementation(async () => {
    return PORTS;
  });
  fetchPublicTableMock.mockReset();
  fetchPublicTableMock.mockImplementation(async () => {
    return PORTS;
  });
  // What an empty table says of its query is held in WhyAWidgetIsEmpty.
  jest.spyOn(EmptyPromQLQueryUtil, "getReasons").mockResolvedValue([]);
});

afterEach(() => {
  cleanup();
  setPublicDashboardContext(null);
});

describe("which columns a Data Source table draws", () => {
  test("one saved before columns had settings: all of them, as the query returns them", async () => {
    await draw();

    expect(headers()).toEqual(["if", "state", "timestamp", "value"]);
    expect(rows()).toEqual([
      ["wan1", "up", new Date(READ_AT).toLocaleString("en-US"), "41.2346"],
      ["lan2", "failed", new Date(READ_AT).toLocaleString("en-US"), "101"],
      ["dmz", "up", new Date(READ_AT).toLocaleString("en-US"), "88"],
      [
        "mgmt",
        QUIET_DASH_TEXT,
        new Date(READ_AT).toLocaleString("en-US"),
        QUIET_DASH_TEXT,
      ],
    ]);
  });

  test("a new one leaves out the time the query was read at, the same on every row", async () => {
    await draw({ columns: [] });

    expect(headers()).toEqual(["if", "state", "value"]);
    expect(names()).toEqual(["wan1", "lan2", "dmz", "mgmt"]);
  });

  test("a time that is the row's own stays: only the query's own time is left out", async () => {
    fetchTableMock.mockImplementation(async () => {
      return {
        ...PORTS,
        columns: PORTS.columns.map((column: { key: string }) => {
          return column.key === "timestamp"
            ? { ...column, isQueryTime: undefined }
            : column;
        }),
      };
    });
    await draw({ columns: [] });

    expect(headers()).toEqual(["if", "state", "timestamp", "value"]);
  });

  test("in the order of its list, under its names, without the hidden; one the list does not know comes last", async () => {
    await draw({
      columns: [
        { key: "value", header: "Load", decimals: 1, unit: "%" },
        // Not returned by the query any more: nothing to draw.
        { key: "site", header: "Site" },
        { key: "timestamp", header: "Read at" },
        { key: "state", isHidden: true },
      ],
    });

    expect(headers()).toEqual(["Load", "Read at", "if"]);
    expect(
      rows().map((row: Array<string>): Array<string> => {
        return [row[0]!, row[2]!];
      }),
    ).toEqual([
      ["41.2%", "wan1"],
      ["101.0%", "lan2"],
      ["88.0%", "dmz"],
      [QUIET_DASH_TEXT, "mgmt"],
    ]);
  });

  test("none, when every one is hidden: it says so, and keeps its title and rows", async () => {
    render(
      widget({
        columns: PORTS.columns.map((column: { key: string }) => {
          return { key: column.key, isHidden: true };
        }),
      }),
    );

    expect(
      await screen.findByText("Every column of this table is hidden."),
    ).toBeInTheDocument();
    expect(screen.queryByRole("table")).not.toBeInTheDocument();
    expect(screen.getByText("Ports")).toBeInTheDocument();
    expect(screen.queryByText("No rows returned.")).not.toBeInTheDocument();
  });

  test("a query that answers nothing is not said to have hidden columns", async () => {
    fetchTableMock.mockImplementation(async () => {
      return { columns: [], rows: [], truncated: false };
    });
    render(widget({ columns: [{ key: "value", isHidden: true }] }));

    expect(await screen.findByText("No rows returned.")).toBeInTheDocument();
    expect(
      screen.queryByText("Every column of this table is hidden."),
    ).not.toBeInTheDocument();
  });

  test("damaged settings of a hand-edited dashboard draw the table, not an error", async () => {
    await draw({
      columns: [
        null,
        7,
        { header: "of no column" },
        { key: "value", header: 9, decimals: "lots", unit: {}, thresholds: [] },
        { key: "value", header: "a second time" },
      ] as unknown as WidgetArguments["columns"],
    });

    expect(headers()).toEqual(["value", "if", "state"]);
    expect(rows()[0]).toEqual(["41.2346", "wan1", "up"]);
  });
});

describe("how a column's values are written", () => {
  test("thresholds color the number, or its whole cell, as on a metric table", async () => {
    const thresholds: Partial<WidgetArguments> = {
      columns: [
        { key: "if" },
        {
          key: "value",
          decimals: 0,
          unit: "%",
          thresholds: {
            warning: 80,
            critical: 95,
            direction: TableThresholdDirection.HigherIsWorse,
          },
        },
      ],
    };

    await draw(thresholds);

    expect(cellOf("wan1", 1)).not.toHaveAttribute("data-threshold-level");
    expect(cellOf("dmz", 1)).toHaveAttribute(
      "data-threshold-level",
      TableThresholdLevel.Warning,
    );
    expect(cellOf("lan2", 1)).toHaveAttribute(
      "data-threshold-level",
      TableThresholdLevel.Critical,
    );
    expect(within(cellOf("lan2", 1)).getByRole("img")).toHaveAccessibleName(
      /95/,
    );

    const inText: string = cellOf("lan2", 1).className;

    cleanup();
    await draw({
      ...thresholds,
      thresholdStyle: TableThresholdStyle.Background,
    });

    expect(cellOf("lan2", 1).className).not.toBe(inText);
    expect(cellOf("lan2", 1).className).toMatch(/\bbg-/);
    expect(cellOf("wan1", 1).className).not.toMatch(/\bbg-/);
  });

  test("a number, a word and no data at all read as the words their column's mappings give them", async () => {
    await draw({
      columns: [
        { key: "if" },
        {
          key: "state",
          valueMappings: {
            mappings: [
              {
                match: DashboardValueMappingMatch.Value,
                value: "FAILED",
                text: "Broken",
                color: "#e03131",
              },
              { match: DashboardValueMappingMatch.NoData, text: "Not set" },
            ],
          },
        },
        {
          key: "value",
          valueMappings: {
            isValueShown: true,
            mappings: [
              {
                match: DashboardValueMappingMatch.Value,
                value: "101",
                text: "DOWN",
                color: "#e03131",
              },
              { match: DashboardValueMappingMatch.NoData, text: "UNKNOWN" },
            ],
          },
        },
      ],
    });

    expect(rows()).toEqual([
      ["wan1", "up", "41.2346"],
      ["lan2", "Broken", "DOWN101"],
      ["dmz", "up", "88"],
      ["mgmt", "Not set", "UNKNOWN"],
    ]);
    // What the words stand for, for whoever wonders.
    expect(cellOf("lan2", 1)).toHaveAttribute("title", "failed");
    expect(cellOf("lan2", 2)).toHaveAttribute("title", "101");
    expect(cellOf("mgmt", 1)).not.toHaveAttribute("title");
  });
});

describe("a column nobody sees", () => {
  const HIDDEN_VALUE: WidgetArguments["columns"] = [
    { key: "if" },
    { key: "value", isHidden: true },
    { key: "state" },
  ];

  test("still sorts the rows, and Max Rows keeps the first of them", async () => {
    await draw({ columns: HIDDEN_VALUE, sort: "value:desc", maxRows: 2 });

    expect(headers()).toEqual(["if", "state"]);
    expect(names()).toEqual(["lan2", "dmz"]);
    expect(document.body.textContent).not.toContain("101");
  });

  test("is where the rows go back to when a viewer's own sort is taken off", async () => {
    await draw({ columns: HIDDEN_VALUE, sort: "value:desc" });
    expect(names()).toEqual(["lan2", "dmz", "wan1", "mgmt"]);

    clickHeader("if");
    expect(names()).toEqual(["dmz", "lan2", "mgmt", "wan1"]);

    clickHeader("if");
    expect(names()).toEqual(["wan1", "mgmt", "lan2", "dmz"]);

    clickHeader("if");
    expect(names()).toEqual(["lan2", "dmz", "wan1", "mgmt"]);
  });

  test("is offered to the widget's own sort in its settings, under the name it was given", async () => {
    const onWidgetSortColumnsChange: MockFunction = getJestMockFunction();

    await draw(
      {
        columns: [
          { key: "if" },
          { key: "value", header: "Load", isHidden: true },
        ],
      },
      { onWidgetSortColumnsChange: onWidgetSortColumnsChange as any },
    );

    await waitFor(() => {
      const offered: { columns: Array<{ key: string; title: string }> } =
        onWidgetSortColumnsChange.mock.calls[
          onWidgetSortColumnsChange.mock.calls.length - 1
        ]![0] as { columns: Array<{ key: string; title: string }> };

      expect(
        offered.columns.map(
          (column: { key: string; title: string }): string => {
            return `${column.key}: ${column.title}`;
          },
        ),
      ).toEqual([
        "if: if",
        "value: Load",
        "state: state",
        "timestamp: timestamp",
      ]);
    });
  });
});

test("the widget tells its settings what the query returned, for their list of columns", async () => {
  const onWidgetTableResultChange: MockFunction = getJestMockFunction();

  await draw(
    { columns: [{ key: "value", isHidden: true }] },
    { onWidgetTableResultChange: onWidgetTableResultChange as any },
  );

  await waitFor(() => {
    expect(onWidgetTableResultChange).toHaveBeenLastCalledWith(PORTS);
  });
});

/*
 * The server sends a public dashboard's page only the rows and the columns
 * its table shows (public_dashboard/table_columns.rs), so what the page
 * cannot do itself it has to ask for: an order by a column it never got.
 */
describe("on a public dashboard", () => {
  beforeEach(() => {
    setPublicDashboardContext({
      dashboardId: new ObjectID(DASHBOARD_ID),
      apiUrl: {
        toString: (): string => {
          return "http://localhost/public-dashboard-api";
        },
      },
      apiClient: {},
    } as unknown as PublicDashboardContext);
  });

  // The sort each read asked for.
  function asked(): Array<string> {
    return fetchPublicTableMock.mock.calls.map(
      (call: Array<unknown>): string => {
        const sort: {
          column: string;
          direction: DashboardWidgetSortDirection;
        } | null = (call[0] as { sort: any }).sort;

        return sort ? `${sort.column}:${sort.direction}` : "its own";
      },
    );
  }

  test("a table with column settings reads again for each new order, back to its own", async () => {
    await draw({ columns: [{ key: "if" }], sort: "value:desc" });
    expect(fetchPublicTableMock).toHaveBeenCalledTimes(1);

    clickHeader("if");
    await waitFor(() => {
      expect(fetchPublicTableMock).toHaveBeenCalledTimes(2);
    });
    clickHeader("if");
    await waitFor(() => {
      expect(fetchPublicTableMock).toHaveBeenCalledTimes(3);
    });
    clickHeader("if");
    await waitFor(() => {
      expect(fetchPublicTableMock).toHaveBeenCalledTimes(4);
    });

    expect(asked().slice(1, 3)).toEqual(["if:asc", "if:desc"]);
    expect(asked()[3]).toBe(asked()[0]);
    expect(fetchTableMock).not.toHaveBeenCalled();
  });

  test("one without, that shows every row, sorts the rows it has", async () => {
    await draw();
    clickHeader("if");
    await act(async () => {
      await Promise.resolve();
    });

    expect(names()).toEqual(["dmz", "lan2", "mgmt", "wan1"]);
    expect(fetchPublicTableMock).toHaveBeenCalledTimes(1);
  });
});
