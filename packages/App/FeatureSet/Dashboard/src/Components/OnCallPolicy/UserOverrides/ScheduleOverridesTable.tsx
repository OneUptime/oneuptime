import ProjectUserElement from "../../../Components/User/ProjectUserElement";
import ScheduleOverrideFormModal from "./ScheduleOverrideFormModal";
import {
  SCHEDULE_OVERRIDE_ALL_POLICIES_LABEL,
  SCHEDULE_OVERRIDE_THIS_SCHEDULE_LABEL,
  ScheduleOverrideScope,
  getSavedOverrideScopeKey,
  getScheduleOverrideScopeKey,
} from "./ScheduleOverrideScopes";
import { USER_OVERRIDE_ROTATION_COVERS_TEXT } from "./UserOverrideForm";
import UserOverrideFormModal, {
  UserOverrideEditTarget,
  toUserOverrideEditTarget,
} from "./UserOverrideFormModal";
import {
  ReadUserOverride,
  USER_OVERRIDE_SOMEONE_ELSE,
  toReadUserOverride,
} from "./UserOverrideOverlapNotice";
import UserOverrideOverlapsMark, {
  getUserOverrideOverlapsText,
} from "./UserOverrideOverlapsMark";
import { getGlobalUserOverrideLock } from "./GlobalUserOverrideLock";
import {
  UserOverridePolicy,
  fetchSchedulePolicies,
} from "./UserOverridePolicies";
import useScheduleOverrideScopes, {
  ScheduleOverrideScopes,
} from "./UseScheduleOverrideScopes";
import {
  UserOverrideTeamLimit,
  getUserOverrideTeamLimit,
  getUserOverrideTeamLock,
} from "./UserOverrideTeamLimit";
import useUserOverrideTeamPeople, {
  UserOverrideTeamPeople,
} from "./UseUserOverrideTeamPeople";
import {
  USER_OVERRIDE_END_NOW_ACTION,
  UserOverrideEndNowTarget,
  canEndUserOverrideNow,
  endUserOverrideNow,
  getUserOverrideEndNowQuestion,
  sayUserOverrideEnded,
  toUserOverrideEndNowTarget,
} from "./UserOverrideEndNow";
import { USER_OVERRIDE_NO_USER_TEXT } from "./UserOverrideTable";
import { formatHandOffInstant } from "../OnCallScheduleLayer/LayerSummary";
import {
  OverrideScopeDescription,
  describeOverrideScope,
} from "../OnCallScheduleLayer/OverridePresentation";
import OverrideScopePill from "../OnCallScheduleLayer/OverrideScopePill";
import { notifyScheduleUserOverridesChanged } from "../OnCallScheduleLayer/ScheduleOverrides";
import OnCallDutyPolicySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import OnCallDutyPolicyScheduleLayerUser from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import OnCallDutyPolicyUserOverride from "Common/Models/DatabaseModels/OnCallDutyPolicyUserOverride";
import User from "Common/Models/DatabaseModels/User";
import Includes from "Common/Types/BaseDatabase/Includes";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import Query from "Common/Types/BaseDatabase/Query";
import Select from "Common/Types/BaseDatabase/Select";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import { ErrorFunction, VoidFunction } from "Common/Types/FunctionTypes";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import {
  USER_OVERRIDE_COVER_ENDS_AT_PARAM,
  USER_OVERRIDE_COVER_STARTS_AT_PARAM,
  UserOverrideCoverWindow,
  hasUserOverrideCoverParams,
  readUserOverrideCoverRequest,
} from "Common/Types/OnCallDutyPolicy/UserOverrideCoverRequest";
import UserOverrideEdit, {
  USER_OVERRIDE_ENDED_REFUSAL,
} from "Common/Types/OnCallDutyPolicy/UserOverrideEdit";
import UserOverrideOverlap, {
  UserOverrideOverlapNote,
} from "Common/Types/OnCallDutyPolicy/UserOverrideOverlap";
import { UserOverrideScope } from "Common/Types/OnCallDutyPolicy/UserOverrideUtil";
import ActionButtonSchema, {
  RowActionConfirmation,
} from "Common/UI/Components/ActionButton/ActionButtonSchema";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card, { CardButtonSchema } from "Common/UI/Components/Card/Card";
import { joinSentences } from "Common/UI/Components/DeleteConfirmation/DeleteConsequences";
import FilterButtons, {
  FilterButtonOption,
} from "Common/UI/Components/FilterButtons/FilterButtons";
import Icon from "Common/UI/Components/Icon/Icon";
import Table from "Common/UI/Components/Table/Table";
import { getFilteredEmptyStateProps } from "Common/UI/Components/Table/TableEmptyStateBuilders";
import { getTableHeaderButtons } from "Common/UI/Components/Table/TableHeaderControls";
import Columns from "Common/UI/Components/Table/Types/Columns";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import FieldType from "Common/UI/Components/Types/FieldType";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import Toast from "Common/UI/Utils/Toast";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useState,
} from "react";

