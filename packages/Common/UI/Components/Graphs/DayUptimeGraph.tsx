import Tooltip from "../Tooltip/Tooltip";
import DayBars, { DAY_BAR_CLASS_NAME, getDayBarStyle } from "./DayBars";
import UptimeBarTooltip, { StatusDuration } from "./UptimeBarTooltip";
import "./DayUptimeGraph.css";
import { getUptimeBarProps } from "../../Utils/StatusColorStyle";
import { Green } from "../../../Types/BrandColors";
import Color from "../../../Types/Color";
import OneUptimeDate from "../../../Types/Date";
import Dictionary from "../../../Types/Dictionary";
import ObjectID from "../../../Types/ObjectID";
import UptimeBarTooltipIncident from "../../../Types/Monitor/UptimeBarTooltipIncident";
import UptimeBarTooltipMaintenance from "../../../Types/Monitor/UptimeBarTooltipMaintenance";
import MonitorPausedBy, {
  MonitorPausedByUtil,
} from "../../../Types/Monitor/MonitorPausedBy";
import DayUptimeGraphUtil, {
  DayLeftOutReading,
  DaySpan,
  PausedDaySpan,
  UptimeGraphDay,
} from "../../../Utils/Uptime/DayUptimeGraphUtil";
import UptimeMaintenanceUtil from "../../../Utils/Uptime/UptimeMaintenanceUtil";
import UptimeHistoryLabels from "../../../Types/Monitor/UptimeHistoryLabels";
import {
  MAINTENANCE_BAR_CLASS_NAME,
  MONITORING_OFF_BAR_CLASS_NAME,
  MONITORING_OFF_BAR_COLOR,
  NO_DATA_BAR_CLASS_NAME,
  NO_DATA_BAR_COLOR,
  OUTSIDE_SERVICE_HOURS_BAR_CLASS_NAME,
  OUTSIDE_SERVICE_HOURS_BAR_COLOR,
  getBarColorForUptimePercent,
} from "../../../Utils/StatusPage/HistoryChartBarColors";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import UptimeEvent from "../../../Utils/Uptime/Event";

export type Event = UptimeEvent;

export interface BarChartRule {
  barColor: Color;
  uptimePercentGreaterThanOrEqualTo: number;
}

/*
 * Everything the tooltip shows for one day, handed to onBarClick so that a
 * caller opening a dialog can show the same reading rather than a strictly
 * poorer one. Before this existed the only way to see a day's uptime was to
 * hover it, which is not something a touch screen or a keyboard can do.
 */
export interface UptimeBarDaySummary {
  date: Date;
  uptimePercent: number;
  hasEvents: boolean;
  statusDurations: Array<StatusDuration>;
  incidents: Array<UptimeBarTooltipIncident>;
  /*
   * The day's scheduled maintenance, earliest first (UptimeMaintenanceUtil),
   * so the dialog lists the same events the tooltip does.
   */
  maintenanceEvents: Array<UptimeBarTooltipMaintenance>;
  /*
   * How long monitoring was off that day (issue #7112), so the dialog says
   * what the tooltip says: a day monitoring was off, or for how long.
   */
  monitoringOffSeconds: number;
  /*
   * Of it, what a pause left out, and what paused the monitor (#11433), so
   * the dialog says "paused" and why, as the tooltip does.
   */
  pausedSeconds: number;
  pausedBy: MonitorPausedBy | null;
  // Whether the day has no service hours in it (#1599): closed, not no data.
  isOutsideServiceHours: boolean;
}

/*
 * One day's reading, measured server-side.
 *
 * The bars used to be derived purely from the timeline rows the browser
 * happened to receive, and those rows arrive under a cap that silently drops
 * history (see MonitorStatusTimelineService.getDailyUptimeAggregate). A day
 * whose rows were dropped is indistinguishable, client-side, from a day that
 * was genuinely quiet - so the graph painted both as the status page's
 * `defaultBarColor`, which is GREEN on the overwhelming majority of pages.
 * The page then asserted uptime for periods it had no data for.
 *
 * A reading carries how much of the day was actually COVERED by data, which
 * is the thing the browser cannot infer for itself.
 */
