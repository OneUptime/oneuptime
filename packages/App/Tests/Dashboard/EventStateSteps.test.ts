import {
  EventOpenedBy,
  EventReopening,
  EventStateEntry,
  EventStateMover,
  EventStateNotesInput,
  EventStateStanding,
  EventStateStep,
  EventStateStepsInput,
  FIRST_REACHED_TEMPLATES,
  REOPENED_MORE_THAN_ONCE,
  REOPENED_ONCE,
  getEventOpener,
  getEventStateEntries,
  getEventStateMover,
  getEventStateNotes,
  getEventStateSteps,
  getEventStateTimeTexts,
} from "../../FeatureSet/Dashboard/src/Utils/EventStateSteps";
import AlertStateTimeline from "Common/Models/DatabaseModels/AlertStateTimeline";
import User from "Common/Models/DatabaseModels/User";
import RecordActorType from "Common/Types/Database/RecordActor";
import OneUptimeDate from "Common/Types/Date";
import Email from "Common/Types/Email";
import Name from "Common/Types/Name";
import ObjectID from "Common/Types/ObjectID";
import Timezone from "Common/Types/Timezone";
import {
  Translator,
  createTranslator,
} from "Common/UI/Utils/TranslateTemplate";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * THE WAY OF A RECORD THROUGH ITS STATES, as its header's strip says it
 * (#22021): which states it came into, when, by whom, how long after the
 * start - and which it was moved past, which is never drawn as reached.
 *
 * The times stood in a card of their own before, under a strip that knew
 * only the present state and drew every state before it as reached. An
 * alert that went from Created straight to Resolved showed Acknowledged as
 * done.
 */

const START: Date = new Date("2026-09-14T18:00:00.000Z");

const at: (minutes: number) => Date = (minutes: number): Date => {
  return new Date(START.getTime() + minutes * 60 * 1000);
};

const CREATED: string = "state-created";
const ACKNOWLEDGED: string = "state-acknowledged";
const INVESTIGATING: string = "state-investigating";
const RESOLVED: string = "state-resolved";

const STATE_IDS: Array<string> = [CREATED, ACKNOWLEDGED, RESOLVED];

const person: (name: string) => EventStateMover = (
  name: string,
): EventStateMover => {
  return {
    by: { type: RecordActorType.User, personName: name },
    userId: `id-of-${name}`,
    hasProfilePicture: false,
  };
};

const ALEX: EventStateMover = person("Alex Kim");
const SAM: EventStateMover = person("Sam Rivera");
const ONEUPTIME: EventStateMover = {
  by: { type: RecordActorType.System },
  hasProfilePicture: false,
};

const entry: (
  stateId: string,
  minutes: number,
  mover?: EventStateMover,
) => EventStateEntry = (
  stateId: string,
  minutes: number,
  mover?: EventStateMover,
): EventStateEntry => {
  return { stateId: stateId, startsAt: at(minutes), mover: mover };
};

const stepsOf: (
  input: Partial<EventStateStepsInput>,
) => Array<EventStateStep> = (
  input: Partial<EventStateStepsInput>,
): Array<EventStateStep> => {
  return getEventStateSteps({
    stateIds: STATE_IDS,
    entries: [],
    startedAt: START,
    answeredStateIds: [ACKNOWLEDGED, RESOLVED],
    resolvedStateIds: [RESOLVED],
    ...input,
  });
};

const standings: (steps: Array<EventStateStep>) => Array<EventStateStanding> = (
  steps: Array<EventStateStep>,
): Array<EventStateStanding> => {
  return steps.map((step: EventStateStep): EventStateStanding => {
    return step.standing;
  });
};

const times: (steps: Array<EventStateStep>) => Array<Date | undefined> = (
  steps: Array<EventStateStep>,
): Array<Date | undefined> => {
  return steps.map((step: EventStateStep): Date | undefined => {
    return step.reachedAt;
  });
};

describe("a record that goes down its states one by one", () => {
  const steps: Array<EventStateStep> = stepsOf({
    entries: [
      entry(CREATED, 0, ONEUPTIME),
      entry(ACKNOWLEDGED, 3, SAM),
      entry(RESOLVED, 42, ALEX),
    ],
    currentStateId: RESOLVED,
  });

  test("the ones it left are reached, the one it is in is current", () => {
    expect(standings(steps)).toEqual(["reached", "reached", "current"]);
  });

  test("each says when, and who moved it there", () => {
    expect(times(steps)).toEqual([at(0), at(3), at(42)]);
    expect(
      steps.map((step: EventStateStep): EventStateMover | undefined => {
        return step.mover;
      }),
    ).toEqual([ONEUPTIME, SAM, ALEX]);
  });

  test("each after the first says how long after the start", () => {
    expect(
      steps.map((step: EventStateStep): unknown => {
        return step.firstReachedAfter;
      }),
    ).toEqual([
      undefined,
      [{ count: 3, unit: "minute" }],
      [{ count: 42, unit: "minute" }],
    ]);
  });

  test("only the state it started in is the start, and only the first answer is the answer", () => {
    expect(
      steps.map((step: EventStateStep): boolean => {
        return step.isStart;
      }),
    ).toEqual([true, false, false]);
    expect(
      steps.map((step: EventStateStep): Date | undefined => {
        return step.firstAnsweredAt;
      }),
    ).toEqual([undefined, at(3), undefined]);
  });

  test("the states ahead of it have a name and nothing else", () => {
    const open: Array<EventStateStep> = stepsOf({
      entries: [entry(CREATED, 0)],
      currentStateId: CREATED,
    });

    expect(standings(open)).toEqual(["current", "upcoming", "upcoming"]);
    expect(open[1]).toEqual({
      standing: "upcoming",
      reachedAt: undefined,
      mover: undefined,
      firstReachedAfter: undefined,
      wasReachedBefore: false,
      isStart: false,
      reopening: undefined,
      firstAnsweredAt: undefined,
    });
  });

  test("the timeline can arrive in any order", () => {
    expect(
      stepsOf({
        entries: [
          entry(RESOLVED, 42, ALEX),
          entry(CREATED, 0, ONEUPTIME),
          entry(ACKNOWLEDGED, 3, SAM),
        ],
        currentStateId: RESOLVED,
      }),
    ).toEqual(steps);
  });

  test("two rows of one state in a row are one stay in it, from the first of them", () => {
    const twice: Array<EventStateStep> = stepsOf({
      entries: [
        entry(CREATED, 0),
        entry(ACKNOWLEDGED, 3, SAM),
        entry(ACKNOWLEDGED, 9, ALEX),
      ],
      currentStateId: ACKNOWLEDGED,
    });

    expect(twice[1]!.reachedAt).toEqual(at(3));
    expect(twice[1]!.mover).toBe(SAM);
  });

  test("a row without a date or a state cannot be placed, and is left out", () => {
    expect(
      times(
        stepsOf({
          entries: [
            entry(CREATED, 0),
            { stateId: ACKNOWLEDGED },
            { startsAt: at(2) },
          ],
          currentStateId: ACKNOWLEDGED,
        }),
      ),
    ).toEqual([at(0), undefined, undefined]);
  });
});

describe("the state it started in", () => {
  test("says when and by whom the record was opened, not when its first row was written", () => {
    // Declared at +0 after the fact, by Sam; the row was written at +7.
    const steps: Array<EventStateStep> = stepsOf({
      entries: [entry(CREATED, 7, ONEUPTIME), entry(ACKNOWLEDGED, 10)],
      currentStateId: ACKNOWLEDGED,
      startedAt: START,
      startedBy: SAM,
    });

    expect(steps[0]!.reachedAt).toEqual(START);
    expect(steps[0]!.mover).toBe(SAM);
    // And the time to the next state is counted from there.
    expect(steps[1]!.firstReachedAfter).toEqual([
      { count: 10, unit: "minute" },
    ]);
  });

  test("falls back to its first row, for a record that says neither", () => {
    const steps: Array<EventStateStep> = stepsOf({
      entries: [entry(CREATED, 7, ALEX), entry(ACKNOWLEDGED, 10)],
      currentStateId: ACKNOWLEDGED,
      startedAt: undefined,
    });

    expect(steps[0]!.reachedAt).toEqual(at(7));
    expect(steps[0]!.mover).toBe(ALEX);
    expect(steps[1]!.firstReachedAfter).toEqual([{ count: 3, unit: "minute" }]);
  });

  test("is wherever it was opened: one declared as acknowledged never was Created", () => {
    const steps: Array<EventStateStep> = stepsOf({
      entries: [entry(ACKNOWLEDGED, 0)],
      currentStateId: ACKNOWLEDGED,
      startedBy: SAM,
    });

    expect(standings(steps)).toEqual(["skipped", "current", "upcoming"]);
    expect(steps[0]!.reachedAt).toBeUndefined();
    expect(steps[1]!.isStart).toBe(true);
    expect(steps[1]!.reachedAt).toEqual(START);
    expect(steps[1]!.mover).toBe(SAM);
    expect(steps[1]!.firstReachedAfter).toBeUndefined();
    expect(steps[1]!.firstAnsweredAt).toEqual(at(0));
  });

  test("a state entered before a start that was moved later by hand never reads as before it", () => {
    const steps: Array<EventStateStep> = stepsOf({
      entries: [entry(CREATED, 0), entry(ACKNOWLEDGED, 2)],
      currentStateId: ACKNOWLEDGED,
      startedAt: at(30),
    });

    // No units: "less than a minute".
    expect(steps[1]!.firstReachedAfter).toEqual([]);
  });

  test("without a timeline no state has a time, and none is said to be skipped", () => {
    const steps: Array<EventStateStep> = stepsOf({
      entries: [],
      currentStateId: RESOLVED,
      startedBy: SAM,
    });

    // It came to Resolved, and nobody knows by which way.
    expect(standings(steps)).toEqual(["reached", "reached", "current"]);
    expect(times(steps)).toEqual([undefined, undefined, undefined]);
    expect(steps[0]!.mover).toBeUndefined();
  });
});

describe("a state the record was moved past", () => {
  const steps: Array<EventStateStep> = stepsOf({
    entries: [entry(CREATED, 0), entry(RESOLVED, 9, ALEX)],
    currentStateId: RESOLVED,
  });

  test("is skipped, and never drawn as reached", () => {
    expect(standings(steps)).toEqual(["reached", "skipped", "current"]);
    expect(steps[1]!.reachedAt).toBeUndefined();
    expect(steps[1]!.mover).toBeUndefined();
    expect(steps[1]!.firstReachedAfter).toBeUndefined();
    expect(steps[1]!.wasReachedBefore).toBe(false);
  });

  test("the state that answered the record instead of it is the one it was resolved in", () => {
    expect(steps[2]!.firstAnsweredAt).toEqual(at(9));
  });

  test("a state of the project's own can be skipped as well", () => {
    expect(
      standings(
        stepsOf({
          stateIds: [CREATED, ACKNOWLEDGED, INVESTIGATING, RESOLVED],
          entries: [
            entry(CREATED, 0),
            entry(ACKNOWLEDGED, 1),
            entry(RESOLVED, 5),
          ],
          currentStateId: RESOLVED,
        }),
      ),
    ).toEqual(["reached", "reached", "skipped", "current"]);
  });

  test("a record in a state that is none of the strip's has every state ahead of it", () => {
    expect(
      standings(
        stepsOf({
          entries: [entry(CREATED, 0)],
          currentStateId: "a-state-that-was-deleted",
        }),
      ),
    ).toEqual(["upcoming", "upcoming", "upcoming"]);
    expect(standings(stepsOf({ currentStateId: undefined }))).toEqual([
      "upcoming",
      "upcoming",
      "upcoming",
    ]);
  });
});

/*
 * OneUptime opens a resolved episode again when a rule finds one more alert
 * for it. The strip then tells of this time, and still says how long the
 * first answer took: a reopening makes nobody's first answer slower.
 */
describe("a record that was opened again", () => {
  const once: Array<EventStateEntry> = [
    entry(CREATED, 0, ONEUPTIME),
    entry(ACKNOWLEDGED, 3, SAM),
    entry(RESOLVED, 9, SAM),
    entry(CREATED, 12, ONEUPTIME),
  ];

  test("is back in its first state, with the ones after it ahead of it once more", () => {
    const steps: Array<EventStateStep> = stepsOf({
      entries: once,
      currentStateId: CREATED,
    });

    expect(standings(steps)).toEqual(["current", "upcoming", "upcoming"]);
    // Opened once: the first state keeps when that was.
    expect(steps[0]!.reachedAt).toEqual(START);
    expect(steps[0]!.reopening).toEqual({ at: at(12), count: 1 });
    // And nobody has been in the later ones since.
    expect(times(steps).slice(1)).toEqual([undefined, undefined]);
  });

  test("the states it was in before say how long after the start it first came into them", () => {
    const steps: Array<EventStateStep> = stepsOf({
      entries: once,
      currentStateId: CREATED,
    });

    expect(
      steps.map((step: EventStateStep): boolean => {
        return step.wasReachedBefore;
      }),
    ).toEqual([false, true, true]);
    expect(steps[1]!.firstReachedAfter).toEqual([{ count: 3, unit: "minute" }]);
    expect(steps[2]!.firstReachedAfter).toEqual([{ count: 9, unit: "minute" }]);
    expect(steps[1]!.firstAnsweredAt).toEqual(at(3));
  });

  test("a state it came into again says this time's time and person", () => {
    const steps: Array<EventStateStep> = stepsOf({
      entries: [...once, entry(ACKNOWLEDGED, 15, ALEX)],
      currentStateId: ACKNOWLEDGED,
    });

    expect(standings(steps)).toEqual(["reached", "current", "upcoming"]);
    expect(steps[1]!.reachedAt).toEqual(at(15));
    expect(steps[1]!.mover).toBe(ALEX);
    // The first answer is still the first one.
    expect(steps[1]!.firstReachedAfter).toEqual([{ count: 3, unit: "minute" }]);
    expect(steps[1]!.wasReachedBefore).toBe(true);
    expect(steps[1]!.firstAnsweredAt).toEqual(at(3));
  });

  test("a state it was moved past this time is skipped, though it had been in it", () => {
    const steps: Array<EventStateStep> = stepsOf({
      entries: [...once, entry(RESOLVED, 20, ALEX)],
      currentStateId: RESOLVED,
    });

    expect(standings(steps)).toEqual(["reached", "skipped", "current"]);
    expect(steps[1]!.reachedAt).toBeUndefined();
    expect(steps[1]!.wasReachedBefore).toBe(true);
    expect(steps[2]!.reachedAt).toEqual(at(20));
  });

  test("more than once: how many times, and the last", () => {
    const steps: Array<EventStateStep> = stepsOf({
      entries: [...once, entry(RESOLVED, 16, ALEX), entry(CREATED, 21)],
      currentStateId: CREATED,
    });
    const reopening: EventReopening | undefined = steps[0]!.reopening;

    expect(reopening).toEqual({ at: at(21), count: 2 });
  });

  test("a step back up the list that no resolve came before is no reopening", () => {
    // What an older OneUptime let a person do: Acknowledged, back to Created.
    const steps: Array<EventStateStep> = stepsOf({
      entries: [
        entry(CREATED, 0),
        entry(ACKNOWLEDGED, 3, SAM),
        entry(CREATED, 5, SAM),
      ],
      currentStateId: CREATED,
    });

    expect(steps[0]!.reopening).toBeUndefined();
    expect(standings(steps)).toEqual(["current", "upcoming", "upcoming"]);
    expect(steps[1]!.reachedAt).toBeUndefined();
  });

  test("back from Resolved to a state after the first: the states before it keep their times", () => {
    const steps: Array<EventStateStep> = stepsOf({
      entries: [
        entry(CREATED, 0),
        entry(ACKNOWLEDGED, 3, SAM),
        entry(RESOLVED, 9, SAM),
        entry(ACKNOWLEDGED, 11, ALEX),
      ],
      currentStateId: ACKNOWLEDGED,
    });

    expect(standings(steps)).toEqual(["reached", "current", "upcoming"]);
    expect(times(steps)).toEqual([at(0), at(11), undefined]);
    // It was not put back into the state it started in.
    expect(steps[0]!.reopening).toBeUndefined();
  });
});

describe("who or what moved it there", () => {
  const ALEX_ID: string = "0d4c9b2e-6a3f-4e1d-9b7a-2c5e8f1a3b60";

  const alex: () => User = (): User => {
    const user: User = new User();
    user._id = ALEX_ID;
    user.name = new Name("Alex Kim");
    user.email = new Email("alex@acme-commerce.example");
    user.profilePictureId = new ObjectID(
      "7f1a4c55-2f0b-4c0c-9d35-6a7b8c9d0e1f",
    );
    return user;
  };

  test("a person: their name, and whose picture", () => {
    expect(
      getEventStateMover({
        createdByActorType: "User",
        createdByUserId: new ObjectID(ALEX_ID),
        createdByUser: alex(),
      }),
    ).toEqual({
      by: { type: RecordActorType.User, personName: "Alex Kim" },
      userId: ALEX_ID,
      hasProfilePicture: true,
    });
  });

  test("a person without a name goes by their address", () => {
    const user: User = alex();
    user.name = undefined as unknown as Name;

    expect(
      getEventStateMover({ createdByActorType: "User", createdByUser: user })
        ?.by.personName,
    ).toBe("alex@acme-commerce.example");
  });

  test("a person named by an older OneUptime, which kept no kind", () => {
    expect(
      getEventStateMover({
        createdByUserId: new ObjectID(ALEX_ID),
        createdByUser: alex(),
      })?.by,
    ).toEqual({ type: RecordActorType.User, personName: "Alex Kim" });
  });

  test.each([
    RecordActorType.ApiKey,
    RecordActorType.Workflow,
    RecordActorType.System,
  ])("%s is what it is, and nobody's name", (type: RecordActorType) => {
    expect(getEventStateMover({ createdByActorType: type })).toEqual({
      by: { type: type, personName: undefined },
      userId: undefined,
      hasProfilePicture: false,
    });
  });

  test("an MCP client is named with the member it acted for", () => {
    expect(
      getEventStateMover({
        createdByActorType: "McpClient",
        createdByUserId: new ObjectID(ALEX_ID),
        createdByUser: alex(),
      })?.by,
    ).toEqual({ type: RecordActorType.McpClient, personName: "Alex Kim" });
  });

  test("nobody is never read as somebody", () => {
    expect(getEventStateMover({})).toBeUndefined();
    expect(
      getEventStateMover({ createdByActorType: "SomethingNew" }),
    ).toBeUndefined();
  });

  test("a timeline's rows are read by the column their state is in", () => {
    const row: AlertStateTimeline = new AlertStateTimeline();
    row.alertStateId = new ObjectID(ALEX_ID);
    row.startsAt = at(3);
    row.createdByActorType = RecordActorType.Workflow;

    const undated: AlertStateTimeline = new AlertStateTimeline();

    expect(
      getEventStateEntries(
        [row, undated],
        (timeline: AlertStateTimeline): ObjectID | undefined => {
          return timeline.alertStateId;
        },
      ),
    ).toEqual([
      {
        stateId: ALEX_ID,
        startsAt: at(3),
        mover: {
          by: { type: RecordActorType.Workflow, personName: undefined },
          userId: undefined,
          hasProfilePicture: false,
        },
      },
      { stateId: undefined, startsAt: undefined, mover: undefined },
    ]);
  });
});

describe("who opened it", () => {
  const maya: EventOpenedBy["user"] = {
    id: new ObjectID("1e5dac3f-7b40-4f2e-8c8b-3d6f9a2b4c71"),
    name: "Maya Chen",
    email: "maya@acme-commerce.example",
  };

  test("names the probe that raised it, before a person", () => {
    expect(
      getEventOpener({ probe: { name: "eu-west-1" }, user: maya }),
    ).toEqual({
      by: { type: RecordActorType.System },
      probeName: "eu-west-1",
      hasProfilePicture: false,
    });
  });

  test("names the person", () => {
    expect(getEventOpener({ user: maya })).toEqual({
      by: { type: RecordActorType.User, personName: "Maya Chen" },
      userId: "1e5dac3f-7b40-4f2e-8c8b-3d6f9a2b4c71",
      hasProfilePicture: false,
    });
    expect(getEventOpener({ probe: { name: "  " }, user: maya })?.by.type).toBe(
      RecordActorType.User,
    );
  });

  test("says OneUptime did, where it opens records by itself", () => {
    expect(getEventOpener({ isCreatedAutomatically: true })).toEqual({
      by: { type: RecordActorType.System },
      hasProfilePicture: false,
    });
  });

  test("leaves it to the timeline's first row where the record says nothing", () => {
    expect(getEventOpener({})).toBeUndefined();
    expect(getEventOpener({ user: {}, probe: null })).toBeUndefined();
  });
});

describe("the times of a strip", () => {
  beforeEach(() => {
    OneUptimeDate.setUserTimezone("UTC" as Timezone);
    jest
      .spyOn(OneUptimeDate, "getUserPrefers12HourFormat")
      .mockReturnValue(true);
  });

  afterEach(() => {
    OneUptimeDate.setUserTimezone(null);
    jest.restoreAllMocks();
  });

  // As it is read: a no-break space is a space.
  const read: (
    dates: Array<string | undefined>,
    now?: string,
  ) => Array<string | undefined> = (
    dates: Array<string | undefined>,
    now?: string,
  ): Array<string | undefined> => {
    return getEventStateTimeTexts(
      dates.map((date: string | undefined): Date | undefined => {
        return date ? new Date(date) : undefined;
      }),
      new Date(now || "2026-09-15T12:00:00.000Z"),
    ).map((text: string | undefined): string | undefined => {
      return text?.split("\u00a0").join(" ");
    });
  };

  test("the first says its day and the reader's zone, the ones of that day their time", () => {
    expect(
      read([
        "2026-09-14T18:01:00.000Z",
        "2026-09-14T18:04:00.000Z",
        "2026-09-14T18:43:00.000Z",
      ]),
    ).toEqual(["Sep 14, 6:01 PM UTC", "6:04 PM", "6:43 PM"]);
  });

  test("another day is said again, and only then", () => {
    expect(
      read([
        "2026-09-14T23:52:00.000Z",
        "2026-09-14T23:58:00.000Z",
        "2026-09-15T00:20:00.000Z",
        "2026-09-15T00:31:00.000Z",
      ]),
    ).toEqual([
      "Sep 14, 11:52 PM UTC",
      "11:58 PM",
      "Sep 15, 12:20 AM",
      "12:31 AM",
    ]);
  });

  test("a day is the reader's day, not UTC's", () => {
    OneUptimeDate.setUserTimezone("Asia/Kolkata" as Timezone);

    // 23:58 and 00:20 in UTC are 05:28 and 05:50 of one morning in Kolkata.
    expect(
      read(["2026-09-14T23:58:00.000Z", "2026-09-15T00:20:00.000Z"]),
    ).toEqual(["Sep 15, 5:28 AM IST", "5:50 AM"]);
  });

  test("a state without a time says none, and the next one is told from the one before it", () => {
    expect(
      read([
        "2026-09-14T18:01:00.000Z",
        undefined,
        "2026-09-14T18:43:00.000Z",
        undefined,
      ]),
    ).toEqual(["Sep 14, 6:01 PM UTC", undefined, "6:43 PM", undefined]);
    // The first state that has one says the day and the zone.
    expect(read([undefined, "2026-09-14T18:04:00.000Z"])).toEqual([
      undefined,
      "Sep 14, 6:04 PM UTC",
    ]);
  });

  test("a year is said where it is not this one", () => {
    expect(
      read(
        ["2025-12-31T23:30:00.000Z", "2026-01-01T00:10:00.000Z"],
        "2026-01-02T08:00:00.000Z",
      ),
    ).toEqual(["Dec 31, 2025, 11:30 PM UTC", "Jan 1, 12:10 AM"]);
  });
});

describe("what stands under a state's time", () => {
  const ENGLISH: Translator = createTranslator(undefined, "en");

  beforeEach(() => {
    OneUptimeDate.setUserTimezone("UTC" as Timezone);
    jest
      .spyOn(OneUptimeDate, "getUserPrefers12HourFormat")
      .mockReturnValue(true);
  });

  afterEach(() => {
    OneUptimeDate.setUserTimezone(null);
    jest.restoreAllMocks();
  });

  const notesOf: (
    steps: Array<EventStateStep>,
    input: EventStateNotesInput,
    translator?: Translator,
  ) => Array<Array<string>> = (
    steps: Array<EventStateStep>,
    input: EventStateNotesInput,
    translator: Translator = ENGLISH,
  ): Array<Array<string>> => {
    return steps.map((step: EventStateStep): Array<string> => {
      return getEventStateNotes(step, input, translator).map(
        (note: string): string => {
          return note.split("\u00a0").join(" ");
        },
      );
    });
  };

  const incident: Array<EventStateStep> = stepsOf({
    entries: [entry(CREATED, 0), entry(ACKNOWLEDGED, 3), entry(RESOLVED, 42)],
    currentStateId: RESOLVED,
  });

  test("how long after the start, in the words of the kind of record", () => {
    expect(notesOf(incident, { startWords: "declared" })).toEqual([
      [],
      ["3 minutes after it was declared"],
      ["42 minutes after it was declared"],
    ]);
    expect(notesOf(incident, { startWords: "created" })).toEqual([
      [],
      ["3 minutes after it was created"],
      ["42 minutes after it was created"],
    ]);
  });

  test("nothing of the kind for a maintenance event, which is created days before it starts", () => {
    expect(notesOf(incident, {})).toEqual([[], [], []]);
  });

  test("how long after paging it was answered, on the state that answered it", () => {
    expect(
      notesOf(incident, { startWords: "declared", firstPagedAt: at(1) }),
    ).toEqual([
      [],
      ["3 minutes after it was declared", "2 minutes after paging"],
      ["42 minutes after it was declared"],
    ]);
  });

  test("a resolve that nobody acknowledged before is the answer to the page", () => {
    const steps: Array<EventStateStep> = stepsOf({
      entries: [entry(CREATED, 0), entry(RESOLVED, 9)],
      currentStateId: RESOLVED,
    });

    expect(
      notesOf(steps, { startWords: "created", firstPagedAt: at(1) }),
    ).toEqual([
      [],
      [],
      ["9 minutes after it was created", "8 minutes after paging"],
    ]);
  });

  test("how long impact had gone on, under the state it started in", () => {
    expect(
      notesOf(incident, {
        startWords: "declared",
        impactStartedAt: at(-3),
      })[0],
    ).toEqual(["3 minutes after impact began"]);
  });

  test("less than a minute, for an answer within the minute", () => {
    const steps: Array<EventStateStep> = stepsOf({
      entries: [
        entry(CREATED, 0),
        { stateId: ACKNOWLEDGED, startsAt: new Date(START.getTime() + 25_000) },
      ],
      currentStateId: ACKNOWLEDGED,
    });

    expect(notesOf(steps, { startWords: "created" })[1]).toEqual([
      "less than a minute after it was created",
    ]);
  });

  test("when it was opened again, and how long after the start it first came into each state", () => {
    const steps: Array<EventStateStep> = stepsOf({
      entries: [
        entry(CREATED, 0),
        entry(ACKNOWLEDGED, 3),
        entry(RESOLVED, 9),
        entry(CREATED, 12),
        entry(ACKNOWLEDGED, 15),
      ],
      currentStateId: ACKNOWLEDGED,
    });

    expect(notesOf(steps, { startWords: "created" })).toEqual([
      ["Reopened 6:12 PM"],
      ["First reached 3 minutes after it was created"],
      ["First reached 9 minutes after it was created"],
    ]);
  });

  test("a reopening on another day says the day", () => {
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(at(48 * 60));

    const steps: Array<EventStateStep> = stepsOf({
      entries: [
        entry(CREATED, 0),
        entry(RESOLVED, 9),
        entry(CREATED, 24 * 60 + 5),
      ],
      currentStateId: CREATED,
    });

    expect(notesOf(steps, {})[0]).toEqual(["Reopened Sep 15, 6:05 PM"]);
  });

  test("more than once: how many times, and when last", () => {
    const steps: Array<EventStateStep> = stepsOf({
      entries: [
        entry(CREATED, 0),
        entry(RESOLVED, 9),
        entry(CREATED, 12),
        entry(RESOLVED, 16),
        entry(CREATED, 21),
      ],
      currentStateId: CREATED,
    });

    expect(notesOf(steps, {})[0]).toEqual(["Reopened 2 times, last 6:21 PM"]);
  });

  test("in the reader's language, the duration in it too", () => {
    const german: Translator = createTranslator((text: string) => {
      return (
        {
          [FIRST_REACHED_TEMPLATES.created.after]:
            "{{duration}} nach der Erstellung",
          [FIRST_REACHED_TEMPLATES.created.firstAfter]:
            "Erstmals {{duration}} nach der Erstellung erreicht",
          [REOPENED_ONCE]: "Wieder geöffnet: {{time}}",
          [REOPENED_MORE_THAN_ONCE]:
            "{{count}}-mal wieder geöffnet, zuletzt {{time}}",
        } as Record<string, string>
      )[text];
    }, "de");

    const steps: Array<EventStateStep> = stepsOf({
      entries: [
        entry(CREATED, 0),
        entry(ACKNOWLEDGED, 3),
        entry(RESOLVED, 9),
        entry(CREATED, 12),
      ],
      currentStateId: CREATED,
    });

    expect(notesOf(steps, { startWords: "created" }, german)).toEqual([
      ["Wieder geöffnet: 6:12 PM"],
      ["Erstmals 3 Minuten nach der Erstellung erreicht"],
      ["Erstmals 9 Minuten nach der Erstellung erreicht"],
    ]);
  });

  test("each kind of start has its own two sentences, and none of them is a piece of one", () => {
    expect(FIRST_REACHED_TEMPLATES).toEqual({
      created: {
        after: "{{duration}} after it was created",
        firstAfter: "First reached {{duration}} after it was created",
      },
      declared: {
        after: "{{duration}} after it was declared",
        firstAfter: "First reached {{duration}} after it was declared",
      },
    });
  });
});
