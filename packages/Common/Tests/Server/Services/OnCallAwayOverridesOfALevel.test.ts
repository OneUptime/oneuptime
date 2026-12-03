import OnCallDutyPolicyEscalationRuleService, {
  AWAY_OVERRIDE_PEOPLE_PER_READ,
  AwayOverride,
} from "../../../Server/Services/OnCallDutyPolicyEscalationRuleService";
import OnCallDutyPolicyUserOverrideService from "../../../Server/Services/OnCallDutyPolicyUserOverrideService";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import OneUptimeDate from "../../../Types/Date";
import {
  FakeDb,
  FakeRow,
  emptyDb,
  installFakeDb,
  makeOverride,
  matchesQuery,
  oid,
} from "../Utils/OnCall/OnCallResolverTestHarness";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import { FindOperator } from "typeorm";

/*
 * WHO IS AWAY, FOR EVERYBODY A LEVEL NAMES, FROM ONE READ (#12333).
 *
 * A level paging a ten-person team read the user overrides ten times -
 * one query a person, getAwayOverride - before it paged anybody. It reads
 * them once for everybody it names now (getAwayOverrides), and each person
 * gets the override their own read would have picked: the policy's own
 * over a global one, one that names who covers over a skip, of two alike
 * that overlap (saved before the rule) the one that starts first - never
 * another policy's own, another project's, or one not in force. These
 * hold the two side by side on the same overrides.
 */

const PROJECT: string = "12333a00-0000-4000-8000-000000000001";
const OTHER_PROJECT: string = "12333a00-0000-4000-8000-000000000002";
const POLICY: string = "12333a00-0000-4000-8000-000000000003";
const OTHER_POLICY: string = "12333a00-0000-4000-8000-000000000004";

const JANE: string = "12333b00-0000-4000-8000-00000000000a";
const BOB: string = "12333b00-0000-4000-8000-00000000000b";
const CAROL: string = "12333b00-0000-4000-8000-00000000000c";
const KIM: string = "12333b00-0000-4000-8000-00000000000d";
const LEE: string = "12333b00-0000-4000-8000-00000000000e";
const MAX: string = "12333b00-0000-4000-8000-00000000000f";
const SAM: string = "12333b00-0000-4000-8000-000000000010";

const NAMES: Record<string, string> = {
  [JANE]: "Jane",
  [BOB]: "Bob",
  [CAROL]: "Carol",
  [KIM]: "Kim",
  [LEE]: "Lee",
  [MAX]: "Max",
  [SAM]: "Sam",
};

const EVERYBODY: Array<string> = [JANE, BOB, CAROL, KIM, LEE, MAX, SAM];

// "13:15" on the day the overrides are about.
function at(time: string): Date {
  return OneUptimeDate.fromString(`2026-12-10T${time}:00.000Z`);
}

let overrideCount: number = 0;

// An override of `away`'s, from `from` until `until`, as the table holds it.
function override(data: {
  away: string;
  cover: string | null;
  from: string;
  until: string;
  policy?: string | undefined;
  project?: string | undefined;
  addedAt?: string | undefined;
}): FakeRow {
  overrideCount++;

  return {
    ...makeOverride({
      id: `12333c00-0000-4000-8000-${String(overrideCount).padStart(12, "0")}`,
      projectId: data.project || PROJECT,
      overrideUserId: data.away,
      routeAlertsToUserId: data.cover,
      startsAt: at(data.from),
      endsAt: at(data.until),
      policyId: data.policy,
    }),
    createdAt: at(data.addedAt || "00:00"),
  };
}

// What an answer says: who covers, and until when.
function described(away: AwayOverride | null | undefined): string {
  if (!away) {
    return "here";
  }

  const until: string = away.endsAt.toISOString().substring(11, 16);

  return away.coverUserId
    ? `covered by ${NAMES[away.coverUserId.toString()]} until ${until}`
    : `skipped until ${until}`;
}

