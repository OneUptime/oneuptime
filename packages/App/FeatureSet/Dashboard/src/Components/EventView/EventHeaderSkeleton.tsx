import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import { formatEventDurationParts } from "../../Utils/EventDuration";
import {
  EVENT_HEADER_BUTTONS_CLASS_NAME,
  EVENT_HEADER_CLASS_NAME,
  EVENT_HEADER_FACT_CLASS_NAME,
  EVENT_HEADER_USUAL_DURATION,
  EVENT_HEADER_PHONE_WIDTH_REM,
  EVENT_HEADER_QUIET_ACTIONS_CLASS_NAME,
  EVENT_HEADER_TOP_SECTION_CLASS_NAME,
  EventHeaderActionWidthInput,
  EventHeaderTopRowClassNames,
  atContainerWidth,
  getEventHeaderActionsBesideWidth,
  getEventHeaderFactsClassName,
  getEventHeaderTopRowClassNames,
} from "./EventHeaderLayout";
import {
  EventStateTrackClassNames,
  getEventStateTrackAcrossWidth,
  getEventStateTrackClassNames,
  getEventStateTrackColumns,
} from "./EventStateTrack";

export interface ComponentProps {
  testId: string;
  /*
   * Read to a screen reader while the header loads: "Loading incident
   * status". Left out where the page around it already says it loads (the
   * overview's own skeleton), so it is said once.
   */
  loadingText?: string | undefined;
  /*
   * How many state buttons, quiet actions after them and facts the loaded
   * header is likely to have.
   */
  buttonCount?: number | undefined;
  quietActionCount?: number | undefined;
  factCount?: number | undefined;
  /*
   * The hero is no event's but a monitor's or an SLO's: a headline and a line
   * under it, where an event has its strip of states.
   */
  hasHeadline?: boolean | undefined;
}

type RangeFunction = (count: number) => Array<number>;

const range: RangeFunction = (count: number): Array<number> => {
  return Array.from({ length: count }, (_value: unknown, index: number) => {
    return index;
  });
};

// Deterministic widths, so the placeholder never flickers on re-render.
const BUTTON_WIDTHS: Array<string> = ["w-32", "w-24"];
const QUIET_ACTION_WIDTHS: Array<string> = ["w-20", "w-28", "w-24"];
const VALUE_WIDTHS: Array<string> = ["w-20", "w-28", "w-32", "w-24", "w-28"];

/*
 * A button's place, sized as a loaded button is: on a phone's header it
 * grows from its width to share the row, wider it keeps its width. (No
 * fixed minimum: the placeholder holds nothing a phone could not fit.)
 * Put together (atContainerWidth), so the stylesheet is built with it
 * (Common/UI/esbuild-tailwind.js):
 * tailwind-runtime-classes: [@container(min-width:36rem)]:flex-none
 */
const SKELETON_BUTTON_CLASS_NAME: string = `h-9 max-w-full flex-auto rounded-md bg-gray-100 ${atContainerWidth(
  EVENT_HEADER_PHONE_WIDTH_REM,
  "flex-none",
)}`;

/*
 * What a header most often says, in the reader's words, for the placeholder
 * to be laid out by: its state buttons and the quiet actions after them, a
 * severity - its name is the project's own - and the states of the strip.
 */
export const EVENT_HEADER_SKELETON_BUTTON_LABELS: ReadonlyArray<string> = [
  translationKey("Acknowledge"),
  translationKey("Resolve"),
];
export const EVENT_HEADER_SKELETON_QUIET_LABELS: ReadonlyArray<string> = [
  translationKey("Add Note"),
  translationKey("Declare Incident"),
  translationKey("Join call"),
];
const SKELETON_SEVERITY: string = "SEV-2";
export const EVENT_HEADER_SKELETON_STATES: ReadonlyArray<string> = [
  translationKey("Created"),
  translationKey("Acknowledged"),
  translationKey("Resolved"),
];

