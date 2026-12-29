import { DataSourceTableColumnSetting } from "../../Types/Dashboard/DashboardComponents/DashboardDataSourceTableComponent";
import { TableColumnThresholds } from "../../Types/Dashboard/DashboardComponents/DashboardTableComponent";
import { DashboardValueMappings } from "../../Types/Dashboard/DashboardValueMapping";
import {
  DataSourceTableColumn,
  DataSourceTableColumnType,
} from "../../Types/DataSource/DataSourceTableResult";
import {
  readTableColumnThresholds,
  readTableThresholdNumber,
} from "./TableThresholds";
import { readValueMappings } from "./ValueMappings";

/*
 * A Data Source table's column settings (issue #22006), React-free: the
 * widget, its settings, the public dashboard's server twin
 * (rust/crates/ou-domain-platform, public_dashboard) and the tests follow one
 * copy of the rules:
 *
 *   - A widget saved before columns had settings has no `columns` at all, and
 *     draws every column the query returns, as it returns them.
 *   - One that has them - a new widget has an empty list - draws the listed
 *     columns first, in the list's order, then any the query returns that
 *     the list does not know, so a label that appears later is not lost.
 *   - The time the query was read at, the same in every row
 *     (DataSourceTableColumn.isQueryTime), is drawn by a table with settings
 *     only when it is listed.
 *   - What is stored is read leniently, as thresholds are.
 */

const readText: (value: unknown) => string | undefined = (
  value: unknown,
): string | undefined => {
  return typeof value === "string" && value.trim() !== ""
    ? value.trim()
    : undefined;
};

// Decimals as a cell can write them: whole, 0 to 20; none for anything else.
const readDecimals: (value: unknown) => number | undefined = (
  value: unknown,
): number | undefined => {
  const decimals: number | undefined = readTableThresholdNumber(value);

  return decimals === undefined
    ? undefined
    : Math.max(0, Math.min(20, Math.floor(decimals)));
};

/*
 * The stored settings as they were typed - what the widget's settings edit,
 * a half-typed threshold and all - or null for a widget that has none. Each
 * names its column by its key; a column listed twice counts once.
 */
export const readStoredDataSourceTableColumns: (
  value: unknown,
) => Array<DataSourceTableColumnSetting> | null = (
  value: unknown,
): Array<DataSourceTableColumnSetting> | null => {
  if (!Array.isArray(value)) {
    return null;
  }

  const settings: Map<string, DataSourceTableColumnSetting> = new Map();

  for (const entry of value as Array<unknown>) {
    if (!entry || typeof entry !== "object") {
      continue;
    }

    const setting: DataSourceTableColumnSetting =
      entry as DataSourceTableColumnSetting;

    if (
      typeof setting.key === "string" &&
      setting.key !== "" &&
      !settings.has(setting.key)
    ) {
      settings.set(setting.key, setting);
    }
  }

  return Array.from(settings.values());
};

/*
 * The settings in force - what the table draws by - or null for a widget
 * that has none: every column is then drawn as the query returns it.
 */
export const readDataSourceTableColumns: (
  value: unknown,
) => Array<DataSourceTableColumnSetting> | null = (
  value: unknown,
): Array<DataSourceTableColumnSetting> | null => {
  const stored: Array<DataSourceTableColumnSetting> | null =
    readStoredDataSourceTableColumns(value);

  if (!stored) {
    return null;
  }

  return stored.map(
    (entry: DataSourceTableColumnSetting): DataSourceTableColumnSetting => {
      const setting: DataSourceTableColumnSetting = { key: entry.key };
      const header: string | undefined = readText(entry.header);
      const unit: string | undefined = readText(entry.unit);
      const decimals: number | undefined = readDecimals(entry.decimals);
      const thresholds: TableColumnThresholds | null =
        readTableColumnThresholds(entry.thresholds);
      const valueMappings: DashboardValueMappings | null = readValueMappings(
        entry.valueMappings,
      );

      if (header !== undefined) {
        setting.header = header;
      }

      if (entry.isHidden === true) {
        setting.isHidden = true;
      }

      if (unit !== undefined) {
        setting.unit = unit;
      }

      if (decimals !== undefined) {
        setting.decimals = decimals;
      }

      if (thresholds) {
        setting.thresholds = thresholds;
      }

      if (valueMappings) {
        setting.valueMappings = valueMappings;
      }

      return setting;
    },
  );
};

