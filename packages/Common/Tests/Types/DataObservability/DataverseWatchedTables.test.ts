import { describe, expect, test } from "@jest/globals";
import {
  DATAVERSE_LOGICAL_NAME_PATTERN,
  describeInvalidDataverseTables,
  MAX_WATCHED_DATAVERSE_TABLES,
  normalizeWatchedDataverseTables,
  parseWatchedDataverseTables,
  readWatchedDataverseTables,
} from "../../../Types/DataObservability/DataverseWatchedTables";
import BadDataException from "../../../Types/Exception/BadDataException";

/*
 * THE TABLES OF A DATAVERSE ENVIRONMENT NAMED TO WATCH (#12552), as a
 * person writes them on the database's Settings page and as a collection
 * reads them back.
 *
 * A table is named by its logical name - msdyn_workorder - which Power
 * Apps shows beside each table's display name. What a person writes is
 * held to that: a display name ("Work Order") is said back, never split
 * into two tables that happen to be words, and a schema name in capitals
 * is its logical name in lower case. A collection reads the saved list as
 * it reads anything it did not write: leniently, and bounded.
 */

function names(count: number): Array<string> {
  return Array.from({ length: count }, (_: unknown, index: number): string => {
    return `cr8a3_t${index}`;
  });
}

describe("a table's logical name", () => {
  test.each([
    "account",
    "msdyn_workorder",
    "cr8a3_project",
    "new_invoiceline",
    "msdyn_customerasset",
    "a",
  ])("%s is one", (name: string) => {
    expect(DATAVERSE_LOGICAL_NAME_PATTERN.test(name)).toBe(true);
  });

  test.each([
    "Work Order",
    "msdyn_workorders'",
    "1table",
    "_thing",
    "msdyn-workorder",
    "msdyn_workorder;drop",
    `a${"b".repeat(128)}`,
  ])("%s is none", (name: string) => {
    expect(DATAVERSE_LOGICAL_NAME_PATTERN.test(name)).toBe(false);
  });
});

describe("what a person writes", () => {
  test("is read a name a line, or between commas and semicolons, each once, in lower case, in the order written", () => {
    expect(
      parseWatchedDataverseTables(
        "msdyn_workorder\r\nMSDYN_CustomerAsset, msdyn_workorder;\n\n  cr8a3_project  ",
      ),
    ).toEqual({
      tables: ["msdyn_workorder", "msdyn_customerasset", "cr8a3_project"],
      invalid: [],
    });
  });

  test("a list is read as it is written", () => {
    expect(
      parseWatchedDataverseTables([" msdyn_workorder ", "", "Account"]),
    ).toEqual({ tables: ["msdyn_workorder", "account"], invalid: [] });
  });

  test("a display name is one name that is no logical name, as written, never two tables", () => {
    expect(
      parseWatchedDataverseTables("Work Order\nmsdyn_workorder\nWork Order"),
    ).toEqual({ tables: ["msdyn_workorder"], invalid: ["Work Order"] });
  });

  test("what is no text is nothing, and a very long name is said back cut short", () => {
    expect(parseWatchedDataverseTables(undefined)).toEqual({
      tables: [],
      invalid: [],
    });
    expect(parseWatchedDataverseTables(42)).toEqual({
      tables: [],
      invalid: [],
    });
    expect(parseWatchedDataverseTables([42, null, {}])).toEqual({
      tables: [],
      invalid: [],
    });
    expect(
      parseWatchedDataverseTables(`Bad ${"x".repeat(100)}`).invalid[0],
    ).toHaveLength(60);
  });
});

describe("what is saved", () => {
  test("is the logical names, or null when none is named", () => {
    expect(
      normalizeWatchedDataverseTables("msdyn_workorder\nMSDYN_WORKORDER"),
    ).toEqual(["msdyn_workorder"]);
    expect(normalizeWatchedDataverseTables("")).toBe(null);
    expect(normalizeWatchedDataverseTables(" \n ,; ")).toBe(null);
    expect(normalizeWatchedDataverseTables([])).toBe(null);
    expect(normalizeWatchedDataverseTables(null)).toBe(null);
  });

  test("refuses what is no logical name, saying which and how to name a table", () => {
    expect(() => {
      return normalizeWatchedDataverseTables("msdyn_workorder\nWork Order");
    }).toThrow(BadDataException);
    expect(() => {
      return normalizeWatchedDataverseTables("msdyn_workorder\nWork Order");
    }).toThrow(
      `"Work Order" is not a table's logical name. Name each table by its logical name, as Power Apps shows it, such as msdyn_workorder.`,
    );
  });

  test("refuses more tables than one environment may name, saying how many", () => {
    expect(
      normalizeWatchedDataverseTables(names(MAX_WATCHED_DATAVERSE_TABLES)),
    ).toHaveLength(MAX_WATCHED_DATAVERSE_TABLES);
    expect(() => {
      return normalizeWatchedDataverseTables(
        names(MAX_WATCHED_DATAVERSE_TABLES + 1),
      );
    }).toThrow("501 tables are named: name at most 500.");
  });
});

describe("why what was written cannot be saved", () => {
  test("names one, a few, or the first three of many", () => {
    expect(describeInvalidDataverseTables(["Work Order"])).toBe(
      `"Work Order" is not a table's logical name. Name each table by its logical name, as Power Apps shows it, such as msdyn_workorder.`,
    );
    expect(describeInvalidDataverseTables(["Work Order", "Asset"])).toBe(
      `"Work Order", "Asset" are not tables' logical names. Name each table by its logical name, as Power Apps shows it, such as msdyn_workorder.`,
    );
    expect(
      describeInvalidDataverseTables(["A b", "C d", "E f", "G h", "I j"]),
    ).toBe(
      `"A b", "C d", "E f", ... are not tables' logical names. Name each table by its logical name, as Power Apps shows it, such as msdyn_workorder.`,
    );
  });
});

describe("what a collection reads of a store's list", () => {
  test("only the logical names, leniently, and no more than one environment may name", () => {
    expect(
      readWatchedDataverseTables(["msdyn_workorder", "Work Order", 42]),
    ).toEqual(["msdyn_workorder"]);
    expect(readWatchedDataverseTables(undefined)).toEqual([]);
    expect(readWatchedDataverseTables({ tables: ["account"] })).toEqual([]);
    expect(
      readWatchedDataverseTables(names(MAX_WATCHED_DATAVERSE_TABLES + 20)),
    ).toHaveLength(MAX_WATCHED_DATAVERSE_TABLES);
  });
});
