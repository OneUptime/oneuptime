/*
 * WHO CREATED THE RECORDS OF A LIST, AS ONE FILTER (#22020). The filter is
 * held under a key of its own and asked in the two columns a record keeps
 * its creator in, so what matters is which records that finds. The query it
 * makes is read here as the server reads it, against every kind of record,
 * for every pick, beside every query a page may have of its own.
 */
import {
  CREATED_BY_FILTER_KEY,
  CREATED_BY_KIND_OPTIONS,
  CreatedByPick,
  namesCreator,
  readCreatedByPick,
  withCreatedByQuery,
} from "../../../../UI/Components/ModelTable/CreatedByFilter";
import { DropdownOption } from "../../../../UI/Components/Dropdown/Dropdown";
import FilterGroups, {
  FilterGroup,
  FilterGroupsMatch,
} from "../../../../Types/BaseDatabase/FilterGroups";
import Includes from "../../../../Types/BaseDatabase/Includes";
import IncludesNone from "../../../../Types/BaseDatabase/IncludesNone";
import IncludesNoneOrNull from "../../../../Types/BaseDatabase/IncludesNoneOrNull";
import IsNull from "../../../../Types/BaseDatabase/IsNull";
import RecordActorType from "../../../../Types/Database/RecordActor";
import { JSONObject } from "../../../../Types/JSON";
import JSONFunctions from "../../../../Types/JSONFunctions";
import ObjectID from "../../../../Types/ObjectID";
import { describe, expect, test } from "@jest/globals";

const ADA: string = "11111111-1111-4111-8111-111111111111";
const GRACE: string = "22222222-2222-4222-8222-222222222222";

type Row = {
  createdByUserId: string | null;
  createdByActorType: string | null;
  state: string | null;
  closedAt: string | null;
};

// Every creator a record can have, with every state beside it.
const CREATORS: Array<Pick<Row, "createdByUserId" | "createdByActorType">> = [
  { createdByUserId: ADA, createdByActorType: RecordActorType.User },
  { createdByUserId: GRACE, createdByActorType: RecordActorType.User },
  // Their assistant, for a person: both columns say so.
  { createdByUserId: ADA, createdByActorType: RecordActorType.McpClient },
  { createdByUserId: null, createdByActorType: RecordActorType.ApiKey },
  { createdByUserId: null, createdByActorType: RecordActorType.Workflow },
  { createdByUserId: null, createdByActorType: RecordActorType.System },
  { createdByUserId: GRACE, createdByActorType: RecordActorType.MasterAdmin },
  // A person whose account is gone, and a record from before this was kept.
  { createdByUserId: null, createdByActorType: RecordActorType.User },
  { createdByUserId: ADA, createdByActorType: null },
  { createdByUserId: null, createdByActorType: null },
];

const ROWS: Array<Row> = CREATORS.flatMap(
  (
    creator: Pick<Row, "createdByUserId" | "createdByActorType">,
  ): Array<Row> => {
    return [
      { ...creator, state: "open", closedAt: null },
      { ...creator, state: "closed", closedAt: "2026-10-01" },
      { ...creator, state: null, closedAt: null },
    ];
  },
);

type Query = Record<string, unknown>;

// One condition, as SQL weighs it: an empty column is in no list of values.
const meets: (value: unknown, condition: unknown) => boolean = (
  value: unknown,
  condition: unknown,
): boolean => {
  if (condition instanceof Includes) {
    return (
      value !== null && condition.values.map(String).includes(String(value))
    );
  }

  if (condition instanceof IncludesNoneOrNull) {
    return (
      value === null || !condition.values.map(String).includes(String(value))
    );
  }

  if (condition instanceof IsNull) {
    return value === null;
  }

  if (typeof condition === "string") {
    return value === condition;
  }

  throw new Error(`No rule here for ${JSON.stringify(condition)}`);
};

const matches: (row: Row, query: Query) => boolean = (
  row: Row,
  query: Query,
): boolean => {
  return Object.entries(query).every(
    ([key, condition]: [string, unknown]): boolean => {
      if (condition instanceof FilterGroups) {
        const isOneMet: boolean = condition.groups.some(
          (group: FilterGroup): boolean => {
            return matches(row, group as Query);
          },
        );

        return condition.match === FilterGroupsMatch.NoneOf
          ? !isOneMet
          : isOneMet;
      }

      if (!(key in row)) {
        throw new Error(`The records have no column ${key}`);
      }

      return meets(row[key as keyof Row], condition);
    },
  );
};

