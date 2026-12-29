import UserOverrideOverlap, {
  USER_OVERRIDE_CONFLICT_COVERED_GLOBALLY,
  USER_OVERRIDE_CONFLICT_COVERED_ON_POLICY,
  USER_OVERRIDE_CONFLICT_COVERED_ON_SCHEDULE,
  USER_OVERRIDE_CONFLICT_SKIPPED_GLOBALLY,
  USER_OVERRIDE_CONFLICT_SKIPPED_ON_POLICY,
  USER_OVERRIDE_CONFLICT_SKIPPED_ON_SCHEDULE,
  USER_OVERRIDE_CONFLICT_WHAT_TO_DO,
  USER_OVERRIDE_NOTE_GLOBAL_UNDER_POLICY,
  USER_OVERRIDE_NOTE_GLOBAL_UNDER_SCHEDULE,
  USER_OVERRIDE_NOTE_OVER_SCHEDULE,
  USER_OVERRIDE_NOTE_OVER_UNNAMED_SCHEDULE,
  USER_OVERRIDE_NOTE_POLICY_OVER_GLOBAL,
  USER_OVERRIDE_NOTE_POLICY_UNDER_SCHEDULE,
  USER_OVERRIDE_NOTE_UNNAMED_POLICY_OVER_GLOBAL,
  USER_OVERRIDE_NOTE_UNNAMED_POLICY_UNDER_SCHEDULE,
  USER_OVERRIDE_OVERLAPS_COVERED,
  USER_OVERRIDE_OVERLAPS_LABEL,
  USER_OVERRIDE_OVERLAPS_SKIPPED,
  UserOverrideOverlapNote,
  UserOverrideSentence,
  UserOverrideTimes,
  UserOverrideUseReason,
} from "../../../Types/OnCallDutyPolicy/UserOverrideOverlap";
import {
  fillTemplate,
  getTemplatePlaceholders,
} from "../../../Types/Translator";
import { describe, expect, test } from "@jest/globals";

/*
 * ONE PERSON'S OVERRIDES MAY NOT OVERLAP IN ONE SCOPE (issue #7630): the
 * rule the server refuses an add or an edit by, and the dashboard's
 * dialog warns by as soon as the times are picked - and, for overlaps
 * saved before the rule, which of two is used where they overlap, as
 * paging and the schedules pick it, and what the lists' "Overlaps" mark
 * says.
 */

const JANE: string = "7630cccc-0000-4000-8000-000000000001";
const BOB: string = "7630cccc-0000-4000-8000-000000000002";
const CAROL: string = "7630cccc-0000-4000-8000-000000000003";
const KIM: string = "7630cccc-0000-4000-8000-000000000004";
const PAYMENTS: string = "7630cccc-0000-4000-8000-0000000000b1";
const SEARCH: string = "7630cccc-0000-4000-8000-0000000000b2";
const PRIMARY: string = "7630cccc-0000-4000-8000-0000000000c1";
const SECONDARY: string = "7630cccc-0000-4000-8000-0000000000c2";

const at: (time: string) => Date = (time: string): Date => {
  return new Date(`2026-11-13T${time}:00.000Z`);
};

// Jane, covered by Bob on Payments - unless told otherwise, or on a schedule.
const override: (data: {
  id?: string | undefined;
  away?: string | undefined;
  cover?: string | null | undefined;
  policy?: string | null | undefined;
  schedule?: string | undefined;
  from: string;
  until: string;
  addedAt?: string | undefined;
}) => UserOverrideTimes = (data: {
  id?: string | undefined;
  away?: string | undefined;
  cover?: string | null | undefined;
  policy?: string | null | undefined;
  schedule?: string | undefined;
  from: string;
  until: string;
  addedAt?: string | undefined;
}): UserOverrideTimes => {
  return {
    id: data.id || null,
    overrideUserId: data.away || JANE,
    routeAlertsToUserId: data.cover === undefined ? BOB : data.cover,
    onCallDutyPolicyId:
      data.policy === undefined && !data.schedule
        ? PAYMENTS
        : data.policy || null,
    onCallDutyPolicyScheduleId: data.schedule || null,
    startsAt: at(data.from),
    endsAt: at(data.until),
    createdAt: data.addedAt ? at(data.addedAt) : null,
  };
};

const fill: (sentence: UserOverrideSentence) => string = (
  sentence: UserOverrideSentence,
): string => {
  // Every placeholder the sentence names is filled, and nothing else is passed.
  expect(Object.keys(sentence.values).sort()).toEqual(
    getTemplatePlaceholders(sentence.template).sort(),
  );

  return fillTemplate(sentence.template, sentence.values);
};

