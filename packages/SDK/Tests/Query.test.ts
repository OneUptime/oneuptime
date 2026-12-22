import { describe, expect, test } from "@jest/globals";
import { encodeObjectId } from "../src/runtime/Codec";
import { Filter, FILTER_TYPES, TEXT_FILTER_TYPES } from "../src/runtime/Query";
import { GOLDEN, wireOf } from "./Utils/GoldenWire";

const OBJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const OTHER_ID: string = "22222222-2222-4222-8222-222222222222";

describe("each filter is written as Node writes it", () => {
  test.each([
    ["EqualTo", Filter.equalTo("active")],
    ["EqualToOrNull", Filter.equalToOrNull(10)],
    ["NotEqual", Filter.notEqual("closed")],
    ["NotEqualOrNull", Filter.notEqualOrNull(0)],
    ["GreaterThan", Filter.greaterThan(100)],
    ["GreaterThanOrEqual", Filter.greaterThanOrEqual(200)],
    ["GreaterThanOrNull", Filter.greaterThanOrNull(5)],
    ["LessThan", Filter.lessThan(50)],
    ["LessThanOrEqual", Filter.lessThanOrEqual(75)],
    ["LessThanOrNull", Filter.lessThanOrNull(10)],
    ["InBetween", Filter.inBetween(1, 10)],
    ["InBetweenExclusiveEnd", Filter.inBetween(1, 10, { includesEnd: false })],
    ["NotNull", Filter.notNull()],
    ["IsNull", Filter.isNull()],
    ["Search", Filter.search("latency")],
    ["MultiSearch", Filter.multiSearch("timeout", ["title", "description"])],
    ["Includes", Filter.includes([encodeObjectId(OBJECT_ID), "label-a"])],
    ["IncludesAll", Filter.includesAll(["tag-1", "tag-2"])],
    [
      "IncludesAnyOfGroups",
      Filter.includesAnyOfGroups([["g1-a", "g1-b"], ["g2-a"]]),
    ],
    ["IncludesNone", Filter.includesNone(["ignored"])],
    ["IncludesNoneOrNull", Filter.includesNoneOrNull(["muted"])],
    ["StartsWith", Filter.startsWith("prod-")],
    ["EndsWith", Filter.endsWith(".internal")],
    ["NotContains", Filter.notContains("debug")],
    ["Wildcard", Filter.wildcard(["svc-*", "api-?"])],
    ["NotWildcard", Filter.notWildcard(["test-*"])],
    ["OnWatchlist", Filter.onWatchlist(OBJECT_ID)],
    ["NotOnWatchlist", Filter.notOnWatchlist(OTHER_ID)],
    [
      "OwnedBy",
      Filter.ownedBy({ userIds: [OBJECT_ID], teamIds: [OTHER_ID], me: true }),
    ],
    [
      "LinkedTo",
      Filter.linkedTo({ monitors: [OBJECT_ID] }, { match: "NoneOf" }),
    ],
    [
      "FilterGroups",
      Filter.filterGroups([
        { severity: Filter.equalTo("critical"), archived: Filter.isNull() },
        { name: Filter.notEqual("test") },
      ]),
    ],
  ])("%s", (name: string, filter: unknown) => {
    expect(filter).toEqual(wireOf(name));
  });

  test("a range that includes its end says nothing of it, as Common's InBetween writes it", () => {
    expect(Filter.inBetween(1, 10, { includesEnd: true })).toEqual({
      _type: "InBetween",
      startValue: 1,
      endValue: 10,
    });
  });

  test("owners: anyone's, nobody's, or the asker's teams', with the lists Common's OwnedBy always writes", () => {
    expect(Filter.ownedBy({ match: "NoOwner" })).toEqual({
      _type: "OwnedBy",
      match: "NoOwner",
      userIds: [],
      teamIds: [],
    });
    expect(Filter.ownedBy({ myTeams: true, me: false })).toEqual({
      _type: "OwnedBy",
      match: "AnyOf",
      userIds: [],
      teamIds: [],
      myTeams: true,
    });
  });

  test("links and groups match any of theirs unless told otherwise", () => {
    expect(Filter.linkedTo({ hosts: [OBJECT_ID] })).toEqual({
      _type: "LinkedTo",
      match: "AnyOf",
      relations: { hosts: [OBJECT_ID] },
    });
    expect(Filter.filterGroups([{ title: "a" }], { match: "NoneOf" })).toEqual({
      _type: "FilterGroups",
      match: "NoneOf",
      groups: [{ title: "a" }],
    });
  });

  test("every filter of a field the SDK knows is one of the wire's types, the text filters among them", () => {
    expect(FILTER_TYPES.size).toBe(27);

    for (const type of FILTER_TYPES) {
      expect(GOLDEN.objectTypes).toContain(type);
    }

    for (const type of TEXT_FILTER_TYPES) {
      expect(FILTER_TYPES.has(type)).toBe(true);
    }
  });
});
