/** @timezone UTC */

import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Issue #13131: the header bell counted unresolved exceptions with no time
 * limit, and opened the Exceptions list in its default window, Past 1 Day:
 * "12 unresolved exceptions" opened "No exceptions found". A count's link
 * now asks the list for a window covering every exception it counted
 * (ExceptionsCoveringTimeRange), and these are its rules.
 */

const getListMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
    },
  };
});

import {
  COVERING_TIME_RANGE_PARAM_VALUE,
  COVERING_TIME_RANGE_PRESETS,
  COVERING_TIME_RANGE_SLACK_IN_MINUTES,
  asksForCoveringTimeRange,
  getCoveringTimeRange,
  getUnresolvedExceptionsListQuery,
  getUnresolvedExceptionsListRoute,
  getWindowlessExceptionsQuery,
  readOldestLastSeenAt,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/ExceptionsCoveringTimeRange";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap, {
  RouteUtil,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import TelemetryException from "../../../Models/DatabaseModels/TelemetryException";
import Route from "../../../Types/API/Route";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import IsNull from "../../../Types/BaseDatabase/IsNull";
import Query from "../../../Types/BaseDatabase/Query";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "../../../Types/Time/RangeStartAndEndDateTime";
import TimeRange from "../../../Types/Time/TimeRange";
import { getUnresolvedExceptionsClauses } from "../../../Types/Telemetry/UnresolvedExceptions";

const NOW: Date = new Date("2026-12-08T12:00:00.000Z");
const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);

function hoursAgo(hours: number): Date {
  return OneUptimeDate.addRemoveHours(NOW, -hours);
}

function daysAgo(days: number): Date {
  return hoursAgo(days * 24);
}

// The window a range reads, as of NOW.
function windowOf(range: RangeStartAndEndDateTime): InBetween<Date> {
  return RangeStartAndEndDateTimeUtil.getStartAndEndDate(range, NOW);
}

function holds(window: InBetween<Date>, date: Date): boolean {
  return (
    window.startValue.getTime() <= date.getTime() &&
    date.getTime() <= window.endValue.getTime()
  );
}

beforeEach(() => {
  getListMock.mockReset();
});