describe("which overrides may not overlap", () => {
  // The issue's Override 1: Jane covered by Bob from 1:00 PM to 5:00 PM.
  const BOBS: UserOverrideTimes = override({
    id: "o1",
    from: "13:00",
    until: "17:00",
  });

  test("the issue's case: Jane covered by Carol from 3:00 PM to 4:00 PM, inside Bob's", () => {
    const carols: UserOverrideTimes = override({
      cover: CAROL,
      from: "15:00",
      until: "16:00",
    });

    expect(UserOverrideOverlap.isConflict(carols, BOBS)).toBe(true);
    expect(UserOverrideOverlap.isConflict(BOBS, carols)).toBe(true);
  });

  test.each([
    ["around it", "12:00", "18:00"],
    ["ending inside it", "12:00", "13:01"],
    ["starting inside it", "16:59", "19:00"],
    ["at the very same times", "13:00", "17:00"],
  ])("one %s overlaps", (_how: string, from: string, until: string) => {
    expect(
      UserOverrideOverlap.isConflict(override({ from, until }), BOBS),
    ).toBe(true);
  });

  test("back to back does not, either way round", () => {
    const after: UserOverrideTimes = override({
      from: "17:00",
      until: "19:00",
    });
    const before: UserOverrideTimes = override({
      from: "11:00",
      until: "13:00",
    });

    expect(UserOverrideOverlap.doTimesOverlap(after, BOBS)).toBe(false);
    expect(UserOverrideOverlap.doTimesOverlap(BOBS, after)).toBe(false);
    expect(UserOverrideOverlap.isConflict(before, BOBS)).toBe(false);
  });

  test("a skip and a cover of the same person on the same policy do: it is Jane away twice", () => {
    expect(
      UserOverrideOverlap.isConflict(
        override({ cover: null, from: "14:00", until: "15:00" }),
        BOBS,
      ),
    ).toBe(true);
  });

  test("two global ones do, and two skips", () => {
    expect(
      UserOverrideOverlap.isConflict(
        override({ policy: null, from: "14:00", until: "15:00" }),
        override({ policy: null, from: "13:00", until: "17:00" }),
      ),
    ).toBe(true);
    expect(
      UserOverrideOverlap.isConflict(
        override({ cover: null, from: "14:00", until: "15:00" }),
        override({ cover: null, from: "13:00", until: "17:00" }),
      ),
    ).toBe(true);
  });

  test("a policy's own and a global one do not: on the policy, its own is used", () => {
    const global: UserOverrideTimes = override({
      policy: null,
      from: "14:00",
      until: "15:00",
    });

    expect(UserOverrideOverlap.isSameScope(global, BOBS)).toBe(false);
    expect(UserOverrideOverlap.isConflict(global, BOBS)).toBe(false);
  });

  test("two policies' own do not", () => {
    expect(
      UserOverrideOverlap.isConflict(
        override({ policy: SEARCH, from: "14:00", until: "15:00" }),
        BOBS,
      ),
    ).toBe(false);
  });

  // #16273: a schedule's own overrides meet only one another.
  test("two on one schedule do, in whatever case it is written", () => {
    expect(
      UserOverrideOverlap.isConflict(
        override({ schedule: SECONDARY, from: "14:00", until: "15:00" }),
        override({
          schedule: SECONDARY.toUpperCase(),
          cover: null,
          from: "13:00",
          until: "17:00",
        }),
      ),
    ).toBe(true);
  });

  test("one on a schedule meets none on another schedule, on a policy, or a global one", () => {
    const onSecondary: UserOverrideTimes = override({
      schedule: SECONDARY,
      from: "14:00",
      until: "15:00",
    });

    for (const other of [
      override({ schedule: PRIMARY, from: "13:00", until: "17:00" }),
      override({ from: "13:00", until: "17:00" }),
      override({ policy: null, from: "13:00", until: "17:00" }),
    ]) {
      expect(UserOverrideOverlap.isSameScope(onSecondary, other)).toBe(false);
      expect(UserOverrideOverlap.isConflict(onSecondary, other)).toBe(false);
      expect(UserOverrideOverlap.isConflict(other, onSecondary)).toBe(false);
    }
  });

  test("somebody else's do not", () => {
    expect(
      UserOverrideOverlap.isConflict(
        override({ away: KIM, from: "14:00", until: "15:00" }),
        BOBS,
      ),
    ).toBe(false);
  });

  test("an override never overlaps itself, in whatever case its id is written", () => {
    const moved: UserOverrideTimes = override({
      id: "O1",
      from: "14:00",
      until: "18:00",
    });

    expect(UserOverrideOverlap.isSameOverride(moved, BOBS)).toBe(true);
    expect(UserOverrideOverlap.isConflict(moved, BOBS)).toBe(false);
  });

  test("people and policies are compared without case, as Postgres compares uuids", () => {
    expect(
      UserOverrideOverlap.isConflict(
        override({
          away: JANE.toUpperCase(),
          policy: PAYMENTS.toUpperCase(),
          from: "14:00",
          until: "15:00",
        }),
        BOBS,
      ),
    ).toBe(true);
  });

  test("an override without an id yet - one being added - is not the same as any", () => {
    expect(
      UserOverrideOverlap.isSameOverride(
        override({ from: "13:00", until: "17:00" }),
        override({ from: "13:00", until: "17:00" }),
      ),
    ).toBe(false);
  });
});