/*
 * SCHEDULE OVERRIDES TAB (issues #11675 and #16273).
 *
 * Every override that changes who is on call for a schedule, in one place on
 * the schedule's own side menu: its own ("This schedule"), those of each
 * on-call policy that escalates here, and the global ones ("All policies").
 * Each row says what it applies to and which other schedules it changes, so
 * nobody ends one here that Primary was counting on.
 *
 * One added here is for this schedule, unless whoever adds it picks another
 * under "Applies to" (ScheduleOverrideFormModal). "Get cover" on an upcoming
 * shift, and the links in hand-off notices and shift reminders, open this
 * page with the shift's window in its address: Add User Override opens on
 * that window, with you away (UserOverrideCoverRequest).
 */

// The filter's first choice; the others are a scope's own value (ScheduleOverrideScopes).
export const SCOPE_FILTER_ALL: string = "All";

export interface ComponentProps {
  onCallDutyPolicyScheduleId: ObjectID;
  projectId: ObjectID;
}

type ScheduleOverrideDialog =
  | {
      kind: "add";
      // A Get cover link's window, which Add opens on.
      initialTimes?: UserOverrideCoverWindow | undefined;
    }
  | { kind: "edit"; target: UserOverrideEditTarget };

const DEFAULT_ITEMS_ON_PAGE: number = 10;

const OVERRIDE_TABLE_SELECT: Select<OnCallDutyPolicyUserOverride> = {
  _id: true,
  createdAt: true,
  startsAt: true,
  endsAt: true,
  overrideUserId: true,
  routeAlertsToUserId: true,
  onCallDutyPolicyId: true,
  onCallDutyPolicyScheduleId: true,
  onCallDutyPolicy: {
    _id: true,
    name: true,
  },
  overrideUser: {
    _id: true,
    name: true,
    email: true,
    profilePictureId: true,
  },
  routeAlertsToUser: {
    _id: true,
    name: true,
    email: true,
    profilePictureId: true,
  },
};

