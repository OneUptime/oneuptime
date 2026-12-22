import OneUptimeDate from "../Date";
import BadDataException from "../Exception/BadDataException";
import { JSONObject } from "../JSON";
import {
  getMinutesOnCallInRange,
  getOnCallStretchesInRange,
  OnCallStint,
  OnCallTimeRange,
} from "./OnCallTimeInRange";

/*
 * USER ON-CALL TIME, ADDED UP ON THE SERVER (#12444).
 *
 * On-Call → Reports → User On-Call Time shows how long each person was on
 * call over a range, one row a person. The page used to read every on-call
 * time log (OnCallDutyPolicyTimeLog) that overlapped the range itself, each
 * joined to its person, 10,000 a page by OFFSET - and all of it twice, as
 * two effects both read it when the page opened - to add them up in the
 * browser (getMinutesOnCallInRange).
 *
 * Now the page sends the range to POST
 * /on-call-duty-policy-time-log/minutes-by-user, and gets one entry a person
 * back: who, and their whole minutes on call in the range. The server reads
 * the logs the page read, with the reader's own permissions, without the
 * person on each (Server/Utils/OnCall/OnCallTimeByUserQuery), and adds them
 * up here the same way the page did. Plain logic, free of React and of the
 * API client, so the server, the page and their tests share it.
 */

// The route, under the time log API's own path (/on-call-duty-policy-time-log).
export const ON_CALL_TIME_BY_USER_PATH: string = "/minutes-by-user";

/*
 * How many of a person's stints are held before they are merged into the
 * stretches they cover: a range of years in a large project is millions of
 * stints, and the server holds a person's stretches, not their stints.
 */
export const STINTS_HELD_PER_USER_BEFORE_MERGING: number = 1000;

// What the page sends: the range, in ISO 8601.
export interface OnCallTimeByUserRequestJSON {
  startsAt: string;
  endsAt: string;
}

// One person's entry: their minutes, and the person as the page draws them.
export interface OnCallTimeByUserEntryJSON {
  userId: string;
  minutes: number;
  // The User: its id, name, email and profile picture.
  user: JSONObject;
}

// What the route answers: a person for each who has a log the caller can read.
export interface OnCallTimeByUserJSON {
  users: Array<OnCallTimeByUserEntryJSON>;
}

// A person's minutes, by their id.
export interface OnCallMinutesOfUser {
  userId: string;
  minutes: number;
}

/*
 * A moment in ISO 8601, with its time and its offset, as toISOString writes
 * it: any other text is no date here, rather than one a browser guesses.
 */
const ISO_DATE_TIME: RegExp =
  /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(?::\d{2}(?:\.\d{1,9})?)?(?:Z|[+-]\d{2}:?\d{2})$/;

const readDate: (value: unknown) => Date | null = (
  value: unknown,
): Date | null => {
  if (typeof value !== "string" || !ISO_DATE_TIME.test(value)) {
    return null;
  }

  try {
    const date: Date = OneUptimeDate.fromString(value);

    return Number.isNaN(date.getTime()) ? null : date;
  } catch {
    return null;
  }
};

// The request, read and checked: when the range starts, and when it ends.
export function readOnCallTimeByUserRequest(body: unknown): OnCallTimeRange {
  const request: Record<string, unknown> =
    body && typeof body === "object" && !Array.isArray(body)
      ? (body as Record<string, unknown>)
      : {};

  const startsAt: Date | null = readDate(request["startsAt"]);
  const endsAt: Date | null = readDate(request["endsAt"]);

  if (!startsAt || !endsAt) {
    throw new BadDataException(
      "The request must say when the range starts and when it ends, as dates.",
    );
  }

  return { startsAt, endsAt };
}

// What the page sends for a range.
export function toOnCallTimeByUserRequestJSON(
  range: OnCallTimeRange,
): OnCallTimeByUserRequestJSON {
  return {
    startsAt: range.startsAt.toISOString(),
    endsAt: range.endsAt.toISOString(),
  };
}

// Where a person's first stint came, in the order the page read the logs.
interface FirstStint {
  startsAt: number;
  id: string;
}

