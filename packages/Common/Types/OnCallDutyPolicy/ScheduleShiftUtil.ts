import CalendarEvent from "../Calendar/CalendarEvent";
import OneUptimeDate from "../Date";
import { ROTATION_PERIOD_START_KEY } from "./Layer";
import ScheduleOnCallHours, {
  ON_CALL_HOURS_LOOKAHEAD_DAYS,
  OnCallHoursWindow,
} from "./ScheduleOnCallHours";
import ShiftSeamUtil from "./ShiftSeamUtil";
import UserOverrideUtil, { OverrideEventMeta } from "./UserOverrideUtil";

/*
 * Turns the low-level calendar events produced by LayerUtil into the
 * human-readable "shifts" the on-call schedule summaries render — e.g.
 * "Alice is on call from Mon 9:00 AM to Tue 9:00 AM".
 *
 * LayerUtil emits one CalendarEvent per contiguous coverage segment. A single
 * rotation turn can therefore be split into several events (a daily 9-5
 * restriction produces one event per day), and the merged multi-layer schedule
 * interleaves events from different users/layers. These helpers collapse those
 * raw segments back into the shifts a human thinks in, and surface the gaps
 * where nobody is on call.
 *
 * Everything here is pure and timezone-agnostic: it operates on the absolute
 * instants already resolved by LayerUtil (which itself resolves restriction
 * wall-clock windows in the schedule's timezone). Rendering code decides which
 * timezone to display those instants in.
 */

/*
 * The identity of the on-call person for an event. LayerUtil stores the user id
 * in CalendarEvent.title before the UI relabels it, so callers pass the events
 * straight through from getEvents/getMultiLayerEvents.
 */
export interface OnCallShift {
  userId: string;
  start: Date;
  end: Date;
  /*
   * Total ACTIVE on-call seconds inside this shift, i.e. the sum of the covered
   * segments' durations. For a contiguous shift this equals end - start. For a
   * turn merged across off-hours (mergeAcrossGaps), it is the real time on call,
   * which is smaller than the wall-clock span — so the summary can show honest
   * coverage ("40h across the week") instead of the misleading span ("4d 8h").
   */
  coverageSeconds: number;
  /*
   * Metadata carried over from the FIRST raw segment folded into this shift:
   * the override that produced it (UserOverrideUtil stamps it on the event)
   * and the layer it came from (LayerUtil stamps layerId/layerName when the
   * caller identified the layer). Only present when the segment carried them.
   *
   * With the default grouping (by user id) a shift can span segments from
   * several layers or override windows, so these describe the first segment
   * only. Callers that need them to hold for the WHOLE shift pass a groupKey
   * that includes them (see groupKeyByUserOverrideAndLayer), which is what the
   * on-call calendar feed does.
   */
  override?: OverrideEventMeta;
  layerId?: string;
  layerName?: string;
}

/*
 * Decides which raw segments may be folded into the same shift. Two adjacent
 * segments are merged only when their keys are equal (and they touch, or the
 * caller asked to merge across gaps).
 */
export type ShiftGroupKeyFunction = (event: CalendarEvent) => string;

export interface GroupEventsIntoShiftsOptions {
  mergeAcrossGaps?: boolean | undefined;
  /*
   * With mergeAcrossGaps: bridge a gap only between two segments of the SAME
   * rotation turn (the period LayerUtil stamps, ROTATION_PERIOD_START_KEY).
   * Off-hours inside one turn are what mergeAcrossGaps is for; a gap between
   * two different turns of one person is not off-hours - it is the turns of
   * everybody in between gone, because they were all away and the skip pass
   * had nobody to hand them to (UserOverrideUtil.applySkipsToLayerEvents).
   * Touching segments still merge as they always did, and segments that do
   * not carry a period (hand-built events) bridge gaps as before.
   */
  bridgeGapsWithinTurnOnly?: boolean | undefined;
  /*
   * Defaults to the on-call user id (event.title), which is what every
   * schedule summary in the dashboard wants: "Alice, Mon 09:00 -> Fri 17:00"
   * regardless of which layer or override put her there.
   */
  groupKey?: ShiftGroupKeyFunction | undefined;
}

// A shift with the group key its segments were folded by.
export interface KeyedOnCallShift {
  shift: OnCallShift;
  key: string;
}