export interface DayReading {
  dayStart: Date;
  daySeconds: number;
  /* Zero means nothing was ever recorded for this day. */
  coveredSeconds: number;
  statusDurations: Array<StatusDuration>;
  /*
   * Seconds of the day nothing checked the monitor because its monitoring
   * was off (UptimeDayBucket.monitoringOffSeconds, issue #7112). Not part of
   * coveredSeconds: with no coverage, the day was off, not without data.
   */
  monitoringOffSeconds?: number | undefined;
  /*
   * Of it, the time a pause left out (UptimeDayBucket.pausedSeconds,
   * #11433), and what paused the monitor.
   */
  pausedSeconds?: number | undefined;
  pausedBy?: MonitorPausedBy | null | undefined;
  /*
   * Seconds of the day inside the page's service hours, on a page measured
   * during them (UptimeDayBucket.serviceSeconds, #1599). 0 is a closed day.
   */
  serviceSeconds?: number | undefined;
}

/*
 * A day nobody measured is not a colour the operator gets to choose.
 *
 * `defaultBarColor` is branding for an ordinary good day; letting it also
 * stand for "we have no idea" is exactly the conflation that made a page with
 * a green default claim uptime it never recorded, and a page with a grey
 * default look unmonitored while it was passing every check. This is a fixed
 * neutral, drawn with a hatch (DayUptimeGraph.css) so it is still
 * distinguishable in greyscale and to a colour-blind reader. Both live in
 * Utils/StatusPage/HistoryChartBarColors, where a legend's no-data swatch
 * reads them too.
 */
export { NO_DATA_BAR_CLASS_NAME, NO_DATA_BAR_COLOR };

/*
 * A day monitoring was off (issue #7112) is not a day with no data either:
 * a lighter grey with the Status Timeline's thin dark stripes, which a
 * legend's monitoring-off swatch reads too.
 */
export { MONITORING_OFF_BAR_CLASS_NAME, MONITORING_OFF_BAR_COLOR };

/*
 * Nor is a day with no service hours in it (issue #1599): the page counts
 * nothing of a Sunday or a holiday, so its bar is plain and pale.
 */
export {
  OUTSIDE_SERVICE_HOURS_BAR_CLASS_NAME,
  OUTSIDE_SERVICE_HOURS_BAR_COLOR,
};

export interface ComponentProps {
  startDate: Date;
  endDate: Date;
  events: Array<Event>;
  /*
   * Server-measured coverage per day. When a day has a reading with coverage,
   * it is the account of that day: whether the day has data, its percentage,
   * its colour and its durations (see getUptimeBar). The events are not
   * consulted for such a day. When absent, the old event-derived behaviour
   * applies unchanged.
   */
  dayReadings?: Array<DayReading> | undefined;
  /*
   * The zone whose calendar days the bars stand for. Defaults to the
   * browser's own. A caller passing dayReadings must pass the zone the
   * readings were bucketed in - see DayUptimeGraphUtil.getDays - or each bar
   * is paired with a reading for a different span of time.
   */
  timezone?: string | undefined;
  height?: number | undefined;
  barColorRules?: Array<BarChartRule> | undefined;
  downtimeEventStatusIds?: Array<ObjectID> | undefined;
  defaultBarColor: Color;
  incidents?: Array<UptimeBarTooltipIncident> | undefined;
  onBarClick?:
    | ((
        date: Date,
        incidents: Array<UptimeBarTooltipIncident>,
        summary: UptimeBarDaySummary,
      ) => void)
    | undefined;
  onIncidentClick?: ((incidentId: string) => void) | undefined;
  /*
   * Scheduled maintenance that started on or before the window's last day
   * (UptimeMaintenanceUtil). Each event is listed on every day its window
   * touches, beside the incidents, and marks that day's bar with a blue
   * band. It changes neither a day's colour nor its uptime: those stay the
   * monitor's statuses' (see UptimeMaintenanceUtil).
   */
  maintenanceEvents?: Array<UptimeBarTooltipMaintenance> | undefined;
  onMaintenanceClick?: ((maintenanceId: string) => void) | undefined;
  /*
   * The time monitoring was off, from the timeline rows (UptimeUtil
   * .getMonitoringOffSpans), for a day the events decide: a day with a
   * reading takes its monitoringOffSeconds instead. A day nothing was
   * checked on, but monitoring was off for, says so (issue #7112). Each
   * span says what paused the monitor, when a pause left it out (#11433).
   */
  monitoringOffSpans?: Array<PausedDaySpan> | undefined;
  /*
   * Wording for the accessible names. Defaults to English, matching the
   * tooltip; the status page passes translated strings.
   */
  labels?: UptimeHistoryLabels | undefined;
}

