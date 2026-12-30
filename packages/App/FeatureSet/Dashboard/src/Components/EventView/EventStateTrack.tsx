import { Black } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import RecordActorType from "Common/Types/Database/RecordActor";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import { getRecordActorText } from "Common/UI/Components/Detail/DetailRecordLine";
import IsolatedLine from "Common/UI/Components/IsolatedText/IsolatedLine";
import RecordActorPicture from "Common/UI/Components/RecordActor/RecordActorPicture";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { translateRecordName } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import React, { FunctionComponent, ReactElement } from "react";
import {
  EVENT_MOVED_AUTOMATICALLY,
  EventOpenedBy,
  EventStateEntry,
  EventStateMover,
  EventStateNotesInput,
  EventStateStanding,
  EventStateStep,
  getEventOpener,
  getEventStateNotes,
  getEventStateSteps,
  getEventStateTimeTexts,
} from "../../Utils/EventStateSteps";
import { atContainerWidth, estimateTextWidthEm } from "./EventHeaderLayout";

/*
 * WHERE A RECORD STANDS, AND HOW IT GOT THERE (#22021).
 *
 * The strip in the header of an incident, an alert, an episode or a
 * maintenance event: the project's states in their order, each a dot on one
 * line, and under each state the record came into when that was, who or what
 * moved it there and how long after the start. Only the state the record is
 * in has its colour and bold words; the ones it left are gray, and the ones
 * ahead of it, or passed over, a hollow dot and a name.
 *
 * The states stand side by side where the header has room for the longest
 * word of each. A header too narrow for that - a phone's, or one of a
 * project with many states - draws them as a list, one under the other. The
 * header asks the same question (getEventStateTrackAcrossWidth), as its top
 * row says the state in a pill where the strip is a list.
 */

export interface EventStateTrackState {
  id: string;
  name: string;
  color: Color;
}

// What is known of a record's way through its states.
export interface EventStateProgress extends EventStateNotesInput {
  // Its state timeline, in any order.
  entries: Array<EventStateEntry>;
  // When it was opened, and by whom: declared, or created.
  startedAt?: Date | undefined;
  openedBy?: EventOpenedBy | undefined;
  // Being in one of these answers it: acknowledged, and every state after it.
  answeredStateIds?: Array<string> | undefined;
  resolvedStateIds?: Array<string> | undefined;
}

export interface ComponentProps {
  // The states the record walks down, in their order.
  states: Array<EventStateTrackState>;
  currentStateId?: string | undefined;
  // The list they are of, for how their names read.
  stateList: StateListType;
  progress?: EventStateProgress | undefined;
}

// A date with its time and zone, "Sep 14, 6:06 PM UTC", in small type.
const COLUMN_MIN_WIDTH_PX: number = 112;
const COLUMN_GAP_PX: number = 12;
const NAME_FONT_SIZE_PX: number = 14;
// The header's own padding (sm:px-5).
const HEADER_PADDING_PX: number = 40;
const PX_PER_REM: number = 16;
const BETWEEN_WORDS: RegExp = /[\s\u00ad-]+/u;

/*
 * The widths, in rem, the strip can go from a list to side by side at: every
 * 2rem, so the stylesheet holds a rule for each (atContainerWidth).
 */
export const EVENT_STATE_TRACK_WIDTHS_REM: ReadonlyArray<number> = Array.from(
  { length: 31 },
  (_value: unknown, index: number): number => {
    return 20 + index * 2;
  },
);

/*
 * The least room each state's column needs, in pixels: the longest word of
 * its name, so a name is broken between its words and never inside one.
 */
export function getEventStateTrackColumnWidths(
  names: Array<string>,
): Array<number> {
  return names.map((name: string): number => {
    const longestWord: number = Math.max(
      0,
      ...name.split(BETWEEN_WORDS).map((word: string): number => {
        return estimateTextWidthEm(word) * NAME_FONT_SIZE_PX;
      }),
    );

    return Math.max(
      COLUMN_MIN_WIDTH_PX,
      Math.ceil(longestWord) + COLUMN_GAP_PX,
    );
  });
}

