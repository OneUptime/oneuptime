import TelemetryException from "Common/Models/DatabaseModels/TelemetryException";
import Route from "Common/Types/API/Route";
import Query from "Common/Types/BaseDatabase/Query";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import OneUptimeDate from "Common/Types/Date";
import Dictionary from "Common/Types/Dictionary";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRange from "Common/Types/Time/TimeRange";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import PageMap from "./PageMap";
import RouteMap, { RouteUtil } from "./RouteMap";

/*
 * A TIME RANGE THAT COVERS EVERY EXCEPTION A LIST MATCHES (#13131).
 *
 * The Exceptions list reads exception groups by `lastSeenAt` inside its time
 * window, Past 1 Day unless the address says otherwise. The counts that open
 * it - the header bell's unresolved exceptions, Home's Needs attention - have
 * no window (Common/Types/Telemetry/UnresolvedExceptions): an exception last
 * seen a week ago and never resolved still needs someone. Opened with the
 * default window, the list showed "No exceptions found" under a bell that
 * said 12.
 *
 * So a count's link asks for `range=all`: the list reads when the OLDEST
 * exception it matches was last seen, and opens on the shortest preset that
 * reaches back to it - Past 1 Day, Past 1 Week, Past 3 Months - or, past the
 * longest preset, a Custom range from that day to now. The time picker then
 * says the window the list really reads, the address holds it, and every
 * exception the count counted is on the list. Nothing is widened behind the
 * reader's back, and the counts keep counting what they always did.
 *
 * The same read backs the list's empty state: when the window hides
 * exceptions the list matches, it says so and offers Widen Time Range.
 */

// The `range=` a link writes to ask for a window covering every match.
export const COVERING_TIME_RANGE_PARAM_VALUE: string = "all";

/*
 * The presets a covering window is picked from, shortest first. Nothing
 * shorter than the list's own default: a window of minutes for an exception
 * seen a minute ago would hide the next one seen an hour ago.
 */
export const COVERING_TIME_RANGE_PRESETS: ReadonlyArray<TimeRange> = [
  TimeRange.PAST_ONE_DAY,
  TimeRange.PAST_TWO_DAYS,
  TimeRange.PAST_ONE_WEEK,
  TimeRange.PAST_TWO_WEEKS,
  TimeRange.PAST_ONE_MONTH,
  TimeRange.PAST_THREE_MONTHS,
];

/*
 * How far inside a preset the oldest exception must sit. A preset follows
 * now, so one picked with the oldest exception at its very edge would drop
 * it a moment later, as the list reads.
 */
export const COVERING_TIME_RANGE_SLACK_IN_MINUTES: number = 60;

// What the list opens on when it matches nothing at all: its own default.
export const DEFAULT_EXCEPTIONS_TIME_RANGE: RangeStartAndEndDateTime = {
  range: TimeRange.PAST_ONE_DAY,
};

/*
 * The shortest window that holds an exception last seen at
 * `oldestLastSeenAt`, as of `now`. Null (nothing matches) is the list's
 * default.
 */
export function getCoveringTimeRange(data: {
  oldestLastSeenAt: Date | null;
  now: Date;
}): RangeStartAndEndDateTime {
  if (!data.oldestLastSeenAt) {
    return { ...DEFAULT_EXCEPTIONS_TIME_RANGE };
  }

  const mustReach: Date = OneUptimeDate.addRemoveMinutes(
    data.oldestLastSeenAt,
    -COVERING_TIME_RANGE_SLACK_IN_MINUTES,
  );

  for (const preset of COVERING_TIME_RANGE_PRESETS) {
    const window: InBetween<Date> =
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(
        { range: preset },
        data.now,
      );

    if (window.startValue.getTime() <= mustReach.getTime()) {
      return { range: preset };
    }
  }

  /*
   * Older than the longest preset: from the start of that minute to now. A
   * Custom range keeps its end, as every Custom range does; the picker says
   * so, and a preset is one click away.
   */
  const start: Date = OneUptimeDate.getStartOfMinute(data.oldestLastSeenAt);
  const end: Date = data.now.getTime() > start.getTime() ? data.now : start;

  return {
    range: TimeRange.CUSTOM,
    startAndEndDate: new InBetween<Date>(start, end),
  };
}

/*
 * A list query without its time window: the `lastSeenAt` clause the window
 * adds, and the fingerprints an instance scope resolved inside the window.
 */
export function getWindowlessExceptionsQuery(
  query: Query<TelemetryException>,
): Query<TelemetryException> {
  const windowless: Record<string, unknown> = {
    ...(query as Record<string, unknown>),
  };

  delete windowless["lastSeenAt"];
  delete windowless["fingerprint"];

  return windowless as Query<TelemetryException>;
}

/*
 * When the oldest exception the query matches, at any time, was last seen.
 * Null when it matches none. One row, the oldest first.
 */
export async function readOldestLastSeenAt(
  query: Query<TelemetryException>,
): Promise<Date | null> {
  const result: ListResult<TelemetryException> =
    await ModelAPI.getList<TelemetryException>({
      modelType: TelemetryException,
      query: getWindowlessExceptionsQuery(query),
      limit: 1,
      skip: 0,
      select: {
        _id: true,
        lastSeenAt: true,
      },
      sort: {
        lastSeenAt: SortOrder.Ascending,
      },
    });

  const lastSeenAt: Date | string | undefined = result.data[0]?.lastSeenAt as
    | Date
    | string
    | undefined;

  if (!lastSeenAt) {
    return null;
  }

  const date: Date = OneUptimeDate.fromString(lastSeenAt);

  return isNaN(date.getTime()) ? null : date;
}

/*
 * Whether a list's address asks for a window covering every exception it
 * matches.
 */
export function asksForCoveringTimeRange(rangeParam: string | null): boolean {
  return rangeParam === COVERING_TIME_RANGE_PARAM_VALUE;
}

/*
 * What a link from an unresolved-exceptions count adds to the list's
 * address: a window covering every one of them, and every class of them -
 * the counts leave no user error out, while the list's own default lens
 * (Issues) does.
 */
export function getUnresolvedExceptionsListQuery(): Dictionary<string> {
  return {
    range: COVERING_TIME_RANGE_PARAM_VALUE,
    class: "all",
  };
}

// Where an unresolved-exceptions count opens: every exception it counted.
export function getUnresolvedExceptionsListRoute(): Route {
  return RouteUtil.populateRouteParams(
    RouteMap[PageMap.EXCEPTIONS_UNRESOLVED] as Route,
  ).addQueryParams(getUnresolvedExceptionsListQuery());
}
