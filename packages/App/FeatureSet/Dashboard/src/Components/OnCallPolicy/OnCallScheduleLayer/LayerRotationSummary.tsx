import PersonColors, {
  UserAvatarStyle,
  getUserInitials,
} from "./LayerUserColors";
import { usePersonColors } from "./PersonColorScope";
import HandOffTimes from "./HandOffTimes";
import {
  formatDurationFromSeconds,
  formatRelativeStart,
  summarizeOffHoursFallback,
  summarizeRestriction,
  summarizeRotation,
} from "./LayerSummary";
import {
  OverrideUserDisplayInfo,
  describeShiftOverride,
} from "./OverridePresentation";
import { OverrideUserInfo } from "./ScheduleOverrides";
import {
  SECTION_LABEL_CLASS_NAME,
  UPCOMING_HAND_OFFS_LIST_CLASS_NAME,
} from "./FinalScheduleSummary";
import CalendarEvent from "Common/Types/Calendar/CalendarEvent";
import Dictionary from "Common/Types/Dictionary";
import IconProp from "Common/Types/Icon/IconProp";
import RestrictionTimes, {
  RestrictionType,
} from "Common/Types/OnCallDutyPolicy/RestrictionTimes";
import ScheduleShiftUtil, {
  OnCallShift,
} from "Common/Types/OnCallDutyPolicy/ScheduleShiftUtil";
import Icon from "Common/UI/Components/Icon/Icon";
import OnCallDutyPolicyScheduleLayer from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import User from "Common/Models/DatabaseModels/User";
import React, { FunctionComponent, ReactElement } from "react";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";

/*
 * Drawn as the Final schedule under the layers draws its parts: labels in
 * the reading's own case (SECTION_LABEL_CLASS_NAME), and the upcoming turns
 * one list in one frame, ruled off row by row, the current turn tinted - not
 * a framed box per turn under letter-spaced capitals. On the Layers page the
 * two sit one above the other, and read as one schedule.
 */
export const LAYER_TURNS_LIST_CLASS_NAME: string = `${UPCOMING_HAND_OFFS_LIST_CLASS_NAME} overflow-hidden`;

// A word on a turn: who it covers for, or that it is the one on call now.
export const LAYER_TURN_PILL_CLASS_NAME: string =
  "inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[11px] font-medium";

export interface ComponentProps {
  layer: OnCallDutyPolicyScheduleLayer;
  users: Array<OnCallDutyPolicyScheduleLayerUser>;
  // The zone the schedule pages in (getPagedTimezone).
  timezone: string;
  // Pre-computed events + reference instant, so the parent runs LayerUtil once.
  events: Array<CalendarEvent>;
  now: Date;
  // How many upcoming turns to list. Defaults to 5.
  numberOfShifts?: number | undefined;
  /*
   * Whether any layer sits BELOW this one in priority order. Decides whether
   * this layer's off-hours are covered by a fallback or are a genuine hole in
   * the schedule — the summary must not promise a fallback that does not exist.
   */
  hasLowerPriorityLayer: boolean;
  /*
   * Display info for users who appear in `events` only because a shift override
   * put them there. They are not assigned to this layer, so the layer's own user
   * list cannot name them — without this a covered turn renders as
   * "Unknown user". See ./ScheduleOverrides.
   */
  overrideUserInfo?: Dictionary<OverrideUserInfo> | undefined;
}

interface UserDisplay {
  name: string;
  // The person's colour and the initials' colour on it, as every card draws them.
  avatarStyle: UserAvatarStyle;
  initials: string;
  /*
   * True when this person is covering via an override rather than through the
   * layer's rotation. A name that is not in the layer's user list, appearing in
   * its shift table with no explanation, reads as a bug rather than as cover.
   */
  isSubstitute?: boolean | undefined;
}

