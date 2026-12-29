import { describe, expect, test } from "@jest/globals";
import { DataSourceTableColumnSetting } from "../../../Types/Dashboard/DashboardComponents/DashboardDataSourceTableComponent";
import { TableThresholdDirection } from "../../../Types/Dashboard/DashboardComponents/DashboardTableComponent";
import { DashboardValueMappingMatch } from "../../../Types/Dashboard/DashboardValueMapping";
import {
  DataSourceTableColumn,
  DataSourceTableColumnType,
} from "../../../Types/DataSource/DataSourceTableResult";
import DashboardDataSourceTableComponentUtil from "../../../Utils/Dashboard/Components/DashboardDataSourceTableComponent";
import {
  ArrangedDataSourceTableColumn,
  DataSourceTableColumnEntry,
  arrangeDataSourceTableColumns,
  getDataSourceTableColumnSettings,
  isDateColumn,
  isNumberColumn,
  listDataSourceTableColumns,
  readDataSourceTableColumns,
  readStoredDataSourceTableColumns,
} from "../../../Utils/Dashboard/DataSourceTableColumns";

/*
 * A Data Source table's column settings (issue #22006), the rules alone:
 * which of the columns a query returns are drawn, in which order and under
 * which name, and what a stored setting is read as. The widget, its settings
 * and the public dashboard follow them; those are tested in
 * Tests/App/Dashboard/DataSourceTableColumns.test.tsx and, for the server,
 * in rust/crates/ou-domain-platform (public_dashboard).
 */

// `interface_utilisation` as a PromQL table: its labels, value and time.
const DEVICE: DataSourceTableColumn = {
  key: "device",
  title: "device",
  type: DataSourceTableColumnType.Text,
};
const PORT: DataSourceTableColumn = {
  key: "port",
  title: "port",
  type: DataSourceTableColumnType.Text,
};
const VALUE: DataSourceTableColumn = {
  key: "value",
  title: "value",
  type: DataSourceTableColumnType.Number,
};
const TIMESTAMP: DataSourceTableColumn = {
  key: "timestamp",
  title: "timestamp",
  type: DataSourceTableColumnType.Date,
};
const QUERY_TIME: DataSourceTableColumn = { ...TIMESTAMP, isQueryTime: true };

const RETURNED: Array<DataSourceTableColumn> = [
  DEVICE,
  PORT,
  VALUE,
  QUERY_TIME,
];

// What the table draws, by the headers a person reads.
function drawn(
  settings: Array<DataSourceTableColumnSetting> | null,
  returned: Array<DataSourceTableColumn> = RETURNED,
): Array<string> {
  return arrangeDataSourceTableColumns({ returned, settings })
    .filter((entry: ArrangedDataSourceTableColumn): boolean => {
      return entry.isShown;
    })
    .map((entry: ArrangedDataSourceTableColumn): string => {
      return entry.title;
    });
}