const isPicked: (row: Row, pick: CreatedByPick) => boolean = (
  row: Row,
  pick: CreatedByPick,
): boolean => {
  const isOneOfThem: boolean =
    pick.userIds.includes(row.createdByUserId || "nobody") ||
    pick.actorTypes.includes(row.createdByActorType || "nothing");

  return pick.isNot ? !isOneOfThem : isOneOfThem;
};

const USER_PICKS: Array<Array<string>> = [[], [ADA], [ADA, GRACE]];
const KIND_PICKS: Array<Array<string>> = [
  [],
  [RecordActorType.System],
  [RecordActorType.ApiKey, RecordActorType.Workflow],
  [RecordActorType.McpClient],
];

const PICKS: Array<CreatedByPick> = [true, false]
  .flatMap((isNot: boolean): Array<CreatedByPick> => {
    return USER_PICKS.flatMap(
      (userIds: Array<string>): Array<CreatedByPick> => {
        return KIND_PICKS.map((actorTypes: Array<string>): CreatedByPick => {
          return { isNot, userIds, actorTypes };
        });
      },
    );
  })
  .filter((pick: CreatedByPick): boolean => {
    return pick.userIds.length + pick.actorTypes.length > 0;
  });

// What a list may be read by besides: its page's query, a chip over several columns.
const PAGE_QUERIES: Array<[string, Query]> = [
  ["nothing else", {}],
  ["a column of its own", { state: "open" }],
  [
    "a status chip over two columns",
    {
      filterGroups: new FilterGroups({
        groups: [
          { state: "open" },
          { state: "closed", closedAt: "2026-10-01" },
        ],
      }),
    },
  ],
  [
    "a status chip's 'is not'",
    {
      filterGroups: new FilterGroups({
        match: FilterGroupsMatch.NoneOf,
        groups: [{ state: "open" }, { closedAt: "2026-10-01" }],
      }),
    },
  ],
  ["what one person created", { createdByUserId: new Includes([ADA]) }],
  ["what a workflow created", { createdByActorType: "Workflow" }],
];

const toHeld: (pick: CreatedByPick) => unknown = (
  pick: CreatedByPick,
): unknown => {
  const values: Array<string> = [...pick.userIds, ...pick.actorTypes];

  return pick.isNot ? new IncludesNoneOrNull(values) : values;
};

const describePick: (pick: CreatedByPick) => string = (
  pick: CreatedByPick,
): string => {
  return `${pick.isNot ? "is not" : "is"} ${[
    ...pick.userIds.map((id: string): string => {
      return id === ADA ? "Ada" : "Grace";
    }),
    ...pick.actorTypes,
  ].join(" or ")}`;
};

describe("the records a Created By filter finds", () => {
  test.each(PAGE_QUERIES)(
    "are those of whoever was picked, beside %s",
    (_name: string, pageQuery: Query) => {
      for (const pick of PICKS) {
        const query: Query = withCreatedByQuery<Query>({
          ...pageQuery,
          [CREATED_BY_FILTER_KEY]: toHeld(pick),
        });
        const found: Array<Row> = ROWS.filter((row: Row): boolean => {
          return matches(row, query);
        });
        const expected: Array<Row> = ROWS.filter((row: Row): boolean => {
          return matches(row, pageQuery) && isPicked(row, pick);
        });

        expect({ pick: describePick(pick), found }).toEqual({
          pick: describePick(pick),
          found: expected,
        });
      }
    },
  );

  test("'is' and 'is not' share every record between them: none is lost, the ones nobody recorded included", () => {
    for (const pick of PICKS.filter((entry: CreatedByPick): boolean => {
      return !entry.isNot;
    })) {
      const counts: Array<number> = [false, true].map(
        (isNot: boolean): number => {
          const query: Query = withCreatedByQuery<Query>({
            [CREATED_BY_FILTER_KEY]: toHeld({ ...pick, isNot }),
          });

          return ROWS.filter((row: Row): boolean => {
            return matches(row, query);
          }).length;
        },
      );

      expect(counts[0]! + counts[1]!).toBe(ROWS.length);
    }
  });
});