/*
 * A shift as the schedule timeline shows it (getTimelineShifts), with the
 * rotation turn it is part of: the person, the override when one put them
 * there, the layer and the rotation period (groupKeyByUserOverrideAndLayer).
 * Two shifts of one turn are one person's windows of active hours in it.
 */
export interface TimelineShift extends OnCallShift {
  turnKey: string;
}

export interface CoverageGap {
  start: Date;
  end: Date;
}

export interface CurrentAndNextShift {
  current: OnCallShift | null;
  next: OnCallShift | null;
}

/*
 * Why a schedule currently has (or does not have) somebody on call. The four
 * states are mutually exclusive and ordered by how early the misconfiguration
 * happens, so a caller can render the most specific remedy it knows about:
 *
 * - NoLayers      the schedule has no layers at all -> "add a layer"
 * - NoUsers       layers exist but nobody is assigned to any of them, so the
 *                 engine emits zero events and NOBODY is ever on call. This is
 *                 a permanent 100% gap, not an off-hours one, and it needs its
 *                 own remedy ("assign users") — telling someone to widen their
 *                 active hours here would be wrong.
 * - UncoveredNow  users are assigned and shifts exist, but none covers `now`
 * - Covered       somebody is on call at this instant
 */
export enum ScheduleCoverageStatus {
  NoLayers = "NoLayers",
  NoUsers = "NoUsers",
  UncoveredNow = "UncoveredNow",
  /*
   * Nobody is on call now, and nobody is meant to be: the schedule covers
   * only its layers' active hours, now is outside them, and they begin
   * again within the days paging looks ahead (#12654). No gap: a page now
   * waits until the hours begin.
   */
  OffHours = "OffHours",
  Covered = "Covered",
}

export interface ScheduleCoverageState {
  status: ScheduleCoverageStatus;
  current: OnCallShift | null;
  next: OnCallShift | null;
  /*
   * Where nobody is on call inside [now, windowEnd] - inside the schedule's
   * on-call hours only, for one that covers only its layers' active hours.
   */
  gaps: Array<CoverageGap>;
  // Total uncovered seconds of those gaps.
  uncoveredSeconds: number;
  /*
   * Fraction of the time somebody is meant to be on call in [now,
   * windowEnd] that somebody is, 0..1: all of the window around the clock,
   * the on-call hours in it otherwise. 0 for both NoLayers and NoUsers; 1
   * for a schedule with no gaps at all.
   */
  coverageRatio: number;
  /*
   * Whether the gaps and the ratio were read against the schedule's on-call
   * hours (it covers only its layers' active hours, #12654) rather than
   * around the clock.
   */
  isReadAgainstOnCallHours?: boolean | undefined;
  // OffHours: when the on-call hours begin again. Null otherwise.
  onCallHoursBeginAt?: Date | null | undefined;
}

/*
 * Two coverage segments belong to the same continuous shift when the hole
 * between them is at or below this threshold. LayerUtil starts each following
 * segment exactly one second after the previous one ends (Layer.ts advances
 * with addRemoveSeconds(end, 1)) and the multi-layer priority merge leaves
 * seams of the same ±1s magnitude, so a few seconds of slack is all that is
 * needed to absorb the engine's own artifacts.
 *
 * This used to be 90 seconds, which silently swallowed genuine sub-minute
 * coverage holes — a schedule whose layers were misaligned by a minute
 * reported full coverage. Anything above the engine artifact is a real hole and
 * is now reported; callers that consider very short holes to be display noise
 * filter them at the render layer (see getCoverageGaps' minimumGapSeconds).
 */
const CONTIGUITY_TOLERANCE_SECONDS: number = 5;

export default class ScheduleShiftUtil {
  /*
   * Collapse raw coverage events into shifts.
   *
   * - mergeAcrossGaps = false (default): only merges segments that actually
   *   touch, so genuine off-hours gaps remain visible. This is what the "final
   *   schedule" summary uses so it can honestly show when nobody is on call.
   * - mergeAcrossGaps = true: merges every consecutive run of the same user
   *   into a single turn, absorbing the within-turn off-hours gaps. This is what
   *   the per-layer rotation summary uses so "Alice: Mon -> Fri" reads as one
   *   rotation turn instead of five separate day rows. The turn's coverageSeconds
   *   still reflects only the real active on-call time (e.g. 5x8h, not the full
   *   Mon->Fri wall-clock span), and the summary shows the layer's active-hours
   *   window as context.
   */
  public static groupEventsIntoShifts(
    events: Array<CalendarEvent>,
    options?: GroupEventsIntoShiftsOptions | undefined,
  ): Array<OnCallShift> {
    return ScheduleShiftUtil.groupEventsIntoKeyedShifts(events, options).map(
      (keyed: KeyedOnCallShift): OnCallShift => {
        return keyed.shift;
      },
    );
  }

