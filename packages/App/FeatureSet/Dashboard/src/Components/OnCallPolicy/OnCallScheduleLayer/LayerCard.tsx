import {
  getHandDrawnButtonStateClassName,
  getHandDrawnLookClassName,
} from "Common/UI/Components/Button/ButtonStates";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import LayerConfigForm, {
  LayerConfigValidationErrors,
} from "./LayerConfigForm";
import LayerRotationSummary from "./LayerRotationSummary";
import { getLayerPreviewEvents, LayerPreviewResult } from "./LayerShiftPreview";
import {
  OverrideUserDisplayInfo,
  describeShiftOverride,
} from "./OverridePresentation";
import { OverrideUserInfo } from "./ScheduleOverrides";
import {
  HolidayCalendars,
  getHolidayCalendarName,
  getHolidaysOfLayer,
} from "../HolidayCalendar/UseHolidayCalendars";
import { HolidayDates } from "Common/Types/OnCallDutyPolicy/HolidayCalendar";
import LayerUser from "./LayerUser";
import { isEveryoneInLayerAway } from "./LayerUserAway";
import PersonColors, { getUserInitials } from "./LayerUserColors";
import { usePersonColors } from "./PersonColorScope";
import {
  formatRelativeStart,
  hasWeeklyWindowsToCheck,
  summarizeRestriction,
  summarizeRotation,
} from "./LayerSummary";
import IconProp from "Common/Types/Icon/IconProp";
import Dictionary from "Common/Types/Dictionary";
import ScheduleShiftUtil, {
  CurrentAndNextShift,
  OnCallShift,
} from "Common/Types/OnCallDutyPolicy/ScheduleShiftUtil";
import { getPagedTimezone } from "Common/Types/OnCallDutyPolicy/ScheduleTimezone";
import {
  UserOverrideContext,
  UserOverrideRecord,
} from "Common/Types/OnCallDutyPolicy/UserOverrideUtil";
import Icon from "Common/UI/Components/Icon/Icon";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import OnCallDutyPolicyScheduleLayer from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import User from "Common/Models/DatabaseModels/User";
import React, { FunctionComponent, ReactElement, useMemo } from "react";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";

export interface ComponentProps {
  layer: OnCallDutyPolicyScheduleLayer;
  users: Array<OnCallDutyPolicyScheduleLayerUser>;
  // The schedule's timezone, when it has one.
  timezone?: string | undefined;
  /*
   * The project's holiday calendars (#12639): the layer's Holidays menu, and
   * the holidays its preview leaves out. Left out, there are none.
   */
  holidayCalendars?: HolidayCalendars | undefined;
  index: number;
  total: number;
  isExpanded: boolean;
  /*
   * The layer was just added: its form puts the cursor in Layer name, to be
   * named right away. Any other layer's form, opened by the page or by its
   * chevron, leaves focus and the scroll where they are (#7812).
   */
  focusesNameOnOpen?: boolean | undefined;
  /*
   * The user overrides in force for this schedule, already scoped to it and the
   * right policy by the parent (see ./ScheduleOverrides). Applied to this layer's
   * rotation so "on call now" names whoever is actually covering.
   */
  overrides: Array<UserOverrideRecord>;
  // The schedule and the policy whose own overrides apply.
  overrideContext: UserOverrideContext;
  // Display info for substitute users, who are by definition not on this layer.
  overrideUserInfo: Dictionary<OverrideUserInfo>;
  /*
   * Locks moving, deleting and changing the people of the layer while the
   * page saves its changes or adds a layer.
   */
  actionsDisabled: boolean;
  onToggleExpand: () => void;
  /*
   * Moving the layer, deleting it and changing its people are changes the
   * page holds until Save (Layers, issue #7575).
   */
  onMoveUp: () => void;
  onMoveDown: () => void;
  onDeleteLayer: () => void;
  onLayerChange: (layer: OnCallDutyPolicyScheduleLayer) => void;
  onUsersChange: (users: Array<OnCallDutyPolicyScheduleLayerUser>) => void;
  // People saved in the layer whom the page has taken out, until Save.
  removedUsers?: Array<OnCallDutyPolicyScheduleLayerUser> | undefined;
  // The rows of people the page has moved in the turn order, by id (LayerUser).
  movedUserIds?: Set<string> | undefined;
  // Undo on one of them.
  onRestoreUser?:
    | ((layerUser: OnCallDutyPolicyScheduleLayerUser) => void)
    | undefined;
  /*
   * Whether the page holds a change to this layer - its people, or its
   * place among the layers - that is not saved yet.
   */
  hasUnsavedChanges?: boolean | undefined;
  /*
   * Whether the people list marks the page's changes - New, Moved, Removed
   * when you save (LayerUser). Left out, it does.
   */
  marksUnsavedChanges?: boolean | undefined;
  /*
   * The layer is not saved yet: one Add Layer made, or the first layer the
   * page staged. Nobody in it yet is where it starts, so the card does not
   * warn about it: the people list asks for them (#13777). A saved layer
   * with nobody in it is warned about.
   */
  isNew?: boolean | undefined;
  /*
   * "Skip until..." on a person in this layer (SkipLayerUserModal, opened by
   * the page). Left out, the people list does not offer it.
   */
  onSkipUser?: ((person: { userId: string; name: string }) => void) | undefined;
  /*
   * Why "Skip until..." is locked beside the person `userId` (LayerUser),
   * or null when it is not.
   */
  getSkipLockedReason?: ((userId: string) => string | null) | undefined;
  validationErrors?: LayerConfigValidationErrors | undefined;
}

