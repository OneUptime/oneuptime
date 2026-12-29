import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  DASHBOARD_ROW_HEIGHTS,
  DashboardRowHeight,
  getDashboardRowHeight,
  isDashboardRowHeight,
} from "../../../Types/Dashboard/DashboardRowHeight";

/*
 * A dashboard's row height (issue #22008): the two words a dashboard's
 * config may hold, and what a board is drawn with when it holds none.
 */

const RUST_DASHBOARD_HOOKS: string = path.join(
  __dirname,
  "../../../../../rust/crates/ou-model-hooks/src/dashboard.rs",
);

const RUST_ROW_HEIGHTS: RegExp =
  /pub const DASHBOARD_ROW_HEIGHTS: &\[&str\] = &\[([^\]]*)\];/;

describe("the row heights", () => {
  test("are spelled as the API and Terraform write them, Standard first", () => {
    expect(DASHBOARD_ROW_HEIGHTS).toEqual(["Standard", "Compact"]);
    expect([...DASHBOARD_ROW_HEIGHTS].sort()).toEqual(
      Object.values(DashboardRowHeight).sort(),
    );
  });

  test("are the very words the server saves: it refuses any other", () => {
    const list: RegExpMatchArray | null = fs
      .readFileSync(RUST_DASHBOARD_HOOKS, "utf8")
      .match(RUST_ROW_HEIGHTS);

    expect(list).not.toBeNull();
    expect(JSON.parse(`[${(list as RegExpMatchArray)[1] as string}]`)).toEqual([
      ...DASHBOARD_ROW_HEIGHTS,
    ]);
  });
});

describe("isDashboardRowHeight", () => {
  test.each([...DASHBOARD_ROW_HEIGHTS])("%s is one", (rowHeight: string) => {
    expect(isDashboardRowHeight(rowHeight)).toBe(true);
  });

  test.each([
    ["compact"],
    [" Compact"],
    ["COMPACT"],
    ["Tall"],
    [""],
    [70],
    [true],
    [null],
    [undefined],
    [["Compact"]],
    [{ value: "Compact" }],
  ])("%p is not one: a config is matched exactly", (value: unknown) => {
    expect(isDashboardRowHeight(value)).toBe(false);
  });
});

describe("getDashboardRowHeight", () => {
  test("a dashboard that names one is drawn with it", () => {
    expect(getDashboardRowHeight("Compact")).toBe(DashboardRowHeight.Compact);
    expect(getDashboardRowHeight("Standard")).toBe(DashboardRowHeight.Standard);
  });

  test.each([[undefined], [null], ["compact"], ["Roomy"], [3]])(
    "one that says %p is Standard, as every dashboard saved before the setting",
    (value: unknown) => {
      expect(getDashboardRowHeight(value)).toBe(DashboardRowHeight.Standard);
    },
  );
});
