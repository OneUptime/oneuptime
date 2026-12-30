import fs from "fs";
import path from "path";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import { formatDashboardWidgetSortChoice } from "../../../Types/Dashboard/DashboardWidgetSort";
import {
  DASHBOARD_WIDGET_TYPES_SORTED_BY_OWN_COLUMNS,
  DashboardWidgetListSortColumn,
  DashboardWidgetListSortSpec,
  getDashboardWidgetSortComponentTypes,
  getDashboardWidgetSortSpec,
} from "../../../Utils/Dashboard/DashboardWidgetSorts";

/*
 * The Rust server refuses a dashboard whose widget is to be sorted by a
 * column it does not have, and orders a public dashboard's lists, out of a
 * copy of the registry: it cannot run DashboardWidgetSorts.ts. This keeps
 * the copy the same.
 * UPDATE_RUST_DASHBOARD_WIDGET_SORTS=1 npx jest RustDashboardWidgetSorts writes it.
 */

const RUST_SORTS_FILE: string = path.resolve(
  __dirname,
  "../../../../../rust/crates/ou-model-hooks/src/dashboard_widget_sorts.json",
);

// IsNull and NotNull have no value, and are written without one.
const withoutNull: (key: string, value: unknown) => unknown = (
  _key: string,
  value: unknown,
): unknown => {
  return value === null ? undefined : value;
};

// One line for each column, so that a change reads as one.
const writtenWidget: (type: DashboardComponentType) => string = (
  type: DashboardComponentType,
): string => {
  const spec: DashboardWidgetListSortSpec = getDashboardWidgetSortSpec(
    type,
  ) as DashboardWidgetListSortSpec;

  const columns: Array<string> = spec.columns.map(
    (column: DashboardWidgetListSortColumn): string => {
      return `\n        ${JSON.stringify(
        { key: column.key, fields: column.fields, ranks: column.ranks },
        withoutNull,
      )}`;
    },
  );

  return `    ${JSON.stringify(type)}: {\n${[
    `      "defaultSort": ${JSON.stringify(
      formatDashboardWidgetSortChoice(spec.defaultSort),
    )}`,
    `      "thenBy": ${JSON.stringify(spec.thenBy)}`,
    `      "columns": [${columns.join(",")}\n      ]`,
  ].join(",\n")}\n    }`;
};

const expectedFile: () => string = (): string => {
  const ownColumns: string = JSON.stringify(
    DASHBOARD_WIDGET_TYPES_SORTED_BY_OWN_COLUMNS,
  );
  const widgets: string = getDashboardWidgetSortComponentTypes()
    .map(writtenWidget)
    .join(",\n");

  return `{\n  "sortedByOwnColumns": ${ownColumns},\n  "widgets": {\n${widgets}\n  }\n}\n`;
};

describe("the Rust server's copy of the widgets' sorts", () => {
  test("rust/crates/ou-model-hooks/src/dashboard_widget_sorts.json is the registry", () => {
    const expected: string = expectedFile();

    if (process.env["UPDATE_RUST_DASHBOARD_WIDGET_SORTS"] === "1") {
      fs.writeFileSync(RUST_SORTS_FILE, expected);
    }

    const actual: string = fs.existsSync(RUST_SORTS_FILE)
      ? fs.readFileSync(RUST_SORTS_FILE, "utf8")
      : "";

    // Written again with UPDATE_RUST_DASHBOARD_WIDGET_SORTS=1 npx jest RustDashboardWidgetSorts.
    expect(actual).toBe(expected);
  });
});
