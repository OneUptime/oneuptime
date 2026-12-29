import CalendarEvent from "Common/Types/Calendar/CalendarEvent";
import OneUptimeDate from "Common/Types/Date";
import EventInterval from "Common/Types/Events/EventInterval";
import Recurring from "Common/Types/Events/Recurring";
import { HolidayDates } from "Common/Types/OnCallDutyPolicy/HolidayCalendar";
import { LayerProps } from "Common/Types/OnCallDutyPolicy/Layer";
import ScheduleResolution from "Common/Types/OnCallDutyPolicy/ScheduleResolution";
import {
  UserOverrideContext,
  UserOverrideRecord,
} from "Common/Types/OnCallDutyPolicy/UserOverrideUtil";
import OnCallDutyPolicyScheduleLayer from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import User from "Common/Models/DatabaseModels/User";

/*
 * Client-side glue that turns the stored layer models into the concrete
 * CalendarEvents the summaries read, using the SAME resolution the calendar
 * preview and the server use (ScheduleResolution: the rotation, the people
 * who are away skipped in it, then named covers). Keeping this in one place
 * means the textual rotation summary can never drift from the calendar it
 * sits next to.
 */

export interface LayerPreviewResult {
  events: Array<CalendarEvent>;
  now: Date;
  windowStart: Date;
  windowEnd: Date;
}

/*
 * Advance (or, with a negative count, rewind) a date by `count` rotation periods
 * of the given recurrence. A period is intervalCount units of intervalType, so
 * "every 2 days" advances 2 days per period. This lets the preview window scale
 * to the rotation cadence: an hourly rotation only needs a few hours of window,
 * a monthly rotation needs months.
 */
const addRotationPeriods: (
  date: Date,
  rotation: Recurring,
  count: number,
) => Date = (date: Date, rotation: Recurring, count: number): Date => {
  const rawInterval: number = rotation.intervalCount?.toNumber
    ? rotation.intervalCount.toNumber()
    : 1;
  const interval: number =
    Number.isFinite(rawInterval) && rawInterval >= 1
      ? Math.floor(rawInterval)
      : 1;
  const units: number = interval * count;

  switch (rotation.intervalType) {
    case EventInterval.Hour:
      return OneUptimeDate.addRemoveHours(date, units);
    case EventInterval.Day:
      return OneUptimeDate.addRemoveDays(date, units);
    case EventInterval.Week:
      return OneUptimeDate.addRemoveWeeks(date, units);
    case EventInterval.Month:
      return OneUptimeDate.addRemoveMonths(date, units);
    case EventInterval.Year:
      return OneUptimeDate.addRemoveYears(date, units);
    default:
      return OneUptimeDate.addRemoveDays(date, units);
  }
};

// A layer's stored moment as a Date, or null when it has none it can read.
const toDate: (value: Date | string | undefined | null) => Date | null = (
  value: Date | string | undefined | null,
): Date | null => {
  if (!value) {
    return null;
  }

  try {
    const date: Date = OneUptimeDate.fromString(value);
    return Number.isNaN(date.getTime()) ? null : date;
  } catch {
    return null;
  }
};

const toLayerUsers: (
  users: Array<OnCallDutyPolicyScheduleLayerUser>,
) => Array<User> = (
  users: Array<OnCallDutyPolicyScheduleLayerUser>,
): Array<User> => {
  return users
    .map((layerUser: OnCallDutyPolicyScheduleLayerUser) => {
      return layerUser.user;
    })
    .filter((user: User | undefined): user is User => {
      return Boolean(user);
    });
};

export interface LayerPreviewParams {
  layer: OnCallDutyPolicyScheduleLayer;
  users: Array<OnCallDutyPolicyScheduleLayerUser>;
  // The zone the schedule pages in (getPagedTimezone).
  timezone: string;
  numberOfShifts?: number | undefined;
  /*
   * User overrides in force for the schedule this layer belongs to, already
   * scoped by the caller (see ../ScheduleOverrides). Applied to the layer's
   * rotation so the card's "on call now" line and the shift table name whoever
   * is ACTUALLY covering, not merely whoever the rotation assigned.
   *
   * A layer preview that skipped this claimed the originally-scheduled user was
   * "on call now" for the whole override window, while the calendar on the same
   * page — and the page that actually rings a phone — said otherwise.
   * https://github.com/OneUptime/oneuptime/issues/3411
   */
  overrides?: Array<UserOverrideRecord> | undefined;
  /*
   * The schedule and the policy whose own overrides apply. Without it, the
   * resolution honours global overrides only, so passing `overrides` alone is
   * not enough.
   */
  overrideContext?: UserOverrideContext | undefined;
  /*
   * The holidays the layer is off on, those of its holiday calendar (#12639):
   * on them nobody in it is on call, as the server pages it.
   */
  holidays?: Array<HolidayDates> | undefined;
}