describe("the overlaps of one override among others", () => {
  const candidate: UserOverrideTimes = override({
    from: "12:00",
    until: "18:00",
  });

  const others: Array<UserOverrideTimes> = [
    override({ id: "skip", cover: null, from: "13:00", until: "14:00" }),
    override({ id: "late", cover: CAROL, from: "16:00", until: "20:00" }),
    override({ id: "early", cover: KIM, from: "11:00", until: "13:00" }),
    override({ id: "kim", away: KIM, from: "12:00", until: "18:00" }),
    override({ id: "global", policy: null, from: "12:00", until: "13:00" }),
    override({ id: "search", policy: SEARCH, from: "12:00", until: "13:00" }),
    override({ id: "after", from: "18:00", until: "19:00" }),
  ];

  test("its conflicts, the one used first first: a cover over a skip, then the one that starts first", () => {
    expect(
      UserOverrideOverlap.getConflicts(candidate, others).map(
        (other: UserOverrideTimes): string => {
          return other.id || "";
        },
      ),
    ).toEqual(["early", "late", "skip"]);
  });

  test("on a policy, the global ones it overlaps, which the rule allows", () => {
    expect(
      UserOverrideOverlap.getOtherScopeOverlaps(candidate, others).map(
        (other: UserOverrideTimes): string => {
          return other.id || "";
        },
      ),
    ).toEqual(["global"]);
  });

  test("globally, every policy's own it overlaps", () => {
    expect(
      UserOverrideOverlap.getOtherScopeOverlaps(
        override({ policy: null, from: "12:00", until: "18:00" }),
        others,
      ).map((other: UserOverrideTimes): string => {
        return other.id || "";
      }),
    ).toEqual(["early", "search", "late", "skip"]);
  });

  /*
   * #16273: the same person's on a schedule. Whoever adds any of the three
   * is told of the ones in the other scopes; two of one scope that are for
   * different schedules, or different policies, never meet.
   */
  describe("beside overrides on schedules", () => {
    const everywhere: Array<UserOverrideTimes> = [
      ...others,
      override({
        id: "secondary-skip",
        schedule: SECONDARY,
        cover: null,
        from: "12:00",
        until: "18:00",
      }),
      override({
        id: "secondary",
        schedule: SECONDARY,
        from: "15:00",
        until: "16:00",
      }),
      override({
        id: "primary",
        schedule: PRIMARY,
        from: "13:00",
        until: "14:00",
      }),
      override({
        id: "primary-kim",
        schedule: PRIMARY,
        away: KIM,
        from: "13:00",
        until: "14:00",
      }),
    ];

    const named: (overrides: Array<UserOverrideTimes>) => Array<string> = (
      overrides: Array<UserOverrideTimes>,
    ): Array<string> => {
      return overrides.map((other: UserOverrideTimes): string => {
        return other.id || "";
      });
    };

    test("on a schedule: its own keep it from being saved, and every policy's and the global ones are said", () => {
      const onSecondary: UserOverrideTimes = override({
        schedule: SECONDARY,
        from: "12:00",
        until: "18:00",
      });

      expect(
        named(UserOverrideOverlap.getConflicts(onSecondary, everywhere)),
      ).toEqual(["secondary", "secondary-skip"]);
      expect(
        named(
          UserOverrideOverlap.getOtherScopeOverlaps(onSecondary, everywhere),
        ),
      ).toEqual(["early", "search", "late", "skip", "global"]);
    });

    test("on a policy: the schedules' come before the global one", () => {
      expect(
        named(UserOverrideOverlap.getConflicts(candidate, everywhere)),
      ).toEqual(["early", "late", "skip"]);
      expect(
        named(UserOverrideOverlap.getOtherScopeOverlaps(candidate, everywhere)),
      ).toEqual(["primary", "secondary", "secondary-skip", "global"]);
    });

    test("globally: the schedules' come first, then the policies'", () => {
      expect(
        named(
          UserOverrideOverlap.getOtherScopeOverlaps(
            override({ policy: null, from: "12:00", until: "18:00" }),
            everywhere,
          ),
        ),
      ).toEqual([
        "primary",
        "secondary",
        "secondary-skip",
        "early",
        "search",
        "late",
        "skip",
      ]);
    });
  });
});

/*
 * AN EDIT THAT ONLY SHORTENS AN OVERRIDE CANNOT MAKE AN OVERLAP (issue
 * #7899). An override that overlapped another before the rule could not
 * be ended early - End Now, or an end moved sooner - since its shorter
 * times still overlapped the other: the refusal said to change the times,
 * which was what it did. An edit that adds time is still held to all of
 * its new times, as an add is.
 */