interface SummaryChipProps {
  icon: IconProp;
  text: string;
}

const SummaryChip: FunctionComponent<SummaryChipProps> = (
  props: SummaryChipProps,
): ReactElement => {
  return <Pill text={props.text} tone={PillTone.Neutral} icon={props.icon} />;
};

const LayerCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const colors: PersonColors = usePersonColors();
  const layer: OnCallDutyPolicyScheduleLayer = props.layer;
  const isTopPriority: boolean = props.index === 0;

  // The zone its turns and hours are worked out and shown in (F1/F10).
  const pagedTimezone: string = getPagedTimezone(props.timezone);

  const rotationSummary: string = summarizeRotation(layer.rotation);

  const restrictionSummary: string = summarizeRestriction(
    layer.restrictionTimes,
    pagedTimezone,
  );

  /*
   * Whether a weekly window of the layer is on call on other days than it
   * was saved with (#11455): its form says which, under the window.
   */
  const hasWindowsToCheck: boolean = hasWeeklyWindowsToCheck(
    layer.restrictionTimes,
    props.timezone,
  );

  // The holidays the layer is off on, those of its calendar (#12639).
  const layerHolidays: Array<HolidayDates> | undefined = getHolidaysOfLayer(
    layer.holidayCalendarId,
    props.holidayCalendars?.holidaysByCalendar,
  );

  // The calendar's name, for the chip beside the hours; null when it has none.
  const holidayCalendarName: string | null = getHolidayCalendarName(
    layer.holidayCalendarId,
    props.holidayCalendars?.choices,
  );

  /*
   * A cheap client-side rotation preview (using the SAME LayerUtil the server
   * and the calendar use) powers both the collapsed "on call now" line and the
   * expanded rotation summary. Memoized on the fields that actually affect the
   * schedule so it does not recompute on unrelated re-renders (expanding a
   * sibling layer, editing another card). The layer object is mutated in place
   * on save, so a reference-based dependency would go stale — key on the values.
   */
  const previewKey: string = [
    layer.startsAt?.toString() || "",
    layer.handOffTime?.toString() || "",
    JSON.stringify(layer.rotation || null),
    JSON.stringify(layer.restrictionTimes || null),
    props.users
      .map((u: OnCallDutyPolicyScheduleLayerUser) => {
        return u.user?.id?.toString() || "";
      })
      .join(","),
    pagedTimezone,
    /*
     * Overrides belong in the key: without them, creating or editing a shift
     * override would leave this card memoized on the un-substituted rotation
     * and it would keep naming the wrong person until an unrelated re-render.
     */
    props.overrides
      .map((override: UserOverrideRecord) => {
        return [
          override.overrideUserId,
          override.routeAlertsToUserId,
          override.isCoverNotAMember ? "not a member" : "",
          override.startsAt?.toString() || "",
          override.endsAt?.toString() || "",
          override.onCallDutyPolicyId || "",
          override.onCallDutyPolicyScheduleId || "",
        ].join(">");
      })
      .join(";"),
    props.overrideContext.currentOnCallDutyPolicyId || "",
    props.overrideContext.currentOnCallDutyPolicyScheduleId || "",
    // The holidays the layer is off on: another calendar, or its holidays read.
    layer.holidayCalendarId?.toString() || "",
    JSON.stringify(layerHolidays || null),
  ].join("|");

  const preview: LayerPreviewResult = useMemo(() => {
    return getLayerPreviewEvents({
      layer,
      users: props.users,
      timezone: pagedTimezone,
      numberOfShifts: 6,
      overrides: props.overrides,
      overrideContext: props.overrideContext,
      holidays: layerHolidays,
    });
  }, [previewKey]);

  /*
   * The person literally on call at this instant (null during off-hours or a
   * coverage gap) and who is up next. Computed from raw coverage (no across-gap
   * merging) so the header line is honest for restricted layers.
   */
  const coverageShifts: Array<OnCallShift> =
    ScheduleShiftUtil.groupEventsIntoShifts(preview.events, {
      /*
       * Override-aware so the "on call now" line can name the person being
       * covered. The default key folds a substitute's own rotation turn into
       * the window they are covering, and a merged shift keeps only the first
       * segment's override - which is how this line used to be able to say
       * "covering" with nothing to say who for.
       */
      groupKey: ScheduleShiftUtil.groupKeyByUserAndOverride,
    });
  const currentAndNext: CurrentAndNextShift =
    ScheduleShiftUtil.getCurrentAndNextShift(coverageShifts, preview.now);

  const nameById: Record<string, string> = {};
  for (const layerUser of props.users) {
    const id: string = layerUser.user?.id?.toString() || "";
    if (id && !nameById[id]) {
      nameById[id] =
        layerUser.user?.name?.toString() ||
        layerUser.user?.email?.toString() ||
        translator.translateTemplate("Unknown user");
    }
  }

  /*
   * A substitute is by construction NOT assigned to this layer, so the loop
   * above cannot name them. Without this the card would replace the wrong name
   * with no name at all during an override — "Unknown user on call now".
   */
  for (const userId in props.overrideUserInfo) {
    const info: OverrideUserInfo | undefined = props.overrideUserInfo[userId];
    if (!info || nameById[userId]) {
      continue;
    }
    nameById[userId] =
      info.name || info.email || translator.translateTemplate("Unknown user");
  }

  /*
   * Name + email for everyone who can appear on this card: the layer's own
   * users and the substitutes an override brought in. describeShiftOverride
   * needs both fields, so this cannot be derived from nameById above.
   */
  const overrideDisplayInfoById: Dictionary<OverrideUserDisplayInfo> = {};
  for (const layerUser of props.users) {
    const id: string = layerUser.user?.id?.toString() || "";
    if (id && !overrideDisplayInfoById[id]) {
      overrideDisplayInfoById[id] = {
        name: layerUser.user?.name?.toString() || "",
        email: layerUser.user?.email?.toString() || "",
      };
    }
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

  /*
   * True when the person on call right now got there through an override rather
   * than through this layer's rotation. Drives the "covering" tag: seeing a name
   * that is not in the layer's user list, with no explanation, reads as a bug.
   */
  const layerUserIds: Set<string> = new Set<string>(
    props.users
      .map((layerUser: OnCallDutyPolicyScheduleLayerUser) => {
        return layerUser.user?.id?.toString() || "";
      })
      .filter(Boolean),
  );

  const isCurrentUserSubstitute: boolean = Boolean(
    currentAndNext.current && !layerUserIds.has(currentAndNext.current.userId),
  );

  /*
   * Nobody on call, because everybody in the layer is away: say so, rather
   * than leave the reader to guess - the layers below it decide meanwhile.
   */
  const isEveryoneAway: boolean =
    !currentAndNext.current &&
    isEveryoneInLayerAway({
      userIds: Array.from(layerUserIds),
      overrides: props.overrides,
      now: preview.now,
    });

  // The names of the people overrides name to cover, for the away badges.
  const coverNameById: Record<string, string> = {};
  for (const userId in props.overrideUserInfo) {
    const info: OverrideUserInfo | undefined = props.overrideUserInfo[userId];
    if (info) {
      coverNameById[userId] = info.name || info.email;
    }
  }

  /*
   * "Covering for Alice Nakamura" when the shift carries the override that put
   * this person on it.
   *
   * Falls back to the old, unnamed wording only when the substitution is
   * visible (the name on the line is not one of this layer's users) but the
   * shift did not carry its provenance - a shape the grouping above should
   * prevent, though saying "covering" with no name still beats saying nothing
   * and letting a stranger's name read as a bug.
   */
  const coveringLabel: string | null = currentAndNext.current?.override
    ? describeShiftOverride({
        override: currentAndNext.current.override,
        userInfoById: overrideDisplayInfoById,
        policyNameById: {},
      }).coveringLabel
    : isCurrentUserSubstitute
      ? translator.translateTemplate("Covering via override")
      : null;

  const userCount: number = props.users.length;
  // A layer not saved yet that nobody is in yet: it is being set up.
  const isNewAndEmpty: boolean = Boolean(props.isNew) && userCount === 0;
  const shownUsers: Array<OnCallDutyPolicyScheduleLayerUser> =
    props.users.slice(0, 4);
  const remainingUsers: number = userCount - shownUsers.length;

  const getAvatarStack: () => ReactElement = (): ReactElement => {
    if (userCount === 0) {
      return <SummaryChip icon={IconProp.User} text="No users assigned" />;
    }

    return (
      <span className="inline-flex items-center gap-2 rounded-md bg-gray-50 py-1 pl-1.5 pr-2 ring-1 ring-inset ring-gray-200">
        <span className="flex -space-x-1.5">
          {shownUsers.map(
            (layerUser: OnCallDutyPolicyScheduleLayerUser, i: number) => {
              const user: User | undefined = layerUser.user;
              const userId: string = user?.id?.toString() || `unknown-${i}`;
              const name: string = user?.name?.toString() || "";
              const email: string = user?.email?.toString() || "";
              /*
               * Key by the per-assignment row id, not the user id: the same user
               * can appear twice in a layer, which would collide on user id.
               */
              const rowKey: string =
                layerUser.id?.toString() || `${userId}-${i}`;
              return (
                <Tooltip key={rowKey} text={name || email || "Unknown user"}>
                  <span
                    className="inline-flex h-6 w-6 items-center justify-center rounded-full text-xs font-semibold ring-2 ring-white"
                    style={colors.getAvatarStyle(userId)}
                  >
                    {getUserInitials(name, email)}
                  </span>
                </Tooltip>
              );
            },
          )}
          {remainingUsers > 0 && (
            <span className="inline-flex h-6 w-6 items-center justify-center rounded-full bg-gray-200 text-xs font-semibold text-gray-600 ring-2 ring-white">
              +{remainingUsers}
            </span>
          )}
        </span>
        <span className="text-xs font-medium text-gray-600">
          {translator.translatePlural(
            { one: "{{count}} user", other: "{{count}} users" },
            userCount,
          )}
        </span>
      </span>
    );
  };

  const getReorderButton: (params: {
    icon: IconProp;
    label: string;
    disabled: boolean;
    onClick: () => void;
  }) => ReactElement = (params: {
    icon: IconProp;
    label: string;
    disabled: boolean;
    onClick: () => void;
  }): ReactElement => {
    return (
      <button
        type="button"
        aria-label={translator.translateText(params.label)}
        disabled={params.disabled || props.actionsDisabled}
        onClick={(e: React.MouseEvent) => {
          e.stopPropagation();
          params.onClick();
        }}
        className={`flex h-4 w-6 items-center justify-center rounded transition-colors ${getHandDrawnLookClassName(
          {
            className: "text-gray-400 hover:bg-gray-100 hover:text-gray-700",
            isLocked: params.disabled || props.actionsDisabled,
          },
        )}`}
      >
        <Icon icon={params.icon} className="h-3.5 w-3.5" />
      </button>
    );
  };

  return (
    <div
      className={`rounded-xl border bg-white shadow-sm transition-shadow ${
        props.isExpanded
          ? "border-indigo-200 shadow-md"
          : "border-gray-200 hover:shadow-md"
      }`}
    >
      {/* Header */}
      <div className="flex items-start gap-3 p-4 md:p-5">
        {/* Priority badge, aligned inline with the layer name */}
        {/*
         * Worded here either way, and drawn as given (#8226): "Priority 2"
         * is a sentence around the layer's number, so the top layer's words
         * are looked up here too, never twice.
         */}
        <Tooltip
          text={
            isTopPriority
              ? translator.translateTemplate("Highest priority layer")
              : translator.translateTemplate("Priority {{number}}", {
                  number: props.index + 1,
                })
          }
          isTextTranslated={true}
        >
          <span
            className={`mt-0.5 flex h-7 w-7 flex-shrink-0 items-center justify-center rounded-lg text-sm font-semibold text-white ${
              isTopPriority ? "bg-indigo-600" : "bg-gray-400"
            }`}
          >
            {props.index + 1}
          </span>
        </Tooltip>

        {/* Main clickable info */}
        <div
          role="button"
          tabIndex={0}
          onClick={props.onToggleExpand}
          onKeyDown={(e: React.KeyboardEvent) => {
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              props.onToggleExpand();
            }
          }}
          aria-expanded={props.isExpanded}
          className="min-w-0 flex-1 cursor-pointer text-left"
        >
          <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
            <span className="truncate text-base font-semibold text-gray-900">
              {layer.name?.toString() ||
                translator.translateTemplate("Layer {{number}}", {
                  number: props.index + 1,
                })}
            </span>
            {isTopPriority && props.total > 1 && (
              <Pill
                text="Highest priority"
                tone={PillTone.Info}
                isDotHidden={true}
              />
            )}
            {props.hasUnsavedChanges && (
              <Pill
                text="Unsaved changes"
                tone={PillTone.Warning}
                dataTestId="layer-card-unsaved"
              />
            )}
            {hasWindowsToCheck && (
              <Pill
                text="Active hours to check"
                tone={PillTone.Warning}
                dataTestId="layer-card-windows-to-check"
              />
            )}
          </div>
          {layer.description ? (
            <p className="mt-0.5 truncate text-sm text-gray-500">
              {layer.description.toString()}
            </p>
          ) : null}

          <div className="mt-2.5 flex flex-wrap items-center gap-2">
            {getAvatarStack()}
            <SummaryChip icon={IconProp.Refresh} text={rotationSummary} />
            <SummaryChip icon={IconProp.Clock} text={restrictionSummary} />
            {holidayCalendarName !== null && (
              <Pill
                text={translator.translateTemplate(
                  "Off on holidays: {{calendar}}",
                  { calendar: holidayCalendarName },
                )}
                isUserContent={true}
                tone={PillTone.Neutral}
                icon={IconProp.Sun}
                dataTestId="layer-card-holidays"
              />
            )}
          </div>

          {/*
           * Live "who is on call right now" line, derived from the rotation.
           * Rendered even with no users assigned — that is precisely the case
           * where this layer can never put anybody on call, so suppressing the
           * line there (as this used to) hid the most important state it has.
           * Except on a layer not saved yet: nobody in it is where it starts,
           * which its "No users assigned" chip says without alarm (#13777).
           *
           * On a phone the line wraps: the dot stays with the first line of
           * what it marks (it was left on a line of its own), and "Up next"
           * takes a line of its own rather than starting with a dangling "·".
           */}
          {!isNewAndEmpty && (
            <div className="mt-2 flex flex-wrap items-center gap-x-1.5 gap-y-1 text-xs text-gray-500">
              <span
                data-testid="layer-card-live-status"
                className="inline-flex min-w-0 max-w-full items-start gap-1.5"
              >
                <span
                  className="mt-1 inline-block h-2 w-2 flex-shrink-0 rounded-full"
                  style={{
                    backgroundColor: currentAndNext.current
                      ? colors.getColor(currentAndNext.current.userId)
                      : "#d1d5db",
                  }}
                />
                {currentAndNext.current ? (
                  <span>
                    <TranslatedSentence
                      template="{{name}} on call now"
                      slots={{
                        name: (
                          <span className="font-semibold text-gray-700">
                            {nameById[currentAndNext.current.userId] ||
                              translator.translateText("Unknown user")}
                          </span>
                        ),
                      }}
                    />
                    {/*
                     * As the label is written: lowercasing it turned the name it
                     * holds into "alex kim", and a German noun into a misspelling.
                     */}
                    {coveringLabel && (
                      <span
                        data-testid="layer-card-covering"
                        className="ml-1 font-medium text-indigo-600"
                      >
                        ({coveringLabel})
                      </span>
                    )}
                  </span>
                ) : (
                  <span
                    data-testid={
                      isEveryoneAway ? "layer-card-everyone-away" : undefined
                    }
                    className="text-amber-700"
                  >
                    {translator.translateText(
                      userCount === 0
                        ? "No users assigned - this layer never puts anyone on call"
                        : isEveryoneAway
                          ? "Everyone in this layer is away right now"
                          : "No one on call in this layer right now",
                    )}
                  </span>
                )}
              </span>
              {currentAndNext.next && (
                <>
                  <span className="max-sm:hidden text-gray-300 sm:inline">
                    <InlineSeparator markOnly />
                  </span>
                  <span
                    data-testid="layer-card-up-next"
                    className="basis-full sm:basis-auto"
                  >
                    <TranslatedSentence
                      template="Up next {{name}} {{when}}"
                      values={{
                        when: formatRelativeStart(
                          currentAndNext.next.start,
                          preview.now,
                        ),
                      }}
                      slots={{
                        name: (
                          <span className="font-medium text-gray-700">
                            {nameById[currentAndNext.next.userId] ||
                              translator.translateText("Unknown user")}
                          </span>
                        ),
                      }}
                    />
                  </span>
                </>
              )}
            </div>
          )}
        </div>

        {/* Actions */}
        <div className="flex flex-shrink-0 items-center gap-0.5">
          {props.total > 1 && (
            <div className="mr-0.5 flex flex-col">
              {getReorderButton({
                icon: IconProp.ArrowUp,
                label: "Move layer up (higher priority)",
                disabled: props.index === 0,
                onClick: props.onMoveUp,
              })}
              {getReorderButton({
                icon: IconProp.ArrowDown,
                label: "Move layer down (lower priority)",
                disabled: props.index === props.total - 1,
                onClick: props.onMoveDown,
              })}
            </div>
          )}
          <Tooltip text="Delete layer">
            <button
              type="button"
              aria-label={translator.translateText("Delete layer")}
              disabled={props.actionsDisabled}
              onClick={(e: React.MouseEvent) => {
                e.stopPropagation();
                props.onDeleteLayer();
              }}
              className={`flex h-8 w-8 items-center justify-center rounded-md text-gray-400 transition-colors ${getHandDrawnButtonStateClassName(
                {
                  isLocked: props.actionsDisabled,
                  hoverClassName: "hover:bg-red-50 hover:text-red-600",
                },
              )}`}
            >
              <Icon icon={IconProp.Trash} className="h-4 w-4" />
            </button>
          </Tooltip>
          <button
            type="button"
            aria-label={translator.translateText(
              props.isExpanded ? "Collapse layer" : "Expand layer",
            )}
            onClick={props.onToggleExpand}
            className="flex h-8 w-8 items-center justify-center rounded-md text-gray-400 transition-colors hover:bg-gray-100 hover:text-gray-700"
          >
            <Icon
              icon={
                props.isExpanded ? IconProp.ChevronUp : IconProp.ChevronDown
              }
              className="h-5 w-5"
            />
          </button>
        </div>
      </div>

      {/* Body */}
      {props.isExpanded && (
        <div className="border-t border-gray-200 px-4 py-5 md:px-5">
          {/*
           * This layer's own turns, beside the others': with one layer they
           * are the Final schedule's turns under the layers, so the page
           * listed the same hand-offs twice (#13777). Nobody in the layer is
           * said by its people list, under its header's warning when saved.
           */}
          {userCount > 0 && props.total > 1 && (
            <div className="mb-6">
              <LayerRotationSummary
                layer={layer}
                users={props.users}
                timezone={pagedTimezone}
                events={preview.events}
                now={preview.now}
                /*
                 * A layer only has a fallback if something sits BELOW it in
                 * priority order. Without this the summary claimed that
                 * lower-priority layers cover the off-hours even for the last
                 * layer, where the off-hours are a genuine coverage hole.
                 */
                hasLowerPriorityLayer={props.index < props.total - 1}
                overrideUserInfo={props.overrideUserInfo}
              />
            </div>
          )}

          <div className="mb-6">
            <h4 className="text-sm font-semibold text-gray-900">
              {translator.translateText("On-call users")}
            </h4>
            <p className="mb-3 mt-0.5 text-sm text-gray-500">
              {translator.translateText(
                "On-call duty rotates through these users top to bottom. Drag the handle to reorder.",
              )}
            </p>
            <LayerUser
              layer={layer}
              users={props.users}
              onChange={props.onUsersChange}
              removedUsers={props.removedUsers}
              movedUserIds={props.movedUserIds}
              marksUnsavedChanges={props.marksUnsavedChanges}
              onRestore={props.onRestoreUser}
              isDisabled={props.actionsDisabled}
              overrides={props.overrides}
              coverNameById={coverNameById}
              timezone={pagedTimezone}
              onSkipUser={props.onSkipUser}
              getSkipLockedReason={props.getSkipLockedReason}
            />
          </div>

          <div className="border-t border-gray-200 pt-5">
            <LayerConfigForm
              layer={layer}
              timezone={props.timezone}
              holidayCalendars={props.holidayCalendars?.choices || null}
              onLayerChange={props.onLayerChange}
              focusesNameOnOpen={props.focusesNameOnOpen}
              disabled={props.actionsDisabled}
              validationErrors={props.validationErrors}
            />
          </div>
        </div>
      )}
    </div>
  );
};

export default LayerCard;