/*
 * Compute the rotation events for a single layer over a window sized to show the
 * current turn plus roughly `numberOfShifts` upcoming turns. The window starts a
 * couple of rotation periods in the past - or at the layer's start, during a
 * first turn longer than that - so the CURRENT turn is captured with its true
 * (un-clamped) start rather than starting at "now" or at the window's edge.
 */
export const getLayerPreviewEvents: (
  params: LayerPreviewParams,
) => LayerPreviewResult = (params: LayerPreviewParams): LayerPreviewResult => {
  const now: Date = OneUptimeDate.getCurrentDate();
  const numberOfShifts: number = params.numberOfShifts || 6;

  /*
   * Used only to size the preview window to the rotation cadence. Guard against
   * a missing or non-canonical rotation so a bad value degrades to a sensible
   * default window instead of throwing during render — the events themselves are
   * still expanded from the layer's real rotation by LayerUtil below.
   */
  let rotation: Recurring;
  try {
    rotation =
      params.layer.rotation instanceof Recurring
        ? params.layer.rotation
        : Recurring.fromJSON(params.layer.rotation as never);
  } catch {
    rotation = Recurring.getDefault();
  }

  /*
   * A little history so the in-progress turn shows its real start; a little
   * extra future (numberOfShifts + 2) so the requested count survives any
   * fully-restricted periods that produce no coverage.
   *
   * The window is ALSO floored to a minimum span (2 days back, 14 days forward)
   * so a fine rotation combined with a coarser restriction still shows upcoming
   * coverage during off-hours. Without the floor, an hourly rotation with a
   * daily 9-5 restriction would size the forward window to ~8 hours; asked at
   * 18:00, that whole window is off-hours and the preview would wrongly show
   * "no upcoming shifts" even though coverage resumes at 09:00 tomorrow.
   * OneUptime restrictions are at most weekly, so a 14-day floor always spans
   * the largest possible off-hours gap.
   */
  const cadenceStart: Date = addRotationPeriods(now, rotation, -2);
  const cadenceEnd: Date = addRotationPeriods(
    now,
    rotation,
    numberOfShifts + 2,
  );
  const minStart: Date = OneUptimeDate.addRemoveDays(now, -2);
  const minEnd: Date = OneUptimeDate.addRemoveDays(now, 14);

  let windowStart: Date = OneUptimeDate.isBefore(cadenceStart, minStart)
    ? cadenceStart
    : minStart;

  /*
   * The turn in progress, whole (#7720). After the first hand-off a turn
   * lasts one rotation, so the two rotations back always hold its start.
   * The first turn runs from the layer's start to its first hand-off,
   * however long that is - a daily layer whose first hand-off is a week
   * after its start has a week-long first turn - and the engine starts the
   * first event at the later of the window's start and the layer's. So
   * while that turn is still on, the window starts with the layer: cut at
   * the window's edge, the card showed the turn starting at a moment that
   * was never a hand-off, the minute and second the page was opened at,
   * two days back.
   */
  const firstTurnStart: Date | null = toDate(params.layer.startsAt);
  const firstHandOff: Date | null = toDate(params.layer.handOffTime);

  if (
    firstTurnStart &&
    firstHandOff &&
    OneUptimeDate.isBefore(now, firstHandOff) &&
    OneUptimeDate.isBefore(firstTurnStart, windowStart)
  ) {
    windowStart = firstTurnStart;
  }
  const windowEnd: Date = OneUptimeDate.isAfter(cadenceEnd, minEnd)
    ? cadenceEnd
    : minEnd;

  const layerUsers: Array<User> = toLayerUsers(params.users);

  if (layerUsers.length === 0 || !params.layer.startsAt) {
    return { events: [], now, windowStart, windowEnd };
  }

  const layerProps: LayerProps = {
    users: layerUsers,
    startDateTimeOfLayer: params.layer.startsAt,
    handOffTime: params.layer.handOffTime!,
    rotation: params.layer.rotation!,
    restrictionTimes: params.layer.restrictionTimes!,
    timezone: params.timezone,
    holidays: params.holidays,
  };

  /*
   * The layer on its own: somebody away with nobody named to cover is skipped
   * within THIS layer's turn order, and when everybody in it is away it shows
   * nobody - the layers below it are not this card's to show.
   */
  const events: Array<CalendarEvent> = ScheduleResolution.resolve({
    layers: [layerProps],
    calendarStartDate: windowStart,
    calendarEndDate: windowEnd,
    overrides: params.overrides,
    ...params.overrideContext,
  }).events;

  return { events, now, windowStart, windowEnd };
};