describe("the time an edit adds", () => {
  const saved: { startsAt: Date; endsAt: Date } = {
    startsAt: at("09:00"),
    endsAt: at("17:00"),
  };

  const times: (
    windows: Array<{ startsAt: Date; endsAt: Date }>,
  ) => Array<string> = (
    windows: Array<{ startsAt: Date; endsAt: Date }>,
  ): Array<string> => {
    return windows.map((window: { startsAt: Date; endsAt: Date }): string => {
      return `${window.startsAt.toISOString().slice(11, 16)}-${window.endsAt.toISOString().slice(11, 16)}`;
    });
  };

  test("ended early, or started later, it adds none", () => {
    expect(
      UserOverrideOverlap.getAddedTimes(saved, {
        startsAt: at("09:00"),
        endsAt: at("12:00"),
      }),
    ).toEqual([]);
    expect(
      UserOverrideOverlap.getAddedTimes(saved, {
        startsAt: at("10:00"),
        endsAt: at("17:00"),
      }),
    ).toEqual([]);
    expect(UserOverrideOverlap.getAddedTimes(saved, saved)).toEqual([]);
  });

  test("extended, it adds the time before its start and after its end", () => {
    expect(
      times(
        UserOverrideOverlap.getAddedTimes(saved, {
          startsAt: at("08:00"),
          endsAt: at("19:00"),
        }),
      ),
    ).toEqual(["08:00-09:00", "17:00-19:00"]);
  });

  test("moved clear of where it was, all of it is new", () => {
    expect(
      times(
        UserOverrideOverlap.getAddedTimes(saved, {
          startsAt: at("18:00"),
          endsAt: at("20:00"),
        }),
      ),
    ).toEqual(["18:00-20:00"]);
    expect(
      times(
        UserOverrideOverlap.getAddedTimes(saved, {
          startsAt: at("17:00"),
          endsAt: at("18:00"),
        }),
      ),
    ).toEqual(["17:00-18:00"]);
  });

  test("out of order, it adds nothing to ask about: the order is refused first", () => {
    expect(
      UserOverrideOverlap.getAddedTimes(saved, {
        startsAt: at("12:00"),
        endsAt: at("11:00"),
      }),
    ).toEqual([]);
  });

  test("an overlap saved before the rule never keeps it from being shortened", () => {
    const edited: UserOverrideTimes = override({
      id: "this",
      from: "09:00",
      until: "12:00",
    });
    const overlapping: Array<UserOverrideTimes> = [
      override({ id: "other", cover: CAROL, from: "11:00", until: "20:00" }),
    ];

    // Asked of its whole times, as an add is, it still overlaps.
    expect(UserOverrideOverlap.getConflicts(edited, overlapping)).toHaveLength(
      1,
    );
    // As the edit it is, of what it was, it adds nothing.
    expect(
      UserOverrideOverlap.getConflicts(edited, overlapping, saved),
    ).toEqual([]);
  });

  test("one that adds time is held to all of its new times, as an add is", () => {
    const extended: UserOverrideTimes = override({
      id: "this",
      from: "09:00",
      until: "18:00",
    });

    expect(UserOverrideOverlap.addsTime(saved, extended)).toBe(true);
    expect(
      UserOverrideOverlap.getConflicts(
        extended,
        [
          override({
            id: "evening",
            cover: KIM,
            from: "17:30",
            until: "20:00",
          }),
          override({
            id: "morning",
            cover: KIM,
            from: "06:00",
            until: "10:00",
          }),
        ],
        saved,
      ).map((other: UserOverrideTimes): string => {
        return other.id || "";
      }),
    ).toEqual(["morning", "evening"]);
  });

  test("whether an edit adds time", () => {
    expect(
      UserOverrideOverlap.addsTime(saved, {
        startsAt: at("09:00"),
        endsAt: at("12:00"),
      }),
    ).toBe(false);
    expect(
      UserOverrideOverlap.addsTime(saved, {
        startsAt: at("09:00"),
        endsAt: at("17:01"),
      }),
    ).toBe(true);
    expect(
      UserOverrideOverlap.addsTime(saved, {
        startsAt: at("08:59"),
        endsAt: at("17:00"),
      }),
    ).toBe(true);
  });
});

