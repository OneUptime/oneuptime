import BadDataException from "../../../Types/Exception/BadDataException";
import {
  OnCallMinutesOfUser,
  OnCallTimeByUserTally,
  STINTS_HELD_PER_USER_BEFORE_MERGING,
  readOnCallTimeByUserRequest,
  toOnCallTimeByUserRequestJSON,
} from "../../../Types/OnCallDutyPolicy/OnCallTimeByUser";
import {
  OnCallStint,
  OnCallTimeRange,
  getMinutesOnCallInRange,
} from "../../../Types/OnCallDutyPolicy/OnCallTimeInRange";
import {
  SeededRandom,
  seededRandom,
  shuffled,
} from "../../Helpers/SeededRandom";
import { describe, expect, test } from "@jest/globals";

/*
 * USER ON-CALL TIME, ADDED UP ON THE SERVER (#12444).
 *
 * The report read every time log of its range and added them up in the
 * browser: grouped by person, as it met each person in the logs - read by
 * start, then by id - and each person's stints through
 * getMinutesOnCallInRange. The server adds them up as it reads them, in the
 * order of their ids, and holds a person's stretches rather than their
 * stints once they have many (OnCallTimeByUserTally). Held here: every
 * person's minutes, and the order of the rows, are what the report worked
 * out - for stints that overlap, touch, run on, end before the range or
 * start after it, read in any order, past any number merged.
 */

const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;

// A fixed "now": 24 November 2026, midnight UTC.
const NOW: Date = new Date(Date.UTC(2026, 10, 24));

// The report's default range: the month before now.
const PAST_MONTH: OnCallTimeRange = {
  startsAt: new Date(NOW.getTime() - 30 * DAY),
  endsAt: NOW,
};

interface Log {
  id: string;
  userId: string | null;
  startsAt: Date | null;
  endsAt: Date | null;
}

function log(
  id: number,
  userId: string | null,
  startsAt: number | null,
  endsAt: number | null,
): Log {
  return {
    // Ids that sort as their numbers do, as UUIDs sort in Postgres.
    id: `00000000-0000-4000-8000-${id.toString().padStart(12, "0")}`,
    userId,
    startsAt: startsAt === null ? null : new Date(startsAt),
    endsAt: endsAt === null ? null : new Date(endsAt),
  };
}

/*
 * The report until #12444, line for line: the logs in the order it read
 * them (start, then id), each person as it first met them, each person's
 * stints added up through getMinutesOnCallInRange.
 */
function asTheReportAddedThemUp(
  logs: Array<Log>,
  range: OnCallTimeRange,
  now: Date,
): Array<OnCallMinutesOfUser> {
  const read: Array<Log> = [...logs].sort((a: Log, b: Log): number => {
    const byStart: number =
      (a.startsAt?.getTime() ?? 0) - (b.startsAt?.getTime() ?? 0);

    return byStart !== 0 ? byStart : a.id < b.id ? -1 : 1;
  });

  const userTimeLogs: Map<string, Array<Log>> = new Map();

  read.forEach((timeLog: Log) => {
    const userId: string | null = timeLog.userId;

    if (!userId || !timeLog.startsAt) {
      return;
    }

    if (!userTimeLogs.has(userId)) {
      userTimeLogs.set(userId, []);
    }
    userTimeLogs.get(userId)!.push(timeLog);
  });

  const minutes: Array<OnCallMinutesOfUser> = [];

  userTimeLogs.forEach((userLogs: Array<Log>, userId: string) => {
    minutes.push({
      userId,
      minutes: getMinutesOnCallInRange({
        stints: userLogs.map((userLog: Log): OnCallStint => {
          return { startsAt: userLog.startsAt!, endsAt: userLog.endsAt };
        }),
        range,
        now,
      }),
    });
  });

  return minutes;
}

function asTheServerAddsThemUp(
  logs: Array<Log>,
  range: OnCallTimeRange,
  now: Date,
): Array<OnCallMinutesOfUser> {
  const tally: OnCallTimeByUserTally = new OnCallTimeByUserTally({
    range,
    now,
  });

  for (const each of logs) {
    tally.add(each);
  }

  return tally.getMinutesByUser();
}

describe("readOnCallTimeByUserRequest", () => {
  test("reads the range the report sends", () => {
    expect(
      readOnCallTimeByUserRequest(toOnCallTimeByUserRequestJSON(PAST_MONTH)),
    ).toEqual(PAST_MONTH);
    expect(
      readOnCallTimeByUserRequest({
        startsAt: "2026-10-25T00:00:00.000Z",
        endsAt: "2026-11-24T00:00:00.000Z",
      }),
    ).toEqual(PAST_MONTH);
    // The same moments, written with an offset.
    expect(
      readOnCallTimeByUserRequest({
        startsAt: "2026-10-25T01:00:00+01:00",
        endsAt: "2026-11-23T19:00-05:00",
      }),
    ).toEqual(PAST_MONTH);
  });

  test("refuses a request that does not say when the range starts and ends", () => {
    for (const body of [
      undefined,
      null,
      [],
      "2026-10-25",
      {},
      { startsAt: "2026-10-25T00:00:00.000Z" },
      { endsAt: "2026-11-24T00:00:00.000Z" },
      { startsAt: "not a date", endsAt: "2026-11-24T00:00:00.000Z" },
      { startsAt: 1, endsAt: 2 },
      { startsAt: "", endsAt: "" },
      // A day with no time, a time with no offset, a date a browser guesses at.
      { startsAt: "2026-10-25", endsAt: "2026-11-24" },
      { startsAt: "2026-10-25T00:00:00", endsAt: "2026-11-24T00:00:00.000Z" },
      {
        startsAt: "Sun, 25 Oct 2026 00:00:00 GMT",
        endsAt: "2026-11-24T00:00:00.000Z",
      },
      { startsAt: "2026-13-45T00:00:00.000Z", endsAt: "2026-11-24T00:00:00Z" },
    ]) {
      expect(() => {
        return readOnCallTimeByUserRequest(body);
      }).toThrow(BadDataException);
    }
  });
});