/*
 * The width from which the buttons sit beside the pills, worked out as the
 * loaded header works it out (getEventHeaderActionsBesideWidth) for that
 * many of the usual ones.
 */
export function getEventHeaderSkeletonBesideWidth(
  data: { buttonCount: number; quietActionCount: number },
  translator: Translator,
): number | null {
  const getActions: (
    count: number,
    labels: ReadonlyArray<string>,
    isQuiet: boolean,
  ) => Array<EventHeaderActionWidthInput> = (
    count: number,
    labels: ReadonlyArray<string>,
    isQuiet: boolean,
  ): Array<EventHeaderActionWidthInput> => {
    return range(count).map((index: number): EventHeaderActionWidthInput => {
      return {
        label: translator.translateTerm(labels[index % labels.length]!),
        hasIcon: true,
        isQuiet: isQuiet,
      };
    });
  };

  return getEventHeaderActionsBesideWidth({
    pills: [SKELETON_SEVERITY],
    duration: {
      label: translator.translateTerm("Ongoing for"),
      value: formatEventDurationParts(
        EVENT_HEADER_USUAL_DURATION,
        translator.language,
      ),
    },
    actions: [
      ...getActions(
        data.buttonCount,
        EVENT_HEADER_SKELETON_BUTTON_LABELS,
        false,
      ),
      ...getActions(
        data.quietActionCount,
        EVENT_HEADER_SKELETON_QUIET_LABELS,
        true,
      ),
    ],
    hasMore: false,
  });
}

/*
 * The strip of states as a new record's is drawn (EventStateTrack), side by
 * side from the same width: when it came into its first state and who opened
 * it, and the names of the states ahead of it.
 */
const StateTrackPlaceholder: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const names: Array<string> = EVENT_HEADER_SKELETON_STATES.map(
    (name: string): string => {
      return translator.translateTerm(name);
    },
  );
  const classNames: EventStateTrackClassNames = getEventStateTrackClassNames(
    getEventStateTrackAcrossWidth(names),
  );

  return (
    <div
      data-testid="event-header-skeleton-track"
      className={`mt-4 ${classNames.track}`}
      style={{ gridTemplateColumns: getEventStateTrackColumns(names) }}
    >
      {names.map((name: string, index: number): ReactElement => {
        const isLast: boolean = index === names.length - 1;

        return (
          <div key={name} className={classNames.step}>
            <div className={classNames.rail}>
              <div className={`${classNames.dot} bg-gray-200`} />
              {!isLast && <div className={`${classNames.line} bg-gray-100`} />}
            </div>
            <div
              className={`${classNames.details} ${
                isLast ? "" : classNames.detailsBeforeNext
              }`}
            >
              <div className={classNames.nameRow}>
                <div className="flex h-5 items-center">
                  <div className="h-3.5 w-20 rounded bg-gray-200" />
                </div>
                {index === 0 && (
                  <div className="flex h-[1.125rem] items-center">
                    <div className="h-3 w-24 rounded bg-gray-100" />
                  </div>
                )}
              </div>
              {index === 0 && (
                <div className="flex h-[1.125rem] items-center">
                  <div className="h-3 w-28 rounded bg-gray-100" />
                </div>
              )}
            </div>
          </div>
        );
      })}
    </div>
  );
};

/*
 * Holds the header's place while its states and timeline load, drawn as the
 * loaded header is drawn (EventStatusPanel): the severity and how long with
 * the buttons beside them, the strip of states and the facts, on the same
 * card, laid out by the same width. Neither the swap from the page's
 * skeleton nor the swap to the real header moves the page.
 */
