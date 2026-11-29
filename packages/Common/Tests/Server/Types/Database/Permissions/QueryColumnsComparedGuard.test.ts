import QueryColumnsCompared, {
  FILTER_SHAPES,
  FilterShape,
} from "../../../../../Server/Types/Database/Permissions/QueryColumnsCompared";
import FilterGroups from "../../../../../Types/BaseDatabase/FilterGroups";
import LinkedTo from "../../../../../Types/BaseDatabase/LinkedTo";
import MultiSearch from "../../../../../Types/BaseDatabase/MultiSearch";
import OwnedBy from "../../../../../Types/BaseDatabase/OwnedBy";
import Search from "../../../../../Types/BaseDatabase/Search";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * EVERY FILTER SHAPE IS READ FOR THE COLUMNS IT COMPARES (#11429).
 *
 * The rules that narrow a read by the columns its filter names - a column
 * kept to its owners (OwnedScopePermission), or read on some labels only
 * (AccessControlPermission) - read those columns by one function
 * (QueryColumnsCompared). A filter shape whose key is no column - a search,
 * a filter of several groups, a filter by linked records, one by owners -
 * compares other columns, and the Owned scope once read a filter by linked
 * records only by its key: the relations it names were never weighed
 * against the columns kept to owners, though the query check holds each of
 * them to its read (#11400).
 *
 * So the shapes QueryColumnsCompared reads are held to the shapes the query
 * check tells apart (QueryPermission.checkQueryPermission, by class) and to
 * the shapes a query puts under a key of their own (the *_QUERY_KEY
 * constants of Types/BaseDatabase): a new one fails this guard, naming it,
 * until FILTER_SHAPES says which columns it compares.
 */

const COMMON: string = path.resolve(__dirname, "../../../../..");

// A file that puts a filter shape under a key of its own exports the key.
const QUERY_KEY_EXPORT: RegExp = /export const [A-Z_]+_QUERY_KEY\b/;

function shapeNames(): Array<string> {
  return FILTER_SHAPES.map((each: FilterShape): string => {
    return each.shape.name;
  }).sort();
}

describe("the filter shapes whose key is no column", () => {
  test("are every shape the query check tells apart by its class, and no other", () => {
    const source: string = fs.readFileSync(
      path.join(COMMON, "Server/Types/Database/Permissions/QueryPermission.ts"),
      "utf8",
    );

    const start: number = source.indexOf("public static checkQueryPermission");
    const end: number = source.indexOf("\n  }\n", start);

    expect(start).toBeGreaterThan(0);

    const told: Array<string> = Array.from(
      source
        .slice(start, end)
        .matchAll(/query\[key\] instanceof ([A-Z][A-Za-z]+)/g),
      (match: RegExpMatchArray): string => {
        return match[1]!;
      },
    );

    expect(Array.from(new Set<string>(told)).sort()).toEqual(shapeNames());
  });

  test("are every shape a query puts under a key of its own", () => {
    const folder: string = path.join(COMMON, "Types/BaseDatabase");
    const keyed: Array<string> = [];

    for (const file of fs.readdirSync(folder)) {
      if (!file.endsWith(".ts")) {
        continue;
      }

      const source: string = fs.readFileSync(path.join(folder, file), "utf8");

      if (!QUERY_KEY_EXPORT.test(source)) {
        continue;
      }

      const shape: RegExpMatchArray | null = source.match(
        /export default class ([A-Z][A-Za-z]+)/,
      );

      expect([file, Boolean(shape)]).toEqual([file, true]);
      keyed.push(shape![1]!);
    }

    expect(keyed.length).toBeGreaterThan(0);

    for (const shape of keyed) {
      expect([shape, shapeNames().includes(shape)]).toEqual([shape, true]);
    }
  });
});

describe("the columns a query compares", () => {
  test("its keys, as a column filter names them", () => {
    expect(
      QueryColumnsCompared.getColumns({
        name: new Search("api"),
        projectId: "x",
      }),
    ).toEqual(["name", "projectId"]);
  });

  test("a search's fields", () => {
    expect(
      QueryColumnsCompared.getColumns({
        search: new MultiSearch({ value: "key", fields: ["name", "key"] }),
      }),
    ).toEqual(["name", "key"]);
  });

  test("each column a filter's groups compare", () => {
    const groups: FilterGroups = new FilterGroups({
      groups: [{ name: "api" }, { description: "payments" }],
    });

    expect(
      QueryColumnsCompared.getColumns({ filterGroups: groups }).sort(),
    ).toEqual([...groups.columns].sort());
    expect(groups.columns.length).toBeGreaterThan(0);
  });

  test("the relations a filter by linked records names (#11429)", () => {
    expect(
      QueryColumnsCompared.getColumns({
        linkedTo: new LinkedTo({
          relations: {
            monitors: ["550e8400-e29b-41d4-a716-446655440000"],
            services: ["550e8400-e29b-41d4-a716-446655440001"],
          },
        }),
      }).sort(),
    ).toEqual(["monitors", "services"]);
  });

  test("none of a filter by owners, which reads the owner tables", () => {
    expect(
      QueryColumnsCompared.getColumns({
        owners: new OwnedBy({
          userIds: ["550e8400-e29b-41d4-a716-446655440002"],
        }),
      }),
    ).toEqual([]);
  });

  test("each once, a key beside a shape naming it too", () => {
    expect(
      QueryColumnsCompared.getColumns({
        name: new Search("api"),
        search: new MultiSearch({ value: "x", fields: ["name"] }),
      }),
    ).toEqual(["name"]);
  });

  test("nothing of no query", () => {
    expect(QueryColumnsCompared.getColumns(undefined)).toEqual([]);
    expect(QueryColumnsCompared.getColumns([])).toEqual([]);
  });
});