/*
 * The header's width, in rem, from which its states stand side by side, or
 * null where even the widest header draws them as a list.
 */
export function getEventStateTrackAcrossWidth(
  names: Array<string>,
): number | null {
  const neededPx: number = getEventStateTrackColumnWidths(names).reduce(
    (sum: number, width: number): number => {
      return sum + width;
    },
    HEADER_PADDING_PX,
  );

  return (
    EVENT_STATE_TRACK_WIDTHS_REM.find((widthRem: number): boolean => {
      return widthRem * PX_PER_REM >= neededPx;
    }) ?? null
  );
}

const NAME_CLASS_NAMES: Record<EventStateStanding, string> = {
  current: "font-semibold text-gray-900",
  reached: "font-medium text-gray-600",
  skipped: "text-gray-500",
  upcoming: "text-gray-500",
};

export interface EventStateTrackClassNames {
  track: string;
  step: string;
  // A state's dot, and the line from it to the next one.
  rail: string;
  dot: string;
  line: string;
  // What is said of the state; every one but the last has room under it.
  details: string;
  detailsBeforeNext: string;
  nameRow: string;
}

/*
 * How the strip is laid out: a list, and side by side from the width given
 * (null: never). The header's loading picture is laid out by the same.
 *
 * tailwind-runtime-classes: [@container(min-width:{20..80..2}rem)]:{grid,block,hidden,max-w-none,w-full,flex-row,h-0.5,w-auto,mx-1.5,pb-0,pe-3,pt-2}
 */
export function getEventStateTrackClassNames(
  acrossWidthRem: number | null,
): EventStateTrackClassNames {
  const across: (classes: string) => string = (classes: string): string => {
    return acrossWidthRem === null
      ? ""
      : ` ${atContainerWidth(acrossWidthRem, classes)}`;
  };

  return {
    track: `flex max-w-xl flex-col${across("grid max-w-none")}`,
    step: `flex min-w-0 gap-3${across("block")}`,
    rail: `flex w-3 shrink-0 flex-col items-center${across("w-full flex-row")}`,
    dot: "my-1 h-3 w-3 shrink-0 rounded-full",
    line: `w-0.5 flex-1 rounded-full${across("mx-1.5 h-0.5 w-auto")}`,
    details: `min-w-0 flex-1${across("pe-3 pt-2")}`,
    detailsBeforeNext: `pb-3${across("pb-0")}`,
    nameRow: `flex items-baseline justify-between gap-3${across("block")}`,
  };
}

// The columns, where the states stand side by side.
export function getEventStateTrackColumns(names: Array<string>): string {
  return getEventStateTrackColumnWidths(names)
    .map((width: number): string => {
      return `minmax(${width / PX_PER_REM}rem, 1fr)`;
    })
    .join(" ");
}