describe("which of two is used where they overlap", () => {
  test("a schedule's, then a policy's, then a global one - and in each, a cover before a skip", () => {
    const shuffled: Array<UserOverrideTimes> = [
      override({
        id: "global-skip",
        policy: null,
        cover: null,
        from: "08:00",
        until: "18:00",
      }),
      override({
        id: "policy-skip",
        cover: null,
        from: "11:00",
        until: "18:00",
      }),
      override({
        id: "global-cover",
        policy: null,
        from: "09:00",
        until: "18:00",
      }),
      override({ id: "policy-cover", from: "12:00", until: "18:00" }),
      override({
        id: "schedule-skip",
        schedule: SECONDARY,
        cover: null,
        from: "13:00",
        until: "18:00",
      }),
      override({
        id: "schedule-cover",
        schedule: SECONDARY,
        from: "14:00",
        until: "18:00",
      }),
    ];

    expect(
      [...shuffled]
        .sort(UserOverrideOverlap.compareUse)
        .map((one: UserOverrideTimes): string => {
          return one.id || "";
        }),
    ).toEqual([
      "schedule-cover",
      "schedule-skip",
      "policy-cover",
      "policy-skip",
      "global-cover",
      "global-skip",
    ]);
  });

  test("of two alike, the one that starts first", () => {
    const early: UserOverrideTimes = override({
      id: "b",
      from: "12:00",
      until: "18:00",
      addedAt: "11:00",
    });
    const late: UserOverrideTimes = override({
      id: "a",
      from: "13:00",
      until: "18:00",
      addedAt: "10:00",
    });

    expect(UserOverrideOverlap.compareUse(early, late)).toBeLessThan(0);
    expect(UserOverrideOverlap.getUseReason(early, late)).toBe(
      UserOverrideUseReason.StartsFirst,
    );
  });

  test("of two alike that start together, the one added first", () => {
    const first: UserOverrideTimes = override({
      id: "b",
      from: "12:00",
      until: "18:00",
      addedAt: "10:00",
    });
    const second: UserOverrideTimes = override({
      id: "a",
      from: "12:00",
      until: "18:00",
      addedAt: "11:00",
    });

    expect(UserOverrideOverlap.compareUse(first, second)).toBeLessThan(0);
    expect(UserOverrideOverlap.getUseReason(first, second)).toBe(
      UserOverrideUseReason.AddedFirst,
    );
  });

  test("of two added at once, the same one every time, whichever comes first", () => {
    const a: UserOverrideTimes = override({
      id: "A1",
      from: "12:00",
      until: "18:00",
      addedAt: "10:00",
    });
    const b: UserOverrideTimes = override({
      id: "b2",
      from: "12:00",
      until: "18:00",
      addedAt: "10:00",
    });

    expect([a, b].sort(UserOverrideOverlap.compareUse)[0]).toBe(a);
    expect([b, a].sort(UserOverrideOverlap.compareUse)[0]).toBe(a);
  });

  test("one that names who covers over a skip, whenever they start", () => {
    const cover: UserOverrideTimes = override({
      from: "15:00",
      until: "18:00",
    });
    const skip: UserOverrideTimes = override({
      cover: null,
      from: "08:00",
      until: "18:00",
    });

    expect(UserOverrideOverlap.compareUse(cover, skip)).toBeLessThan(0);
    expect(UserOverrideOverlap.getUseReason(cover, skip)).toBe(
      UserOverrideUseReason.NamesCover,
    );
  });
});

