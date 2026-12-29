import { ON_CALL_SECTION_LABEL_CLASS_NAME } from "../OnCallLabelClasses";
import { endsInCoverageWindow } from "./CoverageWindow";
import PersonColors, { getUserInitials } from "./LayerUserColors";
import { usePersonColors } from "./PersonColorScope";
import HandOffTimes from "./HandOffTimes";
import {
  formatDurationFromSeconds,
  formatHandOffEnd,
  formatHandOffInstant,
  formatHeadlineHandOffInstant,
  formatRelativeStart,
  formatShiftDuration,
  formatShiftInstant,
  formatWindowSpan,
} from "./LayerSummary";
import {
  OverrideScopeKind,
  describeShiftOverride,
} from "./OverridePresentation";
import Dictionary from "Common/Types/Dictionary";
import IconProp from "Common/Types/Icon/IconProp";
import OneUptimeDate from "Common/Types/Date";
import {
  CoverageGap,
  OnCallShift,
  ScheduleCoverageState,
  ScheduleCoverageStatus,
} from "Common/Types/OnCallDutyPolicy/ScheduleShiftUtil";
import DirectionArrow from "Common/UI/Components/DirectionArrow/DirectionArrow";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import React, { FunctionComponent, ReactElement } from "react";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";

export interface UserInfo {
  name: string;
  email: string;
}

/*
 * Holes shorter than this are real (the detector reports anything above the
 * engine's own ±1s seams) but too small to be worth a warning row each, so they
 * are collapsed into a single count. This is a DISPLAY threshold — it never
 * hides a gap from the coverage percentage or the gap count.
 */
const SHORT_GAP_SECONDS: number = 60;

// How many full-size gap warnings to list before collapsing the rest into a count.
const MAX_SHOWN_GAPS: number = 3;

/*
 * The small label over each part - "On call right now", "Up next",
 * "Upcoming hand-offs" - in the reading's own case. They were upper case
 * and letter-spaced, as no other label in the product is any more (a stat
 * tile's name has no capitals or tracking either), and grey-400 on white,
 * too pale to read.
 */
export const SECTION_LABEL_CLASS_NAME: string =
  ON_CALL_SECTION_LABEL_CLASS_NAME;

/*
 * The person a headline card names: their picture level with their name,
 * however many lines the card says under it - two in "Up next", one in "On
 * call right now" - so that the two cards line up. A name with no line under
 * it sits in the middle of its picture.
 */
export const HEADLINE_PERSON_CLASS_NAME: string =
  "mt-2.5 flex items-start gap-3";
export const HEADLINE_PERSON_WORDS_CLASS_NAME: string =
  "flex min-h-[2.5rem] min-w-0 flex-col justify-center";

/*
 * How far off the headline cards' hand-off is - "(1h left)", "(in 1
 * hour)" - or how long the next shift lasts, "(lasts 7d)", kept whole: a
 * phone broke it as "(in 1" / "hour)". It goes to the next line as one
 * piece, after a plain space, with no margin to indent that line.
 */
export const HEADLINE_RELATIVE_TIME_CLASS_NAME: string =
  "whitespace-nowrap text-gray-500";

/*
 * Said for a shift nobody is to take over in the weeks worked out: on its
 * own where there is no next shift, and where the next shift's end would be.
 */
const NO_FURTHER_HAND_OFFS_SENTENCE: string = translationKey(
  "No further hand-offs scheduled in the coming weeks.",
);

export const UPCOMING_HAND_OFFS_LIST_CLASS_NAME: string =
  "divide-y divide-gray-100 rounded-lg border border-gray-200 bg-white";