type GetReadingBarColorFunction = (
  statusDurations: Array<StatusDuration>,
  defaultBarColor: Color,
) => Color;

/*
 * The colour of a day painted from the server's reading alone.
 *
 * The events path paints a day in the colour of its highest-priority status,
 * so this does the same with the reading's durations. A status the day spent
 * no time in cannot win, and two statuses at the same priority go to the one
 * the day spent longer in. A caller that did not say what its statuses'
 * priorities are still gets its worst time shown: the downtime status the
 * day spent longest in, and only a day with no downtime at all gets the
 * operator's colour.
 */
const getReadingBarColor: GetReadingBarColorFunction = (
  statusDurations: Array<StatusDuration>,
  defaultBarColor: Color,
): Color => {
  let highestPriority: StatusDuration | null = null;

  for (const duration of statusDurations) {
    if (duration.seconds <= 0 || typeof duration.priority !== "number") {
      continue;
    }

    if (
      !highestPriority ||
      duration.priority > (highestPriority.priority as number) ||
      (duration.priority === highestPriority.priority &&
        duration.seconds > highestPriority.seconds)
    ) {
      highestPriority = duration;
    }
  }

  if (highestPriority) {
    return highestPriority.color;
  }

  let longestDowntime: StatusDuration | null = null;

  for (const duration of statusDurations) {
    if (!duration.isDowntime || duration.seconds <= 0) {
      continue;
    }

    if (!longestDowntime || duration.seconds > longestDowntime.seconds) {
      longestDowntime = duration;
    }
  }

  return longestDowntime ? longestDowntime.color : defaultBarColor;
};

