import OneUptimeDate from "Common/Types/Date";
import {
  formatDurationText,
  getDateLocale,
  isEnglishDateLanguage,
  writeInDateDisplayLanguage,
} from "Common/Types/DateLanguage";
import { NO_BREAK_SPACE } from "Common/Types/NoBreakSpaces";
import { getGlobalTranslator } from "Common/UI/Utils/TranslateTemplate";

export interface EventTimelineDate {
  eventId: string;
  stateId?: string | undefined;
  startsAt?: Date | undefined;
}

export interface EventStateTimelineDate {
  stateId?: string | undefined;
  startsAt?: Date | undefined;
}

const MINUTES_PER_HOUR: number = 60;
const MINUTES_PER_DAY: number = 24 * MINUTES_PER_HOUR;

// What a duration under a minute is called (translated by the Dashboard).
export const LESS_THAN_A_MINUTE: string = "less than a minute";

export type EventDurationUnit = "day" | "hour" | "minute";

// One unit of a duration: "23 hours" is { count: 23, unit: "hour" }.
export interface EventDurationPart {
  count: number;
  unit: EventDurationUnit;
}

// "23 hours", the number held to its word (#8669).
function formatDurationUnit(count: number, unit: string): string {
  return `${count}${NO_BREAK_SPACE}${unit}${count === 1 ? "" : "s"}`;
}

/*
 * How many units a table's Duration column says: the two largest ("10 days,
 * 23 hours"). "10 days, 23 hours, 31 minutes" made the column the widest in
 * the Incidents list, and the minutes of a ten-day incident say nothing a
 * reader scanning a list needs. The whole duration is the cell's tooltip.
 */
export const TABLE_DURATION_MAX_UNITS: number = 2;

export interface EventDurationTextOptions {
  /*
   * At most this many units, the largest first: "10 days, 23 hours" for a
   * duration of 10 days, 23 hours and 31 minutes. Every unit when absent.
   */
  maxUnits?: number | undefined;
}

/**
 * Format an event duration consistently anywhere it is shown in Dashboard.
 * The caller supplies `endDate` for completed events and the current time for
 * live events, which keeps this helper deterministic and straightforward to
 * test.
 *
 * Reads the way a person would say it: "1 hour", "1 hour, 5 minutes",
 * "2 days, 3 hours". Units are singular for one, and a unit that is zero is
 * left out rather than spelled "0 minutes". Partial minutes never round up.
 * Formatted here rather than with OneUptimeDate's
 * convertMinutesToDaysHoursAndMinutes, whose wording other features pin.
 *
 * With maxUnits, only the largest units are said, and a smaller one is
 * dropped rather than rounded ("1 day, 23 hours" for a day, 23 hours and 59
 * minutes): a duration is never said to be longer than it was.
 *
 * In the reader's language once the Dashboard set one ("2 Tage, 3
 * Stunden"), and "less than a minute" as their language words it; English
 * otherwise, and inside a sentence that is still English.
 */
export function getEventDurationText(
  startDate: Date,
  endDate: Date,
  options?: EventDurationTextOptions | undefined,
): string {
  const parts: Array<EventDurationPart> = getEventDurationParts(
    startDate,
    endDate,
    options,
  );

  return writeInDateDisplayLanguage(
    (): string => {
      if (parts.length === 0) {
        return LESS_THAN_A_MINUTE;
      }

      return parts
        .map((part: EventDurationPart): string => {
          return formatDurationUnit(part.count, part.unit);
        })
        .join(", ");
    },
    (language: string): string | null => {
      if (parts.length === 0) {
        // Only where the reader's language words it.
        return getGlobalTranslator().hasTranslation(LESS_THAN_A_MINUTE)
          ? getGlobalTranslator().translateText(LESS_THAN_A_MINUTE) || null
          : null;
      }

      return formatEventDurationParts(parts, language);
    },
  );
}

/*
 * The units getEventDurationText says, largest first: none for less than a
 * minute, and with maxUnits only the largest ones. For a caller that says
 * them in the reader's own words (formatEventDurationParts).
 */