  /*
   * THE SHIFTS THE SCHEDULE TIMELINE SHOWS - AND THE ROSTER STATES (#11268).
   *
   * The engine hands out coverage as segments that are not the shifts a
   * person is on call for: an overnight window of active hours (17:00 to
   * 07:00) comes out as two segments, split at midnight, and every boundary
   * carries a one-second seam. The schedule timeline, the calendar feeds,
   * /my-shifts and the shift reminders read them as shifts this one way
   * (OnCallShiftMaterializer):
   *
   *   1. the segments of one person, in one layer and one rotation turn - or
   *      one override - that touch are one shift (groupKeyByUserOverrideAnd
   *      Layer, with no gap bridged), so a restricted layer is one shift per
   *      window of its active hours, and a hand-off is a boundary;
   *   2. the engine's seams are closed, on the minute (ShiftSeamUtil).
   *
   * The roster - who is on call, since and until when, and who is next, as
   * the hand-off emails, the mobile app, Slack and Microsoft Teams and the
   * schedules list state them - is read from the same shifts
   * (ScheduleRoster), so it can never say a shift ends at 11:59 PM that the
   * timeline shows ending at 07:00 the next morning.
   *
   * Each shift keeps its group key as turnKey: what the roster tells a turn
   * of active hours apart by.
   */
  public static getTimelineShifts(
    segments: Array<CalendarEvent>,
  ): Array<TimelineShift> {
    const keyed: Array<KeyedOnCallShift> =
      ScheduleShiftUtil.groupEventsIntoKeyedShifts(segments, {
        mergeAcrossGaps: false,
        groupKey: ScheduleShiftUtil.groupKeyByUserOverrideAndLayer,
      });

    /*
     * Seam normalisation widens a shift by the engine's one-second seams;
     * with mergeAcrossGaps = false every shift is one contiguous block, so
     * its honest active time is exactly its span. Recompute rather than
     * carry the pre-normalisation sum, which would read 28799 for an 8-hour
     * block.
     */
    return ShiftSeamUtil.normalizeSeams(
      keyed.map((entry: KeyedOnCallShift): TimelineShift => {
        return { ...entry.shift, turnKey: entry.key };
      }),
    )
      .filter((shift: TimelineShift) => {
        return shift.end.getTime() > shift.start.getTime();
      })
      .map((shift: TimelineShift): TimelineShift => {
        return {
          ...shift,
          coverageSeconds: Math.round(
            (shift.end.getTime() - shift.start.getTime()) / 1000,
          ),
        };
      });
  }

