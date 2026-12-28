import { ON_CALL_SECTION_LABEL_ON_WHITE_CLASS_NAME } from "./OnCallLabelClasses";
import {
  getSummaryRuleId,
  normalizeSummaryId,
  OrderedSummaryResponder,
  orderSummaryResponders,
  sortEscalationRulesInOrder,
  SummaryResponderEntry,
} from "./OnCallPolicySummaryOrder";
import PersonColors, {
  getUserInitials,
} from "./OnCallScheduleLayer/LayerUserColors";
import { usePersonColors } from "./OnCallScheduleLayer/PersonColorScope";
import AppLink from "../AppLink/AppLink";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import { getFigure } from "Common/UI/Components/EmptyFigure/EmptyFigure";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import Includes from "Common/Types/BaseDatabase/Includes";
import NotNull from "Common/Types/BaseDatabase/NotNull";
import OneUptimeDate from "Common/Types/Date";
import ScheduleOnCallHours from "Common/Types/OnCallDutyPolicy/ScheduleOnCallHours";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import DirectionArrow from "Common/UI/Components/DirectionArrow/DirectionArrow";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import Image from "Common/UI/Components/Image/Image";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import UserUtil from "Common/UI/Utils/User";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRule from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyEscalationRuleSchedule from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRuleSchedule";
import OnCallDutyPolicyEscalationRuleTeam from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRuleTeam";
import OnCallDutyPolicyEscalationRuleUser from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRuleUser";
import OnCallDutyPolicySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import OnCallDutyPolicyScheduleLayerUser from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import User from "Common/Models/DatabaseModels/User";
import AcknowledgementTimeoutPolicySentence from "./AcknowledgementTimeout/AcknowledgementTimeoutPolicySentence";
import { getAcknowledgementTimeoutMinutes } from "./AcknowledgementTimeout/AcknowledgementTimeout";
import {
  getLargestRotation,
  NO_ONE_NEXT_LABEL,
} from "./EscalationRule/EscalationRuleReadiness";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useState,
} from "react";
import useAsyncEffect from "use-async-effect";

export interface ComponentProps {
  onCallDutyPolicyId: ObjectID;
  projectId: ObjectID;
}

interface OnCallRosterPerson {
  id: string;
  name: string;
  email: string;
  profilePictureId?: string | undefined;
}

interface EscalationChainSchedule {
  id: string;
  name: string;
  pageNextInRotation: boolean;
  isCovered: boolean;
  /*
   * Next in rotation entries only: somebody is on call, but nobody else is
   * next in the schedule's rotation (e.g. single-person layers), so this
   * entry would page no one (#16078).
   */
  isNobodyNextInRotation: boolean;
  /*
   * Nobody on call because the schedule is in its off hours (#12654): when
   * its on-call hours begin. Null when somebody is on call and when nobody
   * is inside its hours - a gap.
   */
  offHoursUntil: Date | null;
  currentUser: OnCallRosterPerson | null;
  nextUser: OnCallRosterPerson | null;
}

interface EscalationChainResponder {
  id: string;
  name: string;
}

interface EscalationChainStep {
  ruleId: string;
  stepNumber: number;
  name: string;
  escalateAfterInMinutes: number;
  cumulativeMinutesBeforeStep: number;
  hasResponders: boolean;
  schedules: Array<EscalationChainSchedule>;
  teams: Array<EscalationChainResponder>;
  users: Array<EscalationChainResponder>;
}

interface PolicyOverview {
  levels: number;
  timeToFinalLevelMinutes: number;
  repeatEnabled: boolean;
  repeatCount: number;
  /*
   * The acknowledgement timeout in minutes while the policy pages again
   * when what it paged about is acknowledged but not resolved; null while
   * it does not. The narrative ends by saying so.
   */
  acknowledgementTimeoutInMinutes: number | null;
  schedules: Array<OrderedSummaryResponder>;
  teams: Array<OrderedSummaryResponder>;
  users: Array<OrderedSummaryResponder>;
  steps: Array<EscalationChainStep>;
  levelsWithNoResponders: number;
  /*
   * Levels whose only responders are schedules with nobody on call right now.
   * These pass the "has responders" check but would still notify no one.
   * A schedule in its off hours is not one of them (#12654): a page that
   * finds nobody in it waits until its on-call hours begin.
   */
  levelsUncoveredBySchedule: number;
}

const compareNamesNaturally: (left: string, right: string) => number = (
  left: string,
  right: string,
): number => {
  return (
    left.localeCompare(right, undefined, {
      numeric: true,
      sensitivity: "base",
    }) || left.localeCompare(right)
  );
};

const toRosterPerson: (
  user: User | undefined | null,
  fallbackLabel: string,
) => OnCallRosterPerson | null = (
  user: User | undefined | null,
  fallbackLabel: string,
): OnCallRosterPerson | null => {
  if (!user) {
    return null;
  }

  const id: string = normalizeSummaryId(user.id || user._id);
  const name: string = user.name?.toString().trim() || "";
  const email: string = user.email?.toString().trim() || "";
  const displayName: string = name || email;

  if (!id && !displayName) {
    return null;
  }

  return {
    id: id || displayName,
    name: displayName || fallbackLabel,
    email,
    profilePictureId: user.profilePictureId?.toString() || undefined,
  };
};

// Compact human duration, e.g. "5 min", "1 hr", "1 hr 30 min".
const formatDuration: (minutes: number, translator: Translator) => string = (
  minutes: number,
  translator: Translator,
): string => {
  if (!minutes || minutes <= 0) {
    return translator.translateTemplate("{{minutes}} min", { minutes: 0 });
  }
  if (minutes < 60) {
    return translator.translateTemplate("{{minutes}} min", {
      minutes: minutes,
    });
  }
  const hours: number = Math.floor(minutes / 60);
  const remaining: number = minutes % 60;
  if (remaining === 0) {
    return translator.translatePlural(
      { one: "{{count}} hr", other: "{{count}} hrs" },
      hours,
    );
  }
  return translator.translateTemplate("{{hours}} hr {{minutes}} min", {
    hours: hours,
    minutes: remaining,
  });
};

