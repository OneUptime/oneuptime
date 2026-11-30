import ProjectUserElement from "../../../Components/User/ProjectUserElement";
import { USER_OVERRIDE_ROTATION_COVERS_TEXT } from "./UserOverrideForm";
import UserOverrideFormModal, {
  UserOverrideEditTarget,
  toUserOverrideEditTarget,
} from "./UserOverrideFormModal";
import {
  ReadUserOverride,
  toReadUserOverride,
} from "./UserOverrideOverlapNotice";
import UserOverrideOverlapsMark, {
  getUserOverrideOverlapsText,
} from "./UserOverrideOverlapsMark";
import { getGlobalUserOverrideLock } from "./GlobalUserOverrideLock";
import {
  UserOverridePolicy,
  fetchSchedulePolicies,
  fetchUserOverrideAddAccess,
  getPoliciesToOffer,
} from "./UserOverridePolicies";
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
import { notifyScheduleUserOverridesChanged } from "../OnCallScheduleLayer/ScheduleOverrides";
import OnCallDutyPolicySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import OnCallDutyPolicyScheduleLayerUser from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import OnCallDutyPolicyUserOverride from "Common/Models/DatabaseModels/OnCallDutyPolicyUserOverride";
import User from "Common/Models/DatabaseModels/User";
import Includes from "Common/Types/BaseDatabase/Includes";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import Select from "Common/Types/BaseDatabase/Select";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import { ErrorFunction, VoidFunction } from "Common/Types/FunctionTypes";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import UserOverrideEdit, {
  USER_OVERRIDE_ENDED_REFUSAL,
} from "Common/Types/OnCallDutyPolicy/UserOverrideEdit";
import UserOverrideOverlap, {
  UserOverrideOverlapNote,
} from "Common/Types/OnCallDutyPolicy/UserOverrideOverlap";
import ActionButtonSchema, {
  RowActionConfirmation,
} from "Common/UI/Components/ActionButton/ActionButtonSchema";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card, { CardButtonSchema } from "Common/UI/Components/Card/Card";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import FieldLabelElement from "Common/UI/Components/Forms/Fields/FieldLabel";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Table from "Common/UI/Components/Table/Table";
import { getTableHeaderButtons } from "Common/UI/Components/Table/TableHeaderControls";
import Columns from "Common/UI/Components/Table/Types/Columns";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import FieldType from "Common/UI/Components/Types/FieldType";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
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
 * SCHEDULE OVERRIDES TAB (issue #11675).
 *
 * Shows every override affecting a schedule — both global overrides ("All
 * policies") and policy-scoped overrides ("This policy") for the on-call
 * policies that escalate to this schedule — in one place on the schedule's
 * own side menu, with scope filtering, clear scope badges, and the ability
 * to add, edit, end early, or delete overrides right from the schedule.
 */

export const SCOPE_FILTER_ALL: string = "__all_affecting__";
export const SCOPE_FILTER_GLOBAL: string = "__all_policies__";

export interface ComponentProps {
  onCallDutyPolicyScheduleId: ObjectID;
  projectId: ObjectID;
}

type ScheduleOverrideDialog =
  | { kind: "add" }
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
  const [creatablePolicies, setCreatablePolicies] = useState<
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
  // Scope picked inside the Add Override modal: "" means All policies (global), else a policyId.
  const [createScopePolicyId, setCreateScopePolicyId] = useState<string>("");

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

  const globalAddLock: string | null = getGlobalUserOverrideLock(
    ModelAction.Create,
  );
  const globalEditLock: string | null = getGlobalUserOverrideLock(
    ModelAction.Update,
  );
  const globalDeleteLock: string | null = getGlobalUserOverrideLock(
    ModelAction.Delete,
  );

  // Team limits for global and policy-scoped overrides.
  const globalUpdateTeamLimit: UserOverrideTeamLimit | null =
    getUserOverrideTeamLimit({
      action: ModelAction.Update,
      isGlobal: true,
    });
  const policyUpdateTeamLimit: UserOverrideTeamLimit | null =
    getUserOverrideTeamLimit({
      action: ModelAction.Update,
      isGlobal: false,
    });
  const globalDeleteTeamLimit: UserOverrideTeamLimit | null =
    getUserOverrideTeamLimit({
      action: ModelAction.Delete,
      isGlobal: true,
    });
  const policyDeleteTeamLimit: UserOverrideTeamLimit | null =
    getUserOverrideTeamLimit({
      action: ModelAction.Delete,
      isGlobal: false,
    });

  const allTeamIds: Array<string> | null = useMemo(() => {
    const ids: Set<string> = new Set<string>([
      ...(globalUpdateTeamLimit?.teamIds || []),
      ...(policyUpdateTeamLimit?.teamIds || []),
      ...(globalDeleteTeamLimit?.teamIds || []),
      ...(policyDeleteTeamLimit?.teamIds || []),
    ]);

    return ids.size > 0 ? Array.from(ids).sort() : null;
  }, [
    globalUpdateTeamLimit,
    policyUpdateTeamLimit,
    globalDeleteTeamLimit,
    policyDeleteTeamLimit,
  ]);

  const teamPeople: UserOverrideTeamPeople = useUserOverrideTeamPeople({
    teamIds: allTeamIds,
    withMembers: true,
  });

  const getTeamLock: (
    item: OnCallDutyPolicyUserOverride,
    action: ModelAction.Update | ModelAction.Delete,
  ) => string | null = (
    item: OnCallDutyPolicyUserOverride,
    action: ModelAction.Update | ModelAction.Delete,
  ): string | null => {
    const isGlobalRow: boolean = !item.onCallDutyPolicyId;
    const limit: UserOverrideTeamLimit | null =
      action === ModelAction.Update
        ? isGlobalRow
          ? globalUpdateTeamLimit
          : policyUpdateTeamLimit
        : isGlobalRow
          ? globalDeleteTeamLimit
          : policyDeleteTeamLimit;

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

      try {
        const [schedule, policies, layerUsersResult, globalOverridesResult] =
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
            ModelAPI.getList<OnCallDutyPolicyUserOverride>({
              modelType: OnCallDutyPolicyUserOverride,
              query: {
                projectId: props.projectId,
                onCallDutyPolicyId: new IsNull(),
              },
              limit: LIMIT_PER_PROJECT,
              skip: 0,
              select: OVERRIDE_TABLE_SELECT,
              sort: {
                startsAt: SortOrder.Descending,
              },
            }),
          ]);

        let policyOverrides: Array<OnCallDutyPolicyUserOverride> = [];
        let offeredPolicies: Array<UserOverridePolicy> = policies;

        if (policies.length > 0) {
          const policyIds: Array<ObjectID> = policies.map(
            (policy: UserOverridePolicy): ObjectID => {
              return new ObjectID(policy.id);
            },
          );

          const [policyOverridesResult, addAccess] = await Promise.all([
            ModelAPI.getList<OnCallDutyPolicyUserOverride>({
              modelType: OnCallDutyPolicyUserOverride,
              query: {
                projectId: props.projectId,
                onCallDutyPolicyId: new Includes(policyIds),
              },
              limit: LIMIT_PER_PROJECT,
              skip: 0,
              select: OVERRIDE_TABLE_SELECT,
              sort: {
                startsAt: SortOrder.Descending,
              },
            }),
            globalAddLock
              ? fetchUserOverrideAddAccess({
                  projectId: props.projectId.toString(),
                  onCallDutyPolicyIds: policies.map(
                    (policy: UserOverridePolicy): string => {
                      return policy.id;
                    },
                  ),
                }).catch(() => {
                  return null;
                })
              : Promise.resolve(null),
          ]);

          policyOverrides = policyOverridesResult.data;

          if (globalAddLock) {
            offeredPolicies = addAccess
              ? getPoliciesToOffer({
                  policies: policies,
                  access: addAccess,
                })
              : [];
          }
        } else if (globalAddLock) {
          offeredPolicies = [];
        }

        if (!isCurrent) {
          return;
        }

        const mergedById: Map<string, OnCallDutyPolicyUserOverride> = new Map<
          string,
          OnCallDutyPolicyUserOverride
        >();

        for (const item of [
          ...globalOverridesResult.data,
          ...policyOverrides,
        ]) {
          const id: string = item._id?.toString() || "";
          if (id && !mergedById.has(id)) {
            mergedById.set(id, item);
          }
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
        setCreatablePolicies(offeredPolicies);
        setScheduleUserIds(userIds);
        setOverrides(Array.from(mergedById.values()));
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
    globalAddLock,
  ]);

  const policyNameById: Map<string, string> = useMemo(() => {
    const map: Map<string, string> = new Map<string, string>();
    for (const policy of attachedPolicies) {
      map.set(policy.id.toLowerCase(), policy.name);
    }
    return map;
  }, [attachedPolicies]);

  // Compute overlap notes among active/upcoming overrides in the same scope.
  const overlapNotes: Map<
    string,
    UserOverrideOverlapNote<ReadUserOverride>
  > = useMemo(() => {
    const now: Date = OneUptimeDate.getCurrentDate();
    const notes: Map<
      string,
      UserOverrideOverlapNote<ReadUserOverride>
    > = new Map<string, UserOverrideOverlapNote<ReadUserOverride>>();

    // Group active/upcoming overrides by scope ("" for global, policyId for policy).
    const byScope: Map<string, Array<ReadUserOverride>> = new Map<
      string,
      Array<ReadUserOverride>
    >();

    for (const item of overrides) {
      if (!item.startsAt || !item.endsAt) {
        continue;
      }

      const endsAt: Date = OneUptimeDate.fromString(item.endsAt);
      if (endsAt.getTime() <= now.getTime()) {
        continue;
      }

      const scopeKey: string = (
        item.onCallDutyPolicyId?.toString() || ""
      ).toLowerCase();

      const list: Array<ReadUserOverride> = byScope.get(scopeKey) || [];
      list.push(toReadUserOverride(item));
      byScope.set(scopeKey, list);
    }

    for (const scopeList of byScope.values()) {
      const scopeNotes: Map<
        string,
        UserOverrideOverlapNote<ReadUserOverride>
      > = UserOverrideOverlap.getOverlapNotes(scopeList, now);

      for (const [id, note] of scopeNotes.entries()) {
        notes.set(id, note);
      }
    }

    return notes;
  }, [overrides]);

  // Filter and sort overrides for display.
  const filteredOverrides: Array<OnCallDutyPolicyUserOverride> = useMemo(() => {
    const filtered: Array<OnCallDutyPolicyUserOverride> = overrides.filter(
      (item: OnCallDutyPolicyUserOverride): boolean => {
        const itemPolicyId: string = item.onCallDutyPolicyId?.toString() || "";

        if (scopeFilter === SCOPE_FILTER_GLOBAL && itemPolicyId) {
          return false;
        }

        if (
          scopeFilter !== SCOPE_FILTER_ALL &&
          scopeFilter !== SCOPE_FILTER_GLOBAL &&
          itemPolicyId.toLowerCase() !== scopeFilter.toLowerCase()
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

  // Scope options available when creating a new override from this schedule.
  const createScopeOptions: Array<DropdownOption> = useMemo(() => {
    const options: Array<DropdownOption> = [];

    if (!globalAddLock) {
      options.push({
        label: translator.translateText("All policies") || "All policies",
        value: "",
        isUserContent: true,
      });
    }

    for (const policy of creatablePolicies) {
      const label: string =
        attachedPolicies.length === 1
          ? translator.translateTemplate("This policy ({{name}})", {
              name: policy.name,
            })
          : translator.translateTemplate("This policy: {{name}}", {
              name: policy.name,
            });

      options.push({
        label: label,
        value: policy.id,
        isUserContent: true,
      });
    }

    return options;
  }, [globalAddLock, creatablePolicies, attachedPolicies.length, translator]);

  const createDisabledReason: string | undefined = useMemo(() => {
    if (!createGate.isAllowed) {
      return createGate.disabledReason;
    }

    if (createScopeOptions.length === 0) {
      return globalAddLock || undefined;
    }

    return undefined;
  }, [createGate, createScopeOptions.length, globalAddLock]);

  const openAddDialog: () => void = (): void => {
    if (createDisabledReason) {
      return;
    }

    // Prefer the currently selected policy filter if permitted, else the single attached policy, else first available option.
    const availableValues: Set<string> = new Set<string>(
      createScopeOptions.map((option: DropdownOption): string => {
        return option.value.toString();
      }),
    );

    if (
      scopeFilter !== SCOPE_FILTER_ALL &&
      scopeFilter !== SCOPE_FILTER_GLOBAL &&
      availableValues.has(scopeFilter)
    ) {
      setCreateScopePolicyId(scopeFilter);
    } else if (scopeFilter === SCOPE_FILTER_GLOBAL && availableValues.has("")) {
      setCreateScopePolicyId("");
    } else if (
      attachedPolicies.length === 1 &&
      availableValues.has(attachedPolicies[0]!.id)
    ) {
      setCreateScopePolicyId(attachedPolicies[0]!.id);
    } else if (createScopeOptions[0]) {
      setCreateScopePolicyId(createScopeOptions[0].value.toString());
    } else {
      setCreateScopePolicyId("");
    }

    setDialog({ kind: "add" });
  };

  const nameOf: (user: User | undefined) => string = (
    user: User | undefined,
  ): string => {
    return user?.name?.toString() || user?.email?.toString() || "";
  };

  const columns: Columns<OnCallDutyPolicyUserOverride> = [
    {
      key: "onCallDutyPolicyId",
      title: "Scope",
      type: FieldType.Element,
      disableSort: true,
      getElement: (item: OnCallDutyPolicyUserOverride): ReactElement => {
        const policyId: string = item.onCallDutyPolicyId?.toString() || "";

        if (!policyId) {
          return (
            <Pill
              text="All policies"
              tone={PillTone.Neutral}
              dataTestId="schedule-override-scope-all"
            />
          );
        }

        const policyName: string =
          item.onCallDutyPolicy?.name?.toString() ||
          policyNameById.get(policyId.toLowerCase()) ||
          "";

        return (
          <div className="flex flex-wrap items-center gap-1.5">
            <Pill
              text="This policy"
              tone={PillTone.Info}
              dataTestId="schedule-override-scope-policy"
            />
            {policyName && (
              <span className="text-xs text-gray-500">{policyName}</span>
            )}
          </div>
        );
      },
    },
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
            className="flex items-center"
          >
            <span className="inline-flex h-8 w-8 flex-shrink-0 items-center justify-center rounded-full bg-gray-100 text-gray-500 ring-1 ring-inset ring-gray-200">
              <Icon icon={IconProp.Refresh} className="h-4 w-4" />
            </span>
            <span className="ml-3">
              {translator.translateText(USER_OVERRIDE_ROTATION_COVERS_TEXT)}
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
        const isGlobalRow: boolean = !item.onCallDutyPolicyId;

        if (isGlobalRow && globalEditLock) {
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
        const isGlobalRow: boolean = !item.onCallDutyPolicyId;
        return (
          (isGlobalRow ? globalEditLock : null) ||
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
        const isGlobalRow: boolean = !item.onCallDutyPolicyId;
        return (
          (isGlobalRow ? globalDeleteLock : null) ||
          getTeamLock(item, ModelAction.Delete) ||
          undefined
        );
      },
      getConfirmation: (): RowActionConfirmation => {
        return {
          title:
            translator.translateText("Delete override?") || "Delete override?",
          description:
            translator.translateText(
              "This removes the override immediately and returns on-call routing to the rotation.",
            ) ||
            "This removes the override immediately and returns on-call routing to the rotation.",
          submitButtonText: translator.translateText("Delete") || "Delete",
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
      disabled: Boolean(createDisabledReason),
      tooltip: createDisabledReason,
      onClick: openAddDialog,
    });
  }

  const selectedCreateScopeOption: DropdownOption | undefined =
    createScopeOptions.find((option: DropdownOption): boolean => {
      return option.value.toString() === createScopePolicyId;
    });

  const addModalScopePicker: ReactElement | undefined =
    dialog?.kind === "add" && createScopeOptions.length > 0 ? (
      <div className="mb-4" data-testid="schedule-override-scope-picker">
        <FieldLabelElement
          title="Scope"
          description={
            attachedPolicies.length > 0
              ? "Choose whether this override applies only to a policy using this schedule or to all policies."
              : "No on-call policies use this schedule yet, so this override applies to all policies."
          }
          required={true}
        />
        <Dropdown
          options={createScopeOptions}
          value={selectedCreateScopeOption}
          onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
            if (value !== null && !Array.isArray(value)) {
              setCreateScopePolicyId(value.toString());
            }
          }}
        />
      </div>
    ) : undefined;

  return (
    <React.Fragment>
      <Card
        title="Overrides"
        description="Temporary cover when someone is away. Shows overrides that affect this schedule across all policies or specific policies that use it."
        buttons={getTableHeaderButtons(cardButtons)}
      >
        {/* Scope filter bar */}
        <div
          className="mb-4 flex flex-wrap items-center justify-between gap-3"
          data-testid="schedule-overrides-filter-bar"
        >
          <div className="flex flex-wrap items-center gap-1.5">
            {attachedPolicies.length > 0 && (
              <button
                type="button"
                data-testid="schedule-overrides-filter-all"
                onClick={() => {
                  setScopeFilter(SCOPE_FILTER_ALL);
                  setCurrentPage(1);
                }}
                className={`rounded-full border px-3 py-1 text-xs font-medium transition-colors ${
                  scopeFilter === SCOPE_FILTER_ALL
                    ? "border-indigo-200 bg-indigo-50 text-indigo-700"
                    : "border-gray-300 bg-white text-gray-700 hover:bg-gray-50"
                }`}
              >
                {translator.translateText("All affecting this schedule")}
              </button>
            )}

            <button
              type="button"
              data-testid="schedule-overrides-filter-global"
              onClick={() => {
                setScopeFilter(SCOPE_FILTER_GLOBAL);
                setCurrentPage(1);
              }}
              className={`rounded-full border px-3 py-1 text-xs font-medium transition-colors ${
                scopeFilter === SCOPE_FILTER_GLOBAL ||
                attachedPolicies.length === 0
                  ? "border-indigo-200 bg-indigo-50 text-indigo-700"
                  : "border-gray-300 bg-white text-gray-700 hover:bg-gray-50"
              }`}
            >
              {translator.translateText("All policies")}
            </button>

            {attachedPolicies.map((policy: UserOverridePolicy) => {
              const isSelected: boolean =
                scopeFilter.toLowerCase() === policy.id.toLowerCase();
              const label: string =
                attachedPolicies.length === 1
                  ? translator.translateTemplate("This policy ({{name}})", {
                      name: policy.name,
                    })
                  : policy.name;

              return (
                <button
                  key={policy.id}
                  type="button"
                  data-testid={`schedule-overrides-filter-policy-${policy.id}`}
                  onClick={() => {
                    setScopeFilter(policy.id);
                    setCurrentPage(1);
                  }}
                  className={`rounded-full border px-3 py-1 text-xs font-medium transition-colors ${
                    isSelected
                      ? "border-indigo-200 bg-indigo-50 text-indigo-700"
                      : "border-gray-300 bg-white text-gray-700 hover:bg-gray-50"
                  }`}
                >
                  {label}
                </button>
              );
            })}
          </div>

          {scheduleUserIds.size > 0 && (
            <div className="flex items-center gap-2">
              <Toggle
                value={onlyScheduleUsers}
                title="Only people on this schedule"
                onChange={(checked: boolean) => {
                  setOnlyScheduleUsers(checked);
                  setCurrentPage(1);
                }}
                dataTestId="schedule-overrides-only-schedule-users"
              />
            </div>
          )}
        </div>

        <Table<OnCallDutyPolicyUserOverride>
          id="schedule-overrides-table"
          data={paginatedOverrides}
          columns={columns}
          isLoading={isLoading}
          error={error}
          singularLabel="Override"
          pluralLabel="Overrides"
          noItemsMessage="No overrides yet."
          noItemsAction={
            createGate.isAllowed && !createDisabledReason ? (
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

      {dialog && (
        <UserOverrideFormModal
          key={
            dialog.kind === "edit"
              ? `edit-${dialog.target.id}`
              : `add-${createScopePolicyId || "global"}`
          }
          overrideToEdit={dialog.kind === "edit" ? dialog.target : undefined}
          onCallDutyPolicyId={
            dialog.kind === "add" && createScopePolicyId
              ? new ObjectID(createScopePolicyId)
              : undefined
          }
          timezone={scheduleTimezone}
          beforeFormElement={addModalScopePicker}
          onClose={() => {
            setDialog(null);
          }}
          onSaved={() => {
            setDialog(null);
            notifyScheduleUserOverridesChanged();
            refresh();
          }}
          onEditOverride={(target: UserOverrideEditTarget) => {
            setDialog({ kind: "edit", target: target });
          }}
        />
      )}
    </React.Fragment>
  );
};

export default ScheduleOverridesTable;