const DayUptimeGraph: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const graphDays: Array<UptimeGraphDay> = useMemo(() => {
    return DayUptimeGraphUtil.getDays({
      startDate: props.startDate,
      endDate: props.endDate,
      timezone: props.timezone,
    });
  }, [props.startDate, props.endDate, props.timezone]);

  const days: number = graphDays.length;

  /*
   * One reading of the clock for every bar: an event in progress belongs to
   * each day up to now (UptimeMaintenanceUtil), and ninety bars reading the
   * clock apart could disagree about which day "now" falls in.
   */
  const now: Date = OneUptimeDate.getCurrentDate();

  /*
   * The strip is one tab stop with a roving tabindex inside it - see
   * DayUptimeGraphUtil. null means "nothing focused yet", which resolves to
   * today rather than to three months ago.
   */
  const [focusedBarIndex, setFocusedBarIndex] = useState<number | null>(null);
  const barRefs: React.MutableRefObject<Array<HTMLButtonElement | null>> =
    useRef<Array<HTMLButtonElement | null>>([]);

  /*
   * Set only by a key press, so that moving focus is a thing the widget does
   * in response to the keyboard and never a thing it does to a visitor who
   * simply clicked. Focus is applied in an effect rather than in the handler
   * because the bar the visitor is moving to may not be the same DOM node
   * after the render that the key press causes.
   */
  const shouldRestoreFocus: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  useEffect(() => {
    if (!shouldRestoreFocus.current) {
      return;
    }

    shouldRestoreFocus.current = false;

    if (focusedBarIndex === null) {
      return;
    }

    barRefs.current[focusedBarIndex]?.focus();
  }, [focusedBarIndex]);

  const activeBarIndex: number = DayUptimeGraphUtil.getActiveBarIndex({
    storedIndex: focusedBarIndex,
    barCount: days,
  });

  type MoveFocusFunction = (event: React.KeyboardEvent, index: number) => void;

  const moveFocus: MoveFocusFunction = (
    event: React.KeyboardEvent,
    index: number,
  ): void => {
    const nextIndex: number | null = DayUptimeGraphUtil.getNextFocusIndex({
      key: event.key,
      currentIndex: index,
      barCount: days,
    });

    if (nextIndex === null) {
      // Not ours: Tab, Enter and Space must keep their normal meaning.
      return;
    }

    event.preventDefault();
    shouldRestoreFocus.current = true;
    setFocusedBarIndex(nextIndex);

    /*
     * Focused here as well as in the effect: when the strip does not re-render
     * (the index it was already on), the effect does not run, and focus must
     * still land somewhere real.
     */
    barRefs.current[nextIndex]?.focus();
  };

  type GetIncidentsForDayFunction = (
    startOfDay: Date,
    endOfDay: Date,
  ) => Array<UptimeBarTooltipIncident>;

  const getIncidentsForDay: GetIncidentsForDayFunction = (
    startOfDay: Date,
    endOfDay: Date,
  ): Array<UptimeBarTooltipIncident> => {
    if (!props.incidents || props.incidents.length === 0) {
      return [];
    }

    /*
     * Inclusive at both ends: endOfDay is the next day's start less a
     * millisecond, so every instant is in exactly one day. moment's
     * isBetween, which this used, is exclusive at both ends, and an incident
     * declared on the stroke of midnight was listed on no day. Each event
     * once: an episode listed for two of its incidents that day is one
     * (DayUptimeGraphUtil.getEventsOfDay).
     */
    return DayUptimeGraphUtil.getEventsOfDay<UptimeBarTooltipIncident>({
      events: props.incidents,
      startOfDay: startOfDay,
      endOfDay: endOfDay,
    });
  };

  type GetUptimeBarFunction = (dayNumber: number) => ReactElement;

  const getUptimeBar: GetUptimeBarFunction = (
    dayNumber: number,
  ): ReactElement => {
    let color: Color = props.defaultBarColor || Green;

    const graphDay: UptimeGraphDay = graphDays[dayNumber]!;

    const todaysDay: Date = graphDay.date;
    const startOfTheDay: Date = graphDay.startOfDay;
    const endOfTheDay: Date = graphDay.endOfDay;

    /*
     * The server's reading for this day, when the caller supplied one. It is
     * matched by instant rather than by index: the window's first bucket is
     * clipped to the window start, so bucket i is not necessarily day i.
     */
    const todaysReading: DayReading | undefined = (
      props.dayReadings || []
    ).find((reading: DayReading) => {
      return (
        reading.dayStart.getTime() >= startOfTheDay.getTime() &&
        reading.dayStart.getTime() <= endOfTheDay.getTime()
      );
    });

    /*
     * The day as a half-open span, [start of the day, start of the next
     * day), to the millisecond: endOfDay is the next day's start less a
     * millisecond. Measured to it, a fully covered day is 24 hours, not
     * 23:59:59.999 - and a day only reaches as far as now.
     */
    const dayStartTime: number = startOfTheDay.getTime();
    const dayEndTime: number = Math.min(
      endOfTheDay.getTime() + 1,
      now.getTime(),
    );

    /*
     * The part of each event that falls in this day and has happened. An
     * event overlaps the day when it starts before the day ends and ends
     * after it starts. The test this replaces was strict at both ends, so an
     * event starting exactly at the day's first instant - a monitor group's
     * merged timeline turns at any instant - and running past its last one
     * was in no day at all.
     */
    const todaysEventSpans: Array<{
      event: Event;
      seconds: number;
    }> = [];

    for (const event of props.events) {
      const eventStartTime: number = OneUptimeDate.fromString(
        event.startDate,
      ).getTime();
      const eventEndTime: number = OneUptimeDate.fromString(
        event.endDate,
      ).getTime();

      const from: number = Math.max(eventStartTime, dayStartTime);
      const to: number = Math.min(eventEndTime, dayEndTime);

      if (!(to > from)) {
        continue;
      }

      todaysEventSpans.push({ event: event, seconds: (to - from) / 1000 });
    }

    const todaysEvents: Array<Event> = todaysEventSpans.map(
      (span: { event: Event; seconds: number }): Event => {
        return span.event;
      },
    );

    const secondsOfEvent: Dictionary<number> = {};
    const eventColors: Dictionary<Color> = {};

    let currentPriority: number = 1;

    const eventLabels: Dictionary<string> = {};

    for (const span of todaysEventSpans) {
      const event: Event = span.event;
      const seconds: number = span.seconds;

      if (!secondsOfEvent[event.eventStatusId.toString()]) {
        secondsOfEvent[event.eventStatusId.toString()] = 0;
      }

      secondsOfEvent[event.eventStatusId.toString()]! += seconds;

      eventLabels[event.eventStatusId.toString()] = event.label;
      eventColors[event.eventStatusId.toString()] = event.color;

      // set bar color.
      if (currentPriority <= event.priority) {
        currentPriority = event.priority;

        // if there are no rules then use the color of the event.

        if (!props.barColorRules || props.barColorRules.length === 0) {
          color = event.color;
        }
      }
    }

    let hasEvents: boolean = false;

    let totalDowntimeInSeconds: number = 0;

    let totalUptimeInSeconds: number = 0;

    const downtimeStatusIds: Array<string> = (
      props.downtimeEventStatusIds || []
    ).map((id: ObjectID) => {
      return id.toString();
    });

    for (const key in secondsOfEvent) {
      hasEvents = true;

      const eventStatusId: string = key;

      const isDowntimeEvent: boolean =
        downtimeStatusIds.includes(eventStatusId);

      if (isDowntimeEvent) {
        const secondsOfDowntime: number = secondsOfEvent[key] || 0;
        totalDowntimeInSeconds += secondsOfDowntime;
      } else {
        totalUptimeInSeconds += secondsOfEvent[key] || 0;
      }
    }

    /*
     * Whether the server's reading, rather than the events, decides this
     * day's percentage and colour.
     *
     * Whenever it has one to give. The events the browser holds arrive under
     * a fetch cap that silently drops history, and "the day still has some
     * events" does not mean it has all of them:
     *
     *   - A day whose rows were ALL dropped has no events, and was painted
     *     the operator's default colour at 100% - a day spent offline read as
     *     a perfect one. On a page whose default colour is grey, every such
     *     day was a grey bar next to a monitor that was up.
     *
     *   - The day the cap cuts through keeps only its newest rows, so its
     *     percentage was taken over the few hours that survived.
     *
     *   - Today's rows were the newest of all, but the open row that carries
     *     the current status still went missing: rows that started within
     *     the same second were left in the server's newest-first order, so it
     *     ended before it began (see UptimeUtil.compareTimelinesChronologically).
     *     Today then had no events and was painted grey as well.
     *
     * The reading is measured server-side from every row, so for any day it
     * covers it is the better account. It used to decide only days with no
     * events at all; that left the two partial cases above wrong. A reading
     * with no durations says nothing about how the day was spent, so it keeps
     * the old treatment below.
     */
    const readingDecidesTheDay: boolean = Boolean(
      todaysReading &&
        todaysReading.coveredSeconds > 0 &&
        todaysReading.statusDurations.length > 0,
    );

    if (readingDecidesTheDay && todaysReading) {
      /*
       * Downtime is the time spent in a status the caller counts as down, over
       * the seconds the server actually covered. A duration carries no status
       * id, so its isDowntime flag is the caller's answer, set from the same
       * downtime statuses it passes as downtimeEventStatusIds. Clamped, so a
       * reading whose durations overrun its coverage reads as a fully down
       * day rather than as a negative uptime.
       */
      const downtimeInReading: number = todaysReading.statusDurations.reduce(
        (sum: number, duration: StatusDuration) => {
          return duration.isDowntime
            ? sum + Math.max(duration.seconds, 0)
            : sum;
        },
        0,
      );

      totalDowntimeInSeconds = Math.min(
        downtimeInReading,
        todaysReading.coveredSeconds,
      );
      totalUptimeInSeconds =
        todaysReading.coveredSeconds - totalDowntimeInSeconds;

      /*
       * With bar rules, the rules below choose the colour from the reading's
       * percentage, and a day no rule matches keeps the default colour, as
       * it does on the events path.
       */
      if (!props.barColorRules || props.barColorRules.length === 0) {
        color = getReadingBarColor(
          todaysReading.statusDurations,
          props.defaultBarColor || Green,
        );
      }
    }

    /*
     * Does this day have data at all?
     *
     * With a server reading, coverage is the answer and it is authoritative -
     * the browser cannot tell a quiet day from a day whose rows were dropped
     * by the fetch cap. Without one, fall back to the old test.
     */
    const hasDataForTheDay: boolean = todaysReading
      ? todaysReading.coveredSeconds > 0
      : todaysEvents.length > 0;

    // now check bar rules and finalize the color of the bar

    /*
     * The denominator is what was MEASURED, not the length of the day. A day
     * only half covered - the day a monitor was created - reports the
     * percentage of the half we watched rather than being marked down for the
     * hours nobody was looking.
     *
     * The old expression ended in `: 100`, which said "no readings at all
     * means a perfect day". That is the single line that let a status page
     * assert uptime for a period it had no data for, so it is gone rather
     * than adjusted: with no data there is no percentage.
     */
    const uptimePercentForTheDay: number = !hasDataForTheDay
      ? 0
      : totalUptimeInSeconds + totalDowntimeInSeconds > 0
        ? (totalUptimeInSeconds /
            (totalDowntimeInSeconds + totalUptimeInSeconds)) *
          100
        : 100;

    /*
     * Rules are skipped entirely on a day with no data. Otherwise a page
     * configuring ">= 99% is green" would have that rule matched by a day
     * nobody measured, which is the very claim this change removes. No-data
     * outranks operator rules on purpose.
     */
    if (hasDataForTheDay) {
      color =
        getBarColorForUptimePercent(
          props.barColorRules || [],
          uptimePercentForTheDay,
        ) || color;
    }

    if (todaysEvents.length >= 1) {
      hasEvents = true;
    }

    /*
     * THE FIX.
     *
     * This used to read: no events today, so paint `defaultBarColor`. That
     * single line is how a status page claimed uptime for days it had no data
     * for - `defaultBarColor` is green on the overwhelming majority of pages,
     * and "no events" was true both for a quiet day and for a day whose rows
     * the fetch cap had thrown away.
     *
     * Now the two are separated. A day with data but no events of its own is
     * an ordinary good day and still gets the operator's colour, unless the
     * server's reading says how the day was spent, in which case the colour
     * chosen from that reading above stands. A day with no data gets the
     * fixed no-data treatment and says so.
     */
    hasEvents = hasDataForTheDay;

    /*
     * How long monitoring was off this day (issue #7112): the server's
     * reading says, when there is one; otherwise the timeline's spans with
     * monitoring off, less the time something was checked. A day nothing
     * was checked on, but monitoring was off for, is not a day with no data:
     * someone turned monitoring off, and the bar, its name and its tooltip
     * say so. A day with data keeps its uptime, of the time that was checked.
     */
    const checkedSpansOfTheDay: Array<DaySpan> = todaysReading
      ? []
      : todaysEvents.map((event: Event): DaySpan => {
          return {
            startDate: OneUptimeDate.fromString(event.startDate),
            endDate: OneUptimeDate.fromString(event.endDate),
          };
        });

    const monitoringOffSeconds: number = todaysReading
      ? Math.max(Number(todaysReading.monitoringOffSeconds) || 0, 0)
      : DayUptimeGraphUtil.getMonitoringOffSecondsOfDay({
          monitoringOffSpans: props.monitoringOffSpans || [],
          checkedSpans: checkedSpansOfTheDay,
          dayStart: startOfTheDay,
          dayEnd: new Date(dayEndTime),
        });

    /*
     * Of it, what a pause left out and what paused the monitor (#11433):
     * the reading's, or the paused spans' less what was checked.
     */
    const pausedTime: {
      pausedSeconds: number;
      pausedBy: MonitorPausedBy | null;
    } = todaysReading
      ? {
          pausedSeconds: Math.max(Number(todaysReading.pausedSeconds) || 0, 0),
          pausedBy: MonitorPausedByUtil.fromValue(todaysReading.pausedBy),
        }
      : DayUptimeGraphUtil.getPausedTimeOfDay({
          monitoringOffSpans: props.monitoringOffSpans || [],
          checkedSpans: checkedSpansOfTheDay,
          dayStart: startOfTheDay,
          dayEnd: new Date(dayEndTime),
        });

    const leftOut: DayLeftOutReading = DayUptimeGraphUtil.readLeftOutTime({
      monitoringOffSeconds: monitoringOffSeconds,
      pausedSeconds: pausedTime.pausedSeconds,
      pausedBy: pausedTime.pausedBy,
    });

    const isMonitoringOffDay: boolean = DayUptimeGraphUtil.isMonitoringOffDay({
      hasEvents: hasDataForTheDay,
      monitoringOffSeconds: monitoringOffSeconds,
    });

    // A day the page's service hours leave out whole (#1599): closed.
    const isOutsideServiceHours: boolean =
      DayUptimeGraphUtil.isOutsideServiceHours({
        hasEvents: hasDataForTheDay,
        serviceSeconds: todaysReading?.serviceSeconds,
      });

    let dayStateClassName: string = "";

    if (isMonitoringOffDay) {
      color = MONITORING_OFF_BAR_COLOR;
      dayStateClassName = ` ${MONITORING_OFF_BAR_CLASS_NAME}`;
    } else if (isOutsideServiceHours) {
      color = OUTSIDE_SERVICE_HOURS_BAR_COLOR;
      dayStateClassName = ` ${OUTSIDE_SERVICE_HOURS_BAR_CLASS_NAME}`;
    } else if (!hasDataForTheDay) {
      color = NO_DATA_BAR_COLOR;
      dayStateClassName = ` ${NO_DATA_BAR_CLASS_NAME}`;
    } else if (todaysEvents.length === 0 && !readingDecidesTheDay) {
      color = props.defaultBarColor || Green;
    }

    // Get incidents for this day
    const dayIncidents: Array<UptimeBarTooltipIncident> = getIncidentsForDay(
      startOfTheDay,
      endOfTheDay,
    );

    /*
     * And the scheduled maintenance whose window touches it. The day keeps
     * the colour its statuses give it; the maintenance marks it with a band
     * and is listed beside the incidents.
     */
    const dayMaintenance: Array<UptimeBarTooltipMaintenance> =
      UptimeMaintenanceUtil.getEventsForDay({
        events: props.maintenanceEvents || [],
        dayStart: startOfTheDay,
        dayEnd: endOfTheDay,
        now: now,
      });

    const hasMaintenance: boolean = dayMaintenance.length > 0;

    /*
     * Straight rectangular bars (rounded-none): on a 90-day strip each bar is
     * only ~2.5-8px wide, so rounding corners turns bars into pill tips,
     * magnifies 1px width differences at the ends, and clips the 4px top
     * maintenance band (#13513).
     */
    let className: string =
      "status-page-uptime-bar h-20 flex-1 min-w-0 rounded-none";

    /*
     * The bar's height, on Tailwind's spacing scale, put together from the
     * prop, so the stylesheet is built with each (Common/UI/esbuild-tailwind.js):
     * tailwind-runtime-classes: h-{0,0.5,1,1.5,2,2.5,3,3.5,4,5,6,7,8,9,10,11,12,14,16,20,24,28,32,36,40,44,48,52,56,60,64,72,80,96}
     */
    if (props.height) {
      className =
        "status-page-uptime-bar flex-1 min-w-0 rounded-none h-" + props.height;
    }

    /*
     * Build status durations for the tooltip and the day dialog.
     *
     * A server reading wins: its durations are measured over the whole day
     * server-side, while `secondsOfEvent` can only describe the rows this
     * browser happened to receive.
     */
    const statusDurations: Array<StatusDuration> = todaysReading
      ? todaysReading.statusDurations
      : [];

    for (const key in todaysReading ? {} : secondsOfEvent) {
      statusDurations.push({
        label: eventLabels[key] || "Unknown",
        seconds: secondsOfEvent[key] || 0,
        color: eventColors[key] || props.defaultBarColor || Green,
        isDowntime: downtimeStatusIds.includes(key),
      });
    }

    /*
     * Every day opens, not only the days that happen to carry an incident.
     * The uptime reading and the status breakdown used to live in a hover
     * tooltip and nowhere else, which put them out of reach of every phone
     * and every keyboard - and a phone is how most people read a status page
     * during an outage.
     */
    const isClickable: boolean = Boolean(props.onBarClick);

    const summary: UptimeBarDaySummary = {
      date: todaysDay,
      uptimePercent: uptimePercentForTheDay,
      hasEvents: hasEvents,
      statusDurations: statusDurations,
      incidents: dayIncidents,
      maintenanceEvents: dayMaintenance,
      monitoringOffSeconds: monitoringOffSeconds,
      pausedSeconds: leftOut.pausedSeconds,
      pausedBy: leftOut.pausedBy,
      isOutsideServiceHours: isOutsideServiceHours,
    };

    const ariaLabel: string = DayUptimeGraphUtil.getDayAriaLabel({
      dateLabel: DayUptimeGraphUtil.formatDayLabel({
        date: todaysDay,
        timezone: props.timezone,
      }),
      hasEvents: hasEvents,
      uptimePercent: uptimePercentForTheDay,
      incidentCount: dayIncidents.length,
      maintenanceCount: dayMaintenance.length,
      monitoringOffSeconds: monitoringOffSeconds,
      pausedSeconds: leftOut.pausedSeconds,
      pausedBy: leftOut.pausedBy,
      isOutsideServiceHours: isOutsideServiceHours,
      labels: props.labels,
    });

    return (
      <Tooltip
        key={dayNumber}
        lazy={true}
        // A bar that opens no day only says what its day was.
        isShownOnPress={!isClickable}
        richContent={
          <UptimeBarTooltip
            date={todaysDay}
            timezone={props.timezone}
            uptimePercent={uptimePercentForTheDay}
            hasEvents={hasEvents}
            statusDurations={statusDurations}
            monitoringOffSeconds={monitoringOffSeconds}
            pausedSeconds={leftOut.pausedSeconds}
            pausedBy={leftOut.pausedBy}
            isOutsideServiceHours={isOutsideServiceHours}
            incidents={dayIncidents}
            onIncidentClick={props.onIncidentClick}
            maintenanceEvents={dayMaintenance}
            onMaintenanceClick={props.onMaintenanceClick}
            labels={props.labels}
          />
        }
      >
        <button
          type="button"
          ref={(element: HTMLButtonElement | null) => {
            barRefs.current[dayNumber] = element;
          }}
          data-testid="uptime-bar"
          data-day-index={dayNumber}
          aria-label={ariaLabel}
          /*
           * One tab stop for the whole strip. Ninety bars per resource across
           * a page of resources would otherwise bury the footer behind
           * thousands of Tab presses.
           */
          tabIndex={DayUptimeGraphUtil.getBarTabIndex({
            index: dayNumber,
            activeIndex: activeBarIndex,
          })}
          /*
           * The focus indicator is drawn *inside* the bar (a negative outline
           * offset), not around it. Callers wrap this strip in an
           * overflow-x-auto scroller so it can be swiped on a phone, and
           * overflow-x also clips vertically - anything drawn outside the
           * bar's own box loses its top and bottom edge to that scroller. Two
           * pixels of indigo inside a seven pixel bar reads clearly against
           * every bar colour and cannot be clipped by anything.
           */
          className={`${DAY_BAR_CLASS_NAME} ${className} relative block overflow-hidden p-0 border-0 appearance-none transition-opacity duration-100 focus:outline-none focus-visible:z-10 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-indigo-600${
            isClickable ? " cursor-pointer hover:opacity-80" : ""
          }${dayStateClassName}${
            hasMaintenance ? ` ${MAINTENANCE_BAR_CLASS_NAME}` : ""
          }`}
          data-has-data={hasDataForTheDay ? "true" : "false"}
          data-monitoring-off={isMonitoringOffDay ? "true" : "false"}
          data-outside-service-hours={isOutsideServiceHours ? "true" : "false"}
          data-paused-by={
            isMonitoringOffDay && leftOut.isNamedPaused && leftOut.pausedBy
              ? leftOut.pausedBy
              : undefined
          }
          data-has-maintenance={hasMaintenance ? "true" : "false"}
          /*
           * The bar's colour exactly as picked, in both themes. On the dark
           * theme a colour too dark to stand out from the card (the very dark
           * red of the recommended rules) gets an edge in a lighter shade of
           * itself (Utils/StatusColorStyle).
           */
          {...getUptimeBarProps(color, getDayBarStyle(dayNumber))}
          onFocus={() => {
            setFocusedBarIndex(dayNumber);
          }}
          onKeyDown={(event: React.KeyboardEvent) => {
            moveFocus(event, dayNumber);
          }}
          onClick={
            isClickable
              ? () => {
                  props.onBarClick!(todaysDay, dayIncidents, summary);
                }
              : undefined
          }
        />
      </Tooltip>
    );
  };

  type GetUptimeGraphFunction = () => Array<ReactElement>;

  const getUptimeGraph: GetUptimeGraphFunction = (): Array<ReactElement> => {
    const elements: Array<ReactElement> = [];

    for (let i: number = 0; i < days; i++) {
      elements.push(getUptimeBar(i));
    }

    return elements;
  };

  /*
   * Deliberately not overflow-hidden any more: it clipped the focus ring of
   * the first and last bar, which is the one part of this widget a keyboard
   * user has to be able to see.
   *
   * Whole-pixel gaps only (1px on phones, 2px from sm up): a fractional gap
   * such as 2.5px snaps unevenly to alternating 2px and 3px gaps across 90+
   * bars - even on 2x displays in Chromium - creating clustered thick/thin
   * bands across the strip (#13513). DayBars makes every bar the same whole
   * number of pixels too (#14992); these classes are what it falls back on.
   */
  return (
    <DayBars
      barCount={days}
      className="flex items-stretch gap-[1px] sm:gap-[2px]"
      role="group"
      aria-label={DayUptimeGraphUtil.getGraphAriaLabel({
        dayCount: days,
        labels: props.labels,
      })}
      data-testid="day-uptime-graph"
    >
      {getUptimeGraph()}
    </DayBars>
  );
};

export default DayUptimeGraph;