// Each person's own read, as a level made it before (getAwayOverride).
async function eachOnTheirOwn(data: {
  people: Array<string>;
  policy?: string | undefined;
  time: string;
}): Promise<Record<string, string>> {
  const answers: Record<string, string> = {};

  for (const person of data.people) {
    answers[NAMES[person]!] = described(
      await OnCallDutyPolicyEscalationRuleService.getAwayOverride({
        userId: oid(person),
        onCallDutyPolicyId: data.policy ? oid(data.policy) : undefined,
        projectId: oid(PROJECT),
        at: at(data.time),
      }),
    );
  }

  return answers;
}

// Everybody at once, as a level reads them now (getAwayOverrides).
async function allAtOnce(data: {
  people: Array<string>;
  policy?: string | undefined;
  time: string;
}): Promise<Record<string, string>> {
  const away: Map<string, AwayOverride> =
    await OnCallDutyPolicyEscalationRuleService.getAwayOverrides({
      userIds: data.people.map(oid),
      onCallDutyPolicyId: data.policy ? oid(data.policy) : undefined,
      projectId: oid(PROJECT),
      at: at(data.time),
    });

  const answers: Record<string, string> = {};

  for (const person of data.people) {
    answers[NAMES[person]!] = described(away.get(person.toLowerCase()));
  }

  return answers;
}

// The people one read of the overrides names (QueryHelper.any).
function peopleNamedBy(call: Array<unknown>): Array<string> {
  const condition: unknown = (call[0] as { query: Record<string, unknown> })
    .query["overrideUserId"];

  if (!(condition instanceof FindOperator)) {
    return [String(condition)];
  }

  return Object.values(
    (condition.objectLiteralParameters as Record<string, unknown>) || {},
  ).flatMap((value: unknown): Array<string> => {
    return Array.isArray(value) ? value.map(String) : [];
  });
}