describe("the lists' Overlaps mark, for overlaps saved before the rule", () => {
  const NOON: Date = at("12:00");

  test("each of the two is marked, naming the other, and which one is used", () => {
    const bobs: UserOverrideTimes = override({
      id: "BOB-1",
      from: "13:00",
      until: "17:00",
      addedAt: "09:00",
    });
    const carols: UserOverrideTimes = override({
      id: "carol-1",
      cover: CAROL,
      from: "15:00",
      until: "19:00",
      addedAt: "08:00",
    });

    const notes: Map<
      string,
      UserOverrideOverlapNote<UserOverrideTimes>
    > = UserOverrideOverlap.getOverlapNotes([bobs, carols], NOON);

    // By id, in lower case.
    expect([...notes.keys()].sort()).toEqual(["bob-1", "carol-1"]);

    expect(notes.get("carol-1")).toEqual({
      other: bobs,
      isOtherUsed: true,
      reason: UserOverrideUseReason.StartsFirst,
    });
    expect(notes.get("bob-1")).toEqual({
      other: carols,
      isOtherUsed: false,
      reason: UserOverrideUseReason.StartsFirst,
    });
  });

  test("a skip under a cover says the cover is used, as it names who covers", () => {
    const skip: UserOverrideTimes = override({
      id: "skip",
      cover: null,
      from: "08:00",
      until: "18:00",
    });
    const cover: UserOverrideTimes = override({
      id: "cover",
      from: "13:00",
      until: "15:00",
    });

    const notes: Map<
      string,
      UserOverrideOverlapNote<UserOverrideTimes>
    > = UserOverrideOverlap.getOverlapNotes([skip, cover], NOON);

    expect(notes.get("skip")).toEqual({
      other: cover,
      isOtherUsed: true,
      reason: UserOverrideUseReason.NamesCover,
    });
    expect(notes.get("cover")?.isOtherUsed).toBe(false);
  });

  test("one inside two others names the one used instead of it", () => {
    const all: UserOverrideTimes = override({
      id: "all",
      from: "10:00",
      until: "18:00",
    });
    const first: UserOverrideTimes = override({
      id: "first",
      cover: CAROL,
      from: "11:00",
      until: "12:30",
    });
    const second: UserOverrideTimes = override({
      id: "second",
      cover: KIM,
      from: "15:00",
      until: "16:00",
    });

    const notes: Map<
      string,
      UserOverrideOverlapNote<UserOverrideTimes>
    > = UserOverrideOverlap.getOverlapNotes([all, first, second], NOON);

    // "all" is used wherever it overlaps: it names the first it overlaps.
    expect(notes.get("all")?.other).toBe(first);
    expect(notes.get("all")?.isOtherUsed).toBe(false);
    expect(notes.get("second")?.other).toBe(all);
    expect(notes.get("second")?.isOtherUsed).toBe(true);
  });

  test("where they overlap is over: nothing is said, though one of them goes on", () => {
    const morning: UserOverrideTimes = override({
      id: "morning",
      from: "08:00",
      until: "11:00",
    });
    const day: UserOverrideTimes = override({
      id: "day",
      cover: CAROL,
      from: "10:00",
      until: "18:00",
    });

    expect(UserOverrideOverlap.getOverlapNotes([morning, day], NOON).size).toBe(
      0,
    );
  });

  test("where they overlap ends right now: nothing is said either", () => {
    const morning: UserOverrideTimes = override({
      id: "morning",
      from: "08:00",
      until: "12:00",
    });
    const day: UserOverrideTimes = override({
      id: "day",
      cover: CAROL,
      from: "10:00",
      until: "18:00",
    });

    expect(UserOverrideOverlap.getOverlapNotes([morning, day], NOON).size).toBe(
      0,
    );
  });

  test("overlaps the rule allows are not marked", () => {
    const notes: Map<
      string,
      UserOverrideOverlapNote<UserOverrideTimes>
    > = UserOverrideOverlap.getOverlapNotes(
      [
        override({ id: "policy", from: "13:00", until: "17:00" }),
        override({ id: "global", policy: null, from: "13:00", until: "17:00" }),
        override({
          id: "search",
          policy: SEARCH,
          from: "13:00",
          until: "17:00",
        }),
        override({ id: "kim", away: KIM, from: "13:00", until: "17:00" }),
        override({
          id: "secondary",
          schedule: SECONDARY,
          from: "13:00",
          until: "17:00",
        }),
        override({
          id: "primary",
          schedule: PRIMARY,
          from: "13:00",
          until: "17:00",
        }),
      ],
      NOON,
    );

    expect(notes.size).toBe(0);
  });

  test("an override without an id has no row to mark", () => {
    expect(
      UserOverrideOverlap.getOverlapNotes(
        [
          override({ from: "13:00", until: "17:00" }),
          override({ cover: CAROL, from: "13:00", until: "17:00" }),
        ],
        NOON,
      ).size,
    ).toBe(0);
  });
});

