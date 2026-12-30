import RecordActorType, {
  RecordActorUtil,
} from "Common/Types/Database/RecordActor";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";
import { RecordActivityActor } from "Common/UI/Components/Detail/DetailRecordActivity";
import {
  Translator,
  composedValue,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import {
  EventDurationPart,
  EventStateTimelineDate,
  LESS_THAN_A_MINUTE,
  TABLE_DURATION_MAX_UNITS,
  formatEventDurationParts,
  getEventDurationParts,
} from "./EventDuration";
import {
  EventTimeParts,
  getAcknowledgedAfterPagingText,
  getEventTimeParts,
  getImpactBeforeStartText,
} from "./EventOverview";

/*
 * THE WAY OF A RECORD THROUGH ITS STATES (#22021).
 *
 * The header of an incident, an alert, an episode or a maintenance event
 * draws the project's states as one strip (EventStateTrack), and under each
 * state the record came into it says when that was, who or what moved it
 * there and how long after the start. Those times stood in a card of their
 * own under the header, away from the states they belong to, so the page
 * told where the record stands three times over.
 *
 * What there is to say of each state is worked out here, free of React:
 *
 *   - The state the record started in says when and by whom it was opened:
 *     an incident can be declared after the fact, so that is the record's
 *     own start and not when its first row was written.
 *   - A state the record was moved past without being in it ("Acknowledged",
 *     of an alert resolved straight away) is skipped. It is never drawn as
 *     reached.
 *   - An episode can be opened again, back in its first state: OneUptime does
 *     that when a rule finds one more incident or alert for it
 *     (Common/Utils/StateMove). The states after the first are ahead of it
 *     once more, and what stands under them is of this time. How long after
 *     the start it first came into each of them is said all the same: a
 *     reopening makes nobody's first answer slower.
 */

// Said of what OneUptime did by itself: a monitor's criteria, a rule.
export const EVENT_MOVED_AUTOMATICALLY: string =
  translationKey("Automatically");

// Who or what moved a record into a state.
export interface EventStateMover {
  // What it was, by kind, with the person's name when it was one.
  by: RecordActivityActor;
  // The probe whose check raised the record, named in OneUptime's place.
  probeName?: string | undefined;
  // The person's, for their picture.
  userId?: string | undefined;
  hasProfilePicture: boolean;
}

// One row of a record's state timeline.
export interface EventStateEntry extends EventStateTimelineDate {
  mover?: EventStateMover | undefined;
}

interface MoverPerson {
  id?: ObjectID | null | undefined;
  name?: { toString: () => string } | undefined;
  email?: { toString: () => string } | undefined;
  profilePictureId?: unknown;
}

// What a row says of who made it (Common/Types/Database/RecordActor).
export interface EventStateRowAuthor {
  createdByActorType?: unknown;
  createdByUserId?: { toString: () => string } | undefined;
  createdByUser?: MoverPerson | undefined;
}

// What a read of a state timeline asks for to say it.
export const EVENT_STATE_ROW_AUTHOR_SELECT: {
  createdByActorType: true;
  createdByUserId: true;
  createdByUser: { name: true; email: true; profilePictureId: true };
} = {
  createdByActorType: true,
  createdByUserId: true,
  createdByUser: { name: true, email: true, profilePictureId: true },
};

const getPersonName: (
  person: MoverPerson | null | undefined,
) => string | undefined = (
  person: MoverPerson | null | undefined,
): string | undefined => {
  return (
    person?.name?.toString().trim() ||
    person?.email?.toString().trim() ||
    undefined
  );
};

/*
 * Who or what made a row of the timeline, or undefined when that is not on
 * record. A row from before OneUptime kept what made a change names a person
 * or nobody, and nobody is never read as somebody.
 */
export const getEventStateMover: (
  row: EventStateRowAuthor,
) => EventStateMover | undefined = (
  row: EventStateRowAuthor,
): EventStateMover | undefined => {
  const userId: string | undefined =
    row.createdByUserId?.toString() || row.createdByUser?.id?.toString();
  const type: RecordActorType | null =
    RecordActorUtil.readType(row.createdByActorType) ||
    (userId ? RecordActorType.User : null);

  if (!type) {
    return undefined;
  }

  return {
    by: { type: type, personName: getPersonName(row.createdByUser) },
    userId: userId,
    hasProfilePicture: Boolean(row.createdByUser?.profilePictureId),
  };
};

/*
 * A record's state timeline as its header reads it. Each kind of record keeps
 * the state in a column of its own (`alertStateId`, `incidentStateId`), so
 * the caller says which one.
 */
export const getEventStateEntries: <
  T extends EventStateRowAuthor & { startsAt?: Date | undefined },
>(
  timeline: Array<T>,
  getStateId: (row: T) => ObjectID | undefined,
) => Array<EventStateEntry> = <
  T extends EventStateRowAuthor & { startsAt?: Date | undefined },
>(
  timeline: Array<T>,
  getStateId: (row: T) => ObjectID | undefined,
): Array<EventStateEntry> => {
  return timeline.map((row: T): EventStateEntry => {
    return {
      stateId: getStateId(row)?.toString(),
      startsAt: row.startsAt,
      mover: getEventStateMover(row),
    };
  });
};

// What a record says of who opened it.
export interface EventOpenedBy {
  // The probe whose check raised it.
  probe?: { name?: string | undefined } | undefined | null;
  user?: MoverPerson | undefined | null;
  // OneUptime opened it by itself: a monitor's criteria, a grouping rule.
  isCreatedAutomatically?: boolean | undefined;
}

/*
 * Who opened a record, where the record says more of it than the first row
 * of its timeline does: the probe that raised it, by name; the person; or
 * OneUptime itself. Undefined leaves it to the row.
 */
export const getEventOpener: (
  openedBy: EventOpenedBy,
) => EventStateMover | undefined = (
  openedBy: EventOpenedBy,
): EventStateMover | undefined => {
  const probeName: string | undefined = openedBy.probe?.name?.trim();

  if (probeName) {
    return {
      by: { type: RecordActorType.System },
      probeName: probeName,
      hasProfilePicture: false,
    };
  }

  const personName: string | undefined = getPersonName(openedBy.user);

  if (personName) {
    return {
      by: { type: RecordActorType.User, personName: personName },
      userId: openedBy.user?.id?.toString(),
      hasProfilePicture: Boolean(openedBy.user?.profilePictureId),
    };
  }

  return openedBy.isCreatedAutomatically
    ? { by: { type: RecordActorType.System }, hasProfilePicture: false }
    : undefined;
};

export type EventStateStanding = "reached" | "current" | "skipped" | "upcoming";

// The record had been resolved, and was opened again.
export interface EventReopening {
  // The last time it was, and how many times it has been.
  at: Date;
  count: number;
}

export interface EventStateStep {
  standing: EventStateStanding;
  /*
   * When the record came into the state and what moved it there, since it was
   * last opened again. Undefined for a state it has not been in since then.
   */
  reachedAt?: Date | undefined;
  mover?: EventStateMover | undefined;
  /*
   * How long after the start it first came into the state, for every state
   * after the one it started in.
   */
  firstReachedAfter?: Array<EventDurationPart> | undefined;
  // It had been in the state before it was last opened again.
  wasReachedBefore: boolean;
  // The state the record started in, and when it was last put back into it.
  isStart: boolean;
  reopening?: EventReopening | undefined;
  // When it was first answered, on the state that did: acknowledged, or later.
  firstAnsweredAt?: Date | undefined;
}

export interface EventStateStepsInput {
  // The states of the strip, in their order.
  stateIds: Array<string>;
  // The record's state timeline, in any order.
  entries: Array<EventStateEntry>;
  currentStateId?: string | undefined;
  // When the record started; its first entry's time when left out.
  startedAt?: Date | undefined;
  startedBy?: EventStateMover | undefined;
  // Being in one of these answers the record: acknowledged, and all after it.
  answeredStateIds?: Array<string> | undefined;
  // The states that count as resolved (Common/Utils/ResolvedState).
  resolvedStateIds?: Array<string> | undefined;
}

type DatedEntry = EventStateEntry & { startsAt: Date; stateId: string };

/*
 * The record's stays in its states, in order. Two rows of one state in a row
 * are one stay in it, and a row without a date or a state cannot be placed.
 */
const getStays: (entries: Array<EventStateEntry>) => Array<DatedEntry> = (
  entries: Array<EventStateEntry>,
): Array<DatedEntry> => {
  return entries
    .filter((entry: EventStateEntry): entry is DatedEntry => {
      return Boolean(entry.startsAt && entry.stateId);
    })
    .sort((a: DatedEntry, b: DatedEntry): number => {
      return a.startsAt.getTime() - b.startsAt.getTime();
    })
    .filter(
      (
        entry: DatedEntry,
        index: number,
        sorted: Array<DatedEntry>,
      ): boolean => {
        return sorted[index - 1]?.stateId !== entry.stateId;
      },
    );
};

export const getEventStateSteps: (
  input: EventStateStepsInput,
) => Array<EventStateStep> = (
  input: EventStateStepsInput,
): Array<EventStateStep> => {
  const stays: Array<DatedEntry> = getStays(input.entries);
  const start: DatedEntry | undefined = stays[0];
  const startedAt: Date | undefined = input.startedAt || start?.startsAt;

  // The stays the record began by going back up its list of states.
  const returns: Array<DatedEntry> = stays.filter(
    (stay: DatedEntry, index: number): boolean => {
      const before: DatedEntry | undefined = stays[index - 1];

      return Boolean(
        before &&
          input.stateIds.indexOf(stay.stateId) <
            input.stateIds.indexOf(before.stateId),
      );
    },
  );
  const lastReturn: DatedEntry | undefined = returns[returns.length - 1];
  const sinceLastReturn: Array<DatedEntry> = lastReturn
    ? stays.slice(stays.indexOf(lastReturn))
    : stays;

  const reopenings: Array<DatedEntry> = returns.filter(
    (stay: DatedEntry): boolean => {
      return (
        stay.stateId === start?.stateId &&
        (input.resolvedStateIds || []).includes(
          stays[stays.indexOf(stay) - 1]!.stateId,
        )
      );
    },
  );
  const lastReopening: DatedEntry | undefined =
    reopenings[reopenings.length - 1];

  const firstAnswer: DatedEntry | undefined = stays.find(
    (stay: DatedEntry): boolean => {
      return (input.answeredStateIds || []).includes(stay.stateId);
    },
  );

  const currentIndex: number = input.currentStateId
    ? input.stateIds.indexOf(input.currentStateId)
    : -1;

  return input.stateIds.map(
    (stateId: string, index: number): EventStateStep => {
      const isOwn: (stay: DatedEntry) => boolean = (
        stay: DatedEntry,
      ): boolean => {
        return stay.stateId === stateId;
      };

      const first: DatedEntry | undefined = stays.find(isOwn);
      const isStart: boolean = Boolean(first) && first === start;
      // It is opened once: the first state keeps when that was, and by whom.
      const stay: DatedEntry | undefined = isStart
        ? start
        : sinceLastReturn.find(isOwn);

      let standing: EventStateStanding = "upcoming";

      if (index === currentIndex) {
        standing = "current";
      } else if (index < currentIndex) {
        // Skipped is what the timeline says: without one, nobody knows.
        standing = stay || stays.length === 0 ? "reached" : "skipped";
      }

      return {
        standing: standing,
        reachedAt: isStart ? startedAt : stay?.startsAt,
        mover: (isStart ? input.startedBy : undefined) || stay?.mover,
        /*
         * One stamped before a start that was moved later by hand reads as
         * less than a minute, never as a time before the start.
         */
        firstReachedAfter:
          first && !isStart && startedAt
            ? getEventDurationParts(
                startedAt,
                first.startsAt.getTime() < startedAt.getTime()
                  ? startedAt
                  : first.startsAt,
                { maxUnits: TABLE_DURATION_MAX_UNITS },
              )
            : undefined,
        wasReachedBefore: Boolean(first) && !isStart && first !== stay,
        isStart: isStart,
        reopening:
          isStart && lastReopening
            ? { at: lastReopening.startsAt, count: reopenings.length }
            : undefined,
        firstAnsweredAt:
          first && first === firstAnswer ? first.startsAt : undefined,
      };
    },
  );
};

/*
 * What a strip counts from, in the words of the kind of record: an incident
 * is declared, an alert or an episode is created.
 */
export type EventStartWords = "created" | "declared";

export const FIRST_REACHED_TEMPLATES: Record<
  EventStartWords,
  {
    // Under the time the record came into the state.
    after: string;
    // For a state it had been in before it was opened again.
    firstAfter: string;
  }
> = {
  created: {
    after: translationKey("{{duration}} after it was created"),
    firstAfter: translationKey(
      "First reached {{duration}} after it was created",
    ),
  },
  declared: {
    after: translationKey("{{duration}} after it was declared"),
    firstAfter: translationKey(
      "First reached {{duration}} after it was declared",
    ),
  },
};

export const REOPENED_ONCE: string = translationKey("Reopened {{time}}");
export const REOPENED_MORE_THAN_ONCE: string = translationKey(
  "Reopened {{count}} times, last {{time}}",
);

/*
 * The times of a strip as they are read from its start: the day is said with
 * the first, and again only where it is another day than the time before it
 * ("Sep 14, 11:52 PM UTC", "11:58 PM", "Sep 15, 12:20 AM"). The first one
 * says the reader's time zone too. Undefined for a state without a time.
 */
export const getEventStateTimeTexts: (
  times: Array<Date | undefined>,
  now?: Date | undefined,
) => Array<string | undefined> = (
  times: Array<Date | undefined>,
  now?: Date | undefined,
): Array<string | undefined> => {
  let before: Date | undefined = undefined;

  return times.map((at: Date | undefined): string | undefined => {
    if (!at) {
      return undefined;
    }

    const parts: EventTimeParts = getEventTimeParts(at, now);
    let text: string = parts.dateTime;

    if (!before) {
      text = parts.zone ? `${parts.dateTime} ${parts.zone}` : parts.dateTime;
    } else if (OneUptimeDate.areOnTheSameLocalDay(before, at)) {
      text = parts.time;
    }

    before = at;

    return text;
  });
};

export interface EventStateNotesInput {
  /*
   * What the times are counted from. Left out for a maintenance event: it is
   * created days before it starts, and how long after says nothing.
   */
  startWords?: EventStartWords | undefined;
  // When customer impact began, where somebody recorded it.
  impactStartedAt?: Date | undefined;
  // When somebody was first paged about the record.
  firstPagedAt?: Date | undefined;
}

/*
 * The quiet lines under a state's time and who moved the record there, each
 * a sentence of its own: how long after the start the record first came into
 * it, how long after paging that was, how long impact had gone on when the
 * record was opened, and when it was last opened again.
 */
export const getEventStateNotes: (
  step: EventStateStep,
  input: EventStateNotesInput,
  translator: Translator,
) => Array<string> = (
  step: EventStateStep,
  input: EventStateNotesInput,
  translator: Translator,
): Array<string> => {
  const notes: Array<string | undefined> = [];
  const parts: Array<EventDurationPart> | undefined = step.firstReachedAfter;

  if (parts && input.startWords) {
    const templates: { after: string; firstAfter: string } =
      FIRST_REACHED_TEMPLATES[input.startWords];

    notes.push(
      translator.translateTemplate(
        step.wasReachedBefore ? templates.firstAfter : templates.after,
        {
          // The duration in the sentence's own language, as LiveDuration says it.
          duration: composedValue((sentence: Translator): string => {
            if (parts.length === 0) {
              return (
                sentence.translateText(LESS_THAN_A_MINUTE) || LESS_THAN_A_MINUTE
              );
            }

            return formatEventDurationParts(parts, sentence.language);
          }),
        },
      ),
    );
  }

  notes.push(
    getAcknowledgedAfterPagingText(
      {
        firstPagedAt: input.firstPagedAt,
        acknowledgedAt: step.firstAnsweredAt,
      },
      translator,
    ),
  );

  if (step.isStart) {
    notes.push(
      getImpactBeforeStartText(
        { impactStartedAt: input.impactStartedAt, startedAt: step.reachedAt },
        translator,
      ),
    );
  }

  if (step.reopening) {
    // With its day, where that is not the day the record was opened on.
    const time: string = getEventStateTimeTexts([
      step.reachedAt,
      step.reopening.at,
    ])[1]!;

    notes.push(
      step.reopening.count === 1
        ? translator.translateTemplate(REOPENED_ONCE, { time: time })
        : translator.translateTemplate(REOPENED_MORE_THAN_ONCE, {
            count: translator.formatNumber(step.reopening.count),
            time: time,
          }),
    );
  }

  return notes.filter((note: string | undefined): note is string => {
    return Boolean(note);
  });
};