export function getEventDurationParts(
  startDate: Date,
  endDate: Date,
  options?: EventDurationTextOptions | undefined,
): Array<EventDurationPart> {
  const minutes: number = OneUptimeDate.getDifferenceInMinutes(
    endDate,
    startDate,
  );

  if (minutes < 1) {
    return [];
  }

  const days: number = Math.floor(minutes / MINUTES_PER_DAY);
  const hours: number = Math.floor(
    (minutes % MINUTES_PER_DAY) / MINUTES_PER_HOUR,
  );
  const remainingMinutes: number = minutes % MINUTES_PER_HOUR;
  const parts: Array<EventDurationPart> = [];

  if (days > 0) {
    parts.push({ count: days, unit: "day" });
  }

  if (hours > 0) {
    parts.push({ count: hours, unit: "hour" });
  }

  if (remainingMinutes > 0) {
    parts.push({ count: remainingMinutes, unit: "minute" });
  }

  const maxUnits: number | undefined = options?.maxUnits;

  if (maxUnits !== undefined && maxUnits >= 1 && parts.length > maxUnits) {
    return parts.slice(0, Math.floor(maxUnits));
  }

  return parts;
}

/*
 * A duration's units in the reader's language, with the language's own unit
 * names, plurals and list: "10 Tage, 23 Stunden", "10 jours et 23 heures",
 * "10 дней 23 часа", "10 日 23 時間" - in the language's own digits, as
 * every other date on the page (Common/Types/DateLanguage). English, an
 * empty list, or an
 * engine without Intl's unit style: the English text getEventDurationText
 * writes, word for word. Less than a minute (no parts) is the caller's to
 * say: it is a phrase to translate, not a unit.
 */
export function formatEventDurationParts(
  parts: Array<EventDurationPart>,
  language: string | undefined,
): string {
  const english: string = parts
    .map((part: EventDurationPart): string => {
      return formatDurationUnit(part.count, part.unit);
    })
    .join(", ");

  if (isEnglishDateLanguage(language) || parts.length === 0) {
    return english;
  }

  return (
    formatDurationText({
      parts,
      locale: getDateLocale(language),
      unitDisplay: "long",
      listStyle: "long",
    }) || english
  );
}

/**
 * Build the completion-date lookup used by event tables. Timelines can arrive
 * in any order, so always retain the latest dated entry for each event.
 */
export function getLatestTimelineDateByEventId(
  timelines: Array<EventTimelineDate>,
): Record<string, Date> {
  const latestDateByEventId: Record<string, Date> = {};

  for (const timeline of timelines) {
    if (!timeline.eventId || !timeline.startsAt) {
      continue;
    }

    const currentLatestDate: Date | undefined =
      latestDateByEventId[timeline.eventId];

    if (
      !currentLatestDate ||
      timeline.startsAt.getTime() > currentLatestDate.getTime()
    ) {
      latestDateByEventId[timeline.eventId] = timeline.startsAt;
    }
  }

  return latestDateByEventId;
}

/**
 * For each event, when it was resolved this time (getEventEndDateForCurrentState):
 * an event whose latest state is not resolved has none.
 */
export function getResolvedAtByEventId(
  timelines: Array<EventTimelineDate>,
  resolvedStateIds: Array<string>,
): Record<string, Date> {
  const timelinesByEventId: Map<
    string,
    Array<EventStateTimelineDate>
  > = new Map();

  for (const timeline of timelines) {
    if (!timeline.eventId) {
      continue;
    }

    const eventTimelines: Array<EventStateTimelineDate> =
      timelinesByEventId.get(timeline.eventId) || [];

    eventTimelines.push({
      stateId: timeline.stateId,
      startsAt: timeline.startsAt,
    });

    timelinesByEventId.set(timeline.eventId, eventTimelines);
  }

  const resolvedAtByEventId: Record<string, Date> = {};

  for (const [eventId, eventTimelines] of timelinesByEventId) {
    const resolvedAt: Date | undefined = getEventEndDateForCurrentState(
      eventTimelines,
      resolvedStateIds,
    );

    if (resolvedAt) {
      resolvedAtByEventId[eventId] = resolvedAt;
    }
  }

  return resolvedAtByEventId;
}