// One column of the table, in the table's order.
export interface DataSourceTableColumnEntry {
  // As the query returned it; null for a listed one it did not return.
  column: DataSourceTableColumn | null;
  // What the widget says about it; only its key for one it says nothing of.
  setting: DataSourceTableColumnSetting;
  // Its header: the name it was given, else the query's.
  title: string;
  isShown: boolean;
}

/*
 * Every column of the table, the hidden ones and the listed ones the query
 * did not return among them - what the widget's settings list.
 */
export const listDataSourceTableColumns: (data: {
  returned: ReadonlyArray<DataSourceTableColumn>;
  settings: ReadonlyArray<DataSourceTableColumnSetting> | null;
}) => Array<DataSourceTableColumnEntry> = (data: {
  returned: ReadonlyArray<DataSourceTableColumn>;
  settings: ReadonlyArray<DataSourceTableColumnSetting> | null;
}): Array<DataSourceTableColumnEntry> => {
  const returned: Map<string, DataSourceTableColumn> = new Map();

  for (const column of data.returned) {
    if (!returned.has(column.key)) {
      returned.set(column.key, column);
    }
  }

  const listed: Array<DataSourceTableColumnEntry> = (data.settings || []).map(
    (setting: DataSourceTableColumnSetting): DataSourceTableColumnEntry => {
      const column: DataSourceTableColumn | null =
        returned.get(setting.key) || null;

      returned.delete(setting.key);

      return {
        column,
        setting,
        title: readText(setting.header) || column?.title || setting.key,
        isShown: setting.isHidden !== true,
      };
    },
  );

  const unlisted: Array<DataSourceTableColumnEntry> = Array.from(
    returned.values(),
  ).map((column: DataSourceTableColumn): DataSourceTableColumnEntry => {
    return {
      column,
      setting: { key: column.key },
      title: column.title || column.key,
      isShown: data.settings === null || column.isQueryTime !== true,
    };
  });

  return [...listed, ...unlisted];
};

// A column the query returned, as the table draws it.
export interface ArrangedDataSourceTableColumn
  extends DataSourceTableColumnEntry {
  column: DataSourceTableColumn;
}

/*
 * The query's columns in the table's order, the hidden ones among them:
 * hidden, a column still sorts the rows.
 */
export const arrangeDataSourceTableColumns: (data: {
  returned: ReadonlyArray<DataSourceTableColumn>;
  settings: ReadonlyArray<DataSourceTableColumnSetting> | null;
}) => Array<ArrangedDataSourceTableColumn> = (data: {
  returned: ReadonlyArray<DataSourceTableColumn>;
  settings: ReadonlyArray<DataSourceTableColumnSetting> | null;
}): Array<ArrangedDataSourceTableColumn> => {
  return listDataSourceTableColumns(data).filter(
    (
      entry: DataSourceTableColumnEntry,
    ): entry is ArrangedDataSourceTableColumn => {
      return entry.column !== null;
    },
  );
};

/*
 * The settings a list of columns is stored as: every one of them, in its
 * order, each saying whether it is hidden. So the first change to a widget
 * keeps the rest of its table as it was, the time of the query with it.
 */
export const getDataSourceTableColumnSettings: (
  entries: ReadonlyArray<DataSourceTableColumnEntry>,
) => Array<DataSourceTableColumnSetting> = (
  entries: ReadonlyArray<DataSourceTableColumnEntry>,
): Array<DataSourceTableColumnSetting> => {
  return entries.map(
    (entry: DataSourceTableColumnEntry): DataSourceTableColumnSetting => {
      const setting: DataSourceTableColumnSetting = { ...entry.setting };

      if (entry.isShown) {
        delete setting.isHidden;
      } else {
        setting.isHidden = true;
      }

      return setting;
    },
  );
};

/*
 * What a column's values are, for what can be said about them: a number is
 * shown with a unit, decimals and thresholds, and mapped as a number; a time
 * is only named; anything else is words, which can be mapped too.
 */
export const isNumberColumn: (
  column: Pick<DataSourceTableColumn, "type">,
) => boolean = (column: Pick<DataSourceTableColumn, "type">): boolean => {
  return column.type === DataSourceTableColumnType.Number;
};

export const isDateColumn: (
  column: Pick<DataSourceTableColumn, "type">,
) => boolean = (column: Pick<DataSourceTableColumn, "type">): boolean => {
  return column.type === DataSourceTableColumnType.Date;
};