export interface ComponentProps {
  /*
   * Coverage shifts of the combined schedule (already override-applied),
   * sorted by start, computed over [now, windowEnd].
   */
  shifts: Array<OnCallShift>;
  now: Date;
  windowEnd: Date;
  timezone?: string | undefined;
  /*
   * userId -> display info for everyone who can appear (schedule users +
   * override substitutes).
   */
  userById: Dictionary<UserInfo>;
  /*
   * policyId -> policy name, so a shift produced by a POLICY-SCOPED override
   * can name the policy it is limited to. Omitted by callers that have no
   * overrides to describe.
   */
  policyNameById?: Dictionary<string> | undefined;
  /*
   * Pre-computed coverage state from ScheduleShiftUtil.getCoverageState. Passed
   * in rather than derived here so this component and the calendar grid beside
   * it can never disagree about whether the schedule is covered.
   */
  coverage: ScheduleCoverageState;
  // Link to the layers tab, offered as the remedy when no users are assigned.
  layersPageLink?: ReactElement | undefined;
  /*
   * Said under the gaps of a schedule that covers around the clock when
   * some of them are outside its layers' active hours: how to cover only
   * those hours (OnCallHoursSuggestion, #12654). Left out, nothing is said.
   */
  onCallHoursSuggestion?: ReactElement | undefined;
}

/*
 * What the Final Schedule says while a schedule that covers only its
 * layers' active hours is outside them (#12654): nobody is meant to be on
 * call, so it is no warning, and a page waits for the hours.
 */
export const OFF_HOURS_NOW_SENTENCE: string = translationKey(
  "Nobody is meant to be on call now. A page that finds nobody waits until the on-call hours begin.",
);

export const OFF_HOURS_NOW_TEST_ID: string = "final-schedule-off-hours-now";