const LayerRotationSummary: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const colors: PersonColors = usePersonColors();
  const numberOfShifts: number = props.numberOfShifts || 5;

  /*
   * usersById is keyed by user id (deduplicated) for name/color lookup by a
   * shift's userId. orderedUsers keeps ONE entry per assignment row, in rotation
   * order — including a user listed twice — because the engine rotates through
   * every row, and because this keeps the count consistent with the collapsed
   * header's row count (a distinct-person count would disagree with it).
   */
  const usersById: Record<string, UserDisplay> = {};
  const orderedUsers: Array<UserDisplay> = [];
  /*
   * Name + email for everyone who can appear in a turn row - the layer's own
   * users plus the substitutes an override brought in. Separate from usersById
   * because that one carries display chrome (colour, initials) rather than the
   * raw fields describeShiftOverride needs.
   */
  const overrideDisplayInfoById: Dictionary<OverrideUserDisplayInfo> = {};
  for (const layerUser of props.users) {
    const user: User | undefined = layerUser.user;
    const userId: string = user?.id?.toString() || "";
    if (!userId) {
      continue;
    }
    const name: string =
      user?.name?.toString() ||
      user?.email?.toString() ||
      translator.translateTemplate("Unknown user");
    if (!usersById[userId]) {
      usersById[userId] = {
        name,
        avatarStyle: colors.getAvatarStyle(userId),
        initials: getUserInitials(
          user?.name?.toString() || "",
          user?.email?.toString() || "",
        ),
      };
    }
    if (!overrideDisplayInfoById[userId]) {
      overrideDisplayInfoById[userId] = {
        name: user?.name?.toString() || "",
        email: user?.email?.toString() || "",
      };
    }
    orderedUsers.push(usersById[userId]!);
  }

  for (const userId in props.overrideUserInfo) {
    const info: OverrideUserInfo | undefined = props.overrideUserInfo[userId];
    if (info && !overrideDisplayInfoById[userId]) {
      overrideDisplayInfoById[userId] = {
        name: info.name,
        email: info.email,
      };
    }
  }

  const getUserDisplay: (userId: string) => UserDisplay = (
    userId: string,
  ): UserDisplay => {
    const assigned: UserDisplay | undefined = usersById[userId];
    if (assigned) {
      return assigned;
    }

    const substitute: OverrideUserInfo | undefined =
      props.overrideUserInfo?.[userId];

    if (substitute) {
      return {
        name:
          substitute.name ||
          substitute.email ||
          translator.translateTemplate("Unknown user"),
        avatarStyle: colors.getAvatarStyle(userId),
        initials: getUserInitials(
          substitute.name || "",
          substitute.email || "",
        ),
        isSubstitute: true,
      };
    }

    return {
      name: translator.translateTemplate("Unknown user"),
      avatarStyle: colors.getAvatarStyle(userId),
      initials: "?",
    };
  };

  const restrictionTimes: RestrictionTimes | undefined =
    props.layer.restrictionTimes;
  const hasRestriction: boolean = Boolean(
    restrictionTimes &&
      restrictionTimes.restrictionType &&
      restrictionTimes.restrictionType !== RestrictionType.None,
  );

  const rotationSummary: string = summarizeRotation(props.layer.rotation);
  const restrictionSummary: string = summarizeRestriction(
    restrictionTimes,
    props.timezone,
  );

  const offHoursFallback: string | null = summarizeOffHoursFallback({
    hasRestriction,
    hasLowerPriorityLayer: props.hasLowerPriorityLayer,
  });

  // The summaries as they read in the middle of a sentence, cased the reader's way.
  const rotationInSentence: string = translator.translateTerm(rotationSummary, {
    inSentence: true,
  });
  const restrictionInSentence: string = translator.translateTerm(
    restrictionSummary,
    { inSentence: true },
  );

  // Amber styling when the off-hours are a real hole rather than a hand-over.
  const isOffHoursUncovered: boolean =
    hasRestriction && !props.hasLowerPriorityLayer;

  /*
   * No renderable users (parent shows its own "add users" prompt, or every row
   * is missing a user id) -> render nothing rather than a nonsensical
   * "rotates through 0 people".
   */
  if (orderedUsers.length === 0) {
    return <></>;
  }

  /*
   * Group raw coverage into rotation turns (absorb within-turn off-hours gaps),
   * but never across an override boundary: a turn that is partly covered is two
   * different facts about who gets paged, and merging them would leave the row
   * showing one of the two with no way to say so.
   *
   * Only off-hours are absorbed. A layer with no active hours has none, so a
   * gap in it is everybody in the layer being away; and a gap between two
   * different turns of one person is the turns in between gone the same way.
   * Either way it stays a gap, rather than one person's "current turn" running
   * on across the days nobody here is on call.
   */
  const turns: Array<OnCallShift> = ScheduleShiftUtil.groupEventsIntoShifts(
    props.events,
    {
      mergeAcrossGaps: hasRestriction,
      bridgeGapsWithinTurnOnly: true,
      groupKey: ScheduleShiftUtil.groupKeyByUserAndOverride,
    },
  );

  const { current }: { current: OnCallShift | null } =
    ScheduleShiftUtil.getCurrentAndNextShift(turns, props.now);

  /*
   * Whether SOMEONE is actively on call in this layer right now, from raw
   * coverage (no across-gap merging). During a restricted layer's off-hours this
   * is null even though a rotation turn is "current" — so the current-turn row
   * can label itself "off-hours" instead of "on call now", staying consistent
   * with the collapsed header (which uses the same raw-coverage signal).
   */
  const rawCurrent: OnCallShift | null =
    ScheduleShiftUtil.getCurrentAndNextShift(
      ScheduleShiftUtil.groupEventsIntoShifts(props.events),
      props.now,
    ).current;
  const isActiveNow: boolean = rawCurrent !== null;

  // Current turn + upcoming turns (drop turns that already ended).
  const upcomingTurns: Array<OnCallShift> = turns
    .filter((turn: OnCallShift) => {
      return props.now.getTime() < turn.end.getTime();
    })
    .slice(0, numberOfShifts);

  const isSingleUser: boolean = orderedUsers.length === 1;

  const getRotationOrderRow: () => ReactElement = (): ReactElement => {
    return (
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1.5">
        <span className={`${SECTION_LABEL_CLASS_NAME} text-gray-500`}>
          {translator.translateText("Order")}
        </span>
        {orderedUsers.map((user: UserDisplay, i: number) => {
          return (
            <React.Fragment key={`order-${i}`}>
              <span className="inline-flex items-center gap-1.5 rounded-full bg-white py-0.5 pl-0.5 pr-2 text-xs font-medium text-gray-700 ring-1 ring-inset ring-gray-200">
                <span
                  className="inline-flex h-4 w-4 items-center justify-center rounded-full text-xs font-semibold"
                  style={user.avatarStyle}
                >
                  {user.initials}
                </span>
                {user.name}
              </span>
              {i < orderedUsers.length - 1 && (
                <Icon
                  icon={IconProp.ArrowRight}
                  className="h-3 w-3 text-gray-300"
                />
              )}
            </React.Fragment>
          );
        })}
      </div>
    );
  };

  const getShiftRow: (turn: OnCallShift, index: number) => ReactElement = (
    turn: OnCallShift,
    index: number,
  ): ReactElement => {
    const user: UserDisplay = getUserDisplay(turn.userId);
    const isCurrent: boolean = Boolean(
      current &&
        current.userId === turn.userId &&
        current.start.getTime() === turn.start.getTime(),
    );

    return (
      <li
        key={`shift-${index}`}
        className={`flex items-center gap-3 px-3 py-2.5 ${
          isCurrent ? "bg-indigo-50/50" : ""
        }`}
      >
        <span
          className="inline-flex h-7 w-7 flex-shrink-0 items-center justify-center rounded-full text-xs font-semibold"
          style={user.avatarStyle}
        >
          {user.initials}
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5">
            <span className="truncate text-sm font-semibold text-gray-900">
              {user.name}
            </span>
            {/*
             * Name the person being covered when the turn carries the override
             * that produced it. "Covering" on its own tells the reader the one
             * thing they can already see - that this name is not in the
             * rotation - while withholding the one thing they cannot.
             */}
            {(turn.override || user.isSubstitute) && (
              <span
                data-testid="rotation-covering-pill"
                className={`${LAYER_TURN_PILL_CLASS_NAME} bg-indigo-50 text-indigo-700 ring-1 ring-inset ring-indigo-200`}
              >
                {turn.override
                  ? describeShiftOverride({
                      override: turn.override,
                      userInfoById: overrideDisplayInfoById,
                      policyNameById: {},
                    }).coveringLabel
                  : translator.translateText("Covering")}
              </span>
            )}
            {isCurrent &&
              (isActiveNow ? (
                <span
                  className={`${LAYER_TURN_PILL_CLASS_NAME} bg-indigo-100 text-indigo-700`}
                >
                  <span className="h-1.5 w-1.5 rounded-full bg-indigo-500" />
                  {translator.translateText("On call now")}
                </span>
              ) : (
                <span
                  className={`${LAYER_TURN_PILL_CLASS_NAME} bg-gray-100 text-gray-600`}
                >
                  <span className="h-1.5 w-1.5 rounded-full bg-gray-400" />
                  {translator.translateText("Current turn · off-hours")}
                </span>
              ))}
          </div>
          <div className="mt-0.5 text-xs text-gray-500">
            <HandOffTimes
              start={turn.start}
              end={turn.end}
              timezone={props.timezone}
              now={props.now}
            />
          </div>
        </div>
        <div className="flex flex-shrink-0 flex-col items-end gap-0.5">
          <span className="rounded-md bg-gray-50 px-2 py-0.5 text-[11px] font-medium text-gray-600 ring-1 ring-inset ring-gray-200">
            {hasRestriction
              ? translator.translateTemplate("{{duration}} on call", {
                  duration: formatDurationFromSeconds(turn.coverageSeconds),
                })
              : formatDurationFromSeconds(turn.coverageSeconds)}
          </span>
          <span className="text-xs font-medium text-gray-500">
            {formatRelativeStart(turn.start, props.now)}
          </span>
        </div>
      </li>
    );
  };

  return (
    <div className="rounded-xl border border-gray-200 bg-gray-50/60 p-4">
      <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
        <h4 className="text-sm font-semibold text-gray-900">
          {translator.translateText("Who is on call, and when")}
        </h4>
        <span className="inline-flex items-center gap-1.5 rounded-full bg-white px-2.5 py-0.5 text-xs font-medium text-gray-600 ring-1 ring-inset ring-gray-200">
          <Icon icon={IconProp.Refresh} className="h-3 w-3 text-gray-400" />
          {rotationSummary}
        </span>
      </div>

      {/* Plain-english framing of the rotation */}
      <p className="mb-3 text-sm leading-relaxed text-gray-600">
        {isSingleUser ? (
          <TranslatedSentence
            template="{{name}} is always on call for this layer — there is no rotation."
            slots={{
              name: (
                <span className="font-semibold text-gray-900">
                  {orderedUsers[0]?.name}
                </span>
              ),
            }}
          />
        ) : (
          <TranslatedSentence
            template="On-call duty rotates through {{people}}, {{rotation}}. Each person is on call until the next hand-off, then it passes to the next person in order."
            values={{ rotation: rotationInSentence }}
            slots={{
              people: (
                <span className="font-semibold text-gray-900">
                  {translator.translatePlural(
                    { one: "{{count}} person", other: "{{count}} people" },
                    orderedUsers.length,
                  )}
                </span>
              ),
            }}
          />
        )}
        {hasRestriction && offHoursFallback && (
          <>
            {" "}
            <TranslatedSentence
              template="Coverage is limited to {{restriction}}; {{fallback}}"
              slots={{
                restriction: (
                  <span className="font-semibold text-gray-900">
                    {restrictionInSentence}
                  </span>
                ),
                fallback: (
                  <span
                    className={
                      isOffHoursUncovered
                        ? "font-medium text-amber-700"
                        : undefined
                    }
                  >
                    {offHoursFallback}
                  </span>
                ),
              }}
            />
          </>
        )}
      </p>

      {!isSingleUser && <div className="mb-3">{getRotationOrderRow()}</div>}

      {/*
       * The upcoming-shifts list only makes sense for a real rotation. With a
       * single user, every period is theirs, so mergeAcrossGaps collapses the
       * whole window into one meaningless span — the "always on call" narrative
       * above already says everything there is to say.
       */}
      {!isSingleUser &&
        (upcomingTurns.length > 0 ? (
          <>
            <div className={`mb-2 ${SECTION_LABEL_CLASS_NAME} text-gray-500`}>
              {translator.translateText("Upcoming shifts")}
            </div>
            <ol
              className={LAYER_TURNS_LIST_CLASS_NAME}
              data-testid="layer-upcoming-turns"
            >
              {upcomingTurns.map((turn: OnCallShift, index: number) => {
                return getShiftRow(turn, index);
              })}
            </ol>
            {hasRestriction && (
              <p
                className={`mt-2 text-xs leading-relaxed ${
                  isOffHoursUncovered ? "text-amber-700" : "text-gray-500"
                }`}
              >
                {translator.translateTemplate(
                  "Each row shows a person's full rotation turn; the duration counts only active on-call hours ({{restriction}}).",
                  { restriction: restrictionInSentence },
                )}{" "}
                {summarizeOffHoursFallback({
                  hasRestriction,
                  hasLowerPriorityLayer: props.hasLowerPriorityLayer,
                  capitalize: true,
                })}
              </p>
            )}
          </>
        ) : (
          <div className="rounded-lg border border-dashed border-gray-200 bg-white px-3 py-4 text-center text-sm text-gray-500">
            {translator.translateText(
              "No upcoming shifts in the near future. Check the rotation start and hand-off time above.",
            )}
          </div>
        ))}
    </div>
  );
};

export default LayerRotationSummary;