const EventStateTrack: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { startedAt, openedBy }: Partial<EventStateProgress> =
    props.progress || {};

  const names: Array<string> = props.states.map(
    (state: EventStateTrackState): string => {
      return translateRecordName(translator, props.stateList, state.name);
    },
  );
  const steps: Array<EventStateStep> = getEventStateSteps({
    stateIds: props.states.map((state: EventStateTrackState): string => {
      return state.id;
    }),
    entries: props.progress?.entries || [],
    currentStateId: props.currentStateId,
    startedAt: startedAt,
    startedBy: openedBy && getEventOpener(openedBy),
    answeredStateIds: props.progress?.answeredStateIds,
    resolvedStateIds: props.progress?.resolvedStateIds,
  });
  const times: Array<string | undefined> = getEventStateTimeTexts(
    steps.map((step: EventStateStep): Date | undefined => {
      return step.reachedAt;
    }),
  );

  const classNames: EventStateTrackClassNames = getEventStateTrackClassNames(
    getEventStateTrackAcrossWidth(names),
  );

  const getMover: (mover: EventStateMover) => ReactElement = (
    mover: EventStateMover,
  ): ReactElement => {
    const text: string =
      mover.probeName ||
      (mover.by.type === RecordActorType.System
        ? translator.translateTerm(EVENT_MOVED_AUTOMATICALLY)
        : getRecordActorText(mover.by, translator));

    return (
      <span
        className="flex min-w-0 max-w-full items-start gap-1.5"
        data-testid="event-state-track-mover"
      >
        <RecordActorPicture
          actor={mover.by}
          userId={mover.userId}
          hasProfilePicture={mover.hasProfilePicture}
          icon={mover.probeName ? IconProp.Signal : undefined}
          size="mini"
          className="mt-px"
        />
        <IsolatedLine as="span" text={text} className="min-w-0 break-words" />
      </span>
    );
  };

  const getStep: (step: EventStateStep, index: number) => ReactElement = (
    step: EventStateStep,
    index: number,
  ): ReactElement => {
    const state: EventStateTrackState = props.states[index]!;
    const isCurrent: boolean = step.standing === "current";
    const isLast: boolean = index === steps.length - 1;
    // The line to the next state, once the record went on from this one.
    const isLineWalked: boolean =
      !isLast && steps[index + 1]!.standing !== "upcoming";
    const color: string = (state.color || Black).toString();

    return (
      <li
        key={`${state.id}-${index}`}
        className={classNames.step}
        data-standing={step.standing}
        aria-current={isCurrent ? "step" : undefined}
      >
        <span aria-hidden="true" className={classNames.rail}>
          <span
            data-testid="event-state-track-dot"
            className={`${classNames.dot} ${
              isCurrent
                ? ""
                : step.standing === "reached"
                  ? "bg-gray-400"
                  : "border-2 border-gray-300 bg-white"
            }`}
            style={
              isCurrent
                ? {
                    backgroundColor: color,
                    boxShadow: `0 0 0 3px color-mix(in srgb, ${color} 25%, transparent)`,
                  }
                : undefined
            }
          />
          {!isLast && (
            <span
              className={`${classNames.line} ${
                isLineWalked ? "bg-gray-400" : "bg-gray-200"
              }`}
            />
          )}
        </span>
        <div
          className={`text-xs leading-[1.125rem] text-gray-500 ${
            classNames.details
          } ${isLast ? "" : classNames.detailsBeforeNext}`}
        >
          <div className={classNames.nameRow}>
            <IsolatedLine
              as="span"
              dataTestId="event-state-track-name"
              text={names[index]!}
              className={`block min-w-0 break-words text-sm leading-5 ${
                NAME_CLASS_NAMES[step.standing]
              }`}
            >
              {names[index]}
              {/* Its hollow dot says it to the eye. */}
              {step.standing === "skipped" && !step.wasReachedBefore && (
                <span className="sr-only">
                  {` ${translator.translateText("Skipped")}`}
                </span>
              )}
            </IsolatedLine>
            {step.reachedAt && (
              <time
                dateTime={step.reachedAt.toISOString()}
                title={OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                  step.reachedAt,
                )}
                className={`block shrink-0 tabular-nums ${
                  isCurrent ? "font-medium text-gray-900" : "text-gray-600"
                }`}
              >
                {times[index]}
              </time>
            )}
          </div>
          {step.mover && getMover(step.mover)}
          {getEventStateNotes(step, props.progress || {}, translator).map(
            (note: string): ReactElement => {
              return (
                <span
                  key={note}
                  className="block"
                  data-testid="event-state-track-note"
                >
                  {note}
                </span>
              );
            },
          )}
        </div>
      </li>
    );
  };

  return (
    <ol
      aria-label={translator.translateText("State progress")}
      data-testid="event-state-track"
      className={classNames.track}
      style={{ gridTemplateColumns: getEventStateTrackColumns(names) }}
    >
      {steps.map(getStep)}
    </ol>
  );
};

export default EventStateTrack;
