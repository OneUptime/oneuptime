import OneUptimeDate from "Common/Types/Date";
import {
  EventDurationPart,
  EventStateTimelineDate,
  LESS_THAN_A_MINUTE,
  TABLE_DURATION_MAX_UNITS,
  formatEventDurationParts,
  getEventDurationParts,
} from "./EventDuration";
import {
  Translator,
  composedValue,
  getGlobalTranslator,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import { recordNameInSentence } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";

/*
 * Pure helpers shared by the incident and alert overview pages: a record's
 * response times, and the small bits of text its header and its postmortem
 * say about them. Kept free of React and of API calls so they can be unit
 * tested in the App suite, which has no renderer.
 */

export interface EventResponseTimesInput {
  timelines: Array<EventStateTimelineDate>;
  // declaredAt for an incident, createdAt for an alert.
  startedAt?: Date | undefined;
  /*
   * The project's states a record is acknowledged but not yet resolved in:
   * its acknowledged state and any state placed after it, up to the resolved
   * one (AcknowledgedStateUtil.getAcknowledgedUnresolvedStateIds) - moving
   * straight into "Investigating" is an acknowledgement too.
   */
  acknowledgedStateIds?: Array<string> | undefined;
  /*
   * The project's states that count as resolved: its resolved state and any
   * state placed after it (Common/Utils/ResolvedState).
   */
  resolvedStateIds?: Array<string> | undefined;
}

export interface EventResponseTimes {
  // The explicit start, or the earliest timeline entry when there is none.
  startedAt?: Date | undefined;
  /*
   * When somebody first responded: the first acknowledgement, or the first
   * resolution if that came earlier (resolving an event answers it too).
   */
  acknowledgedAt?: Date | undefined;
  // The first resolution. A later reopen does not move it.
  resolvedAt?: Date | undefined;
  // True when acknowledgedAt comes from a resolution, not an acknowledgement.
  isAcknowledgedByResolution: boolean;
}

type GetDateFunction = (
  timelines: Array<EventStateTimelineDate>,
  stateId?: string | undefined,
) => Date | undefined;

/*
 * The earliest entry for a state. Timelines are usually sorted by startsAt,
 * but nothing here relies on it: a list that arrives unsorted (or with an
 * undated row) must still give the same answer.
 */
export const getFirstTimelineDateForState: GetDateFunction = (
  timelines: Array<EventStateTimelineDate>,
  stateId?: string | undefined,
): Date | undefined => {
  if (!stateId) {
    return undefined;
  }

  let firstDate: Date | undefined = undefined;

  for (const timeline of timelines) {
    if (timeline.stateId !== stateId || !timeline.startsAt) {
      continue;
    }

    if (!firstDate || timeline.startsAt.getTime() < firstDate.getTime()) {
      firstDate = timeline.startsAt;
    }
  }

  return firstDate;
};

/*
 * The earliest entry for any of the states: when the record first reached
 * one of them. Undefined when it never did.
 */
export const getFirstTimelineDateForStates: (
  timelines: Array<EventStateTimelineDate>,
  stateIds: Array<string> | undefined,
) => Date | undefined = (
  timelines: Array<EventStateTimelineDate>,
  stateIds: Array<string> | undefined,
): Date | undefined => {
  let firstDate: Date | undefined = undefined;

  for (const stateId of stateIds || []) {
    const reachedAt: Date | undefined = getFirstTimelineDateForState(
      timelines,
      stateId,
    );

    if (
      reachedAt &&
      (!firstDate || reachedAt.getTime() < firstDate.getTime())
    ) {
      firstDate = reachedAt;
    }
  }

  return firstDate;
};

export const getEarliestTimelineDate: GetDateFunction = (
  timelines: Array<EventStateTimelineDate>,
): Date | undefined => {
  let earliestDate: Date | undefined = undefined;

  for (const timeline of timelines) {
    if (!timeline.startsAt) {
      continue;
    }

    if (!earliestDate || timeline.startsAt.getTime() < earliestDate.getTime()) {
      earliestDate = timeline.startsAt;
    }
  }

  return earliestDate;
};

export const getEventResponseTimes: (
  input: EventResponseTimesInput,
) => EventResponseTimes = (
  input: EventResponseTimesInput,
): EventResponseTimes => {
  const startedAt: Date | undefined =
    input.startedAt || getEarliestTimelineDate(input.timelines);

  /*
   * The first move into a state that counts as acknowledged - the
   * acknowledged state or one placed after it - and the first into one that
   * counts as resolved.
   */
  const firstAcknowledgedAt: Date | undefined = getFirstTimelineDateForStates(
    input.timelines,
    input.acknowledgedStateIds,
  );

  const resolvedAt: Date | undefined = getFirstTimelineDateForStates(
    input.timelines,
    input.resolvedStateIds,
  );

  const isAcknowledgedByResolution: boolean = Boolean(
    resolvedAt &&
      (!firstAcknowledgedAt ||
        resolvedAt.getTime() < firstAcknowledgedAt.getTime()),
  );

  return {
    startedAt: startedAt,
    acknowledgedAt: isAcknowledgedByResolution
      ? resolvedAt
      : firstAcknowledgedAt,
    resolvedAt: resolvedAt,
    isAcknowledgedByResolution: isAcknowledgedByResolution,
  };
};

/*
 * "Not yet acknowledged": one sentence, looked up whole, with the state's
 * name read by its list (Common/Utils/DefaultRecordNames): one of
 * OneUptime's own names ("Acknowledged") goes in as a term, in the
 * reader's words and cased for the middle of the sentence, as the state's
 * badge reads it; a name the project gave its state reads as written -
 * "Not yet Mitigated", and a state named "Open" never the verb "Abrir".
 */
export const NOT_YET_IN_STATE_TEMPLATE: string = translationKey(
  "Not yet {{stateName}}",
);

export const getNotYetInStateText: (
  stateList: StateListType,
  stateName: string,
  translator?: Translator,
) => string = (
  stateList: StateListType,
  stateName: string,
  translator: Translator = getGlobalTranslator(),
): string => {
  return translator.translateTemplate(NOT_YET_IN_STATE_TEMPLATE, {
    stateName: recordNameInSentence(stateList, stateName.trim(), {
      inSentence: true,
    }),
  });
};

export interface AcknowledgedAfterPagingInput {
  /*
   * When somebody was first paged about the record (firstPagedAt), or
   * undefined when nobody was.
   */
  firstPagedAt?: Date | undefined;
  /*
   * When it was first acknowledged - or resolved, which answers it too
   * (getEventResponseTimes).
   */
  acknowledgedAt?: Date | undefined;
}

/*
 * How long after the first page a record was acknowledged, as the units of
 * the duration (getEventDurationParts): none under a minute, and at most the
 * two largest ("1 day, 2 hours"), so the line stays one short line under the
 * state's time. Null when there is nothing to say: nobody was paged, nobody
 * has acknowledged it yet, or it was acknowledged before anybody was paged.
 *
 * A record's times are counted from when it started, so an alert raised at
 * night and paged in the morning reads as hours; this is the part of it that
 * the people paged took.
 */
export const getAcknowledgedAfterPagingParts: (
  input: AcknowledgedAfterPagingInput,
) => Array<EventDurationPart> | null = (
  input: AcknowledgedAfterPagingInput,
): Array<EventDurationPart> | null => {
  if (!input.firstPagedAt || !input.acknowledgedAt) {
    return null;
  }

  if (input.acknowledgedAt.getTime() < input.firstPagedAt.getTime()) {
    return null;
  }

  return getEventDurationParts(input.firstPagedAt, input.acknowledgedAt, {
    maxUnits: TABLE_DURATION_MAX_UNITS,
  });
};

// What the state that answered it adds, for a record somebody was paged about.
export const ACKNOWLEDGED_AFTER_PAGING_TEMPLATE: string = translationKey(
  "{{duration}} after paging",
);

/*
 * "4 minutes after paging", in the reader's language, or undefined when
 * there is nothing to say (getAcknowledgedAfterPagingParts).
 */
export const getAcknowledgedAfterPagingText: (
  input: AcknowledgedAfterPagingInput,
  translator: Translator,
) => string | undefined = (
  input: AcknowledgedAfterPagingInput,
  translator: Translator,
): string | undefined => {
  const parts: Array<EventDurationPart> | null =
    getAcknowledgedAfterPagingParts(input);

  if (!parts) {
    return undefined;
  }

  return translator.translateTemplate(ACKNOWLEDGED_AFTER_PAGING_TEMPLATE, {
    // The duration in the sentence's own language, as LiveDuration says it.
    duration: composedValue((sentence: Translator): string => {
      if (parts.length === 0) {
        return sentence.translateText(LESS_THAN_A_MINUTE) || LESS_THAN_A_MINUTE;
      }

      return formatEventDurationParts(parts, sentence.language);
    }),
  });
};

// Keeps the words on either side of it on one line.
export const NON_BREAKING_SPACE: string = "\u00a0";

export interface EventTimeParts {
  // "Sep 14, 6:01 PM": the date and the time, each held together.
  dateTime: string;
  // "6:01 PM": the time alone.
  time: string;
  // "GMT": the reader's time zone at that moment, or "" when it has none.
  zone: string;
}

/*
 * When something happened to a record, short: "Sep 14, 6:01 PM" and "GMT", in
 * the reader's time zone and clock, with the year only when it was not this
 * year. The full stamp ("Sep 14, 2026, 6:01 PM GMT") does not fit under a
 * state's name in the header's strip (EventStateTrack).
 *
 * Where even this is too wide, it breaks after the date's comma - "Sep 14,"
 * over "6:01 PM" - and then before the zone, never inside the date, the time
 * or the zone: each holds together with no-break spaces.
 */
export const getEventTimeParts: (
  at: Date,
  now?: Date | undefined,
) => EventTimeParts = (at: Date, now?: Date | undefined): EventTimeParts => {
  const format: (date: Date, pattern: string) => string = (
    date: Date,
    pattern: string,
  ): string => {
    return OneUptimeDate.getDateAsCustomFormattedStringInTimezone({
      date: date,
      format: pattern,
    });
  };

  const isThisYear: boolean =
    format(at, "YYYY") ===
    format(now || OneUptimeDate.getCurrentDate(), "YYYY");

  const datePart: string = format(at, isThisYear ? "MMM D" : "MMM D, YYYY");
  const timePart: string = format(
    at,
    OneUptimeDate.getUserPrefers12HourFormat() ? "h:mm A" : "HH:mm",
  );
  const zone: string = OneUptimeDate.getZoneAbbrByTimezone(
    OneUptimeDate.getCurrentTimezone(),
    at,
  );

  const keepTogether: (text: string) => string = (text: string): string => {
    return text.split(" ").join(NON_BREAKING_SPACE);
  };

  /*
   * The comma of the script the date is written in: "14 سبتمبر، 06:01 م" in
   * Arabic and Persian, whose comma is turned. Joined with English's, it
   * read "14 سبتمبر, 06:01 م". Every other language keeps the
   * comma and space it had (OneUptimeDate.getDateTimeSeparator).
   */
  const comma: string = OneUptimeDate.getDateTimeSeparator(datePart);

  return {
    dateTime: `${keepTogether(datePart)}${comma}${keepTogether(timePart)}`,
    time: keepTogether(timePart),
    zone: keepTogether(zone || ""),
  };
};

export interface ImpactBeforeStartInput {
  /*
   * When customer impact began, as somebody recorded it (impactStartedAt):
   * never inferred, so usually empty.
   */
  impactStartedAt?: Date | undefined;
  // When the record was declared (incident) or created (alert).
  startedAt?: Date | undefined;
}

/*
 * How long customer impact had been going on when the record was declared -
 * the time to detect - as the units of the duration, at most the two
 * largest. Null when there is nothing to say: no impact start on record, or
 * one that began only once it was declared (nothing went undetected).
 */
export const getImpactBeforeStartParts: (
  input: ImpactBeforeStartInput,
) => Array<EventDurationPart> | null = (
  input: ImpactBeforeStartInput,
): Array<EventDurationPart> | null => {
  if (!input.impactStartedAt || !input.startedAt) {
    return null;
  }

  if (input.impactStartedAt.getTime() >= input.startedAt.getTime()) {
    return null;
  }

  return getEventDurationParts(input.impactStartedAt, input.startedAt, {
    maxUnits: TABLE_DURATION_MAX_UNITS,
  });
};

// What the first state adds when somebody recorded the impact's start.
export const IMPACT_BEFORE_START_TEMPLATE: string = translationKey(
  "{{duration}} after impact began",
);

/*
 * "3 minutes after impact began", in the reader's language, or undefined
 * when there is nothing to say (getImpactBeforeStartParts).
 */
export const getImpactBeforeStartText: (
  input: ImpactBeforeStartInput,
  translator: Translator,
) => string | undefined = (
  input: ImpactBeforeStartInput,
  translator: Translator,
): string | undefined => {
  const parts: Array<EventDurationPart> | null =
    getImpactBeforeStartParts(input);

  if (!parts) {
    return undefined;
  }

  return translator.translateTemplate(IMPACT_BEFORE_START_TEMPLATE, {
    // The duration in the sentence's own language, as LiveDuration says it.
    duration: composedValue((sentence: Translator): string => {
      if (parts.length === 0) {
        return sentence.translateText(LESS_THAN_A_MINUTE) || LESS_THAN_A_MINUTE;
      }

      return formatEventDurationParts(parts, sentence.language);
    }),
  });
};

export interface VisibleItems<T> {
  visible: Array<T>;
  hiddenCount: number;
}

/*
 * The first `maxVisible` items and how many were left out, for a "a, b +3
 * more" style summary. maxVisible below 1 still shows one item.
 */
export const splitVisibleItems: <T>(
  items: Array<T>,
  maxVisible: number,
) => VisibleItems<T> = <T>(
  items: Array<T>,
  maxVisible: number,
): VisibleItems<T> => {
  const limit: number = Math.max(1, Math.floor(maxVisible));
  const visible: Array<T> = items.slice(0, limit);

  return {
    visible: visible,
    hiddenCount: Math.max(0, items.length - visible.length),
  };
};