describe("which columns a table draws", () => {
  test("a widget saved before columns had settings draws every one, as returned", () => {
    expect(drawn(null)).toEqual(["device", "port", "value", "timestamp"]);
    expect(drawn(readDataSourceTableColumns(undefined))).toEqual([
      "device",
      "port",
      "value",
      "timestamp",
    ]);
  });

  test("a new one leaves out the time its query was read at", () => {
    const settings: Array<DataSourceTableColumnSetting> | null =
      readDataSourceTableColumns(
        DashboardDataSourceTableComponentUtil.getDefaultComponent().arguments
          .columns,
      );

    expect(settings).toEqual([]);
    expect(drawn(settings)).toEqual(["device", "port", "value"]);
  });

  test("but draws a time that tells its rows apart", () => {
    expect(drawn([], [DEVICE, VALUE, TIMESTAMP])).toEqual([
      "device",
      "value",
      "timestamp",
    ]);
  });

  test("the listed ones come in their order, under their names", () => {
    expect(
      drawn([
        { key: "port", header: "Port" },
        { key: "value", header: "Utilisation" },
        { key: "device", header: "Firewall" },
      ]),
    ).toEqual(["Port", "Utilisation", "Firewall"]);
  });

  test("the time of the query is drawn by a table that lists it", () => {
    expect(
      drawn([{ key: "timestamp", header: "Read at" }, { key: "value" }]),
    ).toEqual(["Read at", "value", "device", "port"]);
  });

  test("a hidden one is not drawn, and is still there to sort by", () => {
    const settings: Array<DataSourceTableColumnSetting> = [
      { key: "device" },
      { key: "port", isHidden: true },
      { key: "value" },
    ];

    expect(drawn(settings)).toEqual(["device", "value"]);
    expect(
      arrangeDataSourceTableColumns({ returned: RETURNED, settings }).map(
        (entry: ArrangedDataSourceTableColumn): string => {
          return entry.column.key;
        },
      ),
    ).toEqual(["device", "port", "value", "timestamp"]);
  });

  test("a label that appears later comes last, shown", () => {
    const settings: Array<DataSourceTableColumnSetting> = [
      { key: "value" },
      { key: "device" },
    ];

    expect(drawn(settings, [DEVICE, PORT, VALUE])).toEqual([
      "value",
      "device",
      "port",
    ]);
  });

  test("a listed one the query does not return is not drawn, and is kept for the settings", () => {
    const settings: Array<DataSourceTableColumnSetting> = [
      { key: "site", header: "Site" },
      { key: "device" },
    ];

    expect(drawn(settings, [DEVICE, VALUE])).toEqual(["device", "value"]);

    const [site]: Array<DataSourceTableColumnEntry> =
      listDataSourceTableColumns({ returned: [DEVICE, VALUE], settings });

    expect(site).toEqual({
      column: null,
      setting: { key: "site", header: "Site" },
      title: "Site",
      isShown: true,
    });
  });

  test("a query that names a column twice draws it once", () => {
    expect(drawn([], [VALUE, DEVICE, { ...VALUE, title: "again" }])).toEqual([
      "value",
      "device",
    ]);
  });

  test("a column without a name of its own goes by its key", () => {
    expect(drawn(null, [{ ...DEVICE, title: "" }])).toEqual(["device"]);
  });
});

describe("what the first change to a table stores", () => {
  test("every column, in its order, each saying whether it is hidden", () => {
    const entries: Array<DataSourceTableColumnEntry> =
      listDataSourceTableColumns({ returned: RETURNED, settings: null });

    // Of a widget that had no settings, everything was shown and stays so.
    expect(getDataSourceTableColumnSettings(entries)).toEqual([
      { key: "device" },
      { key: "port" },
      { key: "value" },
      { key: "timestamp" },
    ]);

    // Of a new one, the time of the query stays out.
    expect(
      getDataSourceTableColumnSettings(
        listDataSourceTableColumns({ returned: RETURNED, settings: [] }),
      ),
    ).toEqual([
      { key: "device" },
      { key: "port" },
      { key: "value" },
      { key: "timestamp", isHidden: true },
    ]);
  });

  test("the table is the same after it", () => {
    for (const settings of [
      null,
      [],
      [{ key: "value", header: "Utilisation" }],
      [{ key: "timestamp" }, { key: "port", isHidden: true }],
    ] as Array<Array<DataSourceTableColumnSetting> | null>) {
      const stored: Array<DataSourceTableColumnSetting> =
        getDataSourceTableColumnSettings(
          listDataSourceTableColumns({ returned: RETURNED, settings }),
        );

      expect(drawn(stored)).toEqual(drawn(settings));
    }
  });

  test("a column shown again says nothing about being hidden", () => {
    const entries: Array<DataSourceTableColumnEntry> =
      listDataSourceTableColumns({
        returned: [DEVICE],
        settings: [{ key: "device", header: "Firewall", isHidden: true }],
      }).map(
        (entry: DataSourceTableColumnEntry): DataSourceTableColumnEntry => {
          return { ...entry, isShown: true };
        },
      );

    expect(getDataSourceTableColumnSettings(entries)).toEqual([
      { key: "device", header: "Firewall" },
    ]);
  });
});