  /*
   * groupEventsIntoShifts, with each shift's group key beside it: the key
   * of the segments folded into it (they all share it, or they would not
   * have been folded).
   */
  public static groupEventsIntoKeyedShifts(
    events: Array<CalendarEvent>,
    options?: GroupEventsIntoShiftsOptions | undefined,
  ): Array<KeyedOnCallShift> {
    if (!events || events.length === 0) {
      return [];
    }

    const mergeAcrossGaps: boolean = Boolean(options?.mergeAcrossGaps);
    const groupKey: ShiftGroupKeyFunction =
      options?.groupKey ?? ScheduleShiftUtil.defaultGroupKey;

    // Work on a copy sorted by start time; never mutate the caller's array.
    const sorted: Array<CalendarEvent> = [...events]
      .filter((event: CalendarEvent) => {
        return (
          Boolean(event.title) && Boolean(event.start) && Boolean(event.end)
        );
      })
      .sort((a: CalendarEvent, b: CalendarEvent) => {
        if (OneUptimeDate.isBefore(a.start, b.start)) {
          return -1;
        }
        if (OneUptimeDate.isAfter(a.start, b.start)) {
          return 1;
        }
        return 0;
      });

    const bridgeGapsWithinTurnOnly: boolean = Boolean(
      options?.bridgeGapsWithinTurnOnly,
    );

    const shifts: Array<KeyedOnCallShift> = [];
    let lastKey: string | null = null;
    // The rotation turn of the last segment folded in (see the option above).
    let lastPeriod: number | undefined = undefined;

    for (const event of sorted) {
      const userId: string = event.title;
      const key: string = groupKey(event);
      const eventSeconds: number = OneUptimeDate.getDifferenceInSeconds(
        event.end,
        event.start,
      );
      const last: OnCallShift | undefined = shifts[shifts.length - 1]?.shift;

      const sameUser: boolean = Boolean(last) && lastKey === key;

      const isContiguous: boolean =
        Boolean(last) &&
        OneUptimeDate.getDifferenceInSeconds(last!.end, event.start) <=
          CONTIGUITY_TOLERANCE_SECONDS &&
        OneUptimeDate.isOnOrBefore(last!.end, event.end);

      /*
       * Extend the previous shift when it belongs to the same user AND either we
       * are merging whole turns, or the two segments physically touch. Only
       * extend the end forward — never pull it backwards — so overlapping
       * segments (possible after the multi-layer priority merge) can't shrink a
       * shift. Accumulate each merged segment's own duration into coverageSeconds
       * so a turn merged across off-hours reports its real active time on call.
       */
      const period: number | undefined = bridgeGapsWithinTurnOnly
        ? ScheduleShiftUtil.getEventRotationPeriodStart(event)
        : undefined;

      const mayBridgeGap: boolean =
        mergeAcrossGaps &&
        (!bridgeGapsWithinTurnOnly ||
          period === undefined ||
          lastPeriod === undefined ||
          period === lastPeriod);

      if (last && sameUser && (mayBridgeGap || isContiguous)) {
        if (OneUptimeDate.isAfter(event.end, last.end)) {
          last.end = event.end;
        }
        last.coverageSeconds += eventSeconds;
        lastPeriod = period;
        continue;
      }

      const shift: OnCallShift = {
        userId,
        start: event.start,
        end: event.end,
        coverageSeconds: eventSeconds,
      };

      /*
       * Only add the metadata keys when the segment carries them, so callers
       * that never stamp them (every dashboard summary) get the exact shift
       * objects they always did.
       */
      const override: OverrideEventMeta | null =
        UserOverrideUtil.getOverrideMeta(event);
      if (override) {
        shift.override = override;
      }

      const layerId: string | undefined =
        ScheduleShiftUtil.getEventLayerId(event);
      if (layerId !== undefined) {
        shift.layerId = layerId;
      }

      const layerName: string | undefined =
        ScheduleShiftUtil.getEventLayerName(event);
      if (layerName !== undefined) {
        shift.layerName = layerName;
      }

      shifts.push({ shift: shift, key: key });
      lastKey = key;
      lastPeriod = period;
    }

    return shifts;
  }

  // The default grouping: one shift per run of the same on-call user.
  public static defaultGroupKey(event: CalendarEvent): string {
    return event.title;
  }

  /*
   * Grouping that keeps a shift inside ONE override window: the on-call user
   * id, plus the override identity when the segment came from an override.
   *
   * This is what every surface that LABELS a shift as covered-by-override must
   * group with. The default key is the user id alone, so a substitute who is
   * ALSO on the roster has their own rostered segment and the segment they are
   * covering folded into a single shift — and since a shift only inherits
   * metadata from its FIRST segment, the merged shift would carry either a
   * stale override or none at all. Either way the screen names the right person
   * for the wrong reason: "Bob until 9pm", with nothing saying that half of that
   * stretch is Bob covering for Alice.
   *
   * Unlike groupKeyByUserOverrideAndLayer this deliberately ignores the layer
   * and the rotation period, so an ordinary hand-over inside one person's turn
   * still reads as one shift. The only boundary it adds is the one the reader
   * can see a reason for.
   */
  public static groupKeyByUserAndOverride(event: CalendarEvent): string {
    const override: OverrideEventMeta | null =
      UserOverrideUtil.getOverrideMeta(event);

    if (!override) {
      return event.title;
    }

    return `${event.title}|${override.originalUserId}@${override.overrideStartsAt.getTime()}-${override.overrideEndsAt.getTime()}`;
  }