describe("getCoveringTimeRange", () => {
  test("nothing to cover: the list's own default, Past 1 Day", () => {
    expect(getCoveringTimeRange({ oldestLastSeenAt: null, now: NOW })).toEqual({
      range: TimeRange.PAST_ONE_DAY,
    });
  });

  test("an exception seen minutes ago: Past 1 Day, never a shorter window", () => {
    expect(
      getCoveringTimeRange({
        oldestLastSeenAt: OneUptimeDate.addRemoveMinutes(NOW, -5),
        now: NOW,
      }),
    ).toEqual({ range: TimeRange.PAST_ONE_DAY });
  });

  test.each([
    [hoursAgo(2), TimeRange.PAST_ONE_DAY],
    [hoursAgo(22), TimeRange.PAST_ONE_DAY],
    [daysAgo(1.5), TimeRange.PAST_TWO_DAYS],
    [daysAgo(3), TimeRange.PAST_ONE_WEEK],
    [daysAgo(10), TimeRange.PAST_TWO_WEEKS],
    [daysAgo(20), TimeRange.PAST_ONE_MONTH],
    [daysAgo(60), TimeRange.PAST_THREE_MONTHS],
  ])(
    "an exception last seen at %s opens on the shortest preset reaching it: %s",
    (oldest: Date, expected: TimeRange) => {
      expect(
        getCoveringTimeRange({ oldestLastSeenAt: oldest, now: NOW }),
      ).toEqual({ range: expected });
    },
  );

  test("a preset is picked only with room to spare: one at its very edge would drop it a moment later", () => {
    // 23h30m ago: inside Past 1 Day, but by less than the slack.
    const oldest: Date = OneUptimeDate.addRemoveMinutes(hoursAgo(23), -30);
    expect(COVERING_TIME_RANGE_SLACK_IN_MINUTES).toBeGreaterThan(30);

    expect(
      getCoveringTimeRange({ oldestLastSeenAt: oldest, now: NOW }),
    ).toEqual({ range: TimeRange.PAST_TWO_DAYS });
  });

  test("older than the longest preset: a Custom range from that minute to now", () => {
    const oldest: Date = new Date("2025-11-03T08:17:42.512Z");

    const range: RangeStartAndEndDateTime = getCoveringTimeRange({
      oldestLastSeenAt: oldest,
      now: NOW,
    });

    expect(range.range).toBe(TimeRange.CUSTOM);
    expect(range.startAndEndDate?.startValue.toISOString()).toBe(
      "2025-11-03T08:17:00.000Z",
    );
    expect(range.startAndEndDate?.endValue.toISOString()).toBe(
      NOW.toISOString(),
    );
  });

  test("a last-seen time after now (another clock) never makes a window that ends before it starts", () => {
    const range: RangeStartAndEndDateTime = getCoveringTimeRange({
      oldestLastSeenAt: OneUptimeDate.addRemoveMinutes(NOW, 10),
      now: NOW,
    });

    const window: InBetween<Date> = windowOf(range);
    expect(window.startValue.getTime()).toBeLessThanOrEqual(
      window.endValue.getTime(),
    );
  });

  test("the presets run shortest first, from the list's default to its longest", () => {
    const lengths: Array<number> = COVERING_TIME_RANGE_PRESETS.map(
      (preset: TimeRange): number => {
        const window: InBetween<Date> = windowOf({ range: preset });
        return window.endValue.getTime() - window.startValue.getTime();
      },
    );

    expect(COVERING_TIME_RANGE_PRESETS[0]).toBe(TimeRange.PAST_ONE_DAY);
    expect(
      COVERING_TIME_RANGE_PRESETS[COVERING_TIME_RANGE_PRESETS.length - 1],
    ).toBe(TimeRange.PAST_THREE_MONTHS);
    expect(
      [...lengths].sort((a: number, b: number) => {
        return a - b;
      }),
    ).toEqual(lengths);
  });

  test("whatever the oldest, the window holds it and now", () => {
    const oldestTimes: Array<Date> = [
      OneUptimeDate.addRemoveMinutes(NOW, -1),
      hoursAgo(5),
      hoursAgo(23.9),
      hoursAgo(24.1),
      daysAgo(6.99),
      daysAgo(7.01),
      daysAgo(13.97),
      daysAgo(29),
      daysAgo(31),
      daysAgo(89),
      daysAgo(92),
      daysAgo(400),
      daysAgo(3650),
    ];

    for (const oldest of oldestTimes) {
      const window: InBetween<Date> = windowOf(
        getCoveringTimeRange({ oldestLastSeenAt: oldest, now: NOW }),
      );

      expect(holds(window, oldest)).toBe(true);
      expect(holds(window, NOW)).toBe(true);
    }
  });
});

describe("getWindowlessExceptionsQuery", () => {
  test("drops the window's lastSeenAt clause and the fingerprints resolved in it, and nothing else", () => {
    const query: Query<TelemetryException> = {
      projectId: PROJECT_ID,
      isResolved: false,
      isArchived: false,
      exceptionType: "TypeError",
      lastSeenAt: new InBetween<Date>(daysAgo(1), NOW),
    };
    (query as Record<string, unknown>)["fingerprint"] = "fp-1";

    expect(getWindowlessExceptionsQuery(query)).toEqual({
      projectId: PROJECT_ID,
      isResolved: false,
      isArchived: false,
      exceptionType: "TypeError",
    });
    // The list's own query is left as it was.
    expect(query.lastSeenAt).toBeInstanceOf(InBetween);
  });
});

describe("readOldestLastSeenAt", () => {
  test("reads one row, the oldest last seen first, of the query without its window", async () => {
    const oldest: TelemetryException = new TelemetryException();
    oldest.lastSeenAt = daysAgo(9);
    getListMock.mockResolvedValue({ data: [oldest], count: 1 });

    const answer: Date | null = await readOldestLastSeenAt({
      projectId: PROJECT_ID,
      isResolved: false,
      lastSeenAt: new InBetween<Date>(daysAgo(1), NOW),
    });

    expect(answer?.toISOString()).toBe(daysAgo(9).toISOString());
    expect(getListMock).toHaveBeenCalledTimes(1);

    const args: Record<string, unknown> = getListMock.mock
      .calls[0]![0] as Record<string, unknown>;
    expect(args["modelType"]).toBe(TelemetryException);
    expect(args["limit"]).toBe(1);
    expect(args["skip"]).toBe(0);
    expect(args["sort"]).toEqual({ lastSeenAt: SortOrder.Ascending });
    expect(args["query"]).toEqual({ projectId: PROJECT_ID, isResolved: false });
  });

  test("a date the API sent as text is read as a date", async () => {
    const oldest: TelemetryException = new TelemetryException();
    (oldest as unknown as Record<string, unknown>)["lastSeenAt"] =
      "2026-11-01T10:00:00.000Z";
    getListMock.mockResolvedValue({ data: [oldest], count: 1 });

    expect((await readOldestLastSeenAt({}))?.toISOString()).toBe(
      "2026-11-01T10:00:00.000Z",
    );
  });

  test("nothing matches: null", async () => {
    getListMock.mockResolvedValue({ data: [], count: 0 });

    expect(await readOldestLastSeenAt({})).toBeNull();
  });

  test("a match never seen: null", async () => {
    getListMock.mockResolvedValue({
      data: [new TelemetryException()],
      count: 1,
    });

    expect(await readOldestLastSeenAt({})).toBeNull();
  });
});