const FinalScheduleSummary: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const colors: PersonColors = usePersonColors();
  const getName: (userId: string) => string = (userId: string): string => {
    const info: UserInfo | undefined = props.userById[userId];
    return (
      info?.name || info?.email || translator.translateTemplate("Unknown user")
    );
  };

  const getInitials: (userId: string) => string = (userId: string): string => {
    const info: UserInfo | undefined = props.userById[userId];
    return getUserInitials(info?.name || "", info?.email || "");
  };

  const current: OnCallShift | null = props.coverage.current;
  const next: OnCallShift | null = props.coverage.next;
  const gaps: Array<CoverageGap> = props.coverage.gaps;

  const hasKnownEnd: (shift: OnCallShift) => boolean = (
    shift: OnCallShift,
  ): boolean => {
    return endsInCoverageWindow(shift, props.windowEnd);
  };

  /*
   * Split the gaps into ones worth their own warning row and sub-minute slivers
   * (typically layers whose restriction windows are misaligned by seconds).
   * Both are counted in the coverage strip; only the first kind gets a row.
   */
  const notableGaps: Array<CoverageGap> = gaps.filter((gap: CoverageGap) => {
    return (
      OneUptimeDate.getDifferenceInSeconds(gap.end, gap.start) >=
      SHORT_GAP_SECONDS
    );
  });
  const shortGapCount: number = gaps.length - notableGaps.length;

  const upcoming: Array<OnCallShift> = props.shifts
    .filter((shift: OnCallShift) => {
      // future shifts only (the current one is already shown in the hero card)
      return props.now.getTime() < shift.start.getTime();
    })
    /*
     * Drop the first future shift: it is exactly what the "Up next" hero card
     * already shows (getCurrentAndNextShift picks the earliest future shift as
     * `next`), so listing it again here would render the same hand-off twice.
     */
    .slice(1, 7);

  const getAvatar: (userId: string, sizeClass: string) => ReactElement = (
    userId: string,
    sizeClass: string,
  ): ReactElement => {
    return (
      <span
        className={`inline-flex flex-shrink-0 items-center justify-center rounded-full font-semibold ${sizeClass}`}
        style={colors.getAvatarStyle(userId)}
      >
        {getInitials(userId)}
      </span>
    );
  };

  /*
   * The "this person is here because of an override" strip.
   *
   * A shift produced by an override names the right person to page, and that is
   * exactly why it needs annotating: on its own it is indistinguishable from a
   * shift the rotation produced, so a reader has no way to know that the roster
   * says somebody else and that the substitution expires. Both halves are shown
   * - who was overridden, and how far the override reaches.
   */
  const getOverrideStrip: (
    shift: OnCallShift,
    testId: string,
  ) => ReactElement | null = (
    shift: OnCallShift,
    testId: string,
  ): ReactElement | null => {
    if (!shift.override) {
      return null;
    }

    const described: {
      originalName: string;
      scope: { kind: OverrideScopeKind; label: string; detail: string };
      coveringLabel: string;
      isSkip: boolean;
    } = describeShiftOverride({
      override: shift.override,
      userInfoById: props.userById,
      policyNameById: props.policyNameById || {},
    });

    /*
     * A skip says why it is this person: nobody was named, so they are next
     * in the rotation - "Next in the rotation · Covering for Alex Kim" - and
     * the window is the time the person is away. ("Skipped" here read as if
     * this person had been skipped.)
     */
    return (
      <div
        data-testid={testId}
        data-skip={described.isSkip ? "true" : "false"}
        className="mt-2.5 flex flex-wrap items-center gap-x-2 gap-y-1 rounded-lg bg-white/70 px-2 py-1.5 text-xs ring-1 ring-inset ring-indigo-200"
      >
        <span className="inline-flex items-center gap-1 font-semibold text-indigo-700">
          <Icon
            icon={
              described.isSkip ? IconProp.Forward : IconProp.ArrowUturnRight
            }
            className="h-3.5 w-3.5"
          />
          {described.isSkip
            ? translator.translateText("Next in the rotation")
            : translator.translateText("Override")}
        </span>
        <span className="text-gray-700">{described.coveringLabel}</span>
        <Pill
          text={described.scope.label}
          isUserContent={true}
          tone={
            described.scope.kind === OverrideScopeKind.Global
              ? PillTone.Neutral
              : PillTone.Warning
          }
          isDotHidden={true}
          tooltip={described.scope.detail}
          isTooltipUserContent={true}
        />
        <span className="basis-full text-[11px] text-gray-500">
          <TranslatedSentence
            template={
              described.isSkip
                ? "Away {{start}} {{arrow}} {{end}}"
                : "Override runs {{start}} {{arrow}} {{end}}"
            }
            values={{
              start: formatShiftInstant(
                shift.override.overrideStartsAt,
                props.timezone,
              ),
              end: formatShiftInstant(
                shift.override.overrideEndsAt,
                props.timezone,
              ),
            }}
            slots={{
              arrow: <DirectionArrow className="text-gray-300" />,
            }}
          />
        </span>
      </div>
    );
  };

  /*
   * The compact form of the same fact, for the upcoming hand-off rows where
   * there is room for one line and no more.
   */
  const getOverridePill: (shift: OnCallShift) => ReactElement | null = (
    shift: OnCallShift,
  ): ReactElement | null => {
    if (!shift.override) {
      return null;
    }

    const described: { coveringLabel: string; isSkip: boolean } =
      describeShiftOverride({
        override: shift.override,
        userInfoById: props.userById,
        policyNameById: props.policyNameById || {},
      });

    // A skip carries the strip's skip icon: nobody was named to cover.
    return (
      <span
        data-testid="upcoming-override-pill"
        data-skip={described.isSkip ? "true" : "false"}
        className="mt-0.5 flex max-w-full"
      >
        <Pill
          text={described.coveringLabel}
          isUserContent={true}
          tone={PillTone.Info}
          icon={described.isSkip ? IconProp.Forward : IconProp.ArrowUturnRight}
        />
      </span>
    );
  };

  /*
   * The remedy shown under "nobody is on call" depends on WHY nobody is on
   * call. Telling someone to "widen a layer's active hours" when the real
   * problem is that no user is assigned to any layer sends them to the wrong
   * screen entirely.
   */
  const getNoCoverageRemedy: () => ReactElement = (): ReactElement => {
    if (props.coverage.status === ScheduleCoverageStatus.NoUsers) {
      return (
        <p className="mt-1 text-xs text-amber-700">
          {translator.translateText(
            "No users are assigned to any layer in this schedule, so nobody will ever be paged and every alert routed here will go unanswered.",
          )}
          {props.layersPageLink ? (
            <>
              {" "}
              <TranslatedSentence
                template="Add users on the {{link}}."
                slots={{ link: props.layersPageLink }}
              />
            </>
          ) : null}
        </p>
      );
    }

    return (
      <p className="mt-1 text-xs text-amber-700">
        {translator.translateText(
          "Add a 24/7 fallback layer, or widen a layer's active hours, to close this gap.",
        )}
      </p>
    );
  };

  /*
   * Off hours (#12654): nobody is on call and nobody is meant to be. Calm,
   * as a schedule with somebody on call is, and saying when the hours begin
   * again and what becomes of a page until then.
   */
  const getOffHoursCard: () => ReactElement = (): ReactElement => {
    const beginAt: Date | null | undefined = props.coverage.onCallHoursBeginAt;

    return (
      <div
        className="rounded-xl border border-gray-200 bg-gray-50 p-4"
        data-testid={OFF_HOURS_NOW_TEST_ID}
      >
        <div className={`${SECTION_LABEL_CLASS_NAME} text-gray-500`}>
          <Icon icon={IconProp.Moon} className="h-3.5 w-3.5" />
          {translator.translateText("On call right now")}
        </div>
        <div className="mt-2.5 text-base font-semibold text-gray-900">
          {translator.translateText("Off hours")}
        </div>
        {beginAt ? (
          <div className="text-xs text-gray-500">
            {translator.translateTemplate("Until {{time}}", {
              time: formatHeadlineHandOffInstant(
                beginAt,
                props.timezone,
                props.now,
              ),
            })}{" "}
            <span
              className={HEADLINE_RELATIVE_TIME_CLASS_NAME}
              data-testid="off-hours-ends-in"
            >
              ({formatRelativeStart(beginAt, props.now)})
            </span>
          </div>
        ) : null}
        <p className="mt-2 text-xs text-gray-600">
          {translator.translateText(OFF_HOURS_NOW_SENTENCE)}
        </p>
      </div>
    );
  };

  const getNowCard: () => ReactElement = (): ReactElement => {
    if (!current && props.coverage.status === ScheduleCoverageStatus.OffHours) {
      return getOffHoursCard();
    }

    if (!current) {
      return (
        <div className="rounded-xl border border-amber-200 bg-amber-50 p-4">
          <div className={`${SECTION_LABEL_CLASS_NAME} text-amber-700`}>
            <Icon icon={IconProp.Alert} className="h-3.5 w-3.5" />
            {translator.translateText("On call right now")}
          </div>
          <div className="mt-2 text-sm font-medium text-amber-800">
            {translator.translateText(
              "No one is currently on call in this schedule.",
            )}
          </div>
          {getNoCoverageRemedy()}
        </div>
      );
    }

    return (
      <div className="rounded-xl border border-indigo-200 bg-indigo-50/60 p-4">
        <div className={`${SECTION_LABEL_CLASS_NAME} text-indigo-700`}>
          <span className="relative flex h-2 w-2">
            <span className="absolute inline-flex h-full w-full animate-ping rounded-full bg-indigo-400 opacity-75" />
            <span className="relative inline-flex h-2 w-2 rounded-full bg-indigo-500" />
          </span>
          {translator.translateText("On call right now")}
        </div>
        <div className={HEADLINE_PERSON_CLASS_NAME}>
          {getAvatar(current.userId, "h-10 w-10 text-sm")}
          <div className={HEADLINE_PERSON_WORDS_CLASS_NAME}>
            <div className="truncate text-base font-semibold text-gray-900">
              {getName(current.userId)}
            </div>
            {/*
             * With nobody to take over there is no "until": the card beside
             * it says that no hand-off is scheduled.
             */}
            {hasKnownEnd(current) ? (
              <div className="text-xs text-gray-500">
                {translator.translateTemplate("Until {{time}}", {
                  time: formatHeadlineHandOffInstant(
                    current.end,
                    props.timezone,
                    props.now,
                  ),
                })}{" "}
                <span
                  className={HEADLINE_RELATIVE_TIME_CLASS_NAME}
                  data-testid="on-call-now-time-left"
                >
                  {translator.translateTemplate("({{duration}} left)", {
                    duration: formatShiftDuration(props.now, current.end),
                  })}
                </span>
              </div>
            ) : null}
          </div>
        </div>
        {getOverrideStrip(current, "on-call-now-override")}
      </div>
    );
  };

  /*
   * Until when the next shift runs and for how long (#16658), as the card
   * beside it says it of the one under way. "Lasts" sets the length apart
   * from that card's "4d 21h left", which counts from now.
   */
  const getNextShiftEnd: (shift: OnCallShift) => ReactElement = (
    shift: OnCallShift,
  ): ReactElement => {
    if (!hasKnownEnd(shift)) {
      return <>{translator.translateText(NO_FURTHER_HAND_OFFS_SENTENCE)}</>;
    }

    return (
      <>
        {translator.translateTemplate("Until {{time}}", {
          time: formatHandOffEnd({
            start: shift.start,
            end: shift.end,
            timezone: props.timezone,
          }),
        })}{" "}
        <span
          className={HEADLINE_RELATIVE_TIME_CLASS_NAME}
          data-testid="up-next-lasts"
        >
          {translator.translateTemplate("(lasts {{duration}})", {
            duration: formatShiftDuration(shift.start, shift.end),
          })}
        </span>
      </>
    );
  };

  const getNextCard: () => ReactElement = (): ReactElement => {
    if (!next) {
      return (
        <div className="rounded-xl border border-gray-200 bg-white p-4">
          <div className={`${SECTION_LABEL_CLASS_NAME} text-gray-500`}>
            {translator.translateText("Up next")}
          </div>
          <div className="mt-2 text-sm text-gray-500">
            {translator.translateText(NO_FURTHER_HAND_OFFS_SENTENCE)}
          </div>
        </div>
      );
    }

    return (
      <div className="rounded-xl border border-gray-200 bg-white p-4">
        <div className={`${SECTION_LABEL_CLASS_NAME} text-gray-500`}>
          {translator.translateText("Up next")}
        </div>
        <div className={HEADLINE_PERSON_CLASS_NAME}>
          {getAvatar(next.userId, "h-10 w-10 text-sm")}
          <div className={HEADLINE_PERSON_WORDS_CLASS_NAME}>
            <div className="truncate text-base font-semibold text-gray-900">
              {getName(next.userId)}
            </div>
            <div className="text-xs text-gray-500">
              {translator.translateTemplate("Starts {{time}}", {
                time: formatHeadlineHandOffInstant(
                  next.start,
                  props.timezone,
                  props.now,
                ),
              })}{" "}
              <span
                className={HEADLINE_RELATIVE_TIME_CLASS_NAME}
                data-testid="up-next-starts-in"
              >
                ({formatRelativeStart(next.start, props.now)})
              </span>
            </div>
            <div className="text-xs text-gray-500">{getNextShiftEnd(next)}</div>
          </div>
        </div>
        {getOverrideStrip(next, "up-next-override")}
      </div>
    );
  };

  /*
   * A single always-present line stating how much of the window is covered.
   * Unlike the gap rows below it, this renders even at 100% coverage — so
   * "fully covered" is an explicit statement rather than the absence of a
   * warning, which is indistinguishable from a screen that failed to load.
   */
  const getCoverageStrip: () => ReactElement = (): ReactElement => {
    const percent: number = Math.round(props.coverage.coverageRatio * 100);
    const isFullyCovered: boolean = props.coverage.gaps.length === 0;
    const windowLabel: string = formatWindowSpan(props.now, props.windowEnd);

    /*
     * Read against its on-call hours (#12654), the share is of those hours,
     * and the strip says so: "100%" of a week an office is open is not
     * somebody on call all week.
     */
    const isReadAgainstOnCallHours: boolean = Boolean(
      props.coverage.isReadAgainstOnCallHours,
    );

    /*
     * Round-to-100 would claim full coverage for a schedule with a tiny hole,
     * which is the exact misreport this whole screen exists to prevent.
     */
    const displayPercent: number =
      !isFullyCovered && percent >= 100 ? 99 : percent;

    return (
      <div
        className={`flex flex-wrap items-center gap-x-3 gap-y-1.5 rounded-lg border px-3 py-2 text-xs ${
          isFullyCovered
            ? "border-green-200 bg-green-50 text-green-800"
            : "border-amber-200 bg-amber-50 text-amber-800"
        }`}
        data-testid="final-schedule-coverage-strip"
      >
        <span className="inline-flex items-center gap-1.5 font-semibold">
          <Icon
            icon={isFullyCovered ? IconProp.CheckCircle : IconProp.Alert}
            className="h-3.5 w-3.5"
          />
          {isFullyCovered
            ? isReadAgainstOnCallHours
              ? translator.translateTemplate(
                  "Fully covered in on-call hours for the next {{window}}",
                  { window: windowLabel },
                )
              : translator.translateTemplate(
                  "Fully covered for the next {{window}}",
                  { window: windowLabel },
                )
            : isReadAgainstOnCallHours
              ? translator.translateTemplate(
                  "{{percent}}% of on-call hours covered over the next {{window}}",
                  { percent: displayPercent, window: windowLabel },
                )
              : translator.translateTemplate(
                  "{{percent}}% covered over the next {{window}}",
                  { percent: displayPercent, window: windowLabel },
                )}
        </span>
        {!isFullyCovered && (
          <span>
            {translator.translatePlural(
              {
                one: "{{duration}} uncovered across {{count}} gap",
                other: "{{duration}} uncovered across {{count}} gaps",
              },
              props.coverage.gaps.length,
              {
                duration: formatDurationFromSeconds(
                  props.coverage.uncoveredSeconds,
                ),
              },
            )}
          </span>
        )}
      </div>
    );
  };

  const getGapWarnings: () => ReactElement = (): ReactElement => {
    /*
     * Show only the nearest few gaps so a heavily-restricted schedule does not
     * produce a wall of warnings; the coverage strip above already carries the
     * full total, so collapsing the tail here loses nothing.
     */
    const shownGaps: Array<CoverageGap> = notableGaps.slice(0, MAX_SHOWN_GAPS);
    const remaining: number = notableGaps.length - shownGaps.length;

    return (
      <div className="space-y-2">
        {shownGaps.map((gap: CoverageGap, i: number) => {
          return (
            <div
              key={`gap-${i}`}
              className="flex items-start gap-2 rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-xs text-amber-800"
            >
              <Icon
                icon={IconProp.Alert}
                className="mt-0.5 h-3.5 w-3.5 flex-shrink-0 text-amber-500"
              />
              <span>
                <TranslatedSentence
                  template="{{label}} no one is on call from {{start}} to {{end}} {{duration}}."
                  values={{
                    start: formatShiftInstant(gap.start, props.timezone),
                    end: formatShiftInstant(gap.end, props.timezone),
                  }}
                  slots={{
                    label: (
                      <span className="font-semibold">
                        {translator.translateText("Coverage gap:")}
                      </span>
                    ),
                    duration: (
                      <span className="text-amber-600">
                        ({formatShiftDuration(gap.start, gap.end)})
                      </span>
                    ),
                  }}
                />
              </span>
            </div>
          );
        })}
        {remaining > 0 && (
          <div className="text-xs text-amber-700">
            {translator.translatePlural(
              {
                one: "+ {{count}} more coverage gap later in this window.",
                other: "+ {{count}} more coverage gaps later in this window.",
              },
              remaining,
            )}
          </div>
        )}
        {shortGapCount > 0 && (
          <div className="text-xs text-amber-700">
            {translator.translatePlural(
              {
                one: "+ {{count}} coverage gap shorter than a minute, usually caused by layers whose active hours are misaligned by a few seconds.",
                other:
                  "+ {{count}} coverage gaps shorter than a minute, usually caused by layers whose active hours are misaligned by a few seconds.",
              },
              shortGapCount,
            )}
          </div>
        )}
      </div>
    );
  };

  const getUpcomingList: () => ReactElement = (): ReactElement => {
    return (
      <div>
        <div className={`mb-2 ${SECTION_LABEL_CLASS_NAME} text-gray-500`}>
          {translator.translateText("Upcoming hand-offs")}
        </div>
        {/*
         * One list in one frame, its hand-offs ruled off by hairlines: six
         * framed boxes in a column read as six cards, each as loud as the
         * "on call right now" one above them.
         */}
        <ol
          className={UPCOMING_HAND_OFFS_LIST_CLASS_NAME}
          data-testid="upcoming-hand-offs"
        >
          {upcoming.map((shift: OnCallShift, index: number) => {
            // The last hand-off there is says when it starts, and no more.
            const isEndKnown: boolean = hasKnownEnd(shift);

            return (
              <li
                key={`upcoming-${index}`}
                className="flex items-center gap-3 px-3 py-2.5"
              >
                {getAvatar(shift.userId, "h-7 w-7 text-[10px]")}
                <div className="flex min-w-0 flex-1 flex-col">
                  <div className="truncate text-sm font-semibold text-gray-900">
                    {getName(shift.userId)}
                  </div>
                  <div className="mt-0.5 text-xs text-gray-500">
                    {isEndKnown ? (
                      <HandOffTimes
                        start={shift.start}
                        end={shift.end}
                        timezone={props.timezone}
                        now={props.now}
                      />
                    ) : (
                      translator.translateTemplate("Starts {{time}}", {
                        time: formatHandOffInstant(
                          shift.start,
                          props.timezone,
                          props.now,
                        ),
                      })
                    )}
                  </div>
                  {getOverridePill(shift)}
                </div>
                <div className="flex flex-shrink-0 flex-col items-end gap-0.5">
                  {isEndKnown ? (
                    <span className="rounded-md bg-gray-50 px-2 py-0.5 text-[11px] font-medium text-gray-600 ring-1 ring-inset ring-gray-200">
                      {formatShiftDuration(shift.start, shift.end)}
                    </span>
                  ) : null}
                  <span className="text-xs font-medium text-gray-500">
                    {formatRelativeStart(shift.start, props.now)}
                  </span>
                </div>
              </li>
            );
          })}
        </ol>
      </div>
    );
  };

  const hasAnyShifts: boolean = props.shifts.length > 0;

  return (
    <div className="mb-4 space-y-4">
      {/*
       * grid-cols-1 below sm: an implicit column grows to its widest content,
       * so a long name on a phone pushed the page sideways instead of being
       * cut short.
       */}
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        {getNowCard()}
        {getNextCard()}
      </div>

      {getCoverageStrip()}

      {gaps.length > 0 && getGapWarnings()}

      {gaps.length > 0 && props.onCallHoursSuggestion
        ? props.onCallHoursSuggestion
        : null}

      {hasAnyShifts && upcoming.length > 0 && getUpcomingList()}
    </div>
  );
};

export default FinalScheduleSummary;