const EventHeaderSkeleton: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const buttonCount: number = props.buttonCount ?? 2;
  const quietActionCount: number = props.quietActionCount ?? 1;
  const factCount: number = props.factCount ?? 2;
  const isStatus: boolean = Boolean(props.loadingText);
  const topRow: EventHeaderTopRowClassNames = getEventHeaderTopRowClassNames({
    besideWidthRem: getEventHeaderSkeletonBesideWidth(
      { buttonCount: buttonCount, quietActionCount: quietActionCount },
      translator,
    ),
    hasMore: false,
  });

  return (
    <div
      role={isStatus ? "status" : undefined}
      aria-live={isStatus ? "polite" : undefined}
      data-testid={props.testId}
      className={EVENT_HEADER_CLASS_NAME}
    >
      {props.loadingText ? (
        <span className="sr-only">
          {translator.translateText(props.loadingText)}
        </span>
      ) : (
        <></>
      )}
      <div aria-hidden="true" className="motion-safe:animate-pulse">
        <div className={EVENT_HEADER_TOP_SECTION_CLASS_NAME}>
          {/*
           * The loaded header's top row (getEventHeaderTopRowClassNames):
           * the pills with the buttons beside them from the width that many
           * buttons need, and under them below it, filling their row on a
           * phone.
           */}
          <div className={topRow.row}>
            <div className={topRow.chips}>
              <div className="h-5 w-16 rounded-full bg-gray-100" />
              <div className="h-4 w-36 max-w-full rounded bg-gray-100" />
            </div>
            {buttonCount + quietActionCount > 0 ? (
              <div className={topRow.actions}>
                <div className={EVENT_HEADER_BUTTONS_CLASS_NAME}>
                  {range(buttonCount).map((button: number) => {
                    return (
                      <div
                        key={button}
                        className={`${SKELETON_BUTTON_CLASS_NAME} ${
                          BUTTON_WIDTHS[button % BUTTON_WIDTHS.length]
                        }`}
                      />
                    );
                  })}
                  {quietActionCount > 0 ? (
                    <div className={EVENT_HEADER_QUIET_ACTIONS_CLASS_NAME}>
                      {range(quietActionCount).map((action: number) => {
                        return (
                          <div
                            key={action}
                            className="flex h-9 items-center px-2.5"
                          >
                            <div
                              className={`h-4 rounded bg-gray-100 ${
                                QUIET_ACTION_WIDTHS[
                                  action % QUIET_ACTION_WIDTHS.length
                                ]
                              }`}
                            />
                          </div>
                        );
                      })}
                    </div>
                  ) : (
                    <></>
                  )}
                </div>
              </div>
            ) : (
              <></>
            )}
          </div>
          {props.hasHeadline ? (
            <div data-testid="event-header-skeleton-headline" className="mt-2">
              <div className="flex h-7 items-center">
                <div className="h-6 w-3/4 max-w-md rounded bg-gray-200" />
              </div>
              <div className="mt-1.5 flex h-6 items-center">
                <div className="h-3 w-full max-w-xl rounded bg-gray-100" />
              </div>
            </div>
          ) : (
            <StateTrackPlaceholder />
          )}
        </div>
        {factCount > 0 ? (
          <div className={getEventHeaderFactsClassName(factCount)}>
            {range(factCount).map((fact: number) => {
              /*
               * On the two rows a loaded fact spans, a line of a label's
               * height over a line of a value's, with the same space after
               * each.
               */
              return (
                <div key={fact} className={EVENT_HEADER_FACT_CLASS_NAME}>
                  <div className="self-end pb-1.5">
                    <div className="flex h-4 items-center">
                      <div className="h-3 w-24 max-w-full rounded bg-gray-100" />
                    </div>
                  </div>
                  <div className="pb-4">
                    <div
                      className={`h-5 max-w-full rounded bg-gray-100 ${
                        VALUE_WIDTHS[fact % VALUE_WIDTHS.length]
                      }`}
                    />
                  </div>
                </div>
              );
            })}
          </div>
        ) : (
          <></>
        )}
      </div>
    </div>
  );
};

export default EventHeaderSkeleton;