describe("asksForCoveringTimeRange", () => {
  test("only `range=all` asks", () => {
    expect(asksForCoveringTimeRange(COVERING_TIME_RANGE_PARAM_VALUE)).toBe(
      true,
    );
    expect(asksForCoveringTimeRange("all")).toBe(true);
    expect(asksForCoveringTimeRange(null)).toBe(false);
    expect(asksForCoveringTimeRange(TimeRange.PAST_ONE_DAY)).toBe(false);
    expect(asksForCoveringTimeRange(TimeRange.CUSTOM)).toBe(false);
    expect(asksForCoveringTimeRange("All")).toBe(false);
  });

  test("no preset is spelled `all`: the value can never mean a window", () => {
    expect(Object.values(TimeRange)).not.toContain(
      COVERING_TIME_RANGE_PARAM_VALUE,
    );
  });
});

describe("REGRESSION #13131: a count of unresolved exceptions opens on every one it counted", () => {
  test("the link opens the Unresolved list, asking for a window covering every match and every class", () => {
    const route: Route = getUnresolvedExceptionsListRoute();
    const [path, search] = route.toString().split("?");

    expect(path).toBe(
      RouteUtil.populateRouteParams(
        RouteMap[PageMap.EXCEPTIONS_UNRESOLVED] as Route,
      ).toString(),
    );

    const params: URLSearchParams = new URLSearchParams(search);
    expect(asksForCoveringTimeRange(params.get("range"))).toBe(true);
    /*
     * The counts leave no class out; the list's default lens (Issues) hides
     * user errors and expected denials.
     */
    expect(params.get("class")).toBe("all");
    expect(getUnresolvedExceptionsListQuery()).toEqual({
      range: COVERING_TIME_RANGE_PARAM_VALUE,
      class: "all",
    });
  });

  test("the counts read every unresolved, unarchived, unmerged exception, at any time", () => {
    const clauses: Record<string, unknown> = {
      ...getUnresolvedExceptionsClauses(),
    };

    expect(clauses["isResolved"]).toBe(false);
    expect(clauses["isArchived"]).toBe(false);
    expect(clauses["mergedIntoTelemetryExceptionId"]).toBeInstanceOf(IsNull);
    // No window, and no class: the link covers both.
    expect(Object.keys(clauses).sort()).toEqual([
      "isArchived",
      "isResolved",
      "mergedIntoTelemetryExceptionId",
    ]);
  });

  test("the window the link opens on holds every exception the count counted", () => {
    // What the count counted: unresolved exceptions last seen at these times.
    const counted: Array<Date> = [
      hoursAgo(1),
      daysAgo(2),
      daysAgo(8),
      daysAgo(45),
    ];
    const oldest: Date = counted.reduce((a: Date, b: Date): Date => {
      return a.getTime() < b.getTime() ? a : b;
    });

    const window: InBetween<Date> = windowOf(
      getCoveringTimeRange({ oldestLastSeenAt: oldest, now: NOW }),
    );

    for (const lastSeenAt of counted) {
      expect(holds(window, lastSeenAt)).toBe(true);
    }
    // Before the fix: Past 1 Day, which held only the first.
    const before: InBetween<Date> = windowOf({ range: TimeRange.PAST_ONE_DAY });
    expect(
      counted.filter((lastSeenAt: Date): boolean => {
        return holds(before, lastSeenAt);
      }),
    ).toHaveLength(1);
  });
});
