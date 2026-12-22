import SendTestPageButton from "../../OnCallTestPage/SendTestPageButton";
import CardListSkeleton from "Common/UI/Components/Skeleton/CardListSkeleton";
import EscalationRuleNotifyNote, {
  PreviousEscalationLevel,
} from "./EscalationRuleNotifyNote";
import { getTestPolicyGate } from "../../OnCallTestPage/OnCallTestPageAccess";
import {
  ON_CALL_SECTION_LABEL_ON_WHITE_CLASS_NAME,
  ON_CALL_TAG_TEXT_CLASS_NAME,
} from "../OnCallLabelClasses";
import GlossaryTerm from "Common/Types/Docs/GlossaryTerm";
import DefinedTerm from "Common/UI/Components/Glossary/DefinedTerm";
import LearnMoreLink from "Common/UI/Components/Link/LearnMoreLink";
import EscalationSummary, {
  EscalationLevelSummary,
  EscalationResponder,
  SKIPPED_LEVEL_TIMING,
} from "./EscalationSummary";
import {
  EMPTY_RULE_READINESS_REPORT,
  ResponderGroupRef,
  ResponderGroupResolutions,
  ResponderRef,
  RuleReadinessDetails,
  RuleReadinessLabel,
  RuleReadinessReport,
  NO_ONE_NEXT_LABEL,
  NO_ONE_NEXT_TOOLTIP,
  SetupReminderController,
  buildRuleReadinessReport,
  getResponderGroupKey,
  isNobodyEverNextInRotation,
  useResponderGroups,
  useSetupReminders,
} from "./EscalationRuleReadiness";
import {
  ESCALATION_RULE_NEXT_IN_ROTATION_SCHEDULES_KEY,
  ESCALATION_RULE_SCHEDULES_KEY,
  ESCALATION_RULE_TEAMS_KEY,
  ESCALATION_RULE_USERS_KEY,
  EscalationRuleResponderIds,
  PAGED_AFTER_DESCRIPTION,
  getEscalationRuleFormFields,
  readEscalationRuleResponderIds,
  readPagedAfterInMinutes,
  resolveEscalationRuleName,
} from "./EscalationRuleForm";
import ErrorLine from "Common/UI/Components/ErrorMessage/ErrorLine";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import Toast from "Common/UI/Utils/Toast";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import { ErrorFunction, VoidFunction } from "Common/Types/FunctionTypes";
import IconProp from "Common/Types/Icon/IconProp";
import {
  SCHEDULE_OFF_HOURS_TOOLTIP,
  isScheduleOffHoursNow,
} from "../ScheduleOffHours";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  DEFAULT_ESCALATE_AFTER_IN_MINUTES,
  EscalationRuleNameEntry,
  getEscalationRuleDisplayName,
  getEscalationRuleOrderAfterSwap,
  getEscalationRuleRenames,
} from "Common/Types/OnCallDutyPolicy/EscalationRuleDefaults";
import ActionButtonSchema, {
  ActionButtonPlacement,
} from "Common/UI/Components/ActionButton/ActionButtonSchema";
import RowActions from "Common/UI/Components/ActionButton/RowActions";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import EmptyState from "Common/UI/Components/EmptyState/EmptyState";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { FormType, ModelField } from "Common/UI/Components/Forms/ModelForm";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Image from "Common/UI/Components/Image/Image";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import ModelFormModal from "Common/UI/Components/ModelFormModal/ModelFormModal";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import UserUtil from "Common/UI/Utils/User";
import BlankProfilePic from "Common/UI/Images/users/blank-profile.svg";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyEscalationRule from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyEscalationRuleSchedule from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRuleSchedule";
import OnCallDutyPolicyEscalationRuleTeam from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRuleTeam";
import OnCallDutyPolicyEscalationRuleUser from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRuleUser";
import OnCallDutyPolicySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import Team from "Common/Models/DatabaseModels/Team";
import User from "Common/Models/DatabaseModels/User";
import ReadinessDot, { ReadinessUnknownDot } from "../Readiness/ReadinessDot";
import {
  READINESS_STATUS_NOT_REACHABLE,
  ReadinessDeliveryContext,
  ReadinessIndex,
  UserReadinessWire,
  buildReadinessIndex,
  findReadinessForResponder,
} from "../Readiness/ReadinessTypes";
import useOnCallReadiness, {
  OnCallReadinessState,
} from "../Readiness/useOnCallReadiness";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import useAsyncEffect from "use-async-effect";
import {
  translatePlural,
  translateTemplate,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import { joinSentences } from "Common/UI/Components/DeleteConfirmation/DeleteConsequences";
import useTranslator from "Common/UI/Utils/UseTranslator";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { joinList } from "Common/UI/Utils/ListSeparator";

export interface ComponentProps {
  onCallDutyPolicyId: ObjectID;
  projectId: ObjectID;
  /*
   * The policy's acknowledgement timeout in minutes while it pages again,
   * as the Acknowledgement Timeout card on the same page last read or
   * saved it - so the summary says what the card says, at once - or null.
   */
  acknowledgementTimeoutInMinutes?: number | null | undefined;
}

/*
 * The join rows for a single escalation rule. We keep the whole join row (not
 * just the entity) so we have both the entity to render AND the join-row id,
 * which is what we delete when a responder is removed during an edit.
 *
 * A schedule row pages whoever is on call in the schedule, or - with
 * pageNextInRotation - the next person in its rotation, the backup after
 * them. Both kinds are in scheduleJoins; isNextInRotationJoin tells them apart.
 */
export interface RuleMembers {
  userJoins: Array<OnCallDutyPolicyEscalationRuleUser>;
  teamJoins: Array<OnCallDutyPolicyEscalationRuleTeam>;
  scheduleJoins: Array<OnCallDutyPolicyEscalationRuleSchedule>;
}

export type MembersByRuleId = Record<string, RuleMembers>;

export const emptyRuleMembers: () => RuleMembers = (): RuleMembers => {
  return { userJoins: [], teamJoins: [], scheduleJoins: [] };
};

/*
 * How many people, teams and schedules a rule notifies, counting only the
 * ones that are still there. None is a level that pages nobody: a run moves
 * on from it at once, without waiting out its wait (OnCallEmptyLevel).
 */
export const countRuleResponders: (members: RuleMembers) => number = (
  members: RuleMembers,
): number => {
  return (
    members.userJoins.filter(
      (join: OnCallDutyPolicyEscalationRuleUser): boolean => {
        return Boolean(join.user);
      },
    ).length +
    members.teamJoins.filter(
      (join: OnCallDutyPolicyEscalationRuleTeam): boolean => {
        return Boolean(join.team);
      },
    ).length +
    members.scheduleJoins.filter(
      (join: OnCallDutyPolicyEscalationRuleSchedule): boolean => {
        return Boolean(join.onCallDutyPolicySchedule);
      },
    ).length
  );
};

/*
 * What a level with no responders says on its card, and between it and the
 * next. Its header says it is skipped at once (SKIPPED_LEVEL_TIMING), as the
 * summary does, so the notice keeps to what is wrong and how to put it
 * right.
 */
export const NO_RESPONDERS_NOTICE: string = translationKey(
  "No responders assigned. Edit this rule to add responders.",
);
export const PAGED_AT_ONCE_CONNECTOR: string = translationKey(
  "Nobody to page here, so the next level is paged at once",
);

/*
 * An escalation rule is a level of the policy (the glossary's words), and
 * its add and edit dialogs say which one (#7373): "Add Escalation Rule"
 * over "Adds level 3", and the cards' "Level 3", read as one thing.
 */
export const ADD_ESCALATION_LEVEL_DESCRIPTION: string = translationKey(
  "Adds level {{number}} of this policy: who is paged, and when.",
);
export const EDIT_ESCALATION_LEVEL_DESCRIPTION: string = translationKey(
  "Level {{number}} of this policy: who is paged, and how long to wait for an acknowledgement before the next level.",
);

// A new level was added, but the wait before it could not be saved (#7373).
export const PAGED_AFTER_NOT_SAVED_TITLE: string = translationKey(
  "The rule was added, but the wait of {{level}} was not changed",
);

/*
 * Whether the person may change a policy's escalation rules: a new rule
 * after the first then asks when it is paged, which is saved on the level
 * before it (#7373).
 */
export const canChangeEscalationRules: () => boolean = (): boolean => {
  return PermissionGate.check(
    new OnCallDutyEscalationRule(),
    ModelAction.Update,
  ).isAllowed;
};

// Whether a rule's schedule row pages the next person in its rotation.
export const isNextInRotationJoin: (
  join: OnCallDutyPolicyEscalationRuleSchedule,
) => boolean = (join: OnCallDutyPolicyEscalationRuleSchedule): boolean => {
  return Boolean(join.pageNextInRotation);
};

/*
 * Who a rule notifies today, as the ids the Notify picker holds: what the edit
 * dialog opens with, and what a save is reconciled against.
 */
export const getRuleResponderIds: (
  members: RuleMembers,
) => EscalationRuleResponderIds = (
  members: RuleMembers,
): EscalationRuleResponderIds => {
  const present: (id: string | undefined) => id is string = (
    id: string | undefined,
  ): id is string => {
    return Boolean(id);
  };

  // The schedules of the rows that page one way or the other.
  const scheduleIdsOf: (pagesNextInRotation: boolean) => Array<string> = (
    pagesNextInRotation: boolean,
  ): Array<string> => {
    return members.scheduleJoins
      .filter((join: OnCallDutyPolicyEscalationRuleSchedule): boolean => {
        return isNextInRotationJoin(join) === pagesNextInRotation;
      })
      .map(
        (join: OnCallDutyPolicyEscalationRuleSchedule): string | undefined => {
          return join.onCallDutyPolicySchedule?.id?.toString();
        },
      )
      .filter(present);
  };

  return {
    onCallSchedules: scheduleIdsOf(false),
    nextInRotationSchedules: scheduleIdsOf(true),
    teams: members.teamJoins
      .map((join: OnCallDutyPolicyEscalationRuleTeam): string | undefined => {
        return join.team?.id?.toString();
      })
      .filter(present),
    users: members.userJoins
      .map((join: OnCallDutyPolicyEscalationRuleUser): string | undefined => {
        return join.user?.id?.toString();
      })
      .filter(present),
  };
};

// Turns a raw minutes value into a compact human-readable string, e.g. "1 hr 30 min".
const formatMinutes: (minutes: number | undefined | null) => string = (
  minutes: number | undefined | null,
): string => {
  if (!minutes || minutes <= 0) {
    return translateTemplate("immediately");
  }

  if (minutes < 60) {
    return translateTemplate("{{minutes}} min", { minutes: minutes });
  }

  const hours: number = Math.floor(minutes / 60);
  const remainingMinutes: number = minutes % 60;

  if (remainingMinutes === 0) {
    return translatePlural(
      { one: "{{count}} hr", other: "{{count}} hrs" },
      hours,
    );
  }

  return translateTemplate("{{hours}} hr {{minutes}} min", {
    hours: hours,
    minutes: remainingMinutes,
  });
};

/*
 * ESCALATION-RULE DELETION IMPACT.
 *
 * What actually goes away when a level is deleted, counted rather than
 * gestured at. "Its notification targets will be removed" is true of every
 * delete and therefore tells an admin nothing about THIS one.
 */
export interface EscalationRuleDeletionImpact {
  userCount: number;
  teamCount: number;
  scheduleCount: number;
  /*
   * Users named on this level and on no other level of this policy. Deliberately
   * only DIRECTLY named users: team membership and schedule rosters are resolved
   * server-side and are not in this component's hands, so a name is listed here
   * only when the claim can be checked from what is on screen.
   */
  usersNamedNowhereElse: Array<string>;
  // True when this is the last level, i.e. the policy is about to notify no one.
  isLastRule: boolean;
}

export const getEscalationRuleDeletionImpact: (params: {
  ruleIdToDelete: string;
  ruleIds: Array<string>;
  membersByRuleId: MembersByRuleId;
}) => EscalationRuleDeletionImpact = (params: {
  ruleIdToDelete: string;
  ruleIds: Array<string>;
  membersByRuleId: MembersByRuleId;
}): EscalationRuleDeletionImpact => {
  const members: RuleMembers =
    params.membersByRuleId[params.ruleIdToDelete] || emptyRuleMembers();

  const namedElsewhere: Set<string> = new Set<string>();

  for (const ruleId of params.ruleIds) {
    if (ruleId === params.ruleIdToDelete) {
      continue;
    }

    const otherMembers: RuleMembers =
      params.membersByRuleId[ruleId] || emptyRuleMembers();

    for (const join of otherMembers.userJoins) {
      const userId: string | undefined = join.user?.id?.toString();

      if (userId) {
        namedElsewhere.add(userId);
      }
    }
  }

  const usersNamedNowhereElse: Array<string> = [];

  for (const join of members.userJoins) {
    const userId: string | undefined = join.user?.id?.toString();

    if (!userId || namedElsewhere.has(userId)) {
      continue;
    }

    usersNamedNowhereElse.push(
      join.user?.name?.toString() ||
        join.user?.email?.toString() ||
        translateTemplate("A user"),
    );
  }

  /*
   * Each schedule once: a level that pages a schedule's on-call person and
   * the next person in its rotation notifies one schedule.
   */
  const scheduleIds: Set<string> = new Set<string>(
    members.scheduleJoins.map(
      (join: OnCallDutyPolicyEscalationRuleSchedule, index: number): string => {
        return (
          join.onCallDutyPolicySchedule?.id?.toString() ||
          join.id?.toString() ||
          `row-${index}`
        );
      },
    ),
  );

  return {
    userCount: members.userJoins.length,
    teamCount: members.teamJoins.length,
    scheduleCount: scheduleIds.size,
    usersNamedNowhereElse: usersNamedNowhereElse,
    isLastRule: params.ruleIds.length <= 1,
  };
};

// "2 users, 1 team and 1 on-call schedule", or "" when the level notifies nobody.
const describeResponderCounts: (
  impact: EscalationRuleDeletionImpact,
) => string = (impact: EscalationRuleDeletionImpact): string => {
  const parts: Array<string> = [];

  if (impact.userCount > 0) {
    parts.push(
      translatePlural(
        { one: "{{count}} user", other: "{{count}} users" },
        impact.userCount,
      ),
    );
  }

  if (impact.teamCount > 0) {
    parts.push(
      translatePlural(
        { one: "{{count}} team", other: "{{count}} teams" },
        impact.teamCount,
      ),
    );
  }

  if (impact.scheduleCount > 0) {
    parts.push(
      translatePlural(
        {
          one: "{{count}} on-call schedule",
          other: "{{count}} on-call schedules",
        },
        impact.scheduleCount,
      ),
    );
  }

  if (parts.length === 0) {
    return "";
  }

  if (parts.length === 1) {
    return parts[0]!;
  }

  return translateTemplate("{{items}} and {{last}}", {
    items: joinList(parts.slice(0, -1)),
    last: parts[parts.length - 1]!,
  });
};

/*
 * The confirmation sentence for deleting one level. Every clause is a fact
 * derived from the rows already on screen, so there is no version of this
 * message that says "this may affect your coverage" and means nothing.
 */
export const describeEscalationRuleDeletion: (
  ruleName: string,
  impact: EscalationRuleDeletionImpact,
) => string = (
  ruleName: string,
  impact: EscalationRuleDeletionImpact,
): string => {
  const sentences: Array<string> = [];
  const responderSummary: string = describeResponderCounts(impact);

  if (responderSummary) {
    sentences.push(
      translateTemplate('"{{name}}" notifies {{responders}}.', {
        name: ruleName,
        responders: responderSummary,
      }),
    );
  } else {
    sentences.push(
      translateTemplate('"{{name}}" currently notifies no one.', {
        name: ruleName,
      }),
    );
  }

  if (impact.isLastRule) {
    sentences.push(
      translateTemplate(
        "This is the only escalation level on this policy. Deleting it leaves the policy with nobody to notify, so an incident routed here would page no one.",
      ),
    );
  }

  if (impact.usersNamedNowhereElse.length > 0) {
    sentences.push(
      translatePlural(
        {
          one: "{{names}} is not named on any other level of this policy.",
          other: "{{names}} are not named on any other level of this policy.",
        },
        impact.usersNamedNowhereElse.length,
        { names: impact.usersNamedNowhereElse.join(", ") },
      ),
    );
  }

  sentences.push(translateTemplate("This action cannot be undone."));

  // No space after a full-width stop (Japanese, Chinese).
  return joinSentences(sentences);
};

/*
 * Reconciles one join-table (users/teams/schedules) for a rule: creates rows
 * for newly-added responders and deletes rows for removed ones. Ids are
 * compared without case, as the Notify picker compares them: a pick and the
 * join row it already has are the same responder however each is spelled.
 */
const syncJoinType: <TJoin extends BaseModel>(config: {
  latestIds: Array<string>;
  joins: Array<TJoin>;
  getEntityId: (join: TJoin) => string | undefined;
  createOne: (entityId: string) => Promise<void>;
  modelType: { new (): TJoin };
}) => Promise<void> = async <TJoin extends BaseModel>(config: {
  latestIds: Array<string>;
  joins: Array<TJoin>;
  getEntityId: (join: TJoin) => string | undefined;
  createOne: (entityId: string) => Promise<void>;
  modelType: { new (): TJoin };
}): Promise<void> => {
  const originalIds: Set<string> = new Set(
    config.joins
      .map((join: TJoin) => {
        return config.getEntityId(join)?.toLowerCase();
      })
      .filter((id: string | undefined): id is string => {
        return Boolean(id);
      }),
  );
  const latestIdSet: Set<string> = new Set(
    config.latestIds.map((id: string): string => {
      return id.toLowerCase();
    }),
  );

  for (const id of config.latestIds) {
    if (!originalIds.has(id.toLowerCase())) {
      await config.createOne(id);
      // Picked twice is still added once.
      originalIds.add(id.toLowerCase());
    }
  }

  for (const join of config.joins) {
    const entityId: string | undefined = config.getEntityId(join);
    if (entityId && !latestIdSet.has(entityId.toLowerCase()) && join.id) {
      await ModelAPI.deleteItem({ modelType: config.modelType, id: join.id });
    }
  }
};

const EscalationRules: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [rules, setRules] = useState<Array<OnCallDutyEscalationRule>>([]);
  const [membersByRuleId, setMembersByRuleId] = useState<MembersByRuleId>({});

  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  // Repeat-policy config, surfaced in the escalation summary's terminator node.
  const [repeatEnabled, setRepeatEnabled] = useState<boolean>(false);
  const [repeatCount, setRepeatCount] = useState<number>(0);

  const [showCreateModal, setShowCreateModal] = useState<boolean>(false);
  const [ruleToEdit, setRuleToEdit] = useState<OnCallDutyEscalationRule | null>(
    null,
  );
  const [ruleToDelete, setRuleToDelete] =
    useState<OnCallDutyEscalationRule | null>(null);
  const [isDeleting, setIsDeleting] = useState<boolean>(false);
  const [reorderingRuleId, setReorderingRuleId] = useState<string | null>(null);

  /*
   * Who the edited rule should notify, as the Notify picker held it when the
   * edit was saved. Seeded to the rule's current responders when the edit
   * dialog opens, so an untouched save changes no join rows.
   */
  const editedMembersRef: React.MutableRefObject<EscalationRuleResponderIds> =
    useRef<EscalationRuleResponderIds>({
      users: [],
      teams: [],
      onCallSchedules: [],
      nextInRotationSchedules: [],
    });

  /*
   * A new rule's "Paged after", as it was sent (#7373): the level before
   * it, and the wait to save on it once the new rule exists. Null when the
   * form did not ask.
   */
  const pagedAfterRef: React.MutableRefObject<{
    ruleId: string;
    minutes: number;
  } | null> = useRef<{ ruleId: string; minutes: number } | null>(null);

  /*
   * The level whose readiness detail is open, by rule id. The label on the card
   * is the entry point and this is the room behind it.
   */
  const [ruleIdToInspect, setRuleIdToInspect] = useState<string>("");

  /*
   * Bumped on every reload so the team and schedule expansions below are read
   * again rather than served from the cache they filled when the page opened.
   * Membership changes while somebody is looking at this screen, and a stale
   * roster either hides a person who was just added to a team or accuses a level
   * of reaching somebody who has since left it.
   */
  const [dataVersion, setDataVersion] = useState<number>(0);

  const reminders: SetupReminderController = useSetupReminders();

  const loadData: () => Promise<void> = async (): Promise<void> => {
    try {
      setIsLoading(true);
      setError("");

      const rulesResult: ListResult<OnCallDutyEscalationRule> =
        await ModelAPI.getList<OnCallDutyEscalationRule>({
          modelType: OnCallDutyEscalationRule,
          query: {
            onCallDutyPolicyId: props.onCallDutyPolicyId,
            projectId: props.projectId,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            name: true,
            description: true,
            escalateAfterInMinutes: true,
            order: true,
          },
          sort: {
            order: SortOrder.Ascending,
          },
        });

      /*
       * Repeat behavior, so the summary can describe what happens after the
       * final level with no acknowledgement.
       */
      const policy: OnCallDutyPolicy | null =
        await ModelAPI.getItem<OnCallDutyPolicy>({
          modelType: OnCallDutyPolicy,
          id: props.onCallDutyPolicyId,
          select: {
            repeatPolicyIfNoOneAcknowledges: true,
            repeatPolicyIfNoOneAcknowledgesNoOfTimes: true,
          },
        });
      setRepeatEnabled(Boolean(policy?.repeatPolicyIfNoOneAcknowledges));
      setRepeatCount(policy?.repeatPolicyIfNoOneAcknowledgesNoOfTimes || 0);

      const [userJoins, teamJoins, scheduleJoins]: [
        ListResult<OnCallDutyPolicyEscalationRuleUser>,
        ListResult<OnCallDutyPolicyEscalationRuleTeam>,
        ListResult<OnCallDutyPolicyEscalationRuleSchedule>,
      ] = await Promise.all([
        ModelAPI.getList<OnCallDutyPolicyEscalationRuleUser>({
          modelType: OnCallDutyPolicyEscalationRuleUser,
          query: { onCallDutyPolicyId: props.onCallDutyPolicyId },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            onCallDutyPolicyEscalationRuleId: true,
            user: {
              _id: true,
              name: true,
              email: true,
              profilePictureId: true,
            },
          },
          sort: {},
        }),
        ModelAPI.getList<OnCallDutyPolicyEscalationRuleTeam>({
          modelType: OnCallDutyPolicyEscalationRuleTeam,
          query: { onCallDutyPolicyId: props.onCallDutyPolicyId },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            onCallDutyPolicyEscalationRuleId: true,
            team: {
              _id: true,
              name: true,
            },
          },
          sort: {},
        }),
        ModelAPI.getList<OnCallDutyPolicyEscalationRuleSchedule>({
          modelType: OnCallDutyPolicyEscalationRuleSchedule,
          query: { onCallDutyPolicyId: props.onCallDutyPolicyId },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            onCallDutyPolicyEscalationRuleId: true,
            // Whoever is on call in it, or the next person in its rotation.
            pageNextInRotation: true,
            onCallDutyPolicySchedule: {
              _id: true,
              name: true,
              /*
               * Whether the schedule has anybody on call right now. Already
               * persisted and refreshed every minute by the RefreshHandoffTime
               * worker, so reading it here is free — and without it the chip
               * below claims a schedule is a responder even when it would
               * currently page no one.
               */
              currentUserIdOnRoster: true,
              /*
               * Nobody on call because the schedule is in its off hours
               * (#12654): no gap, and a page that reaches nobody waits.
               */
              rosterOffHoursUntil: true,
            },
          },
          sort: {},
        }),
      ]);

      const members: MembersByRuleId = {};

      const ensureRule: (ruleId: string | undefined) => RuleMembers | null = (
        ruleId: string | undefined,
      ): RuleMembers | null => {
        if (!ruleId) {
          return null;
        }
        if (!members[ruleId]) {
          members[ruleId] = emptyRuleMembers();
        }
        return members[ruleId]!;
      };

      for (const join of userJoins.data) {
        const bucket: RuleMembers | null = ensureRule(
          join.onCallDutyPolicyEscalationRuleId?.toString(),
        );
        if (bucket && join.user) {
          bucket.userJoins.push(join);
        }
      }

      for (const join of teamJoins.data) {
        const bucket: RuleMembers | null = ensureRule(
          join.onCallDutyPolicyEscalationRuleId?.toString(),
        );
        if (bucket && join.team) {
          bucket.teamJoins.push(join);
        }
      }

      for (const join of scheduleJoins.data) {
        const bucket: RuleMembers | null = ensureRule(
          join.onCallDutyPolicyEscalationRuleId?.toString(),
        );
        if (bucket && join.onCallDutyPolicySchedule) {
          bucket.scheduleJoins.push(join);
        }
      }

      setRules(rulesResult.data);
      setMembersByRuleId(members);
      /*
       * Everything derived from a team's or a schedule's membership is now
       * describing rows that were just re-read, so the expansions behind it are
       * dropped rather than reused. A rule that has just had a team added to it
       * has to expand that team; a rule that has just had one removed must stop
       * counting the people inside it.
       */
      setDataVersion((current: number) => {
        return current + 1;
      });
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsLoading(false);
  };

  useAsyncEffect(async () => {
    await loadData();
  }, []);

  /*
   * READINESS FOR THIS POLICY, LOADED ONCE FOR THE WHOLE PAGE.
   *
   * Three surfaces on this screen need the same answer: the dots on the
   * escalation summary's chips, the label on every rule card, and the detail
   * modal behind that label. It is loaded here, at the one place all three
   * share, and handed down - EscalationSummary falls back to loading it itself
   * when it is not given one, so every other embedding of it keeps working.
   */
  const readiness: OnCallReadinessState = useOnCallReadiness({
    onCallDutyPolicyId: props.onCallDutyPolicyId,
  });

  const readinessIndex: ReadinessIndex = useMemo((): ReadinessIndex => {
    return buildReadinessIndex(readiness.summary);
  }, [readiness.summary]);

  /*
   * A change to the rules is a change to WHO this policy reaches, so the
   * readiness answer on screen is about a different set of people the moment a
   * save lands. loadData re-reads the rules; this is the other half of it.
   *
   * dataVersion counts how many times the rules have been read, and the FIRST
   * read is the page opening - the readiness hook has just fetched for that, and
   * asking again there would be two requests for one page load. Every read after
   * it follows something somebody did: a rule saved, deleted, reordered, or
   * Refresh pressed.
   */
  const readinessVersionRef: React.MutableRefObject<number> = useRef<number>(1);

  useEffect(() => {
    if (dataVersion <= readinessVersionRef.current) {
      return;
    }

    readinessVersionRef.current = dataVersion;

    readiness.reload().catch(() => {
      // The hook routes every failure into its own error state.
    });
  }, [dataVersion]);

  /*
   * Whether a rule gap is a late page or a lost one, which is the project's
   * decision and not this component's. It defaults to the product's own default
   * - fallback on - rather than to false, so that nothing here can ever claim
   * pages are being dropped on the strength of a payload that has not arrived.
   */
  const delivery: ReadinessDeliveryContext = {
    isFallbackEnabled: readiness.summary
      ? readiness.summary.isFallbackEnabled
      : true,
  };

  /*
   * Only meaningful once something has loaded. An idle or still-loading hook is
   * not a truncated answer, and marking responders "not checked" while the
   * request is in flight would put a grey badge on every level for a second.
   */
  const isReadinessTruncated: boolean =
    Boolean(readiness.summary) && readiness.isTruncated;

  /*
   * Every team and schedule ANY level of this policy notifies, deduped across
   * levels. Two levels that both notify the Payments team read its membership
   * once between them.
   */
  const responderGroups: Array<ResponderGroupRef> =
    useMemo((): Array<ResponderGroupRef> => {
      const groups: Array<ResponderGroupRef> = [];
      const seen: Set<string> = new Set<string>();

      const add: (group: ResponderGroupRef) => void = (
        group: ResponderGroupRef,
      ): void => {
        const key: string = `${group.kind}:${group.id}`;

        if (!group.id || seen.has(key)) {
          return;
        }

        seen.add(key);
        groups.push(group);
      };

      for (const ruleId of Object.keys(membersByRuleId)) {
        const members: RuleMembers =
          membersByRuleId[ruleId] || emptyRuleMembers();

        for (const join of members.teamJoins) {
          add({
            kind: "team",
            id: join.team?.id?.toString() || "",
            label: join.team?.name?.toString() || "",
          });
        }

        for (const join of members.scheduleJoins) {
          add({
            kind: "schedule",
            id: join.onCallDutyPolicySchedule?.id?.toString() || "",
            label: join.onCallDutyPolicySchedule?.name?.toString() || "",
          });
        }
      }

      return groups;
    }, [membersByRuleId]);

  const groupResolutions: ResponderGroupResolutions = useResponderGroups({
    groups: responderGroups,
    projectId: props.projectId,
    reloadToken: dataVersion,
  });

  /*
   * Whether nobody is ever next in a schedule's rotation, from the roster
   * the expansion above has read: every layer has one person in it. Until
   * the roster is read, it is not said.
   */
  const isNobodyNextInRotation: (scheduleId: string) => boolean = (
    scheduleId: string,
  ): boolean => {
    return (
      Boolean(scheduleId) &&
      isNobodyEverNextInRotation(
        groupResolutions[getResponderGroupKey("schedule", scheduleId)],
      )
    );
  };

  /*
   * What is wrong on each level, keyed by rule id. Recomputed when the rules,
   * the group expansions or the readiness answer change - all three are inputs
   * to the same sentence, and a card that is a render behind any of them is a
   * card claiming something that is no longer true.
   */
  const reportsByRuleId: Record<string, RuleReadinessReport> =
    useMemo((): Record<string, RuleReadinessReport> => {
      const reports: Record<string, RuleReadinessReport> = {};

      for (const ruleId of Object.keys(membersByRuleId)) {
        const members: RuleMembers =
          membersByRuleId[ruleId] || emptyRuleMembers();

        const directUsers: Array<ResponderRef> = members.userJoins
          .map((join: OnCallDutyPolicyEscalationRuleUser): ResponderRef => {
            return {
              userId: join.user?.id?.toString() || "",
              label:
                join.user?.name?.toString() ||
                join.user?.email?.toString() ||
                "",
            };
          })
          .filter((responder: ResponderRef): boolean => {
            return Boolean(responder.userId);
          });

        const groups: Array<ResponderGroupRef> = [
          ...members.teamJoins.map(
            (join: OnCallDutyPolicyEscalationRuleTeam): ResponderGroupRef => {
              return {
                kind: "team",
                id: join.team?.id?.toString() || "",
                label: join.team?.name?.toString() || "",
              };
            },
          ),
          ...members.scheduleJoins.map(
            (
              join: OnCallDutyPolicyEscalationRuleSchedule,
            ): ResponderGroupRef => {
              return {
                kind: "schedule",
                id: join.onCallDutyPolicySchedule?.id?.toString() || "",
                label: join.onCallDutyPolicySchedule?.name?.toString() || "",
              };
            },
          ),
        ].filter(
          (
            group: ResponderGroupRef,
            index: number,
            all: Array<ResponderGroupRef>,
          ): boolean => {
            /*
             * Each group once: a level that pages a schedule's on-call person
             * and the next person in its rotation reaches the same roster.
             */
            return (
              Boolean(group.id) &&
              all.findIndex((other: ResponderGroupRef): boolean => {
                return other.kind === group.kind && other.id === group.id;
              }) === index
            );
          },
        );

        reports[ruleId] = buildRuleReadinessReport({
          directUsers: directUsers,
          groups: groups,
          resolutions: groupResolutions,
          index: readinessIndex,
          isTruncated: isReadinessTruncated,
        });
      }

      return reports;
    }, [
      membersByRuleId,
      groupResolutions,
      readinessIndex,
      isReadinessTruncated,
    ]);

  const getRuleReport: (ruleId: string) => RuleReadinessReport = (
    ruleId: string,
  ): RuleReadinessReport => {
    return reportsByRuleId[ruleId] || EMPTY_RULE_READINESS_REPORT;
  };

  // The rules' ids, in level order.
  const getRuleIds: () => Array<string> = (): Array<string> => {
    return rules.map((rule: OnCallDutyEscalationRule): string => {
      return rule.id?.toString() || "";
    });
  };

  /*
   * A level nobody named is called after its place ("Level 2"), so when levels
   * move or one is deleted, those names move with them: the ladder never reads
   * "Level 2" above "Level 1". A name somebody chose ("Managers") stays. Asked
   * of the rules on screen before the change, and the order they take after it.
   */
  const renameRulesNamedAfterTheirLevel: (
    levelOrderAfter: Array<string>,
  ) => Promise<void> = async (
    levelOrderAfter: Array<string>,
  ): Promise<void> => {
    const renames: Array<EscalationRuleNameEntry> = getEscalationRuleRenames({
      before: rules.map(
        (rule: OnCallDutyEscalationRule): EscalationRuleNameEntry => {
          return {
            id: rule.id?.toString() || "",
            name: rule.name?.toString() || "",
          };
        },
      ),
      after: levelOrderAfter,
    });

    for (const rename of renames) {
      await ModelAPI.updateById({
        modelType: OnCallDutyEscalationRule,
        id: new ObjectID(rename.id),
        data: {
          name: rename.name,
        } as JSONObject,
      });
    }
  };

  /*
   * The rule takes the place of the rule named, and the server steps the
   * levels between aside, in one transaction (ModelAPI.moveInList). Writing
   * the rule's `order` would place it alone, beside that rule rather than
   * past it.
   */
  const moveRule: (
    rule: OnCallDutyEscalationRule,
    placeOfId: ObjectID,
    levelOrderAfter: Array<string>,
  ) => Promise<void> = async (
    rule: OnCallDutyEscalationRule,
    placeOfId: ObjectID,
    levelOrderAfter: Array<string>,
  ): Promise<void> => {
    if (!rule.id) {
      return;
    }

    try {
      setReorderingRuleId(rule.id.toString());
      await ModelAPI.moveInList({
        modelType: OnCallDutyEscalationRule,
        id: rule.id,
        placeOfId: placeOfId,
      });
      await renameRulesNamedAfterTheirLevel(levelOrderAfter);
      await loadData();
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setReorderingRuleId(null);
  };

  const confirmDelete: () => Promise<void> = async (): Promise<void> => {
    if (!ruleToDelete || !ruleToDelete.id) {
      return;
    }

    const deletedRuleId: string = ruleToDelete.id.toString();

    try {
      setIsDeleting(true);
      await ModelAPI.deleteItem({
        modelType: OnCallDutyEscalationRule,
        id: ruleToDelete.id,
      });
      await renameRulesNamedAfterTheirLevel(
        getRuleIds().filter((id: string): boolean => {
          return id !== deletedRuleId;
        }),
      );
      setRuleToDelete(null);
      await loadData();
    } catch (err) {
      setError(API.getFriendlyMessage(err));
      setRuleToDelete(null);
    }

    setIsDeleting(false);
  };

  /*
   * Reconciles the rule's responders against the edit form selection by
   * creating/deleting the relevant join rows.
   */
  const syncEditedMembers: (ruleId: ObjectID) => Promise<void> = async (
    ruleId: ObjectID,
  ): Promise<void> => {
    const original: RuleMembers =
      membersByRuleId[ruleId.toString()] || emptyRuleMembers();
    const latest: EscalationRuleResponderIds = editedMembersRef.current;

    /*
     * On-call schedules, and the schedules whose next person in the rotation
     * is paged: two kinds of row in one table, each reconciled against its
     * own list, so moving a schedule from one to the other replaces its row.
     */
    for (const pagesNextInRotation of [false, true]) {
      await syncJoinType<OnCallDutyPolicyEscalationRuleSchedule>({
        latestIds: pagesNextInRotation
          ? latest.nextInRotationSchedules
          : latest.onCallSchedules,
        joins: original.scheduleJoins.filter(
          (join: OnCallDutyPolicyEscalationRuleSchedule): boolean => {
            return isNextInRotationJoin(join) === pagesNextInRotation;
          },
        ),
        getEntityId: (join: OnCallDutyPolicyEscalationRuleSchedule) => {
          return join.onCallDutyPolicySchedule?.id?.toString();
        },
        modelType: OnCallDutyPolicyEscalationRuleSchedule,
        createOne: async (scheduleId: string) => {
          const model: OnCallDutyPolicyEscalationRuleSchedule =
            new OnCallDutyPolicyEscalationRuleSchedule();
          model.projectId = props.projectId;
          model.onCallDutyPolicyId = props.onCallDutyPolicyId;
          model.onCallDutyPolicyEscalationRuleId = ruleId;
          model.onCallDutyPolicyScheduleId = new ObjectID(scheduleId);

          if (pagesNextInRotation) {
            model.pageNextInRotation = true;
          }

          await ModelAPI.create({
            modelType: OnCallDutyPolicyEscalationRuleSchedule,
            model: model,
          });
        },
      });
    }

    // Teams
    await syncJoinType<OnCallDutyPolicyEscalationRuleTeam>({
      latestIds: latest.teams,
      joins: original.teamJoins,
      getEntityId: (join: OnCallDutyPolicyEscalationRuleTeam) => {
        return join.team?.id?.toString();
      },
      modelType: OnCallDutyPolicyEscalationRuleTeam,
      createOne: async (teamId: string) => {
        const model: OnCallDutyPolicyEscalationRuleTeam =
          new OnCallDutyPolicyEscalationRuleTeam();
        model.projectId = props.projectId;
        model.onCallDutyPolicyId = props.onCallDutyPolicyId;
        model.onCallDutyPolicyEscalationRuleId = ruleId;
        model.teamId = new ObjectID(teamId);
        await ModelAPI.create({
          modelType: OnCallDutyPolicyEscalationRuleTeam,
          model: model,
        });
      },
    });

    // Users
    await syncJoinType<OnCallDutyPolicyEscalationRuleUser>({
      latestIds: latest.users,
      joins: original.userJoins,
      getEntityId: (join: OnCallDutyPolicyEscalationRuleUser) => {
        return join.user?.id?.toString();
      },
      modelType: OnCallDutyPolicyEscalationRuleUser,
      createOne: async (userId: string) => {
        const model: OnCallDutyPolicyEscalationRuleUser =
          new OnCallDutyPolicyEscalationRuleUser();
        model.projectId = props.projectId;
        model.onCallDutyPolicyId = props.onCallDutyPolicyId;
        model.onCallDutyPolicyEscalationRuleId = ruleId;
        model.userId = new ObjectID(userId);
        await ModelAPI.create({
          modelType: OnCallDutyPolicyEscalationRuleUser,
          model: model,
        });
      },
    });
  };

  const getUserChip: (user: User) => ReactElement = (
    user: User,
  ): ReactElement => {
    const userId: ObjectID | null = user.id || null;
    const imageUrl: string = userId
      ? UserUtil.getProfilePictureRoute(userId).toString()
      : BlankProfilePic;
    const name: string =
      user.name?.toString() || user.email?.toString() || "User";

    /*
     * The same dot the escalation summary's chips carry, on the chips an admin
     * is actually editing. A person named on a level they cannot be paged from
     * used to render here exactly like a person who can, and the level's label
     * says how MANY - the dot is what says WHICH.
     */
    const responderReadiness: UserReadinessWire | null =
      findReadinessForResponder(readinessIndex, {
        userId: userId ? userId.toString() : undefined,
        label: name,
      });

    const isUnreachable: boolean =
      responderReadiness !== null &&
      responderReadiness.status === READINESS_STATUS_NOT_REACHABLE;

    return (
      <span
        key={`user-${userId?.toString()}`}
        className={`inline-flex items-center gap-2 rounded-full bg-white py-0.5 pl-0.5 pr-3 shadow-sm ring-1 ring-inset ${
          isUnreachable ? "ring-red-300" : "ring-gray-200"
        }`}
      >
        <Image
          className="h-6 w-6 rounded-full bg-gray-100 object-cover"
          imageUrl={imageUrl}
          alt={name}
        />
        <span className="text-sm font-medium text-gray-700">{name}</span>
        {responderReadiness ? (
          <ReadinessDot
            user={responderReadiness}
            label={name}
            isFallbackEnabled={delivery.isFallbackEnabled}
          />
        ) : (
          <></>
        )}
        {/*
         * No row, and the answer is known to be incomplete: this person was not
         * checked. Everywhere else a bare chip means "ready", so without this
         * the truncated case would quietly promote somebody nobody looked at
         * into somebody who is fine.
         */}
        {!responderReadiness && isReadinessTruncated ? (
          <ReadinessUnknownDot label={name} />
        ) : (
          <></>
        )}
      </span>
    );
  };

  const getTeamChip: (team: Team) => ReactElement = (
    team: Team,
  ): ReactElement => {
    return (
      <span
        key={`team-${team.id?.toString()}`}
        className="inline-flex items-center gap-2 rounded-full bg-white ring-1 ring-inset ring-gray-200 py-1 pl-1 pr-3 shadow-sm"
      >
        <span className="h-6 w-6 rounded-full bg-violet-100 flex items-center justify-center">
          <Icon icon={IconProp.Team} className="h-3.5 w-3.5 text-violet-600" />
        </span>
        <span className="text-sm font-medium text-gray-700">
          {team.name?.toString()}
        </span>
      </span>
    );
  };

  const getScheduleChip: (
    schedule: OnCallDutyPolicySchedule,
    isNextInRotation?: boolean,
  ) => ReactElement = (
    schedule: OnCallDutyPolicySchedule,
    isNextInRotation?: boolean,
  ): ReactElement => {
    /*
     * Nobody on call because the schedule is in its off hours (#12654):
     * nobody is meant to be, and a page that reaches nobody waits until its
     * on-call hours begin. A plain fact beside its name, not a warning.
     */
    const isOffHours: boolean = isScheduleOffHoursNow(schedule);

    /*
     * A schedule with nobody on call right now is listed as a responder but
     * would page no one. Rendering it identically to a healthy schedule makes
     * a broken escalation level look correctly configured. With nobody on
     * call, nobody is next in its rotation either.
     */
    const isUncovered: boolean = !schedule.currentUserIdOnRoster && !isOffHours;

    /*
     * Somebody is on call, but nobody is ever next in the schedule's
     * rotation: each of its layers has one person in it. A level that pages
     * its Next in rotation pages nobody there, so it is drawn as a level that
     * would page no one - amber, saying why - not as a working backup.
     */
    const isNobodyNext: boolean =
      Boolean(isNextInRotation) &&
      !isUncovered &&
      !isOffHours &&
      isNobodyNextInRotation(schedule.id?.toString() || "");

    const isWarning: boolean = isUncovered || isNobodyNext;

    /*
     * The next person in the schedule's rotation - the backup after whoever
     * is on call - is the schedule's name with "Next in rotation" beside it
     * and a fast-forward mark, so it never reads as the schedule's own page.
     */
    const title: string | undefined = isUncovered
      ? translator.translateText(
          "No one is currently on call in this schedule - this level would not notify anyone right now.",
        )
      : isOffHours
        ? translator.translateText(SCHEDULE_OFF_HOURS_TOOLTIP)
        : isNobodyNext
          ? translator.translateText(NO_ONE_NEXT_TOOLTIP)
          : isNextInRotation
            ? translator.translateText(
                "Pages the next person in this schedule's rotation: the person after whoever is on call, passing over anyone who is away.",
              )
            : undefined;

    return (
      <span
        key={`schedule-${isNextInRotation ? "next-" : ""}${schedule.id?.toString()}`}
        data-testid={
          isNextInRotation
            ? "escalation-rule-next-in-rotation-chip"
            : "escalation-rule-schedule-chip"
        }
        title={title}
        className={`inline-flex max-w-full items-center gap-2 rounded-full bg-white py-1 pl-1 pr-3 shadow-sm ring-1 ring-inset ${
          isWarning ? "ring-amber-300" : "ring-gray-200"
        }`}
      >
        <span
          className={`flex h-6 w-6 flex-shrink-0 items-center justify-center rounded-full ${
            isWarning ? "bg-amber-100" : "bg-indigo-100"
          }`}
        >
          <Icon
            icon={
              isWarning
                ? IconProp.Alert
                : isNextInRotation
                  ? IconProp.Forward
                  : IconProp.Calendar
            }
            className={`h-3.5 w-3.5 ${
              isWarning ? "text-amber-600" : "text-indigo-600"
            }`}
          />
        </span>
        {/*
         * The name, then what it pages and whether anybody is on call - or
         * next: each phrase kept whole, and moved under the name where the
         * card is too narrow for one line.
         */}
        <span className="flex min-w-0 flex-wrap items-baseline gap-x-2">
          <span className="text-sm font-medium text-gray-700">
            {schedule.name?.toString()}
          </span>
          {isNextInRotation && (
            <span className="whitespace-nowrap text-xs text-gray-500">
              {translator.translateText("Next in rotation")}
            </span>
          )}
          {isUncovered && (
            <span className={`${ON_CALL_TAG_TEXT_CLASS_NAME} text-amber-700`}>
              {translator.translateText("No one on call")}
            </span>
          )}
          {isOffHours && (
            <span
              data-testid="escalation-rule-schedule-off-hours"
              className={`${ON_CALL_TAG_TEXT_CLASS_NAME} text-gray-500`}
            >
              {translator.translateText("Off hours")}
            </span>
          )}
          {isNobodyNext && (
            <span
              data-testid="escalation-rule-no-one-next"
              className={`${ON_CALL_TAG_TEXT_CLASS_NAME} text-amber-700`}
            >
              {translator.translateText(NO_ONE_NEXT_LABEL)}
            </span>
          )}
        </span>
      </span>
    );
  };

  const getNotifiesSection: (members: RuleMembers) => ReactElement = (
    members: RuleMembers,
  ): ReactElement => {
    // The schedules of the rows that page one way or the other.
    const schedulesOf: (
      pagesNextInRotation: boolean,
    ) => Array<OnCallDutyPolicySchedule> = (
      pagesNextInRotation: boolean,
    ): Array<OnCallDutyPolicySchedule> => {
      return members.scheduleJoins
        .filter((join: OnCallDutyPolicyEscalationRuleSchedule): boolean => {
          return isNextInRotationJoin(join) === pagesNextInRotation;
        })
        .map((join: OnCallDutyPolicyEscalationRuleSchedule) => {
          return join.onCallDutyPolicySchedule;
        })
        .filter(
          (
            schedule: OnCallDutyPolicySchedule | undefined,
          ): schedule is OnCallDutyPolicySchedule => {
            return Boolean(schedule);
          },
        );
    };

    const schedules: Array<OnCallDutyPolicySchedule> = schedulesOf(false);
    const nextInRotationSchedules: Array<OnCallDutyPolicySchedule> =
      schedulesOf(true);
    const teams: Array<Team> = members.teamJoins
      .map((join: OnCallDutyPolicyEscalationRuleTeam) => {
        return join.team;
      })
      .filter((team: Team | undefined): team is Team => {
        return Boolean(team);
      });
    const users: Array<User> = members.userJoins
      .map((join: OnCallDutyPolicyEscalationRuleUser) => {
        return join.user;
      })
      .filter((user: User | undefined): user is User => {
        return Boolean(user);
      });

    const totalCount: number =
      users.length +
      teams.length +
      schedules.length +
      nextInRotationSchedules.length;

    if (totalCount === 0) {
      return (
        <div
          data-testid="escalation-rule-no-responders"
          className="inline-flex items-start gap-2 rounded-lg bg-amber-50 ring-1 ring-inset ring-amber-200 px-3 py-2 text-sm text-amber-800"
        >
          <Icon
            icon={IconProp.Alert}
            className="h-4 w-4 text-amber-500 mt-0.5 shrink-0"
          />
          <span>{translator.translateText(NO_RESPONDERS_NOTICE)}</span>
        </div>
      );
    }

    return (
      <div className="flex flex-wrap gap-2">
        {schedules.map((schedule: OnCallDutyPolicySchedule) => {
          return getScheduleChip(schedule);
        })}
        {nextInRotationSchedules.map((schedule: OnCallDutyPolicySchedule) => {
          return getScheduleChip(schedule, true);
        })}
        {teams.map((team: Team) => {
          return getTeamChip(team);
        })}
        {users.map((user: User) => {
          return getUserChip(user);
        })}
      </div>
    );
  };

  /*
   * The responders of a new rule travel with the create request (as misc
   * data, which the server turns into join rows), so there is nothing to seed.
   */
  const openCreateModal: () => void = (): void => {
    setShowCreateModal(true);
  };

  /*
   * Opens the edit modal, seeding the responder ref with the rule's current
   * responders so an untouched save is a no-op.
   */
  const openEditModal: (rule: OnCallDutyEscalationRule) => void = (
    rule: OnCallDutyEscalationRule,
  ): void => {
    editedMembersRef.current = getRuleResponderIds(
      membersByRuleId[rule.id?.toString() || ""] || emptyRuleMembers(),
    );

    setRuleToEdit(rule);
  };

  /*
   * A level's actions: Edit on the card, and a ⋯ menu holding the rest. It used
   * to be four bare icons in a row - two arrows, a pencil and a bin - which read
   * as equally important and left the bin one slip of the pointer from the
   * pencil. Editing is what somebody opens a level for; reordering is rarer,
   * and deleting rarer still, so those wait in the menu, with Delete last and
   * red (RowActions sinks destructive actions to the bottom on its own).
   *
   * The arrows stay listed at the ends of the ladder, disabled, rather than
   * vanishing: a menu that grows and shrinks from level to level is harder to
   * learn than one that always says the same thing.
   */
  const getRuleActionButtons: (
    rule: OnCallDutyEscalationRule,
    index: number,
  ) => Array<ActionButtonSchema<OnCallDutyEscalationRule>> = (
    rule: OnCallDutyEscalationRule,
    index: number,
  ): Array<ActionButtonSchema<OnCallDutyEscalationRule>> => {
    type MoveToFunction = (
      neighbourIndex: number,
      onCompleteAction: VoidFunction,
    ) => void;

    /*
     * Held until the reorder has landed, so RowActions sees the action as in
     * flight for as long as it really is. The card itself is what stops a
     * second move meanwhile - it goes translucent and ignores the pointer while
     * reorderingRuleId names it, exactly as it did before.
     *
     * The rule takes its neighbour's place and the neighbour takes its own
     * (the server shifts the rules in between), so the levels after the move
     * are the two swapped. The neighbour is named by id: a policy numbered
     * through the API can have two rules at one number, and they must still
     * swap.
     */
    const moveTo: MoveToFunction = (
      neighbourIndex: number,
      onCompleteAction: VoidFunction,
    ): void => {
      const neighbour: OnCallDutyEscalationRule | undefined =
        rules[neighbourIndex];

      if (!neighbour || !neighbour.id) {
        onCompleteAction();
        return;
      }

      moveRule(
        rule,
        neighbour.id,
        getEscalationRuleOrderAfterSwap({
          ids: getRuleIds(),
          index: index,
          neighbourIndex: neighbourIndex,
        }),
      )
        .catch(() => {})
        .finally(() => {
          onCompleteAction();
        });
    };

    return [
      {
        title: "Move up",
        icon: IconProp.ArrowUp,
        buttonStyleType: ButtonStyleType.OUTLINE,
        disabled: index === 0,
        onClick: (
          _item: OnCallDutyEscalationRule,
          onCompleteAction: VoidFunction,
        ) => {
          moveTo(index - 1, onCompleteAction);
        },
      },
      {
        title: "Move down",
        icon: IconProp.ArrowDown,
        buttonStyleType: ButtonStyleType.OUTLINE,
        disabled: index === rules.length - 1,
        onClick: (
          _item: OnCallDutyEscalationRule,
          onCompleteAction: VoidFunction,
        ) => {
          moveTo(index + 1, onCompleteAction);
        },
      },
      {
        title: "Edit rule",
        icon: IconProp.Edit,
        buttonStyleType: ButtonStyleType.NORMAL,
        /*
         * Said outright rather than left to the authored order: the arrows are
         * listed first so the menu reads top to bottom, and without this the
         * first of them would take the card's button.
         */
        placement: ActionButtonPlacement.Primary,
        onClick: (
          item: OnCallDutyEscalationRule,
          onCompleteAction: VoidFunction,
          onError: ErrorFunction,
        ) => {
          try {
            openEditModal(item);
            onCompleteAction();
          } catch (err) {
            onError(err as Error);
          }
        },
      },
      {
        title: "Delete rule",
        icon: IconProp.Trash,
        buttonStyleType: ButtonStyleType.DANGER_OUTLINE,
        onClick: (
          item: OnCallDutyEscalationRule,
          onCompleteAction: VoidFunction,
        ) => {
          // The confirmation modal, with its counted impact, does the asking.
          setRuleToDelete(item);
          onCompleteAction();
        },
      },
    ];
  };

  const getRuleCard: (
    rule: OnCallDutyEscalationRule,
    index: number,
  ) => ReactElement = (
    rule: OnCallDutyEscalationRule,
    index: number,
  ): ReactElement => {
    const ruleId: string = rule.id?.toString() || "";
    const members: RuleMembers = membersByRuleId[ruleId] || emptyRuleMembers();
    const isReordering: boolean = reorderingRuleId === ruleId;
    // Nobody to page: a run passes the level at once (OnCallEmptyLevel).
    const isEmpty: boolean = countRuleResponders(members) === 0;

    return (
      <div
        key={ruleId}
        data-testid="escalation-rule-card"
        className={`group rounded-2xl border border-gray-200 bg-white shadow-sm transition-all hover:border-indigo-300 hover:shadow-md ${
          isReordering ? "opacity-60 pointer-events-none" : ""
        }`}
      >
        <div className="p-5 sm:p-6">
          <div className="flex items-start gap-4">
            {/* Level badge */}
            <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-gradient-to-br from-indigo-500 to-indigo-600 text-sm font-semibold text-white shadow-sm ring-1 ring-inset ring-indigo-700/20">
              {index + 1}
            </div>

            <div className="min-w-0 flex-1">
              {/*
               * Header: name + escalation timing, and the actions at the
               * right edge on the same line. Where the card is too narrow for
               * both - a phone, a long name, a longer language - the actions
               * move under the name, still at the right edge, rather than
               * squeezing the name to a word per line beside "Edit rule".
               */}
              <div
                data-testid="escalation-rule-card-header"
                className="flex flex-wrap items-start justify-between gap-x-3 gap-y-2"
              >
                <div className="min-w-0 flex-1 basis-48">
                  <div className="flex flex-wrap items-center gap-2">
                    <h3 className="text-base font-semibold text-gray-900">
                      {getEscalationRuleDisplayName(
                        rule.name?.toString(),
                        index + 1,
                      )}
                    </h3>
                    {/*
                     * When the level hands on to the next. A level with
                     * nobody to page holds no wait (OnCallEmptyLevel): it
                     * says it is skipped, as the summary above does, rather
                     * than a wait that never happens. Its wait comes back
                     * once it has responders.
                     */}
                    {isEmpty ? (
                      /*
                       * The twin of "Escalates after": the same Pill, its
                       * Forward arrow pointing the way the words run on a
                       * page read right to left.
                       */
                      <Pill
                        dataTestId="escalation-rule-skipped-at-once"
                        text={
                          translator.translateText(SKIPPED_LEVEL_TIMING) ||
                          SKIPPED_LEVEL_TIMING
                        }
                        isUserContent={true}
                        tone={PillTone.Neutral}
                        icon={IconProp.Forward}
                        isIconMirroredRightToLeft={true}
                      />
                    ) : (
                      <Pill
                        dataTestId="escalation-rule-escalates-after"
                        text={translator.translateTemplate(
                          "Escalates after {{duration}}",
                          {
                            duration: formatMinutes(
                              rule.escalateAfterInMinutes,
                            ),
                          },
                        )}
                        isUserContent={true}
                        tone={PillTone.Neutral}
                        icon={IconProp.Clock}
                      />
                    )}
                  </div>
                </div>

                {/* Actions */}
                <RowActions<OnCallDutyEscalationRule>
                  item={rule}
                  actionButtons={getRuleActionButtons(rule, index)}
                  className="ml-auto shrink-0 justify-end"
                />
              </div>
              {/*
               * Under the whole header line, so actions that wrap sit under
               * the name, never under the description.
               */}
              {rule.description?.toString() ? (
                <p className="mt-1 text-sm leading-relaxed text-gray-500">
                  {rule.description.toString()}
                </p>
              ) : (
                <></>
              )}

              {/* Notifies */}
              <div className="mt-4">
                <div className="mb-2.5 flex flex-wrap items-center justify-between gap-2">
                  <div className={ON_CALL_SECTION_LABEL_ON_WHITE_CLASS_NAME}>
                    {translator.translateText("Notifies")}
                  </div>
                  {/*
                   * The warning, where the thing it is about lives. It used to
                   * be a red slab in the footer of the add/edit modal, which
                   * meant it was on screen for the few seconds somebody was
                   * building a level and absent for the months that level spent
                   * quietly failing to page anybody.
                   */}
                  <RuleReadinessLabel
                    report={getRuleReport(ruleId)}
                    delivery={delivery}
                    ruleName={getEscalationRuleDisplayName(
                      rule.name?.toString(),
                      index + 1,
                    )}
                    onClick={() => {
                      setRuleIdToInspect(ruleId);
                    }}
                  />
                </div>
                {getNotifiesSection(members)}
              </div>
            </div>
          </div>
        </div>
      </div>
    );
  };

  const getConnector: (rule: OnCallDutyEscalationRule) => ReactElement = (
    rule: OnCallDutyEscalationRule,
  ): ReactElement => {
    /*
     * A level with nobody to page holds no wait: a run moves on from it at
     * once (OnCallEmptyLevel), so the step to the next level says that -
     * not a wait that never happens.
     */
    if (
      countRuleResponders(
        membersByRuleId[rule.id?.toString() || ""] || emptyRuleMembers(),
      ) === 0
    ) {
      return (
        <div
          data-testid="escalation-rule-connector-at-once"
          className="flex flex-col items-center py-1"
        >
          <div className="h-3 w-px bg-gray-200" />
          {/*
           * A Pill whose Forward arrow points the way the words run, and
           * whose sentence wraps on a phone rather than end in "...".
           */}
          <Pill
            className="my-1"
            text={
              translator.translateText(PAGED_AT_ONCE_CONNECTOR) ||
              PAGED_AT_ONCE_CONNECTOR
            }
            isUserContent={true}
            tone={PillTone.Neutral}
            icon={IconProp.Forward}
            isIconMirroredRightToLeft={true}
            isWrapping={true}
            isKeepingWordsWhole={true}
          />
          <Icon icon={IconProp.ChevronDown} className="h-4 w-4 text-gray-300" />
        </div>
      );
    }

    return (
      <div
        data-testid="escalation-rule-connector"
        className="flex flex-col items-center py-1"
      >
        <div className="h-3 w-px bg-gray-200" />
        <div className="my-1 inline-flex items-center gap-1.5 rounded-full bg-gray-50 px-3 py-1 text-xs font-medium text-gray-600 ring-1 ring-inset ring-gray-200">
          <Icon icon={IconProp.Clock} className="h-3.5 w-3.5 text-gray-400" />
          <span>
            <TranslatedSentence
              template="If unacknowledged after {{duration}}, escalate to the next level"
              slots={{
                duration: (
                  <span className="font-semibold text-gray-900">
                    {formatMinutes(rule.escalateAfterInMinutes)}
                  </span>
                ),
              }}
            />
          </span>
        </div>
        <Icon icon={IconProp.ChevronDown} className="h-4 w-4 text-gray-300" />
      </div>
    );
  };

  const getBody: () => ReactElement = (): ReactElement => {
    if (isLoading) {
      return (
        <div className="flex w-full justify-center py-16">
          <CardListSkeleton count={2} lines={2} />
        </div>
      );
    }

    if (error) {
      return <ErrorMessage message={error} onRefreshClick={loadData} />;
    }

    if (rules.length === 0) {
      return (
        <div className="rounded-2xl border border-dashed border-gray-200 bg-gray-50/50">
          <EmptyState
            id="no-escalation-rules"
            icon={IconProp.Bell}
            title={"No escalation rules yet"}
            description={
              "Escalation rules decide who gets paged and how quickly the alert climbs the ladder when no one responds. Add your first rule to get started."
            }
            /*
             * The header's "Add Escalation Rule" is the page's primary
             * button. This repeats it where an empty list leaves the eye,
             * drawn plain the way an empty table repeats its Create button,
             * so the page still has one.
             */
            footer={
              <Button
                title="Add Escalation Rule"
                icon={IconProp.Add}
                buttonStyle={ButtonStyleType.NORMAL}
                onClick={() => {
                  return openCreateModal();
                }}
              />
            }
          />
        </div>
      );
    }

    return (
      <div>
        {rules.map((rule: OnCallDutyEscalationRule, index: number) => {
          return (
            <Fragment key={rule.id?.toString() || index}>
              {getRuleCard(rule, index)}
              {index !== rules.length - 1 ? getConnector(rule) : <></>}
            </Fragment>
          );
        })}
      </div>
    );
  };

  /*
   * The add and edit forms: who to notify and how long to wait, with the name
   * and the description folded under Advanced (EscalationRuleForm.ts).
   *
   * MEMOISED, and that is load bearing rather than tidiness. ModelForm rebuilds
   * its whole field set whenever the `fields` array it is handed changes
   * identity, and this component re-renders while a modal is open (a readiness
   * lookup returns, a reminder is sent). So each array is keyed on the one
   * thing that changes it: the level the rule is, or will be, which names it
   * ("Level 3") when it has no name of its own.
   */
  const editRuleId: string = ruleToEdit?.id?.toString() || "";

  const editRuleLevel: number =
    rules.findIndex((rule: OnCallDutyEscalationRule): boolean => {
      return Boolean(editRuleId) && rule.id?.toString() === editRuleId;
    }) + 1 || 1;

  /*
   * The level a new rule comes after, and its wait: when the new level is
   * paged (#7373). The list's last level, as the page draws them.
   */
  const lastRule: OnCallDutyEscalationRule | undefined =
    rules[rules.length - 1];
  const previousLevel: PreviousEscalationLevel | undefined = lastRule
    ? {
        name: resolveEscalationRuleName(lastRule.name, rules.length),
        escalateAfterInMinutes: Number(lastRule.escalateAfterInMinutes) || 0,
      }
    : undefined;

  /*
   * A new rule after the first asks when it is paged ("Paged after"), and
   * the answer is saved as the wait of the level before it - for someone
   * who may change that level. Anyone else is told when it is paged, under
   * Notify, and asked "Escalate after" as before.
   */
  const asksWhenPaged: boolean =
    Boolean(previousLevel) && canChangeEscalationRules();

  const createFormFields: Array<ModelField<OnCallDutyEscalationRule>> =
    useMemo((): Array<ModelField<OnCallDutyEscalationRule>> => {
      return getEscalationRuleFormFields<OnCallDutyEscalationRule>({
        level: rules.length + 1,
        notifyFooterElement: (
          <EscalationRuleNotifyNote
            previousLevel={asksWhenPaged ? undefined : previousLevel}
          />
        ),
        previousLevel: asksWhenPaged ? previousLevel : undefined,
        pagedAfterDescriptionElement:
          asksWhenPaged && previousLevel ? (
            <span data-testid="escalation-rule-paged-after-description">
              {translator.translateTemplate(PAGED_AFTER_DESCRIPTION, {
                level: previousLevel.name,
              })}
            </span>
          ) : undefined,
      });
    }, [
      rules.length,
      previousLevel?.name,
      previousLevel?.escalateAfterInMinutes,
      asksWhenPaged,
      translator.language,
    ]);

  /*
   * Saves a new rule's "Paged after" as the wait of the level before it
   * (#7373), when it changed. Nothing to save resolves at once.
   */
  const savePagedAfter: (
    pagedAfter: { ruleId: string; minutes: number } | null,
  ) => Promise<void> = async (
    pagedAfter: { ruleId: string; minutes: number } | null,
  ): Promise<void> => {
    if (!pagedAfter) {
      return;
    }

    const levelBefore: OnCallDutyEscalationRule | undefined = rules.find(
      (rule: OnCallDutyEscalationRule): boolean => {
        return rule.id?.toString() === pagedAfter.ruleId;
      },
    );

    if (
      levelBefore &&
      (Number(levelBefore.escalateAfterInMinutes) || 0) === pagedAfter.minutes
    ) {
      return;
    }

    await ModelAPI.updateById<OnCallDutyEscalationRule>({
      modelType: OnCallDutyEscalationRule,
      id: new ObjectID(pagedAfter.ruleId),
      data: { escalateAfterInMinutes: pagedAfter.minutes },
    });
  };

  /*
   * The level before the one being edited: its Notify says when the level
   * is paged, and that the wait is set there (#7373).
   */
  const levelBeforeEdited: OnCallDutyEscalationRule | undefined =
    editRuleLevel > 1 ? rules[editRuleLevel - 2] : undefined;
  const editPreviousLevel: PreviousEscalationLevel | undefined =
    levelBeforeEdited
      ? {
          name: resolveEscalationRuleName(
            levelBeforeEdited.name,
            editRuleLevel - 1,
          ),
          escalateAfterInMinutes:
            Number(levelBeforeEdited.escalateAfterInMinutes) || 0,
        }
      : undefined;

  const editFormFields: Array<ModelField<OnCallDutyEscalationRule>> =
    useMemo((): Array<ModelField<OnCallDutyEscalationRule>> => {
      return getEscalationRuleFormFields<OnCallDutyEscalationRule>({
        level: editRuleLevel,
        isEditing: true,
        notifyFooterElement: (
          <EscalationRuleNotifyNote previousLevel={editPreviousLevel} />
        ),
      });
    }, [
      editRuleLevel,
      editPreviousLevel?.name,
      editPreviousLevel?.escalateAfterInMinutes,
    ]);

  /*
   * What the edit dialog opens with: the rule as this page loaded it, and its
   * responders in the three lists the Notify picker writes. The dialog does
   * not fetch the rule again - the responders, which are not columns of it,
   * could not come back with it, and they are already here.
   */
  const editInitialValues: FormValues<OnCallDutyEscalationRule> | undefined =
    useMemo((): FormValues<OnCallDutyEscalationRule> | undefined => {
      if (!ruleToEdit || !editRuleId) {
        return undefined;
      }

      const responders: EscalationRuleResponderIds = getRuleResponderIds(
        membersByRuleId[editRuleId] || emptyRuleMembers(),
      );

      const values: Record<string, unknown> = {
        name: ruleToEdit.name?.toString() || "",
        /*
         * A rule saved without a wait escalates at once (the worker reads it
         * as 0), so that is what the form shows.
         */
        escalateAfterInMinutes: ruleToEdit.escalateAfterInMinutes ?? 0,
        [ESCALATION_RULE_SCHEDULES_KEY]: responders.onCallSchedules,
        [ESCALATION_RULE_NEXT_IN_ROTATION_SCHEDULES_KEY]:
          responders.nextInRotationSchedules,
        [ESCALATION_RULE_TEAMS_KEY]: responders.teams,
        [ESCALATION_RULE_USERS_KEY]: responders.users,
      };

      if (ruleToEdit.description) {
        values["description"] = ruleToEdit.description.toString();
      }

      return values as FormValues<OnCallDutyEscalationRule>;
    }, [ruleToEdit, editRuleId]);

  /*
   * The edit is saved in two parts: the rule's own columns by the form, then
   * its responders, reconciled against the join rows in onSuccess. This runs
   * first, as the form saves: it keeps what the Notify picker holds for that
   * second part (the picker's lists are not columns of the rule, so the update
   * itself does not carry them), and a name cleared in the dialog becomes the
   * level's name again, as its placeholder said.
   */
  const onBeforeEditSave: (
    item: OnCallDutyEscalationRule,
    miscDataProps: JSONObject,
    formValues: JSONObject,
  ) => Promise<OnCallDutyEscalationRule> = (
    item: OnCallDutyEscalationRule,
    miscDataProps: JSONObject,
    formValues: JSONObject,
  ): Promise<OnCallDutyEscalationRule> => {
    editedMembersRef.current = readEscalationRuleResponderIds(formValues);

    for (const key of [
      ESCALATION_RULE_SCHEDULES_KEY,
      ESCALATION_RULE_NEXT_IN_ROTATION_SCHEDULES_KEY,
      ESCALATION_RULE_TEAMS_KEY,
      ESCALATION_RULE_USERS_KEY,
    ]) {
      delete miscDataProps[key];
    }

    item.name = resolveEscalationRuleName(item.name?.toString(), editRuleLevel);

    return Promise.resolve(item);
  };

  /*
   * The level whose detail is open, resolved from the loaded rules rather than
   * held as its own copy: a level that is deleted or reordered underneath an
   * open detail modal simply stops being found, and the modal closes with it
   * rather than describing a rule that no longer exists.
   */
  const ruleToInspect: OnCallDutyEscalationRule | undefined = rules.find(
    (rule: OnCallDutyEscalationRule): boolean => {
      return (
        Boolean(ruleIdToInspect) && rule.id?.toString() === ruleIdToInspect
      );
    },
  );

  /*
   * Flatten the loaded rules + join rows into the lightweight shape the
   * escalation summary renders. Recomputed on every render so the summary stays
   * in lockstep with add / edit / delete / reorder of the rules below it.
   */
  const summaryLevels: Array<EscalationLevelSummary> = rules.map(
    (rule: OnCallDutyEscalationRule, index: number): EscalationLevelSummary => {
      const members: RuleMembers =
        membersByRuleId[rule.id?.toString() || ""] || emptyRuleMembers();

      const responders: Array<EscalationResponder> = [];

      // The schedules' on-call people first, then the next in their rotations.
      for (const pagesNextInRotation of [false, true]) {
        for (const join of members.scheduleJoins) {
          if (
            !join.onCallDutyPolicySchedule ||
            isNextInRotationJoin(join) !== pagesNextInRotation
          ) {
            continue;
          }

          // In its off hours (#12654): see getScheduleChip.
          const isOffHours: boolean = isScheduleOffHoursNow(
            join.onCallDutyPolicySchedule,
          );

          const isUncovered: boolean =
            !join.onCallDutyPolicySchedule.currentUserIdOnRoster && !isOffHours;

          responders.push({
            type: "schedule",
            label:
              join.onCallDutyPolicySchedule.name?.toString() ||
              "On-call schedule",
            isUncovered: isUncovered,
            ...(isOffHours ? { isOffHours: true } : {}),
            ...(pagesNextInRotation ? { isNextInRotation: true } : {}),
            // Somebody on call, but nobody ever next: see getScheduleChip.
            ...(pagesNextInRotation &&
            !isUncovered &&
            !isOffHours &&
            isNobodyNextInRotation(
              join.onCallDutyPolicySchedule.id?.toString() || "",
            )
              ? { isNobodyNext: true }
              : {}),
          });
        }
      }
      for (const join of members.teamJoins) {
        if (join.team) {
          responders.push({
            type: "team",
            label: join.team.name?.toString() || "Team",
          });
        }
      }
      for (const join of members.userJoins) {
        if (join.user) {
          responders.push({
            type: "user",
            label:
              join.user.name?.toString() ||
              join.user.email?.toString() ||
              "User",
            /*
             * The id is what matches this chip to its readiness row. The label
             * alone would work right up until two responders share a display
             * name, at which point buildReadinessIndex refuses to guess and the
             * warning silently disappears from both of them — so it is carried
             * here even though the label is already present. The join query
             * selects user._id (see the userJoins ModelAPI.getList above), so
             * this is populated for every row that has a user at all.
             */
            userId: join.user.id ? join.user.id.toString() : undefined,
          });
        }
      }

      return {
        name: getEscalationRuleDisplayName(rule.name?.toString(), index + 1),
        escalateAfterInMinutes: rule.escalateAfterInMinutes || 0,
        responders,
      };
    },
  );

  return (
    <Fragment>
      {!isLoading && !error && rules.length > 0 ? (
        <div className="mb-6">
          {/*
           * The readiness the summary draws its dots from is this page's own,
           * handed down rather than loaded again. Passing only the policy id
           * would have the summary issue a second set of requests for the exact
           * payload the rule labels below are already reading.
           */}
          <EscalationSummary
            levels={summaryLevels}
            repeatEnabled={repeatEnabled}
            repeatCount={repeatCount}
            acknowledgementTimeoutInMinutes={
              props.acknowledgementTimeoutInMinutes
            }
            onCallDutyPolicyId={props.onCallDutyPolicyId}
            readiness={readiness}
          />
        </div>
      ) : (
        <></>
      )}

      <div className="rounded-xl border border-gray-200 bg-white shadow-sm">
        {/* Header */}
        <div className="flex flex-col gap-4 border-b border-gray-100 px-6 py-5 sm:flex-row sm:items-center sm:justify-between">
          <div>
            {/*
             * Its definition is drawn on the page's body (DefinedTerm), not
             * in the heading: the heading stays named "Escalation Rules"
             * while it shows.
             */}
            <h2 className="text-lg font-semibold text-gray-900">
              <DefinedTerm term={GlossaryTerm.EscalationRule}>
                {translator.translateText("Escalation Rules")}
              </DefinedTerm>
            </h2>
            {/*
             * A div, not a p: the link's icon is drawn in a block of its own.
             */}
            <div className="mt-1.5 text-sm leading-relaxed text-gray-500">
              {translator.translateText(
                "Who gets notified when an incident is triggered, and how it climbs the ladder if no one responds.",
              )}{" "}
              <LearnMoreLink
                docsPath="/docs/on-call/escalation-rules"
                dataTestId="escalation-rules-learn-more"
              />
            </div>
          </div>
          {/*
            Under the description on a phone, at the right edge, as a card
            header's actions always are; beside the title from sm up.
          */}
          <div className="flex flex-wrap items-center justify-end gap-2 self-end sm:shrink-0 sm:self-auto">
            <Button
              title="Refresh"
              icon={IconProp.Refresh}
              buttonStyle={ButtonStyleType.OUTLINE}
              buttonSize={ButtonSize.Small}
              onClick={() => {
                loadData().catch(() => {});
              }}
            />
            {/*
              Test this policy (OnCallTestPage): pages its first level - or
              walks every level - with a test page through each person's own
              rules. Offered once there is a level to page, to whoever may
              edit the policy, as the server asks.
            */}
            {rules.length > 0 && getTestPolicyGate().isAllowed ? (
              <SendTestPageButton
                target={{
                  kind: "policy",
                  policyId: props.onCallDutyPolicyId.toString(),
                }}
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                dataTestId="test-on-call-policy"
              />
            ) : (
              <></>
            )}
            <Button
              title="Add Escalation Rule"
              icon={IconProp.Add}
              buttonStyle={ButtonStyleType.PRIMARY}
              buttonSize={ButtonSize.Small}
              onClick={() => {
                return openCreateModal();
              }}
            />
          </div>
        </div>

        {/* Body */}
        <div className="p-6">{getBody()}</div>
      </div>

      {/* Create modal: one short step - who to notify, how long to wait. */}
      {showCreateModal ? (
        <ModelFormModal<OnCallDutyEscalationRule>
          title="Add Escalation Rule"
          name="Create Escalation Rule"
          /*
           * The rule is a level (#7373): the dialog says which one it adds,
           * so "Add Escalation Rule" and the "Level 1" on the cards read as
           * one thing.
           */
          description={
            <span data-testid="escalation-rule-create-description">
              {translator.translateTemplate(ADD_ESCALATION_LEVEL_DESCRIPTION, {
                number: translator.formatNumber(rules.length + 1),
              })}
            </span>
          }
          modalWidth={ModalWidth.Normal}
          modelType={OnCallDutyEscalationRule}
          submitButtonText="Create Rule"
          onClose={() => {
            pagedAfterRef.current = null;
            return setShowCreateModal(false);
          }}
          onSuccess={() => {
            setShowCreateModal(false);
            const pagedAfter: { ruleId: string; minutes: number } | null =
              pagedAfterRef.current;
            pagedAfterRef.current = null;

            /*
             * The new level exists; its "Paged after" is saved as the wait
             * of the level before (#7373). A wait that could not be saved
             * leaves that level as it was, and says so: the new level is
             * there either way.
             */
            savePagedAfter(pagedAfter)
              .catch((err: Error) => {
                Toast.error(
                  translator.translateTemplate(PAGED_AFTER_NOT_SAVED_TITLE, {
                    level: previousLevel?.name || "",
                  }),
                  {
                    description: (
                      <ErrorLine
                        as="div"
                        message={API.getFriendlyMessage(err)}
                      />
                    ),
                    dataTestId: "escalation-rule-paged-after-not-saved",
                  },
                );
              })
              .finally(() => {
                loadData().catch(() => {});
              });
          }}
          onBeforeCreate={(
            item: OnCallDutyEscalationRule,
            _miscDataProps: JSONObject,
            formValues: JSONObject,
          ): Promise<OnCallDutyEscalationRule> => {
            item.onCallDutyPolicyId = props.onCallDutyPolicyId;
            item.projectId = props.projectId;

            /*
             * A name left empty is left out of the request: the server calls
             * the rule after its level ("Level 3"), as the placeholder said.
             * The responders the Notify picker holds go with the request as
             * misc data, and the server adds them once the rule exists.
             */
            if (!item.name?.toString().trim()) {
              delete item.name;
            }

            /*
             * "Paged after" (#7373) is the wait of the level before, saved
             * there once this rule exists (onSuccess). This level waits the
             * usual time itself until a level after it asks again.
             */
            const pagedAfterInMinutes: number | null =
              readPagedAfterInMinutes(formValues);

            pagedAfterRef.current =
              asksWhenPaged && lastRule?.id && pagedAfterInMinutes !== null
                ? {
                    ruleId: lastRule.id.toString(),
                    minutes: pagedAfterInMinutes,
                  }
                : null;

            if (asksWhenPaged) {
              item.escalateAfterInMinutes = DEFAULT_ESCALATE_AFTER_IN_MINUTES;
            }

            return Promise.resolve(item);
          }}
          formProps={{
            name: "Create Escalation Rule",
            modelType: OnCallDutyEscalationRule,
            id: "create-escalation-rule-form",
            formType: FormType.Create,
            fields: createFormFields,
          }}
        />
      ) : (
        <></>
      )}

      {/* Edit modal: the same one step, filled in with the rule as it is. */}
      {ruleToEdit ? (
        <ModelFormModal<OnCallDutyEscalationRule>
          title="Edit Escalation Rule"
          name="Edit Escalation Rule"
          description={
            <span data-testid="escalation-rule-edit-description">
              {translator.translateTemplate(EDIT_ESCALATION_LEVEL_DESCRIPTION, {
                number: translator.formatNumber(editRuleLevel),
              })}
            </span>
          }
          modalWidth={ModalWidth.Normal}
          modelType={OnCallDutyEscalationRule}
          modelIdToEdit={ruleToEdit.id!}
          submitButtonText="Save Changes"
          initialValues={editInitialValues}
          onBeforeUpdate={onBeforeEditSave}
          onClose={() => {
            return setRuleToEdit(null);
          }}
          onSuccess={() => {
            const editedRuleId: ObjectID | null | undefined = ruleToEdit?.id;
            setRuleToEdit(null);
            if (!editedRuleId) {
              loadData().catch(() => {});
              return;
            }
            // The rule's own fields are already saved; now reconcile responders.
            setIsLoading(true);
            syncEditedMembers(editedRuleId)
              .catch((err: Error) => {
                setError(API.getFriendlyMessage(err));
              })
              .finally(() => {
                loadData().catch(() => {});
              });
          }}
          formProps={{
            name: "Edit Escalation Rule",
            modelType: OnCallDutyEscalationRule,
            id: "edit-escalation-rule-form",
            formType: FormType.Update,
            fields: editFormFields,
            doNotFetchExistingModel: true,
          }}
        />
      ) : (
        <></>
      )}

      {/* Delete confirmation */}
      {ruleToDelete ? (
        <ConfirmModal
          title="Delete Escalation Rule"
          /*
           * Counted, not gestured at. "Its notification targets will be removed"
           * is true of every escalation rule ever deleted and therefore says
           * nothing about this one; an admin cannot tell from it whether they
           * are about to remove a spare level or the only level that pages
           * anybody. Every clause of the replacement comes from rows already
           * loaded on this screen, so it costs no request and can always be
           * specific.
           */
          description={describeEscalationRuleDeletion(
            getEscalationRuleDisplayName(
              ruleToDelete.name?.toString(),
              getRuleIds().indexOf(ruleToDelete.id?.toString() || "") + 1,
            ),
            getEscalationRuleDeletionImpact({
              ruleIdToDelete: ruleToDelete.id?.toString() || "",
              ruleIds: rules.map((rule: OnCallDutyEscalationRule): string => {
                return rule.id?.toString() || "";
              }),
              membersByRuleId: membersByRuleId,
            }),
          )}
          submitButtonText="Delete Rule"
          submitButtonType={ButtonStyleType.DANGER}
          closeButtonText="Cancel"
          isLoading={isDeleting}
          onSubmit={() => {
            confirmDelete().catch(() => {});
          }}
          onClose={() => {
            return setRuleToDelete(null);
          }}
        />
      ) : (
        <></>
      )}

      {/*
       * The room behind the label. Everything a reader needs once they have
       * asked "who?" - every affected person named, what happens to their pages,
       * which door they came in by, and the one fix that can be applied from
       * here.
       */}
      {ruleToInspect ? (
        <RuleReadinessDetails
          ruleName={getEscalationRuleDisplayName(
            ruleToInspect.name?.toString(),
            getRuleIds().indexOf(ruleIdToInspect) + 1,
          )}
          report={getRuleReport(ruleIdToInspect)}
          delivery={delivery}
          reminders={reminders.statuses}
          isSendingReminders={reminders.isSending}
          onSendReminder={(userIds: Array<string>) => {
            reminders.send(userIds);
          }}
          onClose={() => {
            return setRuleIdToInspect("");
          }}
        />
      ) : (
        <></>
      )}
    </Fragment>
  );
};

export default EscalationRules;