describe("who is away, for everybody a level names, from one read", () => {
  let db: FakeDb;
  let reads: SpyInstance<typeof OnCallDutyPolicyUserOverrideService.findBy>;

  beforeEach(() => {
    overrideCount = 0;
    db = emptyDb();

    db.overrides.push(
      // Jane: the policy's own skip, over a global cover.
      override({
        away: JANE,
        cover: null,
        policy: POLICY,
        from: "13:00",
        until: "14:00",
      }),
      override({ away: JANE, cover: BOB, from: "12:00", until: "15:00" }),
      // Bob: a global skip and a global cover saved before the rule - the cover.
      override({ away: BOB, cover: null, from: "13:00", until: "14:00" }),
      override({ away: BOB, cover: CAROL, from: "13:00", until: "16:00" }),
      // Carol: only another policy's own override.
      override({
        away: CAROL,
        cover: KIM,
        policy: OTHER_POLICY,
        from: "13:00",
        until: "14:00",
      }),
      // Kim: two global covers saved before the rule - the one that starts first.
      override({
        away: KIM,
        cover: JANE,
        from: "12:00",
        until: "17:00",
        addedAt: "01:00",
      }),
      override({
        away: KIM,
        cover: BOB,
        from: "11:00",
        until: "14:00",
        addedAt: "02:00",
      }),
      // Lee: only another project's override.
      override({
        away: LEE,
        cover: JANE,
        from: "13:00",
        until: "14:00",
        project: OTHER_PROJECT,
      }),
      // Max: one that has ended, and one to come.
      override({ away: MAX, cover: JANE, from: "12:00", until: "13:00" }),
      override({ away: MAX, cover: CAROL, from: "14:00", until: "15:00" }),
      // Sam has none.
    );

    installFakeDb(db);
    reads = jest.spyOn(OnCallDutyPolicyUserOverrideService, "findBy");
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("on a policy: one read for everybody, and each gets what their own read gives them", async () => {
    const all: Record<string, string> = await allAtOnce({
      people: EVERYBODY,
      policy: POLICY,
      time: "13:15",
    });

    expect(reads).toHaveBeenCalledTimes(1);
    expect(peopleNamedBy(reads.mock.calls[0]!).sort()).toEqual(
      [...EVERYBODY].sort(),
    );

    expect(all).toEqual(
      await eachOnTheirOwn({
        people: EVERYBODY,
        policy: POLICY,
        time: "13:15",
      }),
    );
    expect(all).toEqual({
      Jane: "skipped until 14:00",
      Bob: "covered by Carol until 16:00",
      Carol: "here",
      Kim: "covered by Bob until 14:00",
      Lee: "here",
      Max: "here",
      Sam: "here",
    });
  });

  test("later the same day, the overrides then in force decide - the same both ways", async () => {
    const all: Record<string, string> = await allAtOnce({
      people: EVERYBODY,
      policy: POLICY,
      time: "14:30",
    });

    expect(all).toEqual(
      await eachOnTheirOwn({
        people: EVERYBODY,
        policy: POLICY,
        time: "14:30",
      }),
    );
    expect(all).toEqual({
      Jane: "covered by Bob until 15:00",
      Bob: "covered by Carol until 16:00",
      Carol: "here",
      Kim: "covered by Jane until 17:00",
      Lee: "here",
      Max: "covered by Carol until 15:00",
      Sam: "here",
    });
  });

  test("a direct page, which no policy is behind: only the global overrides decide - the same both ways", async () => {
    const all: Record<string, string> = await allAtOnce({
      people: EVERYBODY,
      time: "13:15",
    });

    expect(reads).toHaveBeenCalledTimes(1);
    expect(all).toEqual(
      await eachOnTheirOwn({ people: EVERYBODY, time: "13:15" }),
    );
    expect(all).toEqual({
      Jane: "covered by Bob until 15:00",
      Bob: "covered by Carol until 16:00",
      Carol: "here",
      Kim: "covered by Bob until 14:00",
      Lee: "here",
      Max: "here",
      Sam: "here",
    });
  });

  test("on another policy, this policy's own overrides do not apply", async () => {
    const all: Record<string, string> = await allAtOnce({
      people: [JANE, CAROL],
      policy: OTHER_POLICY,
      time: "13:15",
    });

    expect(all).toEqual(
      await eachOnTheirOwn({
        people: [JANE, CAROL],
        policy: OTHER_POLICY,
        time: "13:15",
      }),
    );
    expect(all).toEqual({
      Jane: "covered by Bob until 15:00",
      Carol: "covered by Kim until 14:00",
    });
  });

  test("of two alike that start together, the one added first - whichever the database hands back first", async () => {
    db.overrides.push(
      override({
        away: SAM,
        cover: BOB,
        from: "13:00",
        until: "15:00",
        addedAt: "03:00",
      }),
      override({
        away: SAM,
        cover: CAROL,
        from: "13:00",
        until: "16:00",
        addedAt: "02:00",
      }),
    );

    const first: Record<string, string> = await allAtOnce({
      people: [SAM],
      time: "13:15",
    });

    db.overrides.reverse();

    const reversed: Record<string, string> = await allAtOnce({
      people: [SAM],
      time: "13:15",
    });

    expect(first).toEqual({ Sam: "covered by Carol until 16:00" });
    expect(reversed).toEqual(first);
    expect(first).toEqual(
      await eachOnTheirOwn({ people: [SAM], time: "13:15" }),
    );
  });

  test("a person named twice is read once, and found by their id in any case", async () => {
    /*
     * As Postgres answers a uuid named in capitals: by value, with the id
     * in lower case.
     */
    reads.mockImplementation((async (args: {
      query: Record<string, unknown>;
    }) => {
      const named: Array<string> = peopleNamedBy([args]).map(
        (id: string): string => {
          return id.toLowerCase();
        },
      );

      return db.overrides.filter((row: FakeRow): boolean => {
        return (
          named.includes(String(row["overrideUserId"]).toLowerCase()) &&
          matchesQuery({ ...args.query, overrideUserId: undefined }, row)
        );
      });
    }) as never);

    const away: Map<string, AwayOverride> =
      await OnCallDutyPolicyEscalationRuleService.getAwayOverrides({
        userIds: [oid(BOB), oid(BOB.toUpperCase()), oid(KIM)],
        onCallDutyPolicyId: oid(POLICY),
        projectId: oid(PROJECT),
        at: at("13:15"),
      });

    expect(reads).toHaveBeenCalledTimes(1);
    expect(peopleNamedBy(reads.mock.calls[0]!)).toEqual([BOB, KIM]);
    expect(described(away.get(BOB))).toBe("covered by Carol until 16:00");
    expect(described(away.get(KIM))).toBe("covered by Bob until 14:00");
    expect(away.size).toBe(2);
  });

  test("somebody away is in the answer; nobody who is not away is", async () => {
    const away: Map<string, AwayOverride> =
      await OnCallDutyPolicyEscalationRuleService.getAwayOverrides({
        userIds: EVERYBODY.map(oid),
        onCallDutyPolicyId: oid(POLICY),
        projectId: oid(PROJECT),
        at: at("13:15"),
      });

    expect([...away.keys()].sort()).toEqual([BOB, JANE, KIM].sort());
  });

  test("nobody named: nothing is read", async () => {
    const away: Map<string, AwayOverride> =
      await OnCallDutyPolicyEscalationRuleService.getAwayOverrides({
        userIds: [],
        onCallDutyPolicyId: oid(POLICY),
        projectId: oid(PROJECT),
        at: at("13:15"),
      });

    expect(away.size).toBe(0);
    expect(reads).not.toHaveBeenCalled();
  });

  test("without a time, the overrides in force now", async () => {
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(at("14:30"));

    const away: Map<string, AwayOverride> =
      await OnCallDutyPolicyEscalationRuleService.getAwayOverrides({
        userIds: [MAX].map(oid),
        projectId: oid(PROJECT),
      });

    expect(described(away.get(MAX))).toBe("covered by Carol until 15:00");
  });

  test(`more people than one read holds: ${AWAY_OVERRIDE_PEOPLE_PER_READ} at a time, everybody read once`, async () => {
    const many: Array<string> = [];

    for (let i: number = 0; i < 2 * AWAY_OVERRIDE_PEOPLE_PER_READ + 1; i++) {
      many.push(`12333d00-0000-4000-8000-${String(i).padStart(12, "0")}`);
    }

    // The last of them is away.
    db.overrides.push(
      override({
        away: many[many.length - 1]!,
        cover: BOB,
        from: "13:00",
        until: "14:00",
      }),
    );

    const away: Map<string, AwayOverride> =
      await OnCallDutyPolicyEscalationRuleService.getAwayOverrides({
        userIds: many.map(oid),
        onCallDutyPolicyId: oid(POLICY),
        projectId: oid(PROJECT),
        at: at("13:15"),
      });

    expect(reads).toHaveBeenCalledTimes(3);

    const named: Array<Array<string>> = reads.mock.calls.map(
      (call: Array<unknown>): Array<string> => {
        return peopleNamedBy(call);
      },
    );

    expect(
      named.map((part: Array<string>): number => {
        return part.length;
      }),
    ).toEqual([
      AWAY_OVERRIDE_PEOPLE_PER_READ,
      AWAY_OVERRIDE_PEOPLE_PER_READ,
      1,
    ]);
    expect(named.flat()).toEqual(many);
    expect(described(away.get(many[many.length - 1]!))).toBe(
      "covered by Bob until 14:00",
    );
    expect(away.size).toBe(1);
  });

  test("a read that comes back full may not hold everybody's overrides: each of its people is read on their own, as before", async () => {
    // A read of several people answers with as many rows as a read holds.
    reads.mockImplementation((async (args: {
      query: Record<string, unknown>;
    }) => {
      if (args.query["overrideUserId"] instanceof FindOperator) {
        return new Array(LIMIT_PER_PROJECT).fill(
          override({ away: LEE, cover: SAM, from: "13:00", until: "14:00" }),
        );
      }

      return db.overrides.filter((row: FakeRow): boolean => {
        return matchesQuery(args.query, row);
      });
    }) as never);

    const all: Record<string, string> = await allAtOnce({
      people: [JANE, BOB, SAM],
      policy: POLICY,
      time: "13:15",
    });

    // One read of all three, then one of each.
    expect(reads).toHaveBeenCalledTimes(4);
    expect(
      reads.mock.calls.slice(1).map((call: Array<unknown>): string => {
        return peopleNamedBy(call)[0]!;
      }),
    ).toEqual([JANE, BOB, SAM]);
    expect(all).toEqual({
      Jane: "skipped until 14:00",
      Bob: "covered by Carol until 16:00",
      Sam: "here",
    });
  });
});