const ScheduleOverridesTable: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  const [scheduleTimezone, setScheduleTimezone] = useState<string | undefined>(
    undefined,
  );
  const [attachedPolicies, setAttachedPolicies] = useState<
    Array<UserOverridePolicy>
  >([]);
  const [scheduleUserIds, setScheduleUserIds] = useState<Set<string>>(
    new Set<string>(),
  );
  const [overrides, setOverrides] = useState<
    Array<OnCallDutyPolicyUserOverride>
  >([]);

  const [scopeFilter, setScopeFilter] = useState<string>(SCOPE_FILTER_ALL);
  const [onlyScheduleUsers, setOnlyScheduleUsers] = useState<boolean>(false);
  const [sortBy, setSortBy] = useState<
    keyof OnCallDutyPolicyUserOverride | null
  >("startsAt");
  const [sortOrder, setSortOrder] = useState<SortOrder>(SortOrder.Descending);
  const [currentPage, setCurrentPage] = useState<number>(1);
  const [itemsOnPage, setItemsOnPage] = useState<number>(DEFAULT_ITEMS_ON_PAGE);
  const [refreshCount, setRefreshCount] = useState<number>(0);

  const [dialog, setDialog] = useState<ScheduleOverrideDialog | null>(null);

  // Where the reader may add an override from this schedule, and why not.
  const addable: ScheduleOverrideScopes = useScheduleOverrideScopes(
    props.onCallDutyPolicyScheduleId.toString(),
  );

  /*
   * The window a "Get cover" link asks to cover, read once as the page
   * opens, until Add User Override has opened on it. The address is cleaned
   * at once, so a reload does not open the dialog again.
   */
  const [coverRequest, setCoverRequest] =
    useState<UserOverrideCoverWindow | null>(() => {
      return readUserOverrideCoverRequest({
        getParam: (name: string): string | null => {
          return Navigation.getQueryStringByName(name);
        },
        now: OneUptimeDate.getCurrentDate(),
      });
    });

  useEffect(() => {
    if (
      hasUserOverrideCoverParams((name: string): string | null => {
        return Navigation.getQueryStringByName(name);
      })
    ) {
      Navigation.setQueryString({
        [USER_OVERRIDE_COVER_STARTS_AT_PARAM]: null,
        [USER_OVERRIDE_COVER_ENDS_AT_PARAM]: null,
      });
    }
  }, []);

  const isAddable: boolean = addable.scopes.length > 0;

  useEffect(() => {
    if (coverRequest && isAddable) {
      setDialog({ kind: "add", initialTimes: coverRequest });
      setCoverRequest(null);
    }
  }, [coverRequest, isAddable]);

  const createGate: PermissionGateResult = PermissionGate.check(
    new OnCallDutyPolicyUserOverride(),
    ModelAction.Create,
  );
  const editGate: PermissionGateResult = PermissionGate.check(
    new OnCallDutyPolicyUserOverride(),
    ModelAction.Update,
  );
  const deleteGate: PermissionGateResult = PermissionGate.check(
    new OnCallDutyPolicyUserOverride(),
    ModelAction.Delete,
  );

  const globalEditLock: string | null = getGlobalUserOverrideLock(
    ModelAction.Update,
  );
  const globalDeleteLock: string | null = getGlobalUserOverrideLock(
    ModelAction.Delete,
  );

  // Team limits: a global override, and one on a schedule or a policy, are reached by different grants.
  const globalUpdateTeamLimit: UserOverrideTeamLimit | null =
    getUserOverrideTeamLimit({
      action: ModelAction.Update,
      isGlobal: true,
    });
  const scopedUpdateTeamLimit: UserOverrideTeamLimit | null =
    getUserOverrideTeamLimit({
      action: ModelAction.Update,
      isGlobal: false,
    });
  const globalDeleteTeamLimit: UserOverrideTeamLimit | null =
    getUserOverrideTeamLimit({
      action: ModelAction.Delete,
      isGlobal: true,
    });
  const scopedDeleteTeamLimit: UserOverrideTeamLimit | null =
    getUserOverrideTeamLimit({
      action: ModelAction.Delete,
      isGlobal: false,
    });

  const allTeamIds: Array<string> | null = useMemo(() => {
    const ids: Set<string> = new Set<string>([
      ...(globalUpdateTeamLimit?.teamIds || []),
      ...(scopedUpdateTeamLimit?.teamIds || []),
      ...(globalDeleteTeamLimit?.teamIds || []),
      ...(scopedDeleteTeamLimit?.teamIds || []),
    ]);

    return ids.size > 0 ? Array.from(ids).sort() : null;
  }, [
    globalUpdateTeamLimit,
    scopedUpdateTeamLimit,
    globalDeleteTeamLimit,
    scopedDeleteTeamLimit,
  ]);

  const teamPeople: UserOverrideTeamPeople = useUserOverrideTeamPeople({
    teamIds: allTeamIds,
    withMembers: true,
  });

  const isGlobalRow: (item: OnCallDutyPolicyUserOverride) => boolean = (
    item: OnCallDutyPolicyUserOverride,
  ): boolean => {
    return getSavedOverrideScopeKey(item) === UserOverrideScope.Global;
  };

  const getTeamLock: (
    item: OnCallDutyPolicyUserOverride,
    action: ModelAction.Update | ModelAction.Delete,
  ) => string | null = (
    item: OnCallDutyPolicyUserOverride,
    action: ModelAction.Update | ModelAction.Delete,
  ): string | null => {
    const isGlobal: boolean = isGlobalRow(item);
    const limit: UserOverrideTeamLimit | null =
      action === ModelAction.Update
        ? isGlobal
          ? globalUpdateTeamLimit
          : scopedUpdateTeamLimit
        : isGlobal
          ? globalDeleteTeamLimit
          : scopedDeleteTeamLimit;

    return getUserOverrideTeamLock({
      action: action,
      limit: limit,
      memberIds: teamPeople.memberIds,
      people: {
        awayUserId:
          item.overrideUser?._id?.toString() ||
          item.overrideUserId?.toString() ||
          null,
        coverUserId:
          item.routeAlertsToUser?._id?.toString() ||
          item.routeAlertsToUserId?.toString() ||
          null,
      },
    });
  };

  useEffect(() => {
    let isCurrent: boolean = true;

    const load: () => Promise<void> = async (): Promise<void> => {
      setIsLoading(true);
      setError("");

      const readOverrides: (
        query: Query<OnCallDutyPolicyUserOverride>,
      ) => Promise<Array<OnCallDutyPolicyUserOverride>> = async (
        query: Query<OnCallDutyPolicyUserOverride>,
      ): Promise<Array<OnCallDutyPolicyUserOverride>> => {
        const result: ListResult<OnCallDutyPolicyUserOverride> =
          await ModelAPI.getList<OnCallDutyPolicyUserOverride>({
            modelType: OnCallDutyPolicyUserOverride,
            query: { projectId: props.projectId, ...query },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            select: OVERRIDE_TABLE_SELECT,
            sort: {
              startsAt: SortOrder.Descending,
            },
          });

        return result.data;
      };

      try {
        const [schedule, policies, layerUsersResult, own, global] =
          await Promise.all([
            ModelAPI.getItem<OnCallDutyPolicySchedule>({
              modelType: OnCallDutyPolicySchedule,
              id: props.onCallDutyPolicyScheduleId,
              select: {
                timezone: true,
              },
            }),
            fetchSchedulePolicies(props.onCallDutyPolicyScheduleId),
            ModelAPI.getList<OnCallDutyPolicyScheduleLayerUser>({
              modelType: OnCallDutyPolicyScheduleLayerUser,
              query: {
                onCallDutyPolicyScheduleId: props.onCallDutyPolicyScheduleId,
                projectId: props.projectId,
              },
              limit: LIMIT_PER_PROJECT,
              skip: 0,
              select: {
                userId: true,
              },
              sort: {},
            }),
            readOverrides({
              onCallDutyPolicyScheduleId: props.onCallDutyPolicyScheduleId,
            }),
            readOverrides({
              onCallDutyPolicyId: new IsNull(),
              onCallDutyPolicyScheduleId: new IsNull(),
            }),
          ]);

        const ofPolicies: Array<OnCallDutyPolicyUserOverride> =
          policies.length > 0
            ? await readOverrides({
                onCallDutyPolicyId: new Includes(
                  policies.map((policy: UserOverridePolicy): ObjectID => {
                    return new ObjectID(policy.id);
                  }),
                ),
              })
            : [];

        if (!isCurrent) {
          return;
        }

        const userIds: Set<string> = new Set<string>();
        for (const layerUser of layerUsersResult.data) {
          const userId: string = layerUser.userId?.toString() || "";
          if (userId) {
            userIds.add(userId.toLowerCase());
          }
        }

        setScheduleTimezone(schedule?.timezone?.toString() || undefined);
        setAttachedPolicies(policies);
        setScheduleUserIds(userIds);
        setOverrides([...own, ...global, ...ofPolicies]);
      } catch (err) {
        if (!isCurrent) {
          return;
        }
        setError(API.getFriendlyMessage(err));
      } finally {
        if (isCurrent) {
          setIsLoading(false);
        }
      }
    };

    void load();

    return () => {
      isCurrent = false;
    };
  }, [
    props.onCallDutyPolicyScheduleId.toString(),
    props.projectId.toString(),
    refreshCount,
  ]);

  const policyNameById: Map<string, string> = useMemo(() => {
    const map: Map<string, string> = new Map<string, string>();
    for (const policy of attachedPolicies) {
      map.set(policy.id.toLowerCase(), policy.name);
    }
    return map;
  }, [attachedPolicies]);

  // Two of one person that overlap in one scope, now or later: saved before the rule.
  const overlapNotes: Map<
    string,
    UserOverrideOverlapNote<ReadUserOverride>
  > = useMemo(() => {
    return UserOverrideOverlap.getOverlapNotes(
      overrides
        .filter((item: OnCallDutyPolicyUserOverride): boolean => {
          return Boolean(item.startsAt && item.endsAt);
        })
        .map(toReadUserOverride),
      OneUptimeDate.getCurrentDate(),
    );
  }, [overrides]);

  // Filter and sort overrides for display.
  const filteredOverrides: Array<OnCallDutyPolicyUserOverride> = useMemo(() => {
    const filtered: Array<OnCallDutyPolicyUserOverride> = overrides.filter(
      (item: OnCallDutyPolicyUserOverride): boolean => {
        if (
          scopeFilter !== SCOPE_FILTER_ALL &&
          scopeFilter !== getSavedOverrideScopeKey(item)
        ) {
          return false;
        }

        if (onlyScheduleUsers && scheduleUserIds.size > 0) {
          const awayUserId: string = (
            item.overrideUser?._id?.toString() ||
            item.overrideUserId?.toString() ||
            ""
          ).toLowerCase();

          if (!scheduleUserIds.has(awayUserId)) {
            return false;
          }
        }

        return true;
      },
    );

    const direction: number = sortOrder === SortOrder.Ascending ? 1 : -1;

    return [...filtered].sort(
      (
        a: OnCallDutyPolicyUserOverride,
        b: OnCallDutyPolicyUserOverride,
      ): number => {
        if (sortBy === "endsAt") {
          const aTime: number = a.endsAt
            ? OneUptimeDate.fromString(a.endsAt).getTime()
            : 0;
          const bTime: number = b.endsAt
            ? OneUptimeDate.fromString(b.endsAt).getTime()
            : 0;
          return (aTime - bTime) * direction;
        }

        const aTime: number = a.startsAt
          ? OneUptimeDate.fromString(a.startsAt).getTime()
          : 0;
        const bTime: number = b.startsAt
          ? OneUptimeDate.fromString(b.startsAt).getTime()
          : 0;
        return (aTime - bTime) * direction;
      },
    );
  }, [
    overrides,
    scopeFilter,
    onlyScheduleUsers,
    scheduleUserIds,
    sortBy,
    sortOrder,
  ]);

  const paginatedOverrides: Array<OnCallDutyPolicyUserOverride> =
    useMemo(() => {
      const startIndex: number = (currentPage - 1) * itemsOnPage;
      return filteredOverrides.slice(startIndex, startIndex + itemsOnPage);
    }, [filteredOverrides, currentPage, itemsOnPage]);

  const refresh: () => void = (): void => {
    setRefreshCount((count: number): number => {
      return count + 1;
    });
  };

  const filterBy: (scopeKey: string) => void = (scopeKey: string): void => {
    setScopeFilter(scopeKey);
    setCurrentPage(1);
  };

  const showEveryOverride: () => void = (): void => {
    setOnlyScheduleUsers(false);
    filterBy(SCOPE_FILTER_ALL);
  };

  const scopeFilters: Array<FilterButtonOption> = [
    { label: "All", value: SCOPE_FILTER_ALL },
    {
      label: SCHEDULE_OVERRIDE_THIS_SCHEDULE_LABEL,
      value: UserOverrideScope.Schedule,
    },
    {
      label: SCHEDULE_OVERRIDE_ALL_POLICIES_LABEL,
      value: UserOverrideScope.Global,
    },
    ...attachedPolicies.map(
      (policy: UserOverridePolicy): FilterButtonOption => {
        return {
          label: policy.name,
          value: policy.id.toLowerCase(),
          isUserContent: true,
        };
      },
    ),
  ];

  const openAddDialog: () => void = (): void => {
    setDialog({ kind: "add" });
  };

  const nameOf: (user: User | undefined) => string = (
    user: User | undefined,
  ): string => {
    return user?.name?.toString() || user?.email?.toString() || "";
  };

  const describeScope: (
    item: OnCallDutyPolicyUserOverride,
  ) => OverrideScopeDescription = (
    item: OnCallDutyPolicyUserOverride,
  ): OverrideScopeDescription => {
    const policyId: string = item.onCallDutyPolicyId?.toString() || "";

    return describeOverrideScope({
      onCallDutyPolicyId: policyId,
      onCallDutyPolicyScheduleId: item.onCallDutyPolicyScheduleId?.toString(),
      policyName:
        item.onCallDutyPolicy?.name?.toString() ||
        policyNameById.get(policyId.toLowerCase()),
    });
  };

  const columns: Columns<OnCallDutyPolicyUserOverride> = [
    {
      key: "overrideUser",
      title: "Away",
      type: FieldType.Element,
      disableSort: true,
      getElement: (item: OnCallDutyPolicyUserOverride): ReactElement => {
        const person: ReactElement = item["overrideUser"] ? (
          <ProjectUserElement user={item["overrideUser"] as User} />
        ) : (
          <p>{translator.translateText(USER_OVERRIDE_NO_USER_TEXT)}</p>
        );

        const note: UserOverrideOverlapNote<ReadUserOverride> | undefined =
          item._id
            ? overlapNotes.get(item._id.toString().toLowerCase())
            : undefined;

        if (!note) {
          return person;
        }

        return (
          <div className="flex flex-wrap items-center gap-2">
            {person}
            <UserOverrideOverlapsMark
              text={getUserOverrideOverlapsText({
                translator: translator,
                note: note,
                awayName: nameOf(item.overrideUser),
                otherCoverName: nameOf(note.other.override.routeAlertsToUser),
                from: formatHandOffInstant(
                  note.other.startsAt,
                  scheduleTimezone,
                  OneUptimeDate.getCurrentDate(),
                ),
                until: formatHandOffInstant(
                  note.other.endsAt,
                  scheduleTimezone,
                  OneUptimeDate.getCurrentDate(),
                ),
              })}
            />
          </div>
        );
      },
    },
    {
      key: "routeAlertsToUser",
      title: "Covered by",
      type: FieldType.Element,
      disableSort: true,
      getElement: (item: OnCallDutyPolicyUserOverride): ReactElement => {
        if (item["routeAlertsToUser"]) {
          return (
            <ProjectUserElement user={item["routeAlertsToUser"] as User} />
          );
        }

        return (
          <div
            data-testid="user-override-rotation-covers"
            data-table-shrinks="true"
            className="flex min-w-0 items-center"
          >
            <span className="inline-flex h-8 w-8 flex-shrink-0 items-center justify-center rounded-full bg-gray-100 text-gray-500 ring-1 ring-inset ring-gray-200">
              <Icon icon={IconProp.Refresh} className="h-4 w-4" />
            </span>
            <span className="ml-3 min-w-0 truncate">
              {translator.translateText(USER_OVERRIDE_ROTATION_COVERS_TEXT)}
            </span>
          </div>
        );
      },
    },
    {
      key: "onCallDutyPolicyId",
      title: "Applies to",
      type: FieldType.Element,
      disableSort: true,
      getElement: (item: OnCallDutyPolicyUserOverride): ReactElement => {
        const scope: OverrideScopeDescription = describeScope(item);

        /*
         * A policy's name can be long: beside the side menu it is cut short,
         * so that when the override ends stays in sight (TableLayout's
         * TABLE_SHRINKABLE_ATTRIBUTE).
         */
        return (
          <div
            data-table-shrinks="true"
            className="flex min-w-0 flex-col items-start gap-1"
          >
            <OverrideScopePill scope={scope} />
            <span className="max-w-full truncate text-xs text-gray-500">
              {scope.reach}
            </span>
          </div>
        );
      },
    },
    {
      key: "startsAt",
      title: "Starts",
      type: FieldType.DateTime,
    },
    {
      key: "endsAt",
      title: "Ends",
      type: FieldType.DateTime,
    },
  ];

  const actionButtons: Array<ActionButtonSchema<OnCallDutyPolicyUserOverride>> =
    [];

  if (editGate.isAllowed || editGate.disabledReason) {
    actionButtons.push({
      title: "Edit",
      icon: IconProp.Edit,
      buttonStyleType: ButtonStyleType.OUTLINE,
      disabled: !editGate.isAllowed,
      tooltip: editGate.isAllowed ? undefined : editGate.disabledReason,
      getDisabledReason: (
        item: OnCallDutyPolicyUserOverride,
      ): string | undefined => {
        if (globalEditLock && isGlobalRow(item)) {
          return globalEditLock;
        }

        const teamLock: string | null = getTeamLock(item, ModelAction.Update);
        if (teamLock) {
          return teamLock;
        }

        if (
          item.startsAt &&
          item.endsAt &&
          UserOverrideEdit.hasEnded(
            {
              startsAt: OneUptimeDate.fromString(item.startsAt),
              endsAt: OneUptimeDate.fromString(item.endsAt),
            },
            OneUptimeDate.getCurrentDate(),
          )
        ) {
          return USER_OVERRIDE_ENDED_REFUSAL;
        }

        return undefined;
      },
      onClick: (
        item: OnCallDutyPolicyUserOverride,
        onCompleteAction: VoidFunction,
      ): void => {
        const target: UserOverrideEditTarget | null =
          toUserOverrideEditTarget(item);

        if (target) {
          setDialog({ kind: "edit", target: target });
        }

        onCompleteAction();
      },
    });

    actionButtons.push({
      title: USER_OVERRIDE_END_NOW_ACTION,
      icon: IconProp.StopCircle,
      buttonStyleType: ButtonStyleType.OUTLINE,
      disabled: !editGate.isAllowed,
      tooltip: editGate.isAllowed ? undefined : editGate.disabledReason,
      isVisible: (item: OnCallDutyPolicyUserOverride): boolean => {
        const target: UserOverrideEndNowTarget | null =
          toUserOverrideEndNowTarget(item);
        return Boolean(target && canEndUserOverrideNow(target));
      },
      getDisabledReason: (
        item: OnCallDutyPolicyUserOverride,
      ): string | undefined => {
        return (
          (isGlobalRow(item) ? globalEditLock : null) ||
          getTeamLock(item, ModelAction.Update) ||
          undefined
        );
      },
      getConfirmation: (
        item: OnCallDutyPolicyUserOverride,
      ): RowActionConfirmation | undefined => {
        const target: UserOverrideEndNowTarget | null =
          toUserOverrideEndNowTarget(item);

        if (!target) {
          return undefined;
        }

        const question: { title: string; description: string } =
          getUserOverrideEndNowQuestion({
            translator: translator,
            target: target,
            timezone: scheduleTimezone,
          });

        return {
          title: question.title,
          description: question.description,
          submitButtonText: USER_OVERRIDE_END_NOW_ACTION,
          submitButtonType: ButtonStyleType.DANGER,
        };
      },
      onClick: async (
        item: OnCallDutyPolicyUserOverride,
        onCompleteAction: VoidFunction,
        onError: ErrorFunction,
      ): Promise<void> => {
        const target: UserOverrideEndNowTarget | null =
          toUserOverrideEndNowTarget(item);

        if (!target) {
          onCompleteAction();
          return;
        }

        try {
          await endUserOverrideNow(target.id);
          sayUserOverrideEnded({ translator: translator, target: target });
          notifyScheduleUserOverridesChanged();
          onCompleteAction();
          refresh();
        } catch (err) {
          onError(err as Error);
        }
      },
    });
  }

  if (deleteGate.isAllowed || deleteGate.disabledReason) {
    actionButtons.push({
      title: "Delete",
      icon: IconProp.Trash,
      buttonStyleType: ButtonStyleType.DANGER_OUTLINE,
      disabled: !deleteGate.isAllowed,
      tooltip: deleteGate.isAllowed ? undefined : deleteGate.disabledReason,
      getDisabledReason: (
        item: OnCallDutyPolicyUserOverride,
      ): string | undefined => {
        return (
          (isGlobalRow(item) ? globalDeleteLock : null) ||
          getTeamLock(item, ModelAction.Delete) ||
          undefined
        );
      },
      // Whose override it is, and what else stops being covered with it.
      getConfirmation: (
        item: OnCallDutyPolicyUserOverride,
      ): RowActionConfirmation => {
        return {
          title: translator.translateTemplate(
            "Delete the override for {{name}}?",
            {
              name:
                nameOf(item.overrideUser) ||
                translator.translateText(USER_OVERRIDE_SOMEONE_ELSE) ||
                USER_OVERRIDE_SOMEONE_ELSE,
            },
          ),
          description: joinSentences([
            describeScope(item).detail,
            translator.translateTemplate(
              "This removes the override immediately and returns on-call routing to the rotation.",
            ),
          ]),
          submitButtonText: "Delete",
          submitButtonType: ButtonStyleType.DANGER,
        };
      },
      onClick: async (
        item: OnCallDutyPolicyUserOverride,
        onCompleteAction: VoidFunction,
        onError: ErrorFunction,
      ): Promise<void> => {
        const id: string = item._id?.toString() || "";
        if (!id) {
          onCompleteAction();
          return;
        }

        try {
          await ModelAPI.deleteItem<OnCallDutyPolicyUserOverride>({
            modelType: OnCallDutyPolicyUserOverride,
            id: new ObjectID(id),
          });
          Toast.success(
            translator.translateText("Override deleted.") ||
              "Override deleted.",
          );
          notifyScheduleUserOverridesChanged();
          onCompleteAction();
          refresh();
        } catch (err) {
          onError(err as Error);
        }
      },
    });
  }

  // The table draws a row's buttons in the column of this type, or not at all.
  if (actionButtons.length > 0) {
    columns.push({
      key: "_id",
      title: "Actions",
      type: FieldType.Actions,
    });
  }

  const cardButtons: Array<CardButtonSchema> = [
    {
      title: "",
      icon: IconProp.Refresh,
      buttonStyle: ButtonStyleType.ICON,
      onClick: () => {
        refresh();
      },
    },
  ];

  if (createGate.isAllowed || createGate.disabledReason) {
    cardButtons.push({
      title: "Add Override",
      icon: IconProp.Add,
      buttonStyle: ButtonStyleType.PRIMARY,
      disabled: !isAddable,
      tooltip: addable.lockedReason || undefined,
      onClick: openAddDialog,
    });
  }

  // Added or edited: this list, and every card that shows them, reads them again.
  const onSaved: () => void = (): void => {
    setDialog(null);
    notifyScheduleUserOverridesChanged();
    refresh();
  };

  const onEditOverride: (target: UserOverrideEditTarget) => void = (
    target: UserOverrideEditTarget,
  ): void => {
    setDialog({ kind: "edit", target: target });
  };

  const hidesEveryOverride: boolean =
    overrides.length > 0 && filteredOverrides.length === 0;

  return (
    <React.Fragment>
      {coverRequest && !isAddable && !addable.isAsking && (
        <Alert
          type={AlertType.INFO}
          dataTestId="schedule-override-cover-locked"
          title={addable.lockedReason || ""}
        />
      )}
      <Card
        title="Overrides"
        description="Temporary cover when someone is away. An override for this schedule changes only who is on call here; the others can change other schedules too."
        buttons={getTableHeaderButtons(cardButtons)}
      >
        {overrides.length > 0 ? (
          <div
            className="mb-4 flex flex-wrap items-center justify-between gap-3"
            data-testid="schedule-overrides-filter-bar"
          >
            <FilterButtons
              className="flex-wrap"
              ariaLabel="Applies to"
              dataTestId="schedule-overrides-filter"
              options={scopeFilters}
              selectedValue={scopeFilter}
              onSelect={filterBy}
            />

            {scheduleUserIds.size > 0 && (
              <Toggle
                value={onlyScheduleUsers}
                title="Only people on this schedule"
                onChange={(checked: boolean) => {
                  setOnlyScheduleUsers(checked);
                  setCurrentPage(1);
                }}
                dataTestId="schedule-overrides-only-schedule-users"
              />
            )}
          </div>
        ) : (
          <></>
        )}

        <Table<OnCallDutyPolicyUserOverride>
          id="schedule-overrides-table"
          data={paginatedOverrides}
          columns={columns}
          isLoading={isLoading}
          error={error}
          singularLabel="Override"
          pluralLabel="Overrides"
          emptyStateProps={
            hidesEveryOverride
              ? getFilteredEmptyStateProps({
                  title: "No overrides match the current filters.",
                  onClear: showEveryOverride,
                })
              : undefined
          }
          noItemsMessage="No overrides yet."
          noItemsAction={
            isAddable ? (
              <Button
                title="Add Override"
                icon={IconProp.Add}
                buttonStyle={ButtonStyleType.PRIMARY}
                onClick={openAddDialog}
              />
            ) : undefined
          }
          actionButtons={actionButtons}
          currentPageNumber={currentPage}
          totalItemsCount={filteredOverrides.length}
          itemsOnPage={itemsOnPage}
          onNavigateToPage={(pageNumber: number, pageSize: number) => {
            setCurrentPage(pageNumber);
            setItemsOnPage(pageSize);
          }}
          sortBy={sortBy}
          sortOrder={sortOrder}
          onSortChanged={(
            nextSortBy: keyof OnCallDutyPolicyUserOverride | null,
            nextSortOrder: SortOrder,
          ) => {
            setSortBy(nextSortBy);
            setSortOrder(nextSortOrder);
            setCurrentPage(1);
          }}
          onRefreshClick={refresh}
        />
      </Card>

      {dialog?.kind === "add" && (
        <ScheduleOverrideFormModal
          onCallDutyPolicyScheduleId={props.onCallDutyPolicyScheduleId}
          scopes={addable.scopes}
          initialTimes={dialog.initialTimes}
          timezone={scheduleTimezone}
          onClose={() => {
            setDialog(null);
          }}
          onSaved={(scope: ScheduleOverrideScope) => {
            // A filter that would hide the one just added goes.
            if (scopeFilter !== getScheduleOverrideScopeKey(scope)) {
              filterBy(SCOPE_FILTER_ALL);
            }

            onSaved();
          }}
          onEditOverride={onEditOverride}
        />
      )}

      {dialog?.kind === "edit" && (
        <UserOverrideFormModal
          key={dialog.target.id}
          overrideToEdit={dialog.target}
          timezone={scheduleTimezone}
          onClose={() => {
            setDialog(null);
          }}
          onSaved={onSaved}
          onEditOverride={onEditOverride}
        />
      )}
    </React.Fragment>
  );
};

export default ScheduleOverridesTable;