  /*
   * Grouping that keeps a shift inside ONE layer, ONE override window and ONE
   * rotation period: the user id, plus the override identity (original user +
   * window) when the segment was produced by an override, plus the layer id
   * when known, plus the rotation period the engine stamped on the event. This
   * is the key the on-call calendar feed groups with, so an override split
   * yields A / B / A as three events and a layer handover is visible as a
   * boundary instead of being folded into a single shift.
   *
   * The rotation period matters because two consecutive turns held by the SAME
   * user (a single-user layer, or [A, A, B]) are contiguous across the engine's
   * 1 s seam and would otherwise fold into one block whose start and end are
   * decided by how far the expansion window reached — the block would slide
   * forward every time the feed window did, changing the event's UID and
   * DTSTART for every subscriber. Override segments deliberately ignore the
   * period: an override that spans a rotation boundary is ONE stretch of cover
   * and stays one event.
   */
  public static groupKeyByUserOverrideAndLayer(event: CalendarEvent): string {
    const override: OverrideEventMeta | null =
      UserOverrideUtil.getOverrideMeta(event);

    const overridePart: string = override
      ? `${override.originalUserId}@${override.overrideStartsAt.getTime()}-${override.overrideEndsAt.getTime()}`
      : "";

    const periodStart: number | undefined = override
      ? undefined
      : ScheduleShiftUtil.getEventRotationPeriodStart(event);

    const periodPart: string =
      periodStart === undefined ? "" : periodStart.toString();

    return `${event.title}|${overridePart}|${ScheduleShiftUtil.getEventLayerId(event) ?? ""}|${periodPart}`;
  }

  /*
   * LayerUtil stamps layerId/layerName onto merged events (see
   * PriorityCalendarEvents). CalendarEvent is a JSONObject, so the keys are
   * read through the index signature and type-checked here.
   */
  public static getEventLayerId(event: CalendarEvent): string | undefined {
    const value: unknown = (event as unknown as Record<string, unknown>)[
      "layerId"
    ];
    return typeof value === "string" ? value : undefined;
  }

  public static getEventLayerName(event: CalendarEvent): string | undefined {
    const value: unknown = (event as unknown as Record<string, unknown>)[
      "layerName"
    ];
    return typeof value === "string" ? value : undefined;
  }

  /*
   * Epoch milliseconds of the rotation period an engine event belongs to (see
   * ROTATION_PERIOD_START_KEY in Layer.ts). Undefined for hand-built events and
   * for anything that did not come out of LayerUtil — those simply group as
   * they always did. Dates and ISO strings are accepted so a JSON round trip
   * does not silently drop the period.
   */
  public static getEventRotationPeriodStart(
    event: CalendarEvent,
  ): number | undefined {
    const value: unknown = (event as unknown as Record<string, unknown>)[
      ROTATION_PERIOD_START_KEY
    ];

    if (typeof value === "number") {
      return Number.isFinite(value) ? value : undefined;
    }

    if (value instanceof Date) {
      const time: number = value.getTime();
      return Number.isNaN(time) ? undefined : time;
    }

    if (typeof value === "string") {
      const parsed: number = Date.parse(value);
      return Number.isNaN(parsed) ? undefined : parsed;
    }

    return undefined;
  }

  /*
   * The shift that contains `now` (the person on call right now) and the first
   * shift that starts after `now` (up next). Either can be null: `current` is
   * null when nobody is on call at this instant (a coverage gap), and `next` is
   * null when the computed window does not reach far enough to include another
   * shift.
   */
  public static getCurrentAndNextShift(
    shifts: Array<OnCallShift>,
    now: Date,
  ): CurrentAndNextShift {
    let current: OnCallShift | null = null;
    let next: OnCallShift | null = null;

    for (const shift of shifts) {
      const hasStarted: boolean = OneUptimeDate.isOnOrBefore(shift.start, now);
      const hasNotEnded: boolean = OneUptimeDate.isAfter(shift.end, now);

      if (hasStarted && hasNotEnded) {
        current = shift;
        continue;
      }

      if (OneUptimeDate.isAfter(shift.start, now)) {
        if (!next || OneUptimeDate.isBefore(shift.start, next.start)) {
          next = shift;
        }
      }
    }

    return { current, next };
  }