describe("OnCallTimeByUserTally", () => {
  const start: number = PAST_MONTH.startsAt.getTime();
  const end: number = PAST_MONTH.endsAt.getTime();

  /*
   * Every kind of stint the report counts, for four people, read in the
   * order of their ids - not the report's order.
   */
  const LOGS: Array<Log> = [
    // Ada: on call through two policies at once, and a stint that touches the next.
    log(9, "ada", start + 2 * DAY, start + 4 * DAY),
    log(3, "ada", start + 3 * DAY, start + 5 * DAY),
    log(7, "ada", start + 5 * DAY, start + 6 * DAY + 30 * 1000),
    // Ada: a week that ended ninety days before the range (#11023).
    log(12, "ada", start - 97 * DAY, start - 90 * DAY),
    // Grace: from before the range into it, and on call still.
    log(1, "grace", start - 3 * DAY, start + DAY + 59 * 1000),
    log(5, "grace", end - 2 * HOUR, null),
    // Linus: past the range's end, and an open stint started after now.
    log(2, "linus", end - HOUR, end + DAY),
    log(4, "linus", end + HOUR, null),
    // Barbara: two stints at the same start, and one the same as another.
    log(8, "barbara", start + 10 * DAY, start + 11 * DAY),
    log(6, "barbara", start + 10 * DAY, start + 10 * DAY + HOUR),
    log(10, "barbara", start + 10 * DAY, start + 11 * DAY),
    // Stints with no person, or no start, count for nothing.
    log(11, null, start + DAY, start + 2 * DAY),
    log(13, "ada", null, start + 2 * DAY),
  ];

  test("each person's minutes are what the report worked out", () => {
    expect(asTheServerAddsThemUp(LOGS, PAST_MONTH, NOW)).toEqual(
      asTheReportAddedThemUp(LOGS, PAST_MONTH, NOW),
    );
  });

  test("the people come in the order the report listed them: by their first stint, then its id", () => {
    expect(
      asTheServerAddsThemUp(LOGS, PAST_MONTH, NOW).map(
        (entry: OnCallMinutesOfUser): string => {
          return entry.userId;
        },
      ),
    ).toEqual(["ada", "grace", "barbara", "linus"]);
  });

  test("the minutes, worked out by hand", () => {
    expect(asTheServerAddsThemUp(LOGS, PAST_MONTH, NOW)).toEqual([
      // Days 2 to 6, merged, and thirty seconds: four days, rounded down.
      { userId: "ada", minutes: 4 * 24 * 60 },
      // A day and 59 seconds from the range's start, and the last two hours.
      { userId: "grace", minutes: 24 * 60 + 2 * 60 },
      // A day: the hour inside it and the one beside it count once.
      { userId: "barbara", minutes: 24 * 60 },
      // The last hour; the stint started after now counts nothing, but its person is listed.
      { userId: "linus", minutes: 60 },
    ]);
  });

  test("the order the logs are read in changes nothing", () => {
    const expected: Array<OnCallMinutesOfUser> = asTheReportAddedThemUp(
      LOGS,
      PAST_MONTH,
      NOW,
    );
    const random: SeededRandom = seededRandom(12444);

    for (let round: number = 0; round < 20; round++) {
      expect(
        asTheServerAddsThemUp(shuffled(LOGS, random), PAST_MONTH, NOW),
      ).toEqual(expected);
    }
  });

  test("a person with more stints than are held at once counts the same minutes, however many are merged", () => {
    const random: SeededRandom = seededRandom(124440);
    const logs: Array<Log> = [];
    let id: number = 0;

    // Thousands of stints for a few people: overlapping, touching, open, outside the range.
    for (const [userId, count] of [
      ["many", STINTS_HELD_PER_USER_BEFORE_MERGING * 5 + 17],
      ["some", STINTS_HELD_PER_USER_BEFORE_MERGING + 1],
      ["few", 40],
    ] as Array<[string, number]>) {
      for (let index: number = 0; index < count; index++) {
        const startsAt: number =
          start - 5 * DAY + random(40 * DAY) + random(MINUTE);
        const length: number =
          random(10) === 0 ? 0 : random(8 * HOUR) + random(MINUTE);
        const isOpen: boolean = random(200) === 0;

        logs.push(
          log(++id, userId, startsAt, isOpen ? null : startsAt + length),
        );
      }
    }

    // And as many disjoint stretches as there are stints, for one person.
    for (let index: number = 0; index < 2500; index++) {
      const startsAt: number = start + index * 10 * MINUTE;

      logs.push(log(++id, "disjoint", startsAt, startsAt + 5 * MINUTE + 999));
    }

    const read: Array<Log> = shuffled(logs, random);

    expect(asTheServerAddsThemUp(read, PAST_MONTH, NOW)).toEqual(
      asTheReportAddedThemUp(read, PAST_MONTH, NOW),
    );
  });

  test("nothing read, nobody listed", () => {
    expect(asTheServerAddsThemUp([], PAST_MONTH, NOW)).toEqual([]);
  });
});