describe("what the refusal says", () => {
  const times: { from: string; until: string } = {
    from: "1:00 PM",
    until: "5:00 PM",
  };

  test("the issue's case, on a policy: who is away, who covers them, and when", () => {
    const sentence: UserOverrideSentence =
      UserOverrideOverlap.getConflictSentence({
        conflict: override({ from: "13:00", until: "17:00" }),
        awayName: "Jane",
        coverName: "Bob",
        ...times,
      });

    expect(sentence.template).toBe(USER_OVERRIDE_CONFLICT_COVERED_ON_POLICY);
    expect(`${fill(sentence)} ${USER_OVERRIDE_CONFLICT_WHAT_TO_DO}`).toBe(
      "Jane is already covered by Bob on this policy from 1:00 PM to 5:00 PM. Change the times, or edit that override.",
    );
  });

  test("a skip on a policy: the rotation covers, and no name is asked for", () => {
    const sentence: UserOverrideSentence =
      UserOverrideOverlap.getConflictSentence({
        conflict: override({ cover: null, from: "13:00", until: "17:00" }),
        awayName: "Jane",
        coverName: "",
        ...times,
      });

    expect(sentence.template).toBe(USER_OVERRIDE_CONFLICT_SKIPPED_ON_POLICY);
    expect(fill(sentence)).toBe(
      "Jane is already away on this policy from 1:00 PM to 5:00 PM, with the next person in the rotation covering.",
    );
  });

  test("a cover, and a skip, on a schedule: on this schedule", () => {
    const cover: UserOverrideSentence = UserOverrideOverlap.getConflictSentence(
      {
        conflict: override({
          schedule: SECONDARY,
          from: "13:00",
          until: "17:00",
        }),
        awayName: "Jane",
        coverName: "Bob",
        ...times,
      },
    );
    const skip: UserOverrideSentence = UserOverrideOverlap.getConflictSentence({
      conflict: override({
        schedule: SECONDARY,
        cover: null,
        from: "13:00",
        until: "17:00",
      }),
      awayName: "Jane",
      coverName: "",
      ...times,
    });

    expect(cover.template).toBe(USER_OVERRIDE_CONFLICT_COVERED_ON_SCHEDULE);
    expect(fill(cover)).toBe(
      "Jane is already covered by Bob on this schedule from 1:00 PM to 5:00 PM.",
    );
    expect(skip.template).toBe(USER_OVERRIDE_CONFLICT_SKIPPED_ON_SCHEDULE);
    expect(fill(skip)).toBe(
      "Jane is already away on this schedule from 1:00 PM to 5:00 PM, with the next person in the rotation covering.",
    );
  });

  test("a global cover, and a global skip: on every policy", () => {
    const cover: UserOverrideSentence = UserOverrideOverlap.getConflictSentence(
      {
        conflict: override({ policy: null, from: "13:00", until: "17:00" }),
        awayName: "Jane",
        coverName: "Bob",
        ...times,
      },
    );
    const skip: UserOverrideSentence = UserOverrideOverlap.getConflictSentence({
      conflict: override({
        policy: null,
        cover: null,
        from: "13:00",
        until: "17:00",
      }),
      awayName: "Jane",
      coverName: "",
      ...times,
    });

    expect(cover.template).toBe(USER_OVERRIDE_CONFLICT_COVERED_GLOBALLY);
    expect(fill(cover)).toBe(
      "Jane is already covered by Bob on every policy from 1:00 PM to 5:00 PM.",
    );
    expect(skip.template).toBe(USER_OVERRIDE_CONFLICT_SKIPPED_GLOBALLY);
    expect(fill(skip)).toBe(
      "Jane is already away on every policy from 1:00 PM to 5:00 PM, with the next person in the rotation covering.",
    );
  });
});

/*
 * Two scopes at once: which of the two is used, and where. The note is the
 * only thing on the page that says so, so each of the pairs has its own.
 */
describe("the dialog's note on an overlap the rule allows", () => {
  const ON_SCHEDULE: UserOverrideTimes = override({
    schedule: SECONDARY,
    from: "13:00",
    until: "17:00",
  });
  const ON_POLICY: UserOverrideTimes = override({
    from: "13:00",
    until: "17:00",
  });
  const GLOBAL: UserOverrideTimes = override({
    policy: null,
    from: "13:00",
    until: "17:00",
  });

  const note: (data: {
    override: UserOverrideTimes;
    other: UserOverrideTimes;
    policyName?: string;
    scheduleName?: string;
  }) => UserOverrideSentence = (data: {
    override: UserOverrideTimes;
    other: UserOverrideTimes;
    policyName?: string;
    scheduleName?: string;
  }): UserOverrideSentence => {
    return UserOverrideOverlap.getOtherScopeNote({
      override: data.override,
      other: data.other,
      awayName: "Jane",
      policyName: data.policyName || "",
      scheduleName: data.scheduleName || "",
      from: "1:00 PM",
      until: "5:00 PM",
    });
  };

  test.each([
    [
      "on a policy, over a global one: this one is used on the policy",
      { override: ON_POLICY, other: GLOBAL },
      USER_OVERRIDE_NOTE_GLOBAL_UNDER_POLICY,
      "Jane also has a global override from 1:00 PM to 5:00 PM. On this policy, this override is used while both apply.",
    ],
    [
      "a global one, under a policy's own: that policy's is used there, named",
      { override: GLOBAL, other: ON_POLICY, policyName: "Payments" },
      USER_OVERRIDE_NOTE_POLICY_OVER_GLOBAL,
      "Jane also has an override on Payments from 1:00 PM to 5:00 PM. On that policy, that override is used while both apply.",
    ],
    [
      "a policy the reader can't name is one policy",
      { override: GLOBAL, other: ON_POLICY },
      USER_OVERRIDE_NOTE_UNNAMED_POLICY_OVER_GLOBAL,
      "Jane also has an override on one policy from 1:00 PM to 5:00 PM. On that policy, that override is used while both apply.",
    ],
    [
      "on a schedule, over a global one: this one is used on the schedule",
      { override: ON_SCHEDULE, other: GLOBAL },
      USER_OVERRIDE_NOTE_GLOBAL_UNDER_SCHEDULE,
      "Jane also has a global override from 1:00 PM to 5:00 PM. On this schedule, this override is used while both apply.",
    ],
    [
      "on a schedule, over a policy's own: this one is used on the schedule",
      { override: ON_SCHEDULE, other: ON_POLICY, policyName: "Payments" },
      USER_OVERRIDE_NOTE_POLICY_UNDER_SCHEDULE,
      "Jane also has an override on Payments from 1:00 PM to 5:00 PM. On this schedule, this override is used while both apply.",
    ],
    [
      "over a policy the reader can't name",
      { override: ON_SCHEDULE, other: ON_POLICY },
      USER_OVERRIDE_NOTE_UNNAMED_POLICY_UNDER_SCHEDULE,
      "Jane also has an override on one policy from 1:00 PM to 5:00 PM. On this schedule, this override is used while both apply.",
    ],
    [
      "on a policy, under a schedule's own: that schedule's is used there, named",
      { override: ON_POLICY, other: ON_SCHEDULE, scheduleName: "Secondary" },
      USER_OVERRIDE_NOTE_OVER_SCHEDULE,
      "Jane also has an override on the schedule Secondary from 1:00 PM to 5:00 PM. On that schedule, that override is used while both apply.",
    ],
    [
      "a global one, under a schedule's own: the same",
      { override: GLOBAL, other: ON_SCHEDULE, scheduleName: "Secondary" },
      USER_OVERRIDE_NOTE_OVER_SCHEDULE,
      "Jane also has an override on the schedule Secondary from 1:00 PM to 5:00 PM. On that schedule, that override is used while both apply.",
    ],
    [
      "a schedule the reader can't name is one schedule",
      { override: GLOBAL, other: ON_SCHEDULE },
      USER_OVERRIDE_NOTE_OVER_UNNAMED_SCHEDULE,
      "Jane also has an override on one schedule from 1:00 PM to 5:00 PM. On that schedule, that override is used while both apply.",
    ],
  ])(
    "%s",
    (
      _name: string,
      data: {
        override: UserOverrideTimes;
        other: UserOverrideTimes;
        policyName?: string;
        scheduleName?: string;
      },
      template: string,
      said: string,
    ) => {
      const sentence: UserOverrideSentence = note(data);

      expect(sentence.template).toBe(template);
      expect(fill(sentence)).toBe(said);
    },
  );

  test("each says which of the two paging uses", () => {
    for (const [one, other] of [
      [ON_POLICY, GLOBAL],
      [GLOBAL, ON_POLICY],
      [ON_SCHEDULE, GLOBAL],
      [GLOBAL, ON_SCHEDULE],
      [ON_SCHEDULE, ON_POLICY],
      [ON_POLICY, ON_SCHEDULE],
    ] as Array<[UserOverrideTimes, UserOverrideTimes]>) {
      expect(
        fill(note({ override: one, other: other })).includes(
          "this override is used",
        ),
      ).toBe(UserOverrideOverlap.compareUse(one, other) < 0);
    }
  });
});