  /*
   * Periods inside [windowStart, windowEnd] during which no shift provides
   * coverage. Includes a leading gap (from windowStart until the first shift
   * begins) and gaps between consecutive shifts. Trailing time after the last
   * shift is intentionally NOT reported as a gap: the summary window is finite,
   * so "nothing scheduled past the window" is an artifact of the window, not a
   * real coverage hole.
   *
   * `shifts` are assumed sorted by start (as returned by groupEventsIntoShifts).
   */
  public static getCoverageGaps(
    shifts: Array<OnCallShift>,
    windowStart: Date,
    windowEnd: Date,
    options?: { minimumGapSeconds?: number | undefined } | undefined,
  ): Array<CoverageGap> {
    const gaps: Array<CoverageGap> = [];

    if (OneUptimeDate.isOnOrAfter(windowStart, windowEnd)) {
      return gaps;
    }

    /*
     * A hole only "counts" as a gap when it is longer than the threshold, so
     * the one-second boundaries LayerUtil leaves between segments never show up
     * as spurious coverage holes. Callers that treat short holes as display
     * noise (rather than as a misconfiguration worth reporting) raise
     * minimumGapSeconds instead of relying on the detector to hide them.
     */
    const minimumGapSeconds: number =
      options?.minimumGapSeconds === undefined
        ? CONTIGUITY_TOLERANCE_SECONDS
        : options.minimumGapSeconds;

    const isRealGap: (start: Date, end: Date) => boolean = (
      start: Date,
      end: Date,
    ): boolean => {
      return (
        OneUptimeDate.isAfter(end, start) &&
        OneUptimeDate.getDifferenceInSeconds(end, start) > minimumGapSeconds
      );
    };

    if (shifts.length === 0) {
      if (isRealGap(windowStart, windowEnd)) {
        gaps.push({ start: windowStart, end: windowEnd });
      }
      return gaps;
    }

    // Leading gap: nobody on call from the window start until the first shift.
    const firstShift: OnCallShift = shifts[0]!;
    if (
      OneUptimeDate.isAfter(firstShift.start, windowStart) &&
      isRealGap(windowStart, firstShift.start)
    ) {
      gaps.push({ start: windowStart, end: firstShift.start });
    }

    /*
     * `coveredUntil` tracks the furthest point covered so far. Shifts can
     * overlap (multi-layer merges), so we advance it monotonically and only
     * record a gap when the next shift starts strictly after it.
     */
    let coveredUntil: Date = firstShift.end;

    for (let i: number = 1; i < shifts.length; i++) {
      const shift: OnCallShift = shifts[i]!;

      if (
        OneUptimeDate.isAfter(shift.start, coveredUntil) &&
        isRealGap(coveredUntil, shift.start)
      ) {
        gaps.push({ start: coveredUntil, end: shift.start });
      }

      if (OneUptimeDate.isAfter(shift.end, coveredUntil)) {
        coveredUntil = shift.end;
      }
    }

    return gaps;
  }