describe("the query a list is read with", () => {
  test("a query without the filter is handed back as it came", () => {
    const query: Query = { state: "open" };

    expect(withCreatedByQuery<Query>(query)).toBe(query);
  });

  test("a filter that holds nothing asks nothing, and its key never reaches the server", () => {
    for (const held of [undefined, null, "", [], new Includes([])]) {
      expect(
        withCreatedByQuery<Query>({
          state: "open",
          [CREATED_BY_FILTER_KEY]: held,
        }),
      ).toEqual({ state: "open" });
    }
  });

  test("people alone, or kinds alone, are a condition on their column; both together are groups", () => {
    expect(
      withCreatedByQuery<Query>({ [CREATED_BY_FILTER_KEY]: [ADA, GRACE] }),
    ).toEqual({ createdByUserId: new Includes([ADA, GRACE]) });
    expect(
      withCreatedByQuery<Query>({
        [CREATED_BY_FILTER_KEY]: [RecordActorType.System],
      }),
    ).toEqual({ createdByActorType: new Includes([RecordActorType.System]) });
    expect(
      withCreatedByQuery<Query>({
        [CREATED_BY_FILTER_KEY]: [ADA, RecordActorType.System],
      }),
    ).toEqual({
      filterGroups: new FilterGroups({
        groups: [
          { createdByUserId: new Includes([ADA]) },
          { createdByActorType: new Includes([RecordActorType.System]) },
        ],
      }),
    });
  });

  test("a page's own list of what someone created stays theirs, whatever a saved view holds", () => {
    const pageQuery: Query = {
      filterGroups: new FilterGroups({
        groups: [{ createdByUserId: new Includes([ADA]) }],
      }),
    };
    const query: Query = withCreatedByQuery<Query>({
      ...pageQuery,
      [CREATED_BY_FILTER_KEY]: [GRACE],
    });

    expect(
      ROWS.filter((row: Row): boolean => {
        return matches(row, query) && !matches(row, pageQuery);
      }),
    ).toEqual([]);
  });

  test("survives the way to the server and back", () => {
    for (const pick of PICKS) {
      const query: Query = withCreatedByQuery<Query>({
        [CREATED_BY_FILTER_KEY]: toHeld(pick),
      });
      const received: Query = JSONFunctions.deserialize(
        JSON.parse(
          JSON.stringify(JSONFunctions.serialize(query as JSONObject)),
        ) as JSONObject,
      ) as Query;

      expect(
        ROWS.filter((row: Row): boolean => {
          return matches(row, received);
        }),
      ).toEqual(
        ROWS.filter((row: Row): boolean => {
          return isPicked(row, pick);
        }),
      );
    }
  });
});

describe("what the filter holds", () => {
  test("an id is a person, anything else a kind: once each, however it is held", () => {
    const expected: CreatedByPick = {
      isNot: false,
      userIds: [ADA],
      actorTypes: [RecordActorType.ApiKey],
    };

    for (const held of [
      [ADA, RecordActorType.ApiKey],
      [ADA, ADA, RecordActorType.ApiKey, " ", RecordActorType.ApiKey],
      new Includes([ADA, RecordActorType.ApiKey]),
      new Includes([new ObjectID(ADA), RecordActorType.ApiKey] as Array<never>),
    ]) {
      expect(readCreatedByPick(held)).toEqual(expected);
    }

    expect(readCreatedByPick(ADA)).toEqual({
      isNot: false,
      userIds: [ADA],
      actorTypes: [],
    });
    expect(
      readCreatedByPick(new IncludesNone([ADA, RecordActorType.ApiKey])),
    ).toEqual({ ...expected, isNot: true });
  });

  test("a kind no record can have, on an address someone edited, finds nothing rather than everything", () => {
    const query: Query = withCreatedByQuery<Query>({
      [CREATED_BY_FILTER_KEY]: ["Nonsense"],
    });

    expect(
      ROWS.filter((row: Row): boolean => {
        return matches(row, query);
      }),
    ).toEqual([]);
  });

  test("offers every kind that is no person by name, once, in OneUptime's own words", () => {
    expect(
      CREATED_BY_KIND_OPTIONS.map((option: DropdownOption): string => {
        return String(option.value);
      }).sort(),
    ).toEqual(
      Object.values(RecordActorType)
        .filter((type: RecordActorType): boolean => {
          return type !== RecordActorType.User;
        })
        .sort(),
    );

    // Read in the reader's language, beside people's names, which are not.
    for (const option of CREATED_BY_KIND_OPTIONS) {
      expect(option.isUserContent).toBe(false);
    }
  });
});

describe("a query, or a column's fields, that name who created a record", () => {
  test("in any of the columns that say it, and in a group of filters", () => {
    for (const fields of [
      { createdByUserId: ADA },
      { createdByUser: { name: true } },
      { createdByActorType: true },
      {
        filterGroups: new FilterGroups({
          groups: [{ state: "open" }, { createdByUserId: ADA }],
        }),
      },
    ]) {
      expect(namesCreator(fields)).toBe(true);
    }
  });

  test("not when it names other columns, or nothing", () => {
    for (const fields of [
      {},
      null,
      undefined,
      "createdByUserId",
      { createdAt: true },
      { filterGroups: new FilterGroups({ groups: [{ state: "open" }] }) },
    ]) {
      expect(namesCreator(fields)).toBe(false);
    }
  });
});
