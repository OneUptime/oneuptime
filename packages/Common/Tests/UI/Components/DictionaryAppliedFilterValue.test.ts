import {
  DictionaryEntryValue,
  DictionaryEntryValues,
  getAppliedDictionaryFilterValue,
} from "../../../UI/Components/Dictionary/DictionaryFilterOperator";
import EqualTo from "../../../Types/BaseDatabase/EqualTo";
import Includes from "../../../Types/BaseDatabase/Includes";
import IncludesNone from "../../../Types/BaseDatabase/IncludesNone";
import IsNull from "../../../Types/BaseDatabase/IsNull";
import NotEqual from "../../../Types/BaseDatabase/NotEqual";
import NotNull from "../../../Types/BaseDatabase/NotNull";
import Search from "../../../Types/BaseDatabase/Search";
import Wildcard from "../../../Types/BaseDatabase/Wildcard";
import { describe, expect, test } from "@jest/globals";

/*
 * A STORED ATTRIBUTE FILTER, AS IT IS APPLIED (#12631).
 *
 * The chart's reads, its header and its details dialog tidy the filters
 * the chart's form holds before using them: a row still being filled in,
 * an operator with no value and a membership with no members filter
 * nothing, so they are left out. The same tidying used to read two
 * filters on one key - the metrics search bar's `@k:a* @k:*b`, an array -
 * as one blank equality, and drop it: a chart opened from a list filtered
 * that way read the metric across every pod.
 *
 * An array is now several filters, every one of which applies: each is
 * tidied as a lone filter is, a single survivor stands alone, and a plain
 * value among several joins as an equality (the analytics compiler reads
 * an array only when each element is an operator).
 */

type Applied = DictionaryEntryValue | DictionaryEntryValues | undefined;

describe("a value that filters nothing is left out", () => {
  test.each<[string, unknown]>([
    ["none", undefined],
    ["null", null],
    ["a blank row", ""],
    ["a row of spaces", "   "],
    ["an equality with no value", new EqualTo<string>("")],
    ["a contains with no value", new Search<string>("")],
    ["a wildcard with no globs", new Wildcard<string>([])],
    ["a wildcard's JSON with no globs", { _type: "Wildcard", value: [] }],
    ["a membership with no members", new Includes([])],
    ["a membership's JSON with no members", { _type: "Includes", value: [] }],
    ["an exclusion with no members", new IncludesNone([])],
  ])("%s", (_name: string, value: unknown) => {
    expect(getAppliedDictionaryFilterValue(value)).toBeUndefined();
  });
});

describe("a value that filters is kept as it is", () => {
  test.each<[string, unknown]>([
    ["a plain value", "production"],
    ["a number", 0],
    ["a yes or no", false],
    ["an equality", new EqualTo<string>("production")],
    ["a contains", new Search<string>("svc")],
    ["a wildcard", new Wildcard<string>(["web-*"])],
    ["a wildcard's JSON", { _type: "Wildcard", value: ["web-*"] }],
    ["is empty", new IsNull()],
    ["is empty's JSON", { _type: "IsNull" }],
    ["is not empty", new NotNull()],
    ["a membership", new Includes(["GET", "POST"])],
    ["a membership's JSON", { _type: "Includes", value: ["GET"] }],
  ])("%s", (_name: string, value: unknown) => {
    expect(getAppliedDictionaryFilterValue(value)).toBe(value);
  });
});

describe("several filters on one key", () => {
  test("every one applies: the list is kept, each filter as it was", () => {
    const first: Wildcard<string> = new Wildcard<string>(["web-*"]);
    const second: Wildcard<string> = new Wildcard<string>(["*-eu"]);

    const applied: Applied = getAppliedDictionaryFilterValue([first, second]);

    expect(applied).toStrictEqual([first, second]);
    expect((applied as DictionaryEntryValues)[0]).toBe(first);
    expect((applied as DictionaryEntryValues)[1]).toBe(second);
  });

  test("the JSON a stored view holds is kept as well", () => {
    const stored: Array<unknown> = [
      { _type: "Wildcard", value: ["web-*"] },
      { _type: "Wildcard", value: ["*-eu"] },
    ];

    expect(getAppliedDictionaryFilterValue(stored)).toStrictEqual(stored);
  });

  test("a filter that filters nothing drops out, and the one left stands alone", () => {
    const glob: Wildcard<string> = new Wildcard<string>(["web-*"]);

    expect(
      getAppliedDictionaryFilterValue([glob, new EqualTo<string>("")]),
    ).toBe(glob);
    expect(getAppliedDictionaryFilterValue(["", glob])).toBe(glob);
    expect(getAppliedDictionaryFilterValue([new Includes([]), glob])).toBe(
      glob,
    );
  });

  test("a plain value among several joins as an equality", () => {
    const glob: Wildcard<string> = new Wildcard<string>(["*-eu"]);

    expect(getAppliedDictionaryFilterValue(["web-1-eu", glob])).toStrictEqual([
      new EqualTo<string>("web-1-eu"),
      glob,
    ]);
    expect(getAppliedDictionaryFilterValue([3, false])).toStrictEqual([
      new EqualTo<string>("3"),
      new EqualTo<string>("false"),
    ]);
  });

  test("a lone plain value left standing stays plain", () => {
    expect(getAppliedDictionaryFilterValue(["production", ""])).toBe(
      "production",
    );
  });

  test("is empty beside another filter keeps both", () => {
    const empty: IsNull = new IsNull();
    const notStaging: NotEqual<string> = new NotEqual<string>("staging");

    expect(getAppliedDictionaryFilterValue([empty, notStaging])).toStrictEqual([
      empty,
      notStaging,
    ]);
  });

  test("none that filters, or none at all, leaves nothing", () => {
    expect(getAppliedDictionaryFilterValue([])).toBeUndefined();
    expect(
      getAppliedDictionaryFilterValue([
        "",
        new Search<string>(""),
        new Includes([]),
        null,
      ]),
    ).toBeUndefined();
  });

  test("a list inside one means nothing and is left out", () => {
    const glob: Wildcard<string> = new Wildcard<string>(["*-eu"]);

    expect(
      getAppliedDictionaryFilterValue([
        [new Wildcard<string>(["web-*"])],
        glob,
      ]),
    ).toBe(glob);
    expect(getAppliedDictionaryFilterValue([["web-*"], []])).toBeUndefined();
  });
});