  /*
   * The single source of truth for "does this schedule have anybody on call,
   * and if not, why not". Every surface that renders coverage derives its state
   * from here rather than inventing its own condition.
   *
   * This exists because the UI used to gate its gap warnings on
   * `assignedUserCount > 0` — a condition that is exactly INVERTED, since zero
   * assigned users IS the total-gap state. The one screen that would have said
   * "nobody is on call" was therefore the one screen that never rendered.
   * Returning an explicit status makes that class of mistake impossible: a
   * caller must handle NoUsers, it cannot accidentally fall into "covered".
   */
  public static getCoverageState(data: {
    layerCount: number;
    assignedUserCount: number;
    shifts: Array<OnCallShift>;
    now: Date;
    windowEnd: Date;
    minimumGapSeconds?: number | undefined;
    /*
     * The schedule's on-call hours (ScheduleOnCallHours.getWindowsOfSchedule)
     * when it covers only its layers' active hours (#12654), read from `now`
     * at least as far as the window ends - further, to say when the hours
     * begin again past it. Only a gap inside them counts, and a moment with
     * nobody on call outside them is off hours, not a gap. Null or absent:
     * the schedule covers around the clock.
     */
    onCallHours?: Array<OnCallHoursWindow> | null | undefined;
  }): ScheduleCoverageState {
    const { current, next }: CurrentAndNextShift = this.getCurrentAndNextShift(
      data.shifts,
      data.now,
    );

    const minimumGapSeconds: number =
      data.minimumGapSeconds === undefined
        ? CONTIGUITY_TOLERANCE_SECONDS
        : data.minimumGapSeconds;

    const onCallHours: Array<OnCallHoursWindow> | null = data.onCallHours
      ? ScheduleOnCallHours.join(data.onCallHours)
      : null;

    /*
     * Around the clock, every hole between shifts is a gap. Read against
     * the on-call hours, only the part of a hole inside them is - and a part
     * no longer than the holes never counted (the second a turn starts after
     * the hours do) is not.
     */
    const gaps: Array<CoverageGap> = onCallHours
      ? ScheduleOnCallHours.clip(
          this.getCoverageGaps(data.shifts, data.now, data.windowEnd, {
            minimumGapSeconds: 0,
          }),
          onCallHours,
        ).filter((gap: CoverageGap): boolean => {
          return (
            OneUptimeDate.getDifferenceInSeconds(gap.end, gap.start) >
            minimumGapSeconds
          );
        })
      : this.getCoverageGaps(data.shifts, data.now, data.windowEnd, {
          minimumGapSeconds: data.minimumGapSeconds,
        });

    const uncoveredSeconds: number = gaps.reduce(
      (total: number, gap: CoverageGap) => {
        return total + OneUptimeDate.getDifferenceInSeconds(gap.end, gap.start);
      },
      0,
    );

    let status: ScheduleCoverageStatus = ScheduleCoverageStatus.Covered;
    let onCallHoursBeginAt: Date | null = null;

    if (data.layerCount <= 0) {
      status = ScheduleCoverageStatus.NoLayers;
    } else if (data.assignedUserCount <= 0) {
      status = ScheduleCoverageStatus.NoUsers;
    } else if (!current) {
      status = ScheduleCoverageStatus.UncoveredNow;

      /*
       * Nobody on call outside the on-call hours is off hours - when the
       * hours begin again within the days paging looks ahead, as paging
       * reads it (ScheduleOnCallHours.getOffHoursAt). Hours that never come
       * leave a page nobody to wait for: a gap.
       */
      const beginAt: Date | null = onCallHours
        ? ScheduleOnCallHours.getNextStart(onCallHours, data.now)
        : null;

      if (
        onCallHours &&
        beginAt &&
        beginAt.getTime() > data.now.getTime() &&
        beginAt.getTime() <=
          OneUptimeDate.addRemoveDays(
            data.now,
            ON_CALL_HOURS_LOOKAHEAD_DAYS,
          ).getTime()
      ) {
        status = ScheduleCoverageStatus.OffHours;
        onCallHoursBeginAt = beginAt;
      }
    }

    /*
     * Test the window's ORDER explicitly rather than inferring it from the sign
     * of the difference: OneUptimeDate.getDifferenceInSeconds returns an
     * ABSOLUTE value, so an inverted window (windowEnd before now) yields a
     * positive windowSeconds. Combined with getCoverageGaps bailing out on such
     * a window and returning no gaps, the ratio then computed to a confident
     * 1 — the function whose entire job is to surface missing coverage would
     * report 100% covered. Fail to 0, never to "everything is fine".
     */
    const hasUsableWindow: boolean = OneUptimeDate.isBefore(
      data.now,
      data.windowEnd,
    );

    const windowSeconds: number = hasUsableWindow
      ? OneUptimeDate.getDifferenceInSeconds(data.windowEnd, data.now)
      : 0;

    /*
     * A schedule with no layers, or with layers but nobody assigned to them,
     * can never put anyone on call — its coverage is 0 by definition, whatever
     * shifts a caller happened to pass in. Deriving the ratio purely from those
     * shifts would let a stale set report "100% covered" next to "no layers
     * configured".
     */
    const canEverCover: boolean =
      status !== ScheduleCoverageStatus.NoLayers &&
      status !== ScheduleCoverageStatus.NoUsers;

    /*
     * The time somebody is meant to be on call: the whole window around the
     * clock, the on-call hours in it otherwise. With none of those in the
     * window, there is nothing left uncovered - unless nobody is on call
     * inside hours that never come.
     */
    const meantToCoverSeconds: number = onCallHours
      ? hasUsableWindow
        ? ScheduleOnCallHours.getSecondsWithin(
            onCallHours,
            data.now,
            data.windowEnd,
          )
        : 0
      : windowSeconds;

    let coverageRatio: number = 0;

    if (hasUsableWindow && canEverCover) {
      coverageRatio =
        meantToCoverSeconds > 0
          ? Math.min(
              1,
              Math.max(
                0,
                (meantToCoverSeconds - uncoveredSeconds) / meantToCoverSeconds,
              ),
            )
          : onCallHours && status !== ScheduleCoverageStatus.UncoveredNow
            ? 1
            : 0;
    }

    return {
      status,
      current,
      next,
      gaps,
      uncoveredSeconds,
      coverageRatio,
      isReadAgainstOnCallHours: Boolean(onCallHours),
      onCallHoursBeginAt,
    };
  }
}