const OnCallPolicySummary: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const colors: PersonColors = usePersonColors();
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  const [overview, setOverview] = useState<PolicyOverview | null>(null);

  /*
   * Where a policy that pages nobody is fixed: its Escalation Rules page,
   * which adds the first rule or the responders a rule is missing. Offered
   * where the summary says nobody is paged, so the fix is one click away.
   */
  const getEscalationRulesButton: () => ReactElement = (): ReactElement => {
    return (
      <Button
        title="Go to Escalation Rules"
        icon={IconProp.BarsArrowDown}
        buttonStyle={ButtonStyleType.NORMAL}
        buttonSize={ButtonSize.Small}
        dataTestId="policy-summary-escalation-rules-button"
        onClick={() => {
          Navigation.navigate(
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.ON_CALL_DUTY_POLICY_VIEW_ESCALATION] as Route,
              { modelId: props.onCallDutyPolicyId },
            ),
          );
        }}
      />
    );
  };

  const loadData: () => Promise<void> = async (): Promise<void> => {
    try {
      setIsLoading(true);
      setError("");

      const [rulesResult, userJoins, teamJoins, scheduleJoins, policy]: [
        ListResult<OnCallDutyPolicyEscalationRule>,
        ListResult<OnCallDutyPolicyEscalationRuleUser>,
        ListResult<OnCallDutyPolicyEscalationRuleTeam>,
        ListResult<OnCallDutyPolicyEscalationRuleSchedule>,
        OnCallDutyPolicy | null,
      ] = await Promise.all([
        ModelAPI.getList<OnCallDutyPolicyEscalationRule>({
          modelType: OnCallDutyPolicyEscalationRule,
          query: {
            onCallDutyPolicyId: props.onCallDutyPolicyId,
            projectId: props.projectId,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            name: true,
            escalateAfterInMinutes: true,
            order: true,
          },
          sort: { order: SortOrder.Ascending },
        }),
        /*
         * A row saved without a person, team or schedule pages nobody, so it
         * is no responder of its level.
         */
        ModelAPI.getList<OnCallDutyPolicyEscalationRuleUser>({
          modelType: OnCallDutyPolicyEscalationRuleUser,
          query: {
            onCallDutyPolicyId: props.onCallDutyPolicyId,
            userId: new NotNull(),
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            onCallDutyPolicyEscalationRuleId: true,
            user: { _id: true, name: true, email: true },
          },
          sort: {},
        }),
        ModelAPI.getList<OnCallDutyPolicyEscalationRuleTeam>({
          modelType: OnCallDutyPolicyEscalationRuleTeam,
          query: {
            onCallDutyPolicyId: props.onCallDutyPolicyId,
            teamId: new NotNull(),
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            onCallDutyPolicyEscalationRuleId: true,
            team: { _id: true, name: true },
          },
          sort: {},
        }),
        ModelAPI.getList<OnCallDutyPolicyEscalationRuleSchedule>({
          modelType: OnCallDutyPolicyEscalationRuleSchedule,
          query: {
            onCallDutyPolicyId: props.onCallDutyPolicyId,
            onCallDutyPolicyScheduleId: new NotNull(),
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            onCallDutyPolicyEscalationRuleId: true,
            pageNextInRotation: true,
            onCallDutyPolicySchedule: {
              _id: true,
              name: true,
              // See levelsUncoveredBySchedule below.
              currentUserIdOnRoster: true,
              rosterOffHoursUntil: true,
            },
          },
          sort: {},
        }),
        ModelAPI.getItem<OnCallDutyPolicy>({
          modelType: OnCallDutyPolicy,
          id: props.onCallDutyPolicyId,
          select: {
            repeatPolicyIfNoOneAcknowledges: true,
            repeatPolicyIfNoOneAcknowledgesNoOfTimes: true,
            acknowledgementTimeoutInMinutes: true,
          },
        }),
      ]);

      const orderedRules: Array<OnCallDutyPolicyEscalationRule> =
        sortEscalationRulesInOrder(rulesResult.data);

      /*
       * Live on-call person for each schedule referenced by this policy.
       * Loaded in a single batched query on OnCallDutyPolicySchedule because
       * deep relation selects (schedule -> currentUserOnRoster) through the
       * escalation-rule join table are refused by QueryPermission.
       */
      const uniqueScheduleIds: Array<string> = Array.from(
        new Set(
          scheduleJoins.data
            .map((join: OnCallDutyPolicyEscalationRuleSchedule): string => {
              return (
                join.onCallDutyPolicySchedule?.id?.toString() ||
                join.onCallDutyPolicySchedule?._id?.toString() ||
                ""
              );
            })
            .filter(Boolean),
        ),
      );

      const scheduleRosterById: Map<
        string,
        {
          currentUserIdOnRoster: string | null;
          nextUserIdOnRoster: string | null;
          rosterOffHoursUntil: Date | null;
          currentUser: OnCallRosterPerson | null;
          nextUser: OnCallRosterPerson | null;
        }
      > = new Map();

      const nextInRotationScheduleIds: Array<string> = Array.from(
        new Set(
          scheduleJoins.data
            .filter((join: OnCallDutyPolicyEscalationRuleSchedule): boolean => {
              return Boolean(join.pageNextInRotation);
            })
            .map((join: OnCallDutyPolicyEscalationRuleSchedule): string => {
              return (
                join.onCallDutyPolicySchedule?.id?.toString() ||
                join.onCallDutyPolicySchedule?._id?.toString() ||
                ""
              );
            })
            .filter(Boolean),
        ),
      );

      const largestRotationByScheduleId: Map<string, number> = new Map();

      if (uniqueScheduleIds.length > 0) {
        const [rosterResult, layerUsersResult]: [
          ListResult<OnCallDutyPolicySchedule> | null,
          ListResult<OnCallDutyPolicyScheduleLayerUser> | null,
        ] = await Promise.all([
          ModelAPI.getList<OnCallDutyPolicySchedule>({
            modelType: OnCallDutyPolicySchedule,
            query: {
              projectId: props.projectId,
              _id: new Includes(uniqueScheduleIds),
            },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            select: {
              _id: true,
              currentUserIdOnRoster: true,
              nextUserIdOnRoster: true,
              rosterOffHoursUntil: true,
              currentUserOnRoster: {
                _id: true,
                name: true,
                email: true,
                profilePictureId: true,
              },
              nextUserOnRoster: {
                _id: true,
                name: true,
                email: true,
                profilePictureId: true,
              },
            },
            sort: {},
          }).catch(() => {
            return null;
          }),
          nextInRotationScheduleIds.length > 0
            ? ModelAPI.getList<OnCallDutyPolicyScheduleLayerUser>({
                modelType: OnCallDutyPolicyScheduleLayerUser,
                query: {
                  projectId: props.projectId,
                  onCallDutyPolicyScheduleId: new Includes(
                    nextInRotationScheduleIds,
                  ),
                },
                limit: LIMIT_PER_PROJECT,
                skip: 0,
                select: {
                  _id: true,
                  onCallDutyPolicyScheduleId: true,
                  onCallDutyPolicyScheduleLayerId: true,
                  userId: true,
                },
                sort: {},
              }).catch(() => {
                return null;
              })
            : Promise.resolve(null),
        ]);

        const fallbackUserLabel: string =
          translator.translateText("User") || "User";

        for (const schedule of rosterResult?.data || []) {
          const normalizedScheduleId: string = normalizeSummaryId(
            schedule.id || schedule._id,
          );
          if (!normalizedScheduleId) {
            continue;
          }
          const currentUserId: string = normalizeSummaryId(
            schedule.currentUserIdOnRoster,
          );
          const nextUserId: string = normalizeSummaryId(
            schedule.nextUserIdOnRoster,
          );
          scheduleRosterById.set(normalizedScheduleId, {
            currentUserIdOnRoster: currentUserId || null,
            nextUserIdOnRoster: nextUserId || null,
            rosterOffHoursUntil: schedule.rosterOffHoursUntil || null,
            currentUser: toRosterPerson(
              schedule.currentUserOnRoster,
              fallbackUserLabel,
            ),
            nextUser: toRosterPerson(
              schedule.nextUserOnRoster,
              fallbackUserLabel,
            ),
          });
        }

        if (layerUsersResult?.data && layerUsersResult.data.length > 0) {
          const rowsBySchedule: Map<
            string,
            Array<{ layerId: string; userId: string }>
          > = new Map();

          for (const layerUser of layerUsersResult.data) {
            const normalizedScheduleId: string = normalizeSummaryId(
              layerUser.onCallDutyPolicyScheduleId,
            );
            const layerUserId: string = normalizeSummaryId(
              layerUser.userId || layerUser.user?.id || layerUser.user?._id,
            );
            if (!normalizedScheduleId || !layerUserId) {
              continue;
            }
            const bucket: Array<{ layerId: string; userId: string }> =
              rowsBySchedule.get(normalizedScheduleId) || [];
            bucket.push({
              layerId: normalizeSummaryId(
                layerUser.onCallDutyPolicyScheduleLayerId,
              ),
              userId: layerUserId,
            });
            rowsBySchedule.set(normalizedScheduleId, bucket);
          }

          for (const [scheduleIdKey, rows] of rowsBySchedule.entries()) {
            largestRotationByScheduleId.set(
              scheduleIdKey,
              getLargestRotation(rows),
            );
          }
        }
      }

      /*
       * Collect responders per type with their escalation rule ID so they can
       * be deduplicated and ordered by their earliest escalation level, plus
       * track the set of rules that have at least one responder (to flag
       * levels that would notify no one) and per-step details for the visual
       * escalation chain.
       */
      const scheduleEntries: Array<SummaryResponderEntry> = [];
      const teamEntries: Array<SummaryResponderEntry> = [];
      const userEntries: Array<SummaryResponderEntry> = [];
      const rulesWithResponders: Set<string> = new Set<string>();
      const schedulesByRuleId: Map<
        string,
        Map<string, EscalationChainSchedule>
      > = new Map();
      const teamsByRuleId: Map<
        string,
        Map<string, EscalationChainResponder>
      > = new Map();
      const usersByRuleId: Map<
        string,
        Map<string, EscalationChainResponder>
      > = new Map();

      /*
       * Rules whose ONLY responders are schedules that currently have nobody on
       * call. Such a rule passes the "has responders" check above — a join row
       * exists — but would notify no one if reached right now, which is exactly
       * the failure this summary is supposed to warn about. Tracked separately
       * from levelsWithNoResponders because the remedy differs: one needs a
       * responder added to the rule, the other needs the schedule's coverage
       * fixed.
       */
      const rulesWithCoveredResponders: Set<string> = new Set<string>();
      const rulesTargetingSchedules: Set<string> = new Set<string>();
      const fallbackUserLabel: string =
        translator.translateText("User") || "User";
      const now: Date = OneUptimeDate.getCurrentDate();

      for (const join of scheduleJoins.data) {
        const rawScheduleId: string =
          join.onCallDutyPolicySchedule?.id?.toString() ||
          join.onCallDutyPolicySchedule?._id?.toString() ||
          "";
        const id: string = normalizeSummaryId(rawScheduleId);
        const pageNextInRotation: boolean = Boolean(join.pageNextInRotation);
        const scheduleEntryKey: string = id
          ? `${id}:${pageNextInRotation ? "next" : "current"}`
          : "";
        const ruleId: string = normalizeSummaryId(
          join.onCallDutyPolicyEscalationRuleId,
        );
        const rosterInfo:
          | {
              currentUserIdOnRoster: string | null;
              nextUserIdOnRoster: string | null;
              rosterOffHoursUntil: Date | null;
              currentUser: OnCallRosterPerson | null;
              nextUser: OnCallRosterPerson | null;
            }
          | undefined = id ? scheduleRosterById.get(id) : undefined;
        const currentUser: OnCallRosterPerson | null =
          rosterInfo?.currentUser ||
          toRosterPerson(
            join.onCallDutyPolicySchedule?.currentUserOnRoster,
            fallbackUserLabel,
          );
        const currentUserId: string =
          rosterInfo?.currentUserIdOnRoster ||
          currentUser?.id ||
          normalizeSummaryId(
            join.onCallDutyPolicySchedule?.currentUserIdOnRoster,
          );
        const hasCurrentOnCall: boolean = Boolean(currentUserId || currentUser);
        const rawNextUser: OnCallRosterPerson | null =
          rosterInfo?.nextUser ||
          toRosterPerson(
            join.onCallDutyPolicySchedule?.nextUserOnRoster,
            fallbackUserLabel,
          );
        const rawNextUserId: string =
          rosterInfo?.nextUserIdOnRoster || rawNextUser?.id || "";
        const largestRotation: number | undefined = id
          ? largestRotationByScheduleId.get(id)
          : undefined;
        /*
         * Next in rotation pages the backup after whoever is on call, never
         * the on-call person themselves: when every layer has only one person,
         * or when no distinct next user exists on the roster, nobody is next
         * in rotation (#16078).
         */
        const isNextDistinctFromCurrent: boolean = Boolean(
          rawNextUserId && (!currentUserId || rawNextUserId !== currentUserId),
        );
        const nextUser: OnCallRosterPerson | null =
          pageNextInRotation &&
          hasCurrentOnCall &&
          largestRotation !== 1 &&
          rawNextUser &&
          (!currentUserId || rawNextUser.id !== currentUserId)
            ? rawNextUser
            : null;
        /*
         * Off hours (#12654): nobody is meant to be on call, and a page
         * that finds nobody waits until the hours begin - so the level
         * still reaches somebody, later.
         */
        const offHoursUntil: Date | null = hasCurrentOnCall
          ? null
          : ScheduleOnCallHours.getRosterOffHoursUntil(
              rosterInfo
                ? rosterInfo.rosterOffHoursUntil
                : join.onCallDutyPolicySchedule?.rosterOffHoursUntil,
              now,
            );
        const isNobodyNextInRotation: boolean =
          pageNextInRotation &&
          hasCurrentOnCall &&
          !offHoursUntil &&
          (largestRotation === 1 ||
            (!isNextDistinctFromCurrent &&
              (Boolean(rosterInfo) || largestRotation !== undefined)));
        const isCovered: boolean = pageNextInRotation
          ? hasCurrentOnCall && !isNobodyNextInRotation
          : hasCurrentOnCall;
        const scheduleName: string =
          join.onCallDutyPolicySchedule?.name?.toString() ||
          translator.translateTemplate("On-call schedule");

        if (id && scheduleEntryKey) {
          scheduleEntries.push({
            id: scheduleEntryKey,
            name: scheduleName,
            ruleId,
          });
          if (ruleId) {
            let map: Map<string, EscalationChainSchedule> | undefined =
              schedulesByRuleId.get(ruleId);
            if (!map) {
              map = new Map<string, EscalationChainSchedule>();
              schedulesByRuleId.set(ruleId, map);
            }
            if (!map.has(scheduleEntryKey)) {
              map.set(scheduleEntryKey, {
                id: rawScheduleId,
                name: scheduleName,
                pageNextInRotation,
                isCovered,
                isNobodyNextInRotation,
                offHoursUntil,
                currentUser,
                nextUser,
              });
            }
          }
        }
        if (ruleId) {
          rulesWithResponders.add(ruleId);
          rulesTargetingSchedules.add(ruleId);
          if (isCovered || offHoursUntil) {
            rulesWithCoveredResponders.add(ruleId);
          }
        }
      }
      for (const join of teamJoins.data) {
        const rawTeamId: string =
          join.team?.id?.toString() || join.team?._id?.toString() || "";
        const id: string = normalizeSummaryId(rawTeamId);
        const ruleId: string = normalizeSummaryId(
          join.onCallDutyPolicyEscalationRuleId,
        );
        const teamName: string =
          join.team?.name?.toString() || translator.translateTemplate("Team");
        if (id) {
          teamEntries.push({
            id,
            name: teamName,
            ruleId,
          });
          if (ruleId) {
            let map: Map<string, EscalationChainResponder> | undefined =
              teamsByRuleId.get(ruleId);
            if (!map) {
              map = new Map<string, EscalationChainResponder>();
              teamsByRuleId.set(ruleId, map);
            }
            if (!map.has(id)) {
              map.set(id, {
                id: rawTeamId,
                name: teamName,
              });
            }
          }
        }
        if (ruleId) {
          rulesWithResponders.add(ruleId);
          // A team responder is reachable regardless of any schedule's coverage.
          rulesWithCoveredResponders.add(ruleId);
        }
      }
      for (const join of userJoins.data) {
        const rawUserId: string =
          join.user?.id?.toString() || join.user?._id?.toString() || "";
        const id: string = normalizeSummaryId(rawUserId);
        const ruleId: string = normalizeSummaryId(
          join.onCallDutyPolicyEscalationRuleId,
        );
        const userName: string =
          join.user?.name?.toString() ||
          join.user?.email?.toString() ||
          translator.translateTemplate("User");
        if (id) {
          userEntries.push({
            id,
            name: userName,
            ruleId,
          });
          if (ruleId) {
            let map: Map<string, EscalationChainResponder> | undefined =
              usersByRuleId.get(ruleId);
            if (!map) {
              map = new Map<string, EscalationChainResponder>();
              usersByRuleId.set(ruleId, map);
            }
            if (!map.has(id)) {
              map.set(id, {
                id: rawUserId,
                name: userName,
              });
            }
          }
        }
        if (ruleId) {
          rulesWithResponders.add(ruleId);
          // A directly-assigned user is reachable regardless of schedule coverage.
          rulesWithCoveredResponders.add(ruleId);
        }
      }

      const levelsWithNoResponders: number = orderedRules.filter(
        (rule: OnCallDutyPolicyEscalationRule) => {
          return !rulesWithResponders.has(getSummaryRuleId(rule));
        },
      ).length;

      /*
       * Time from trigger until the final level is engaged: the sum of the wait
       * times of every level except the last (the last level's wait governs the
       * repeat, not another level). A level with no responders pages nobody,
       * and a run passes it at once, its wait never waited (OnCallEmptyLevel).
       */
      let timeToFinalLevelMinutes: number = 0;
      const steps: Array<EscalationChainStep> = [];
      let cumulativeMinutes: number = 0;

      for (let i: number = 0; i < orderedRules.length; i++) {
        const rule: OnCallDutyPolicyEscalationRule = orderedRules[i]!;
        const ruleId: string = getSummaryRuleId(rule);
        const stepSchedules: Array<EscalationChainSchedule> = Array.from(
          schedulesByRuleId.get(ruleId)?.values() || [],
        ).sort((a: EscalationChainSchedule, b: EscalationChainSchedule) => {
          return (
            compareNamesNaturally(a.name, b.name) ||
            (a.id < b.id ? -1 : a.id > b.id ? 1 : 0) ||
            (a.pageNextInRotation === b.pageNextInRotation
              ? 0
              : a.pageNextInRotation
                ? 1
                : -1)
          );
        });
        const stepTeams: Array<EscalationChainResponder> = Array.from(
          teamsByRuleId.get(ruleId)?.values() || [],
        ).sort((a: EscalationChainResponder, b: EscalationChainResponder) => {
          return (
            compareNamesNaturally(a.name, b.name) ||
            (a.id < b.id ? -1 : a.id > b.id ? 1 : 0)
          );
        });
        const stepUsers: Array<EscalationChainResponder> = Array.from(
          usersByRuleId.get(ruleId)?.values() || [],
        ).sort((a: EscalationChainResponder, b: EscalationChainResponder) => {
          return (
            compareNamesNaturally(a.name, b.name) ||
            (a.id < b.id ? -1 : a.id > b.id ? 1 : 0)
          );
        });
        const stepHasResponders: boolean = rulesWithResponders.has(ruleId);
        const stepWait: number = Math.max(0, rule.escalateAfterInMinutes || 0);

        steps.push({
          ruleId: ruleId || `step-${i + 1}`,
          stepNumber: i + 1,
          name: rule.name?.toString().trim() || "",
          escalateAfterInMinutes: stepWait,
          cumulativeMinutesBeforeStep: cumulativeMinutes,
          hasResponders: stepHasResponders,
          schedules: stepSchedules,
          teams: stepTeams,
          users: stepUsers,
        });

        if (i < orderedRules.length - 1 && stepHasResponders) {
          timeToFinalLevelMinutes += stepWait;
          cumulativeMinutes += stepWait;
        }
      }

      /*
       * Levels that DO have responders assigned but would still page nobody
       * right now, because every responder they have is an uncovered schedule.
       */
      const levelsUncoveredBySchedule: number = orderedRules.filter(
        (rule: OnCallDutyPolicyEscalationRule) => {
          const ruleId: string = getSummaryRuleId(rule);
          return (
            rulesTargetingSchedules.has(ruleId) &&
            !rulesWithCoveredResponders.has(ruleId)
          );
        },
      ).length;

      setOverview({
        levels: orderedRules.length,
        timeToFinalLevelMinutes,
        repeatEnabled: Boolean(policy?.repeatPolicyIfNoOneAcknowledges),
        repeatCount: policy?.repeatPolicyIfNoOneAcknowledgesNoOfTimes || 0,
        acknowledgementTimeoutInMinutes: getAcknowledgementTimeoutMinutes({
          acknowledgementTimeoutInMinutes:
            policy?.acknowledgementTimeoutInMinutes,
        }),
        schedules: orderSummaryResponders({
          orderedRules,
          entries: scheduleEntries,
        }),
        teams: orderSummaryResponders({
          orderedRules,
          entries: teamEntries,
        }),
        users: orderSummaryResponders({
          orderedRules,
          entries: userEntries,
        }),
        steps,
        levelsWithNoResponders,
        levelsUncoveredBySchedule,
      });
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsLoading(false);
  };

  useAsyncEffect(async () => {
    await loadData();
  }, [props.onCallDutyPolicyId.toString(), props.projectId.toString()]);

  /*
   * A single quiet metric cell in the supporting stat strip. valueClassName lets
   * a cell recolor its figure to reflect state — amber to flag a coverage gap,
   * or a dimmed grey when a capability (repeats) is switched off — so the strip
   * reads as a status row, not just four equal-weight numbers.
   */
  const getMetric: (params: {
    icon: IconProp;
    label: string;
    value: string;
    valueClassName?: string;
  }) => ReactElement = (params: {
    icon: IconProp;
    label: string;
    value: string;
    valueClassName?: string;
  }): ReactElement => {
    return (
      <div className="bg-white px-4 py-3.5">
        <div className={ON_CALL_SECTION_LABEL_ON_WHITE_CLASS_NAME}>
          <Icon icon={params.icon} className="h-3.5 w-3.5 text-gray-400" />
          <span className="truncate">
            {translator.translateText(params.label)}
          </span>
        </div>
        <div
          className={`mt-2 truncate text-xl font-semibold leading-none ${
            params.valueClassName || "text-gray-900"
          }`}
        >
          {getFigure(params.value)}
        </div>
      </div>
    );
  };

  const getRosterAvatar: (person: OnCallRosterPerson) => ReactElement = (
    person: OnCallRosterPerson,
  ): ReactElement => {
    if (person.profilePictureId) {
      try {
        return (
          <Image
            className="h-4 w-4 flex-shrink-0 rounded-full object-cover"
            imageUrl={UserUtil.getProfilePictureRoute(
              new ObjectID(person.id),
            ).toString()}
            alt={person.name}
          />
        );
      } catch {
        // Fall through to initials badge when id is not a valid ObjectID.
      }
    }

    return (
      <span
        className="inline-flex h-4 w-4 flex-shrink-0 items-center justify-center rounded-full text-[9px] font-semibold"
        style={colors.getAvatarStyle(person.id)}
        aria-hidden="true"
      >
        {getUserInitials(person.name, person.email)}
      </span>
    );
  };

  const getScheduleRoute: (scheduleId: string) => Route = (
    scheduleId: string,
  ): Route => {
    return RouteUtil.populateRouteParams(
      RouteMap[PageMap.ON_CALL_DUTY_SCHEDULE_VIEW] as Route,
      { modelId: new ObjectID(scheduleId) },
    );
  };

  const getTeamRoute: (teamId: string) => Route = (teamId: string): Route => {
    return RouteUtil.populateRouteParams(RouteMap[PageMap.TEAM_VIEW] as Route, {
      modelId: new ObjectID(teamId),
    });
  };

  const getEscalationStepCard: (step: EscalationChainStep) => ReactElement = (
    step: EscalationChainStep,
  ): ReactElement => {
    const stepTimingText: string = !step.hasResponders
      ? translator.translateText("Skipped at once") || "Skipped at once"
      : step.cumulativeMinutesBeforeStep === 0
        ? translator.translateText("Immediate") || "Immediate"
        : translator.translateTemplate("After {{duration}}", {
            duration: formatDuration(
              step.cumulativeMinutesBeforeStep,
              translator,
            ),
          });

    return (
      <div
        data-testid="policy-summary-escalation-step"
        data-step-number={step.stepNumber}
        className={`min-w-[13rem] max-w-full rounded-xl border bg-white px-3.5 py-3 shadow-sm ${
          step.hasResponders ? "border-gray-200" : "border-amber-200"
        }`}
      >
        <div className="flex flex-wrap items-center gap-1.5">
          <Pill
            text={translator.translateTemplate("Step {{number}}", {
              number: translator.formatNumber(step.stepNumber),
            })}
            isUserContent={true}
            tone={step.hasResponders ? PillTone.Info : PillTone.Warning}
            isDotHidden={true}
            size={PillSize.Small}
            dataTestId="policy-summary-step-badge"
          />
          <Pill
            text={stepTimingText}
            isUserContent={true}
            tone={
              !step.hasResponders
                ? PillTone.Warning
                : step.cumulativeMinutesBeforeStep === 0
                  ? PillTone.Success
                  : PillTone.Neutral
            }
            isDotHidden={true}
            size={PillSize.Small}
            dataTestId="policy-summary-step-timing"
          />
          {step.name && (
            <span className="truncate text-xs font-medium text-gray-700">
              {step.name}
            </span>
          )}
        </div>

        <div className="mt-2.5 flex flex-wrap items-center gap-2">
          {!step.hasResponders ? (
            <Pill
              text="No responders"
              tone={PillTone.Warning}
              icon={IconProp.Alert}
              size={PillSize.Small}
              dataTestId="policy-summary-step-empty"
            />
          ) : (
            <>
              {step.schedules.map((schedule: EscalationChainSchedule) => {
                let scheduleRoute: Route | undefined = undefined;
                try {
                  scheduleRoute = getScheduleRoute(schedule.id);
                } catch {
                  scheduleRoute = undefined;
                }

                const scheduleKey: string = `step-${step.ruleId}-schedule-${schedule.id}-${schedule.pageNextInRotation ? "next" : "current"}`;
                const scheduleContent: ReactElement = (
                  <>
                    <Pill
                      text={schedule.name}
                      isUserContent={true}
                      icon={
                        schedule.pageNextInRotation
                          ? IconProp.Forward
                          : IconProp.Calendar
                      }
                      tone={
                        schedule.isCovered
                          ? PillTone.Info
                          : schedule.offHoursUntil
                            ? PillTone.Neutral
                            : PillTone.Warning
                      }
                      dataTestId="policy-summary-schedule-pill"
                    />
                    {schedule.pageNextInRotation && (
                      <Pill
                        text="Next in rotation"
                        tone={
                          schedule.isCovered || schedule.offHoursUntil
                            ? PillTone.Neutral
                            : PillTone.Warning
                        }
                        isDotHidden={true}
                        size={PillSize.Small}
                        dataTestId="policy-summary-schedule-next-in-rotation"
                      />
                    )}
                    {schedule.pageNextInRotation ? (
                      schedule.nextUser && !schedule.isNobodyNextInRotation ? (
                        <span
                          className="inline-flex min-w-0 items-center gap-1 text-xs text-gray-600"
                          data-testid="policy-summary-schedule-next-user"
                        >
                          {getRosterAvatar(schedule.nextUser)}
                          <span className="truncate">
                            {schedule.nextUser.name}
                          </span>
                        </span>
                      ) : schedule.offHoursUntil ? (
                        <Pill
                          text="Off hours"
                          tone={PillTone.Neutral}
                          icon={IconProp.Moon}
                          size={PillSize.Small}
                          dataTestId="policy-summary-schedule-off-hours"
                        />
                      ) : schedule.isNobodyNextInRotation ? (
                        <Pill
                          text={NO_ONE_NEXT_LABEL}
                          tone={PillTone.Warning}
                          icon={IconProp.Alert}
                          size={PillSize.Small}
                          dataTestId="policy-summary-schedule-no-one-next"
                        />
                      ) : !schedule.isCovered ? (
                        <Pill
                          text="No one on call"
                          tone={PillTone.Warning}
                          icon={IconProp.Alert}
                          size={PillSize.Small}
                          dataTestId="policy-summary-schedule-uncovered"
                        />
                      ) : (
                        <></>
                      )
                    ) : schedule.currentUser ? (
                      <span
                        className="inline-flex min-w-0 items-center gap-1 text-xs text-gray-600"
                        data-testid="policy-summary-schedule-on-call"
                      >
                        {getRosterAvatar(schedule.currentUser)}
                        <span className="truncate">
                          {translator.translateTemplate(
                            "{{name}} on call now",
                            {
                              name: schedule.currentUser.name,
                            },
                          )}
                        </span>
                      </span>
                    ) : schedule.offHoursUntil ? (
                      <Pill
                        text="Off hours"
                        tone={PillTone.Neutral}
                        icon={IconProp.Moon}
                        size={PillSize.Small}
                        dataTestId="policy-summary-schedule-off-hours"
                      />
                    ) : !schedule.isCovered ? (
                      <Pill
                        text="No one on call"
                        tone={PillTone.Warning}
                        icon={IconProp.Alert}
                        size={PillSize.Small}
                        dataTestId="policy-summary-schedule-uncovered"
                      />
                    ) : (
                      <></>
                    )}
                  </>
                );

                return scheduleRoute ? (
                  <AppLink
                    key={scheduleKey}
                    to={scheduleRoute}
                    dataTestId="policy-summary-schedule-link"
                    className="inline-flex max-w-full flex-wrap items-center gap-1.5 rounded-lg border border-gray-200 bg-gray-50 px-2 py-1 text-xs transition-colors hover:border-indigo-300 hover:bg-indigo-50/50 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-indigo-600"
                  >
                    {scheduleContent}
                  </AppLink>
                ) : (
                  <div
                    key={scheduleKey}
                    className="inline-flex max-w-full flex-wrap items-center gap-1.5 rounded-lg border border-gray-200 bg-gray-50 px-2 py-1 text-xs"
                  >
                    {scheduleContent}
                  </div>
                );
              })}

              {step.teams.map((team: EscalationChainResponder) => {
                let teamRoute: Route | undefined = undefined;
                try {
                  teamRoute = getTeamRoute(team.id);
                } catch {
                  teamRoute = undefined;
                }

                const teamPill: ReactElement = (
                  <Pill
                    text={team.name}
                    isUserContent={true}
                    icon={IconProp.Team}
                    tone={PillTone.Neutral}
                    dataTestId="policy-summary-team-pill"
                  />
                );

                return teamRoute ? (
                  <AppLink
                    key={`step-${step.ruleId}-team-${team.id}`}
                    to={teamRoute}
                    dataTestId="policy-summary-team-link"
                    className="inline-flex max-w-full items-center rounded-full focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-indigo-600"
                  >
                    {teamPill}
                  </AppLink>
                ) : (
                  <Fragment key={`step-${step.ruleId}-team-${team.id}`}>
                    {teamPill}
                  </Fragment>
                );
              })}

              {step.users.map((user: EscalationChainResponder) => {
                return (
                  <Pill
                    key={`step-${step.ruleId}-user-${user.id}`}
                    text={user.name}
                    isUserContent={true}
                    icon={IconProp.User}
                    tone={PillTone.Neutral}
                    dataTestId="policy-summary-user-pill"
                  />
                );
              })}
            </>
          )}
        </div>
      </div>
    );
  };

  const getBody: () => ReactElement = (): ReactElement => {
    if (isLoading) {
      return (
        <div className="flex w-full justify-center py-10">
          <DetailListSkeleton fields={4} />
        </div>
      );
    }

    if (error) {
      return <ErrorMessage message={error} onRefreshClick={loadData} />;
    }

    if (!overview) {
      return <></>;
    }

    if (overview.levels === 0) {
      return (
        <div
          className="rounded-xl border border-dashed border-gray-200 bg-gray-50/60 px-4 py-8 text-center"
          data-testid="policy-summary-no-rules"
        >
          <p className="mx-auto max-w-md text-sm leading-relaxed text-gray-600">
            {translator.translateText(
              "This policy has no escalation rules yet, so triggering it will not page anyone.",
            )}
          </p>
          <div className="mt-4 flex justify-center">
            {getEscalationRulesButton()}
          </div>
        </div>
      );
    }

    const totalResponders: number =
      overview.schedules.length + overview.teams.length + overview.users.length;
    const hasResponders: boolean = totalResponders > 0;
    const repeatsEnabled: boolean =
      overview.repeatEnabled && overview.repeatCount > 0;
    const timeToFinalValue: string =
      overview.levels <= 1
        ? EMPTY_VALUE_MARK
        : overview.timeToFinalLevelMinutes > 0
          ? formatDuration(overview.timeToFinalLevelMinutes, translator)
          : translator.translateText("Instant") || "Instant";

    const boldText: (text: string) => ReactElement = (
      text: string,
    ): ReactElement => {
      return <span className="font-semibold text-gray-900">{text}</span>;
    };

    const levelsText: string = translator.translatePlural(
      {
        one: "{{count}} escalation level",
        other: "{{count}} escalation levels",
      },
      overview.levels,
    );

    /*
     * The rest of the narrative: how the alert climbs the levels, whether
     * the policy repeats, and whether it pages again after an
     * acknowledgement - each sentence after a space.
     */
    const getEscalationNarrative: () => ReactElement = (): ReactElement => {
      return (
        <>
          {" "}
          {overview.levels > 1 ? (
            overview.timeToFinalLevelMinutes > 0 ? (
              <TranslatedSentence
                template="The first level is notified immediately; if no one acknowledges, the alert climbs to the final level after {{duration}}."
                slots={{
                  duration: boldText(
                    formatDuration(
                      overview.timeToFinalLevelMinutes,
                      translator,
                    ),
                  ),
                }}
              />
            ) : (
              <TranslatedSentence
                template="The first level is notified immediately; if no one acknowledges, every remaining level is engaged {{rightAway}}."
                slots={{
                  rightAway: boldText(
                    translator.translateText("right away") || "right away",
                  ),
                }}
              />
            )
          ) : (
            translator.translateText(
              "The first level is notified immediately; there are no further levels to escalate to.",
            )
          )}{" "}
          {repeatsEnabled ? (
            <TranslatedSentence
              template="If it is still unacknowledged, the whole policy repeats up to {{times}} before stopping."
              slots={{
                times: boldText(
                  translator.translatePlural(
                    {
                      one: "{{count}} more time",
                      other: "{{count}} more times",
                    },
                    overview.repeatCount,
                  ),
                ),
              }}
            />
          ) : (
            translator.translateText(
              "If it is still unacknowledged after the final level, escalation stops.",
            )
          )}
          {overview.acknowledgementTimeoutInMinutes ? (
            <>
              {" "}
              <AcknowledgementTimeoutPolicySentence
                duration={formatDuration(
                  overview.acknowledgementTimeoutInMinutes,
                  translator,
                )}
              />
            </>
          ) : (
            <></>
          )}
        </>
      );
    };

    return (
      <div>
        {/* Hero narrative — the confident, read-it-in-five-seconds summary. */}
        <p
          className="mb-6 text-base leading-relaxed text-gray-600"
          data-testid="policy-summary-narrative"
        >
          {hasResponders ? (
            <TranslatedSentence
              template="When this policy is triggered, it works through {{levels}} and can page up to {{responders}}."
              slots={{
                levels: boldText(levelsText),
                responders: boldText(
                  translator.translatePlural(
                    {
                      one: "{{count}} responder",
                      other: "{{count}} responders",
                    },
                    totalResponders,
                  ),
                ),
              }}
            />
          ) : (
            <TranslatedSentence
              template="When this policy is triggered, it works through {{levels}}, but {{noResponders}}."
              slots={{
                levels: boldText(levelsText),
                noResponders: (
                  <span className="font-semibold text-amber-700">
                    {translator.translateText("no responders are assigned yet")}
                  </span>
                ),
              }}
            />
          )}
          {/*
           * How the levels climb, repeat and page again - only while there
           * is somebody to page. With no responders a run passes every
           * level at once, pages nobody and stops without repeating
           * (OnCallEmptyLevel): the notice below says so, and the timing
           * would describe a run that never happens.
           */}
          {hasResponders ? getEscalationNarrative() : <></>}
        </p>

        {/* Supporting metrics — a quiet, segmented stat strip. */}
        <div className="mb-6 grid grid-cols-2 gap-px overflow-hidden rounded-xl border border-gray-200 bg-gray-200 sm:grid-cols-4">
          {getMetric({
            icon: IconProp.List,
            label: "Levels",
            value: `${overview.levels}`,
          })}
          {getMetric({
            icon: IconProp.User,
            label: "Responders",
            value: `${totalResponders}`,
            valueClassName: hasResponders ? "text-gray-900" : "text-amber-600",
          })}
          {getMetric({
            icon: IconProp.Clock,
            label: "To final level",
            value: timeToFinalValue,
          })}
          {getMetric({
            icon: IconProp.Reload,
            label: "Repeats",
            value: repeatsEnabled
              ? `${overview.repeatCount}×`
              : translator.translateText("None") || "None",
            valueClassName: repeatsEnabled ? "text-gray-900" : "text-gray-400",
          })}
        </div>

        {/* Escalation chain flow — visual step-by-step path with live schedule roster. */}
        {hasResponders ? (
          <div className="rounded-xl border border-gray-200 bg-gray-50/60 p-4">
            <div className="mb-3.5 flex items-center justify-between">
              <span className={ON_CALL_SECTION_LABEL_ON_WHITE_CLASS_NAME}>
                {translator.translateText("Who gets paged")}
              </span>
              <span className="text-xs font-medium tabular-nums text-gray-500">
                {translator.translateTemplate("{{count}} total", {
                  count: totalResponders,
                })}
              </span>
            </div>
            <div
              className="flex flex-wrap items-center gap-2.5"
              data-testid="policy-summary-escalation-chain"
            >
              {overview.steps.map(
                (step: EscalationChainStep, index: number): ReactElement => {
                  const isLastStep: boolean =
                    index === overview.steps.length - 1;
                  const waitConnectorText: string = !step.hasResponders
                    ? translator.translateText("Skipped") || "Skipped"
                    : step.escalateAfterInMinutes > 0
                      ? translator.translateTemplate("Wait {{duration}}", {
                          duration: formatDuration(
                            step.escalateAfterInMinutes,
                            translator,
                          ),
                        })
                      : translator.translateText("Immediate") || "Immediate";

                  return (
                    <Fragment key={`chain-step-${step.ruleId}`}>
                      {getEscalationStepCard(step)}
                      {!isLastStep && (
                        <div
                          className="flex items-center gap-1.5"
                          data-testid="policy-summary-escalation-connector"
                        >
                          <DirectionArrow
                            isDecorative={true}
                            className="text-sm font-medium text-gray-500"
                          />
                          <Pill
                            text={waitConnectorText}
                            isUserContent={true}
                            icon={IconProp.Clock}
                            tone={PillTone.Neutral}
                            size={PillSize.Small}
                            dataTestId="policy-summary-escalation-wait"
                          />
                          <DirectionArrow
                            isDecorative={true}
                            className="text-sm font-medium text-gray-500"
                          />
                        </div>
                      )}
                    </Fragment>
                  );
                },
              )}
              {repeatsEnabled && (
                <div
                  className="flex items-center gap-1.5"
                  data-testid="policy-summary-escalation-repeat"
                >
                  <DirectionArrow
                    isDecorative={true}
                    className="text-sm font-medium text-gray-500"
                  />
                  <Pill
                    text={translator.translateTemplate("Repeat {{count}}×", {
                      count: translator.formatNumber(overview.repeatCount),
                    })}
                    isUserContent={true}
                    icon={IconProp.Reload}
                    tone={PillTone.Info}
                    size={PillSize.Small}
                    dataTestId="policy-summary-repeat-pill"
                  />
                </div>
              )}
            </div>
            {overview.levelsWithNoResponders > 0 ? (
              <div
                data-testid="policy-summary-levels-skipped"
                className="mt-4 flex items-start gap-2 border-t border-amber-200/70 pt-3 text-xs leading-relaxed text-amber-700"
              >
                <Icon
                  icon={IconProp.Alert}
                  className="mt-px h-3.5 w-3.5 flex-shrink-0 text-amber-500"
                />
                <span>
                  <TranslatedSentence
                    template={{
                      one: "{{levels}} along the way has no responders, so it is skipped without waiting.",
                      other:
                        "{{levels}} along the way have no responders, so they are skipped without waiting.",
                    }}
                    count={overview.levelsWithNoResponders}
                    slots={{
                      levels: (
                        <span className="font-semibold">
                          {translator.translatePlural(
                            {
                              one: "{{count}} level",
                              other: "{{count}} levels",
                            },
                            overview.levelsWithNoResponders,
                          )}
                        </span>
                      ),
                    }}
                  />
                </span>
              </div>
            ) : (
              <></>
            )}
            {overview.levelsUncoveredBySchedule > 0 ? (
              <div className="mt-4 flex items-start gap-2 border-t border-amber-200/70 pt-3 text-xs leading-relaxed text-amber-700">
                <Icon
                  icon={IconProp.Alert}
                  className="mt-px h-3.5 w-3.5 flex-shrink-0 text-amber-500"
                />
                <span>
                  <TranslatedSentence
                    template={{
                      one: "{{levels}} has responders assigned, but every one of them is an on-call schedule with no one on call right now — so it would still notify no one if reached now.",
                      other:
                        "{{levels}} have responders assigned, but every one of them is an on-call schedule with no one on call right now — so they would still notify no one if reached now.",
                    }}
                    count={overview.levelsUncoveredBySchedule}
                    slots={{
                      levels: (
                        <span className="font-semibold">
                          {translator.translatePlural(
                            {
                              one: "{{count}} level",
                              other: "{{count}} levels",
                            },
                            overview.levelsUncoveredBySchedule,
                          )}
                        </span>
                      ),
                    }}
                  />
                </span>
              </div>
            ) : (
              <></>
            )}
          </div>
        ) : (
          <div
            className="rounded-xl border border-amber-200 bg-amber-50 p-4"
            data-testid="policy-summary-no-responders"
          >
            <div className="flex items-start gap-2.5">
              <Icon
                icon={IconProp.Alert}
                className="mt-0.5 h-4 w-4 flex-shrink-0 text-amber-500"
              />
              <div>
                <p className="text-sm font-semibold text-amber-800">
                  {translator.translateText("No responders are assigned")}
                </p>
                <p className="mt-1 text-sm leading-relaxed text-amber-700">
                  {translator.translateText(
                    "This policy will not page anyone when it is triggered.",
                  )}
                </p>
                {/* Lined up with the text above it. */}
                <div className="mt-3">{getEscalationRulesButton()}</div>
              </div>
            </div>
          </div>
        )}
      </div>
    );
  };

  return (
    <div className="mb-6 rounded-xl border border-gray-200 bg-white shadow-sm">
      {/* Header — plain title, no icon box (matches the standard Card). */}
      <div className="border-b border-gray-100 px-6 py-5">
        <h2 className="text-lg font-semibold text-gray-900">
          {translator.translateText("Policy at a glance")}
        </h2>
        <p className="mt-1.5 text-sm leading-relaxed text-gray-500">
          {translator.translateText(
            "A quick snapshot of how this on-call policy responds when it is triggered.",
          )}
        </p>
      </div>

      {/* Body */}
      <div className="p-6">{getBody()}</div>
    </div>
  );
};

export default OnCallPolicySummary;