/**
 * What an alerts or incidents list's Resolved column shows for a row
 * (#13650): when it was resolved this time (getResolvedAtByEventId), once it
 * is resolved and its timeline has been read. Nothing while it is not
 * resolved, nor while that is still being read: the quiet dash, as its
 * Duration waits too.
 */
export function getResolvedAtShown(data: {
  isResolved: boolean;
  isLoading: boolean;
  resolvedAt: Date | undefined;
}): Date | undefined {
  if (!data.isResolved || data.isLoading || !data.resolvedAt) {
    return undefined;
  }

  return data.resolvedAt;
}

/**
 * Return an event's completion date only when its latest state is resolved:
 * the moment it became resolved this time. `resolvedStateIds` are the
 * project's states that count as resolved - its resolved state and any
 * state placed after it (Common/Utils/ResolvedState) - so moving on from
 * "Resolved" to "Closed" does not move the end. An event that was resolved
 * and subsequently reopened must keep counting.
 */
export function getEventEndDateForCurrentState(
  timelines: Array<EventStateTimelineDate>,
  resolvedStateIds: Array<string>,
): Date | undefined {
  if (resolvedStateIds.length === 0) {
    return undefined;
  }

  const resolved: Set<string> = new Set(resolvedStateIds);

  // Dated entries oldest first; a later entry in the list wins a tie.
  const dated: Array<EventStateTimelineDate> = timelines
    .map((timeline: EventStateTimelineDate, index: number) => {
      return { timeline, index };
    })
    .filter((entry: { timeline: EventStateTimelineDate }) => {
      return Boolean(entry.timeline.startsAt);
    })
    .sort(
      (
        a: { timeline: EventStateTimelineDate; index: number },
        b: { timeline: EventStateTimelineDate; index: number },
      ) => {
        return (
          a.timeline.startsAt!.getTime() - b.timeline.startsAt!.getTime() ||
          a.index - b.index
        );
      },
    )
    .map((entry: { timeline: EventStateTimelineDate }) => {
      return entry.timeline;
    });

  let endDate: Date | undefined = undefined;

  // Back from the latest entry, through the resolved states it is in now.
  for (let index: number = dated.length - 1; index >= 0; index--) {
    const timeline: EventStateTimelineDate = dated[index]!;

    if (!timeline.stateId || !resolved.has(timeline.stateId)) {
      break;
    }

    endDate = timeline.startsAt;
  }

  return endDate;
}

/*
 * Where an incident or an alert stands now, by its latest dated state:
 * resolved (a state that counts as resolved - Common/Utils/ResolvedState),
 * acknowledged (one that counts as acknowledged short of resolved -
 * Common/Utils/AcknowledgedState), or open. What its page offers follows
 * it: nothing asks to acknowledge what is acknowledged, or what to do
 * right now about what is resolved.
 */
export enum EventStanding {
  Open = "Open",
  Acknowledged = "Acknowledged",
  Resolved = "Resolved",
}

/*
 * Undefined while the event has no dated state to tell by: then nothing
 * is assumed of it. The latest state is read as getEventEndDateForCurrentState
 * reads it: by its start, a later entry in the list winning a tie.
 */
export function getEventStanding(data: {
  timelines: Array<EventStateTimelineDate>;
  acknowledgedStateIds: Array<string>;
  resolvedStateIds: Array<string>;
}): EventStanding | undefined {
  let latest: EventStateTimelineDate | undefined = undefined;

  for (const timeline of data.timelines) {
    if (!timeline.startsAt) {
      continue;
    }

    if (!latest || timeline.startsAt.getTime() >= latest.startsAt!.getTime()) {
      latest = timeline;
    }
  }

  if (!latest || !latest.stateId) {
    return undefined;
  }

  if (data.resolvedStateIds.includes(latest.stateId)) {
    return EventStanding.Resolved;
  }

  if (data.acknowledgedStateIds.includes(latest.stateId)) {
    return EventStanding.Acknowledged;
  }

  return EventStanding.Open;
}