describe("what the Overlaps mark says", () => {
  test("its label", () => {
    expect(USER_OVERRIDE_OVERLAPS_LABEL).toBe("Overlaps");
  });

  test("what it overlaps, then which one is used there and why - every reason, both ways", () => {
    const said: Array<string> = [];

    for (const isOtherUsed of [true, false]) {
      for (const reason of Object.values(UserOverrideUseReason)) {
        const sentences: Array<UserOverrideSentence> =
          UserOverrideOverlap.getOverlapNoteSentences({
            note: {
              other: override({ cover: CAROL, from: "13:00", until: "17:00" }),
              isOtherUsed: isOtherUsed,
              reason: reason,
            },
            awayName: "Jane",
            otherCoverName: "Carol",
            from: "1:00 PM",
            until: "5:00 PM",
          });

        expect(sentences).toHaveLength(2);
        expect(sentences[0]!.template).toBe(USER_OVERRIDE_OVERLAPS_COVERED);
        expect(fill(sentences[0]!)).toBe(
          "Overlaps another override for Jane, from 1:00 PM to 5:00 PM, in which Carol covers.",
        );

        const why: string = fill(sentences[1]!);

        expect(why).toContain(
          isOtherUsed ? "that one is used" : "this one is used",
        );
        said.push(why);
      }
    }

    // Six different sentences.
    expect(new Set(said).size).toBe(6);
  });

  test("an overlap with a skip says the rotation covers in it", () => {
    const sentences: Array<UserOverrideSentence> =
      UserOverrideOverlap.getOverlapNoteSentences({
        note: {
          other: override({ cover: null, from: "13:00", until: "17:00" }),
          isOtherUsed: false,
          reason: UserOverrideUseReason.NamesCover,
        },
        awayName: "Jane",
        otherCoverName: "",
        from: "1:00 PM",
        until: "5:00 PM",
      });

    expect(sentences[0]!.template).toBe(USER_OVERRIDE_OVERLAPS_SKIPPED);
    expect(fill(sentences[0]!)).toBe(
      "Overlaps another override for Jane, from 1:00 PM to 5:00 PM, in which the next person in the rotation covers.",
    );
    expect(fill(sentences[1]!)).toBe(
      "Where they overlap, this one is used, as it names who covers.",
    );
  });
});