describe("reading the stored settings", () => {
  test("no list is no settings, and an empty one is", () => {
    for (const value of [undefined, null, "value", 7, { key: "value" }]) {
      expect(readStoredDataSourceTableColumns(value)).toBeNull();
      expect(readDataSourceTableColumns(value)).toBeNull();
    }

    expect(readStoredDataSourceTableColumns([])).toEqual([]);
    expect(readDataSourceTableColumns([])).toEqual([]);
  });

  test("an entry that names no column is none, and one named twice counts once", () => {
    expect(
      readDataSourceTableColumns([
        null,
        "value",
        {},
        { key: "" },
        { key: 7 },
        { key: "value", header: "First" },
        { key: "value", header: "Second" },
      ]),
    ).toEqual([{ key: "value", header: "First" }]);
  });

  test("what is typed is read for what it says", () => {
    expect(
      readDataSourceTableColumns([
        {
          key: "value",
          header: "  Utilisation ",
          unit: " % ",
          decimals: "1",
          isHidden: "yes",
          thresholds: { warning: "80", critical: 95 },
          valueMappings: {
            mappings: [
              { match: "Value", value: 101, text: "DOWN", color: "#EF4444" },
              { match: "Value", value: "7" },
            ],
          },
        },
      ]),
    ).toEqual([
      {
        key: "value",
        header: "Utilisation",
        unit: "%",
        decimals: 1,
        thresholds: {
          warning: 80,
          critical: 95,
          direction: TableThresholdDirection.HigherIsWorse,
        },
        valueMappings: {
          mappings: [
            {
              match: DashboardValueMappingMatch.Value,
              value: "101",
              text: "DOWN",
              color: "#ef4444",
            },
          ],
          isValueShown: false,
        },
      },
    ]);
  });

  test("decimals are a whole number a cell can write", () => {
    const readDecimals: (value: unknown) => unknown = (
      value: unknown,
    ): unknown => {
      return readDataSourceTableColumns([
        { key: "value", decimals: value },
      ])![0]!.decimals;
    };

    expect(readDecimals(0)).toBe(0);
    expect(readDecimals(2.9)).toBe(2);
    expect(readDecimals(-3)).toBe(0);
    expect(readDecimals(400)).toBe(20);
    expect(readDecimals("")).toBeUndefined();
    expect(readDecimals("two")).toBeUndefined();
  });

  test("a setting with nothing in it says nothing", () => {
    expect(
      readDataSourceTableColumns([
        {
          key: "value",
          header: " ",
          unit: "",
          decimals: null,
          thresholds: {},
          valueMappings: { mappings: [] },
        },
      ]),
    ).toEqual([{ key: "value" }]);
  });

  /*
   * The settings edit what is stored, as it was typed: a mapping without its
   * words yet, a threshold half typed. The table draws only what is whole.
   */
  test("the settings keep what is half typed", () => {
    const half: Record<string, unknown> = {
      key: "value",
      header: "Utilisation ",
      valueMappings: { mappings: [{ match: "Value", value: "101" }] },
    };

    expect(readStoredDataSourceTableColumns([half])).toEqual([half]);
    expect(readDataSourceTableColumns([half])).toEqual([
      { key: "value", header: "Utilisation" },
    ]);
  });
});

test("a column is of numbers, of times, or of words", () => {
  expect([DEVICE, VALUE, TIMESTAMP].map(isNumberColumn)).toEqual([
    false,
    true,
    false,
  ]);
  expect([DEVICE, VALUE, TIMESTAMP].map(isDateColumn)).toEqual([
    false,
    false,
    true,
  ]);
});