const isEarlier: (a: FirstStint, b: FirstStint) => boolean = (
  a: FirstStint,
  b: FirstStint,
): boolean => {
  if (a.startsAt !== b.startsAt) {
    return a.startsAt < b.startsAt;
  }

  return a.id < b.id;
};

/*
 * Each person's minutes on call in a range, from their stints, added as
 * they are read, in any order: what the page worked out once it had read
 * them all.
 *
 *   - A person's minutes are getMinutesOnCallInRange of their stints: each
 *     cut to the range, one still going on counted up to now, overlapping
 *     ones counted once, each merged stretch in whole minutes.
 *   - Past STINTS_HELD_PER_USER_BEFORE_MERGING stints, a person's are
 *     merged into the stretches they cover (getOnCallStretchesInRange): a
 *     stretch is a stint too, and merging stretches with what comes later
 *     covers the same time, so the minutes are the same. A person with
 *     more stretches than that is merged again only once they have twice
 *     as many held, so no stint is merged over and over.
 *   - The people come in the order the page listed them: by their first
 *     stint, earliest start first, then by its id - the page read the logs
 *     in that order and listed each person as it first met them.
 *   - A stint with no person or no start counts for nothing, as on the page.
 */
export class OnCallTimeByUserTally {
  private readonly range: OnCallTimeRange;
  private readonly now: Date;
  private readonly stintsOfUser: Map<string, Array<OnCallStint>> = new Map();
  private readonly firstStintOfUser: Map<string, FirstStint> = new Map();
  // How many stints a person may have held before theirs are merged again.
  private readonly mergeAtOfUser: Map<string, number> = new Map();

  public constructor(data: { range: OnCallTimeRange; now: Date }) {
    this.range = data.range;
    this.now = data.now;
  }

  public add(stint: {
    id: string;
    userId: string | null | undefined;
    startsAt: Date | null | undefined;
    endsAt?: Date | null | undefined;
  }): void {
    if (!stint.userId || !stint.startsAt) {
      return;
    }

    const first: FirstStint = {
      startsAt: stint.startsAt.getTime(),
      id: stint.id,
    };
    const firstSoFar: FirstStint | undefined = this.firstStintOfUser.get(
      stint.userId,
    );

    if (!firstSoFar || isEarlier(first, firstSoFar)) {
      this.firstStintOfUser.set(stint.userId, first);
    }

    let stints: Array<OnCallStint> | undefined = this.stintsOfUser.get(
      stint.userId,
    );

    if (!stints) {
      stints = [];
      this.stintsOfUser.set(stint.userId, stints);
    }

    stints.push({ startsAt: stint.startsAt, endsAt: stint.endsAt });

    const mergeAt: number =
      this.mergeAtOfUser.get(stint.userId) ??
      STINTS_HELD_PER_USER_BEFORE_MERGING;

    if (stints.length > mergeAt) {
      const merged: Array<OnCallStint> = this.merge(stints);

      this.stintsOfUser.set(stint.userId, merged);
      this.mergeAtOfUser.set(
        stint.userId,
        Math.max(STINTS_HELD_PER_USER_BEFORE_MERGING, merged.length * 2),
      );
    }
  }

  // Each person's minutes, in the order the page listed them.
  public getMinutesByUser(): Array<OnCallMinutesOfUser> {
    const userIds: Array<string> = Array.from(this.stintsOfUser.keys());

    userIds.sort((a: string, b: string): number => {
      return isEarlier(
        this.firstStintOfUser.get(a)!,
        this.firstStintOfUser.get(b)!,
      )
        ? -1
        : 1;
    });

    return userIds.map((userId: string): OnCallMinutesOfUser => {
      return {
        userId,
        minutes: getMinutesOnCallInRange({
          stints: this.stintsOfUser.get(userId)!,
          range: this.range,
          now: this.now,
        }),
      };
    });
  }

  private merge(stints: Array<OnCallStint>): Array<OnCallStint> {
    return getOnCallStretchesInRange({
      stints,
      range: this.range,
      now: this.now,
    }).map((stretch: OnCallTimeRange): OnCallStint => {
      return { startsAt: stretch.startsAt, endsAt: stretch.endsAt };
    });
  }
}
