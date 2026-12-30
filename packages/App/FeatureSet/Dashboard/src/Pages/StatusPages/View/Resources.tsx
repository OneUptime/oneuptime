import AxisValuesInput from "../../../Components/StatusPage/AxisValuesInput";
import CardListSkeleton from "Common/UI/Components/Skeleton/CardListSkeleton";
import TableSkeleton from "Common/UI/Components/Skeleton/TableSkeleton";
import ImportGroupsFromCsvModal from "../../../Components/StatusPage/ImportGroupsFromCsvModal";
import StatusPageResourcePanel from "../../../Components/StatusPage/StatusPageResourcePanel";
import {
  STATUS_PAGE_GROUP_NAME_PLACEHOLDER,
  STATUS_PAGE_GROUP_STATUS_AGGREGATION_OPTIONS,
  STATUS_PAGE_GROUP_VIEW_MODE_OPTIONS,
  getStatusPageGroupLayoutSection,
  isThresholdStatusAggregation,
} from "../../../Components/StatusPage/StatusPageGroupFormSections";
import PageComponentProps from "../../PageComponentProps";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import BadDataException from "Common/Types/Exception/BadDataException";
import { PromiseVoidFunction, VoidFunction } from "Common/Types/FunctionTypes";
import IconProp from "Common/Types/Icon/IconProp";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import StatusPageGroupStatusAggregation, {
  DEFAULT_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT,
  MAX_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT,
  MIN_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT,
} from "Common/Types/StatusPage/StatusPageGroupStatusAggregation";
import StatusPageGroupViewMode from "Common/Types/StatusPage/StatusPageGroupViewMode";
import UptimePrecision from "Common/Types/StatusPage/UptimePrecision";
import {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card, { CardButtonSchema } from "Common/UI/Components/Card/Card";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { FormType, ModelField } from "Common/UI/Components/Forms/ModelForm";
import {
  CustomElementProps,
  FormFieldCollapsibleSection,
} from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import Icon from "Common/UI/Components/Icon/Icon";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import RecordIdModal from "Common/UI/Components/ObjectID/RecordIdModal";
import { BILLING_ENABLED } from "Common/UI/Config";
import { getApiReferencePagePath } from "Common/Utils/ApiReferencePage";
import ModelFormModal from "Common/UI/Components/ModelFormModal/ModelFormModal";
import MoreMenu from "Common/UI/Components/MoreMenu/MoreMenu";
import MoreMenuItem from "Common/UI/Components/MoreMenu/MoreMenuItem";
import ResourceGroupNavigator from "Common/UI/Components/StatusPage/ResourceGroupNavigator";
import API from "Common/UI/Utils/API/API";
import DropdownUtil from "Common/UI/Utils/Dropdown";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import StatusPageGroup from "Common/Models/DatabaseModels/StatusPageGroup";
import StatusPageResource from "Common/Models/DatabaseModels/StatusPageResource";
import StatusPageGroupHierarchyViewUtil from "Common/Utils/StatusPage/GroupHierarchyView";
import StatusPageGroupTreeUtil, {
  StatusPageGroupTreeIndex,
} from "Common/Utils/StatusPage/GroupTree";
import StatusPageResourceExplorerUtil, {
  StatusPageResourceBreadcrumbStep,
  StatusPageResourceCountIndex,
  StatusPageResourceNavigatorResult,
  StatusPageResourceSelection,
  StatusPageResourceSelectionType,
} from "Common/Utils/StatusPage/ResourceExplorer";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useState,
} from "react";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import { getReaderNumberLocale } from "Common/Types/DateLanguage";

/*
 * One level of children is open on arrival - enough to show that the hierarchy
 * nests, without unfolding a thousand-group status page into a wall of names.
 */
const AUTO_EXPAND_DEPTH: number = 1;

enum GroupFormMode {
  Create = "Create",
  Edit = "Edit",
}

/*
 * Status Page > Resources: one screen for everything a status page shows.
 *
 * Two things used to be two pages. "Groups" drew the hierarchy and was where a
 * section was created, renamed, nested, reordered and deleted; "Resources" drew
 * the monitors inside a group and was where they were added and ordered. They
 * are halves of one job - build a section, then fill it - and splitting them
 * across two links made building a status page a loop of navigating between
 * them, with a "Manage Groups" button in the middle of it whose only purpose
 * was to leave.
 *
 * So there is one screen. The hierarchy is on the left, as somewhere to go and
 * as the thing being built: a row selects a group, its chevron opens the sub
 * groups, and the cluster that appears on it acts on the group. One group's
 * contents are on the right, as a list you can drag into order, under a header
 * that names the group and carries everything that acts on it.
 *
 * The property the explorer was built for survives, and now covers both jobs:
 * exactly one group's resources are loaded at a time. Opening the page costs
 * two requests whatever the hierarchy size - the groups, and one pass over the
 * resources for the counts the navigator shows - plus one for whichever group
 * is selected. Nothing about a fifteen hundred group status page can make that
 * number grow (issue #3042).
 */
const StatusPageResources: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);
  const projectId: ObjectID = new ObjectID(props.currentProject?._id || "");

  const [groups, setGroups] = useState<Array<StatusPageGroup>>([]);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  const [countIndex, setCountIndex] = useState<StatusPageResourceCountIndex>(
    StatusPageResourceExplorerUtil.getEmptyResourceCountIndex(),
  );
  const [hasCountIndexLoaded, setHasCountIndexLoaded] =
    useState<boolean>(false);

  const [selection, setSelection] = useState<StatusPageResourceSelection>({
    type: StatusPageResourceSelectionType.Ungrouped,
    statusPageGroupId: null,
  });
  const [hasChosenInitialSelection, setHasChosenInitialSelection] =
    useState<boolean>(false);

  const [expandedGroupIds, setExpandedGroupIds] = useState<Set<string>>(
    new Set<string>(),
  );
  const [hasAppliedDefaultExpansion, setHasAppliedDefaultExpansion] =
    useState<boolean>(false);

  const [searchText, setSearchText] = useState<string>("");
  const [navigatorRowLimit, setNavigatorRowLimit] = useState<number>(
    StatusPageResourceExplorerUtil.MaxNavigatorRows,
  );

  /*
   * Below lg the navigator and the pane cannot sit beside each other, so only
   * one of them is on screen and selecting a group moves between them.
   */
  const [isPaneOpenOnMobile, setIsPaneOpenOnMobile] = useState<boolean>(false);

  /*
   * Which picker Add Monitor opens on, on projects with monitor groups -
   * the Add form's choice only: an Edit form opens on what its resource
   * shows (issue #6540).
   */
  const [addMonitorGroup, setAddMonitorGroup] = useState<boolean>(false);

  /* Managing the hierarchy itself, which used to be a page of its own. */
  const [groupFormMode, setGroupFormMode] = useState<GroupFormMode | null>(
    null,
  );
  const [groupIdToEdit, setGroupIdToEdit] = useState<ObjectID | null>(null);
  const [parentGroupIdForCreate, setParentGroupIdForCreate] = useState<
    string | null
  >(null);

  const [groupToDelete, setGroupToDelete] = useState<StatusPageGroup | null>(
    null,
  );
  const [isDeletingGroup, setIsDeletingGroup] = useState<boolean>(false);
  const [deleteGroupError, setDeleteGroupError] = useState<string>("");

  const [groupToShowIdFor, setGroupToShowIdFor] =
    useState<StatusPageGroup | null>(null);

  const [isImportModalOpen, setIsImportModalOpen] = useState<boolean>(false);

  /* The group whose reorder is in flight. See moveGroup. */
  const [busyGroupId, setBusyGroupId] = useState<string | null>(null);
  const [groupActionError, setGroupActionError] = useState<string>("");

  const resourceModel: StatusPageResource = new StatusPageResource();
  const groupModel: StatusPageGroup = new StatusPageGroup();

  /*
   * The list and the tree are hand rolled, so the permission checks ModelTable
   * used to make on the page's behalf have to be made here - and separately for
   * the two models, because a viewer may well be allowed to add a monitor to a
   * status page without being allowed to restructure it. Each is the model's
   * own gate (PermissionGate.check), read the way the server reads it.
   */
  const canDo: (
    model: StatusPageResource | StatusPageGroup,
    action: ModelAction,
  ) => boolean = (
    model: StatusPageResource | StatusPageGroup,
    action: ModelAction,
  ): boolean => {
    return PermissionGate.check(model, action).isAllowed;
  };

  const canCreate: boolean = canDo(resourceModel, ModelAction.Create);
  const canEdit: boolean = canDo(resourceModel, ModelAction.Update);
  const canDelete: boolean = canDo(resourceModel, ModelAction.Delete);

  const canCreateGroup: boolean = canDo(groupModel, ModelAction.Create);
  const canEditGroup: boolean = canDo(groupModel, ModelAction.Update);
  const canDeleteGroup: boolean = canDo(groupModel, ModelAction.Delete);

  type FetchGroupsFunction = () => Promise<Array<StatusPageGroup>>;

  /*
   * Resolves with the hierarchy it read, not just with void. Anything that has
   * to act on the group list immediately after a write - revealing a group that
   * did not exist a moment ago, for instance - cannot use the `groups` state:
   * the callback doing it was created in an earlier render and closes over the
   * list from before the write.
   */
  const fetchGroups: FetchGroupsFunction = async (): Promise<
    Array<StatusPageGroup>
  > => {
    setError("");
    setGroupActionError("");
    setIsLoading(true);

    try {
      const listResult: ListResult<StatusPageGroup> =
        await ModelAPI.getList<StatusPageGroup>({
          modelType: StatusPageGroup,
          query: {
            statusPageId: modelId,
            projectId: projectId,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            name: true,
            description: true,
            order: true,
            parentStatusPageGroupId: true,
            isExpandedByDefault: true,
            showUptimePercent: true,
            viewMode: true,
            rowAxisLabel: true,
            columnAxisLabel: true,
            rowAxisValues: true,
            columnAxisValues: true,
            statusAggregation: true,
            offlineThresholdPercent: true,
          },
          sort: {
            order: SortOrder.Ascending,
          },
          requestOptions: {},
        });

      setGroups(listResult.data);
      setIsLoading(false);

      return listResult.data;
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsLoading(false);

    return [];
  };

  /*
   * One request that reads every resource's group id and nothing else, so the
   * navigator can say how many resources sit in a group without opening it. A
   * count request per group would be the same stampede in a cheaper disguise,
   * and the server has no group-by endpoint to ask instead.
   *
   * It fails quietly: the counts are decoration, and losing them must not take
   * the page with it.
   */
  const fetchResourceCounts: PromiseVoidFunction = async (): Promise<void> => {
    try {
      const listResult: ListResult<StatusPageResource> =
        await ModelAPI.getList<StatusPageResource>({
          modelType: StatusPageResource,
          query: {
            statusPageId: modelId,
            projectId: projectId,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            statusPageGroupId: true,
          },
          sort: {},
          requestOptions: {},
        });

      setCountIndex(
        StatusPageResourceExplorerUtil.buildResourceCountIndex({
          statusPageResources: listResult.data,
          totalCount: listResult.count,
        }),
      );
    } catch {
      /* The explorer still works; it just works without the count badges. */
      setCountIndex(
        StatusPageResourceExplorerUtil.getEmptyResourceCountIndex(),
      );
    }

    setHasCountIndexLoaded(true);
  };

  const reloadGroups: VoidFunction = (): void => {
    fetchGroups().catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
      setIsLoading(false);
    });
  };

  useEffect(() => {
    reloadGroups();

    fetchResourceCounts().catch(() => {
      setCountIndex(
        StatusPageResourceExplorerUtil.getEmptyResourceCountIndex(),
      );
      setHasCountIndexLoaded(true);
    });
  }, []);

  const groupIndex: StatusPageGroupTreeIndex =
    useMemo((): StatusPageGroupTreeIndex => {
      return StatusPageGroupTreeUtil.buildIndex({ statusPageGroups: groups });
    }, [groups]);

  /*
   * Keyed on "have we done this yet" rather than on the group list, so the
   * default expansion is applied to the first page of data that arrives and
   * never again - a refetch must not re-collapse the branch the operator was
   * working in.
   */
  useEffect(() => {
    if (hasAppliedDefaultExpansion || groups.length === 0) {
      return;
    }

    setExpandedGroupIds(
      StatusPageGroupHierarchyViewUtil.getDefaultExpandedGroupIds({
        statusPageGroups: groups,
        maxAutoExpandDepth: AUTO_EXPAND_DEPTH,
      }),
    );
    setHasAppliedDefaultExpansion(true);
  }, [groups, hasAppliedDefaultExpansion]);

  /*
   * The pane has to open on something, and which something depends on numbers
   * that arrive after the first render - so it is chosen once, when both the
   * groups and the counts are in.
   *
   * Nothing below waits on anything else, but the pane waits on this: mounting
   * it on a placeholder selection and then moving it would read one group's
   * resources only to throw them away and read another's.
   */
  useEffect(() => {
    if (hasChosenInitialSelection || isLoading || !hasCountIndexLoaded) {
      return;
    }

    setSelection(
      StatusPageResourceExplorerUtil.getInitialSelection({
        statusPageGroups: groups,
        countIndex: countIndex,
      }),
    );
    setHasChosenInitialSelection(true);
  }, [isLoading, hasCountIndexLoaded, hasChosenInitialSelection]);

  const navigatorResult: StatusPageResourceNavigatorResult =
    useMemo((): StatusPageResourceNavigatorResult => {
      return StatusPageResourceExplorerUtil.getNavigatorRows({
        statusPageGroups: groups,
        countIndex: countIndex,
        expandedGroupIds: expandedGroupIds,
        searchText: searchText,
        maxRows: navigatorRowLimit,
        index: groupIndex,
      });
    }, [
      groups,
      countIndex,
      expandedGroupIds,
      searchText,
      navigatorRowLimit,
      groupIndex,
    ]);

  const selectedGroup: StatusPageGroup | undefined = useMemo(():
    | StatusPageGroup
    | undefined => {
    if (selection.type !== StatusPageResourceSelectionType.Group) {
      return undefined;
    }

    return groups.find((group: StatusPageGroup): boolean => {
      return group._id?.toString() === selection.statusPageGroupId;
    });
  }, [groups, selection]);

  const selectedGroupSubGroups: Array<StatusPageGroup> =
    useMemo((): Array<StatusPageGroup> => {
      if (!selection.statusPageGroupId) {
        return [];
      }

      return StatusPageGroupTreeUtil.getChildGroups({
        statusPageGroupId: selection.statusPageGroupId,
        statusPageGroups: groups,
        index: groupIndex,
      });
    }, [selection.statusPageGroupId, groups, groupIndex]);

  const breadcrumbSteps: Array<StatusPageResourceBreadcrumbStep> =
    useMemo((): Array<StatusPageResourceBreadcrumbStep> => {
      if (!selectedGroup) {
        return [];
      }

      return StatusPageResourceExplorerUtil.getBreadcrumbSteps({
        statusPageGroup: selectedGroup,
        statusPageGroups: groups,
        index: groupIndex,
      });
    }, [selectedGroup, groups, groupIndex]);

  type SelectFunction = (nextSelection: StatusPageResourceSelection) => void;

  const select: SelectFunction = (
    nextSelection: StatusPageResourceSelection,
  ): void => {
    setSelection(nextSelection);
    setHasChosenInitialSelection(true);
    setIsPaneOpenOnMobile(true);

    /*
     * A group reached from a breadcrumb, or created inside a collapsed branch,
     * has to be somewhere the navigator can show it - otherwise the pane and
     * the tree beside it disagree about where the operator is.
     */
    setExpandedGroupIds((current: Set<string>) => {
      const toReveal: Set<string> =
        StatusPageResourceExplorerUtil.getGroupIdsToReveal({
          statusPageGroups: groups,
          statusPageGroupId: nextSelection.statusPageGroupId,
          index: groupIndex,
        });

      if (toReveal.size === 0) {
        return current;
      }

      return new Set<string>([...current, ...toReveal]);
    });
  };

  type SelectGroupFunction = (statusPageGroupId: string) => void;

  const selectGroup: SelectGroupFunction = (
    statusPageGroupId: string,
  ): void => {
    select({
      type: StatusPageResourceSelectionType.Group,
      statusPageGroupId: statusPageGroupId,
    });
  };

  type ToggleGroupFunction = (statusPageGroupId: string) => void;

  const toggleGroup: ToggleGroupFunction = (
    statusPageGroupId: string,
  ): void => {
    setExpandedGroupIds((current: Set<string>) => {
      const next: Set<string> = new Set<string>(current);

      if (next.has(statusPageGroupId)) {
        next.delete(statusPageGroupId);
      } else {
        next.add(statusPageGroupId);
      }

      return next;
    });
  };

  type OnResourceCountLoadedFunction = (
    statusPageGroupId: string | null,
    count: number,
  ) => void;

  /*
   * The selected group reporting its own size, which is the only number that
   * can have changed while it was on screen.
   *
   * The alternative - re-reading every resource on the status page after every
   * create, delete and bulk add - is a megabyte or so of JSON per edit on a
   * page with ten thousand resources, and it races with itself if two edits
   * land close together.
   */
  const onResourceCountLoaded: OnResourceCountLoadedFunction = (
    statusPageGroupId: string | null,
    count: number,
  ): void => {
    setCountIndex((current: StatusPageResourceCountIndex) => {
      return StatusPageResourceExplorerUtil.withGroupResourceCount({
        countIndex: current,
        statusPageGroupId: statusPageGroupId,
        count: count,
      });
    });
  };

  /* ------------------------------------------------------------------ */
  /* Writing to the hierarchy                                            */
  /* ------------------------------------------------------------------ */

  type OpenCreateGroupFunction = (
    parentStatusPageGroupId: string | null,
  ) => void;

  const openCreateGroup: OpenCreateGroupFunction = (
    parentStatusPageGroupId: string | null,
  ): void => {
    setGroupActionError("");
    setParentGroupIdForCreate(parentStatusPageGroupId);
    setGroupIdToEdit(null);
    setGroupFormMode(GroupFormMode.Create);
  };

  type OpenEditGroupFunction = (statusPageGroup: StatusPageGroup) => void;

  const openEditGroup: OpenEditGroupFunction = (
    statusPageGroup: StatusPageGroup,
  ): void => {
    setGroupActionError("");
    setParentGroupIdForCreate(null);
    setGroupIdToEdit(new ObjectID(statusPageGroup._id?.toString() || ""));
    setGroupFormMode(GroupFormMode.Edit);
  };

  const closeGroupForm: VoidFunction = (): void => {
    setGroupFormMode(null);
    setGroupIdToEdit(null);
    setParentGroupIdForCreate(null);
  };

  type MoveGroupFunction = (
    statusPageGroup: StatusPageGroup,
    direction: "up" | "down",
  ) => Promise<void>;

  /*
   * Reordering moves this group to the neighbouring sibling's place, and
   * StatusPageGroupService steps everything between the two aside, in one
   * transaction (ModelAPI.moveInList). Writing the group's `order` would
   * place it alone, beside the sibling rather than past it.
   */
  const moveGroup: MoveGroupFunction = async (
    statusPageGroup: StatusPageGroup,
    direction: "up" | "down",
  ): Promise<void> => {
    const statusPageGroupId: string = statusPageGroup._id?.toString() || "";

    const placeOfId: string | null =
      StatusPageGroupHierarchyViewUtil.getReorderTargetId({
        statusPageGroups: groups,
        statusPageGroupId: statusPageGroupId,
        direction: direction,
        index: groupIndex,
      });

    if (placeOfId === null) {
      return;
    }

    setBusyGroupId(statusPageGroupId);
    setGroupActionError("");

    try {
      await ModelAPI.moveInList<StatusPageGroup>({
        modelType: StatusPageGroup,
        id: new ObjectID(statusPageGroupId),
        placeOfId: new ObjectID(placeOfId),
      });

      await fetchGroups();
    } catch (err) {
      setGroupActionError(API.getFriendlyMessage(err));
    }

    setBusyGroupId(null);
  };

  type RunMoveGroupFunction = (
    statusPageGroup: StatusPageGroup,
    direction: "up" | "down",
  ) => void;

  const runMoveGroup: RunMoveGroupFunction = (
    statusPageGroup: StatusPageGroup,
    direction: "up" | "down",
  ): void => {
    moveGroup(statusPageGroup, direction).catch((err: Error) => {
      setGroupActionError(API.getFriendlyMessage(err));
      setBusyGroupId(null);
    });
  };

  /*
   * Whether the selected group has a real sibling to swap places with, in
   * either direction. Asked of the hierarchy rather than of the rows on screen:
   * `order` is a property of the hierarchy, not of whatever the operator has
   * typed into the search box, so a move must always mean the same thing.
   */
  const canMoveSelectedGroup: { up: boolean; down: boolean } = useMemo((): {
    up: boolean;
    down: boolean;
  } => {
    if (!selection.statusPageGroupId) {
      return { up: false, down: false };
    }

    type CanMoveFunction = (direction: "up" | "down") => boolean;

    const canMove: CanMoveFunction = (direction: "up" | "down"): boolean => {
      return (
        StatusPageGroupHierarchyViewUtil.getReorderTargetId({
          statusPageGroups: groups,
          statusPageGroupId: selection.statusPageGroupId || "",
          direction: direction,
          index: groupIndex,
        }) !== null
      );
    };

    return { up: canMove("up"), down: canMove("down") };
  }, [selection.statusPageGroupId, groups, groupIndex]);

  const deleteGroup: PromiseVoidFunction = async (): Promise<void> => {
    if (!groupToDelete || !groupToDelete.id) {
      return;
    }

    setIsDeletingGroup(true);
    setDeleteGroupError("");

    /*
     * Worked out before the write, while the group is still in the hierarchy:
     * the cascade takes its sub groups with it, and a pane still pointed at one
     * of them would sit there fetching a group that no longer exists.
     */
    const removedGroupIds: Set<string> = new Set<string>([
      groupToDelete._id?.toString() || "",
      ...StatusPageGroupTreeUtil.getDescendantGroups({
        statusPageGroup: groupToDelete,
        statusPageGroups: groups,
        index: groupIndex,
      }).map((group: StatusPageGroup) => {
        return group._id?.toString() || "";
      }),
    ]);

    try {
      await ModelAPI.deleteItem<StatusPageGroup>({
        modelType: StatusPageGroup,
        id: groupToDelete.id,
      });

      setGroupToDelete(null);

      if (
        selection.statusPageGroupId &&
        removedGroupIds.has(selection.statusPageGroupId)
      ) {
        setSelection({
          type: StatusPageResourceSelectionType.Ungrouped,
          statusPageGroupId: null,
        });
      }

      /*
       * The counts are re-read rather than adjusted: deleting a group deletes
       * the resources in it and in every group under it, and the page has no
       * way of knowing how many that was.
       */
      await fetchGroups();
      await fetchResourceCounts();
    } catch (err) {
      setDeleteGroupError(API.getFriendlyMessage(err));
    }

    setIsDeletingGroup(false);
  };

  /*
   * The parent picker only offers groups the API would actually accept: not the
   * group itself, not one of its own sub groups, and not a group so deep that
   * the subtree being moved would not fit under it. StatusPageGroupService
   * still enforces all three - it is the only thing that sees the tree at write
   * time - so this is about not offering a choice that is already known to fail.
   */
  const getParentGroupOptions: () => Array<DropdownOption> =
    (): Array<DropdownOption> => {
      return StatusPageGroupHierarchyViewUtil.getParentGroupCandidates({
        statusPageGroups: groups,
        statusPageGroupId: groupIdToEdit?.toString(),
        index: groupIndex,
      }).map((group: StatusPageGroup) => {
        return {
          value: group._id?.toString() || "",
          /*
           * Two groups can easily be called "Region 1000" at different levels,
           * so an option is only unambiguous with its whole path on it.
           */
          label: StatusPageGroupHierarchyViewUtil.getGroupPathLabel({
            statusPageGroup: group,
            statusPageGroups: groups,
            index: groupIndex,
          }),
        };
      });
    };

  type GetDeleteDescriptionFunction = () => string;

  const getDeleteDescription: GetDeleteDescriptionFunction = (): string => {
    if (!groupToDelete) {
      return "";
    }

    const descendantCount: number = StatusPageGroupTreeUtil.getDescendantGroups(
      {
        statusPageGroup: groupToDelete,
        statusPageGroups: groups,
        index: groupIndex,
      },
    ).length;

    const subGroupSentence: string =
      descendantCount > 0
        ? ` This also deletes the ${descendantCount} group${
            descendantCount === 1 ? "" : "s"
          } nested inside it.`
        : "";

    return `Are you sure you want to delete "${
      groupToDelete.name || "this group"
    }"?${subGroupSentence} The resources in ${
      descendantCount > 0 ? "these groups" : "this group"
    } and any monitor rules that add monitors to ${
      descendantCount > 0 ? "them" : "it"
    } are deleted with ${descendantCount > 0 ? "them" : "it"}. This cannot be undone.`;
  };

  /* ------------------------------------------------------------------ */
  /* The group form, which is the whole surface of a status page group.  */
  /* ------------------------------------------------------------------ */

  /*
   * One page: the group's name and where it sits are what a group is made
   * with. How its monitors are laid out (a list, unless it is a grid) and
   * everything else it has a default for are folded - Layout opening by
   * itself on a grid group, whose axes it holds (StatusPageGroupFormSections).
   */
  const getGroupFormFields: () => Array<
    ModelField<StatusPageGroup>
  > = (): Array<ModelField<StatusPageGroup>> => {
    const layoutSection: FormFieldCollapsibleSection<StatusPageGroup> =
      getStatusPageGroupLayoutSection();

    const advancedSection: FormFieldCollapsibleSection<StatusPageGroup> =
      getAdvancedFormSection<StatusPageGroup>();

    return [
      {
        field: {
          name: true,
        },
        title: "Group Name",
        fieldType: FormFieldSchemaType.Text,
        required: true,
        placeholder: STATUS_PAGE_GROUP_NAME_PLACEHOLDER,
        // The title says it; "Name of the Group" says nothing more.
        hideColumnDescription: true,
      },
      {
        field: {
          parentStatusPageGroup: true,
        },
        title: "Parent Group",
        description:
          "Nest this group inside another, such as Region › Market. Each level shows the status of everything beneath it.",
        fieldType: FormFieldSchemaType.Dropdown,
        dropdownOptions: getParentGroupOptions(),
        required: false,
        placeholder: "No parent group (top level)",
      },
      {
        field: {
          viewMode: true,
        },
        title: "View Mode",
        /*
         * Two plain answers, each with one line saying what it draws, where
         * a dropdown under a description of both used to be.
         */
        hideColumnDescription: true,
        fieldType: FormFieldSchemaType.RadioButton,
        radioButtonOptions: STATUS_PAGE_GROUP_VIEW_MODE_OPTIONS,
        required: false,
        // One of the two is always picked: there is nothing to leave out.
        hideOptionalLabel: true,
        defaultValue: StatusPageGroupViewMode.List,
        collapsibleSection: layoutSection,
      },
      {
        field: {
          rowAxisLabel: true,
        },
        title: "Row Axis Label",
        description:
          "Heading shown on the row axis (e.g. 'Service', 'Tenant'). Use any dimension that makes sense for your status page.",
        fieldType: FormFieldSchemaType.Text,
        required: false,
        placeholder: "Service",
        showIf: (item: FormValues<StatusPageGroup>): boolean => {
          return item.viewMode === StatusPageGroupViewMode.Grid;
        },
        collapsibleSection: layoutSection,
      },
      {
        field: {
          rowAxisValues: true,
        },
        title: "Row Axis Values",
        description:
          "One label per row, in the order you want them displayed. Each resource in this group is then assigned to one of these rows.",
        fieldType: FormFieldSchemaType.CustomComponent,
        required: false,
        showIf: (item: FormValues<StatusPageGroup>): boolean => {
          return item.viewMode === StatusPageGroupViewMode.Grid;
        },
        collapsibleSection: layoutSection,
        getCustomElement: (
          _values: FormValues<StatusPageGroup>,
          fieldProps: CustomElementProps,
        ): ReactElement => {
          return (
            <AxisValuesInput
              initialValue={fieldProps.initialValue}
              onChange={fieldProps.onChange}
              onBlur={fieldProps.onBlur}
              placeholder="e.g. Auth"
              addButtonLabel="Add Row"
              error={fieldProps.error}
            />
          );
        },
      },
      {
        field: {
          columnAxisLabel: true,
        },
        title: "Column Axis Label",
        description:
          "Heading shown on the column axis (e.g. 'Region', 'Environment'). Use any dimension that makes sense for your status page.",
        fieldType: FormFieldSchemaType.Text,
        required: false,
        placeholder: "Region",
        showIf: (item: FormValues<StatusPageGroup>): boolean => {
          return item.viewMode === StatusPageGroupViewMode.Grid;
        },
        collapsibleSection: layoutSection,
      },
      {
        field: {
          columnAxisValues: true,
        },
        title: "Column Axis Values",
        description:
          "One label per column, in the order you want them displayed. Each resource in this group is then assigned to one of these columns.",
        fieldType: FormFieldSchemaType.CustomComponent,
        required: false,
        showIf: (item: FormValues<StatusPageGroup>): boolean => {
          return item.viewMode === StatusPageGroupViewMode.Grid;
        },
        collapsibleSection: layoutSection,
        getCustomElement: (
          _values: FormValues<StatusPageGroup>,
          fieldProps: CustomElementProps,
        ): ReactElement => {
          return (
            <AxisValuesInput
              initialValue={fieldProps.initialValue}
              onChange={fieldProps.onChange}
              onBlur={fieldProps.onBlur}
              placeholder="e.g. US-East"
              addButtonLabel="Add Column"
              error={fieldProps.error}
            />
          );
        },
      },
      {
        field: {
          description: true,
        },
        title: "Group Description",
        fieldType: FormFieldSchemaType.Markdown,
        required: false,
        description: "Describe the status page group here.",
        collapsibleSection: advancedSection,
      },
      {
        field: {
          isExpandedByDefault: true,
        },
        title: "Expand on Status Page by Default",
        fieldType: FormFieldSchemaType.Toggle,
        required: false,
        /*
         * The column's own default, written down so Edit knows it too: a
         * group left expanded is at its default, and the folded Advanced
         * section says "Configured" only for one published collapsed.
         */
        defaultValue: true,
        collapsibleSection: advancedSection,
      },
      {
        field: {
          showCurrentStatus: true,
        },
        title: "Show Current Group Status",
        fieldType: FormFieldSchemaType.Toggle,
        required: false,
        defaultValue: true,
        description: "Shows the group's status beside its name.",
        collapsibleSection: advancedSection,
      },
      {
        field: {
          statusAggregation: true,
        },
        title: "Status Aggregation",
        hideColumnDescription: true,
        fieldType: FormFieldSchemaType.RadioButton,
        radioButtonOptions: STATUS_PAGE_GROUP_STATUS_AGGREGATION_OPTIONS,
        required: false,
        // One of the four is always picked: there is nothing to leave out.
        hideOptionalLabel: true,
        defaultValue: StatusPageGroupStatusAggregation.WorstStatus,
        collapsibleSection: advancedSection,
      },
      {
        field: {
          offlineThresholdPercent: true,
        },
        title: "Offline Threshold (%)",
        description:
          "Percentage of monitored items (1 to 100) that must be offline to mark this group Offline.",
        fieldType: FormFieldSchemaType.Number,
        placeholder: "50",
        defaultValue: DEFAULT_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT,
        required: true,
        validation: {
          minValue: MIN_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT,
          maxValue: MAX_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT,
        },
        showIf: (item: FormValues<StatusPageGroup>): boolean => {
          return isThresholdStatusAggregation(item.statusAggregation);
        },
        customValidation: (
          values: FormValues<StatusPageGroup>,
        ): string | null => {
          if (!isThresholdStatusAggregation(values.statusAggregation)) {
            return null;
          }

          const rawValue: unknown = values.offlineThresholdPercent;
          const parsed: number =
            typeof rawValue === "number" ? rawValue : Number(rawValue);

          if (
            !Number.isFinite(parsed) ||
            !Number.isInteger(parsed) ||
            parsed < MIN_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT ||
            parsed > MAX_STATUS_PAGE_GROUP_OFFLINE_THRESHOLD_PERCENT
          ) {
            return (
              translator.translateText(
                "Enter a whole number between 1 and 100.",
              ) || "Enter a whole number between 1 and 100."
            );
          }

          return null;
        },
        collapsibleSection: advancedSection,
      },
      {
        field: {
          showUptimePercent: true,
        },
        title: "Show Uptime %",
        fieldType: FormFieldSchemaType.Toggle,
        required: false,
        defaultValue: false,
        description:
          "Shows the group's uptime beside it, over the days set under Uptime History on Settings.",
        collapsibleSection: advancedSection,
      },
      {
        field: {
          uptimePercentPrecision: true,
        },
        fieldType: FormFieldSchemaType.Dropdown,
        dropdownOptions:
          DropdownUtil.getDropdownOptionsFromEnum(UptimePrecision),
        showIf: (item: FormValues<StatusPageGroup>): boolean => {
          return Boolean(item.showUptimePercent);
        },
        title: "Select Uptime Precision",
        defaultValue: UptimePrecision.ONE_DECIMAL,
        required: true,
        collapsibleSection: advancedSection,
      },
    ];
  };

  /* ------------------------------------------------------------------ */
  /* Rendering                                                           */
  /* ------------------------------------------------------------------ */

  type GetPanelFunction = (onBack?: VoidFunction | undefined) => ReactElement;

  const getPanel: GetPanelFunction = (
    onBack?: VoidFunction | undefined,
  ): ReactElement => {
    /*
     * The navigator is drawn as soon as the groups arrive; the pane waits until
     * the selection is settled. Mounting it on the placeholder selection and
     * then moving it would read one group's resources only to throw them away
     * and read another's - which is the exact cost this page exists to avoid.
     */
    if (!hasChosenInitialSelection) {
      return <TableSkeleton />;
    }

    const selectionKey: string =
      selection.type === StatusPageResourceSelectionType.Ungrouped
        ? "ungrouped"
        : selection.statusPageGroupId || "";

    return (
      <StatusPageResourcePanel
        /*
         * Remounted per selection on purpose. Every piece of state in the pane
         * - what is loading, which modal is open, what a failed write said - is
         * about one group, and carrying any of it across to the next group is
         * always wrong.
         */
        key={selectionKey}
        statusPageId={modelId}
        projectId={projectId}
        selection={selection}
        statusPageGroup={selectedGroup}
        breadcrumbSteps={breadcrumbSteps}
        subGroups={selectedGroupSubGroups}
        onSelectGroup={selectGroup}
        onBreadcrumbClick={selectGroup}
        hasGroups={groups.length > 0}
        isMonitorGroupsFeatureEnabled={Boolean(
          props.currentProject?.isFeatureFlagMonitorGroupsEnabled,
        )}
        canCreate={canCreate}
        canEdit={canEdit}
        canDelete={canDelete}
        canCreateGroup={canCreateGroup}
        canEditGroup={canEditGroup}
        canDeleteGroup={canDeleteGroup}
        onCreateGroup={() => {
          openCreateGroup(null);
        }}
        onEditGroup={() => {
          if (selectedGroup) {
            openEditGroup(selectedGroup);
          }
        }}
        onAddSubGroup={() => {
          openCreateGroup(selection.statusPageGroupId);
        }}
        onDeleteGroup={() => {
          if (selectedGroup) {
            setDeleteGroupError("");
            setGroupToDelete(selectedGroup);
          }
        }}
        canMoveGroupUp={canMoveSelectedGroup.up}
        canMoveGroupDown={canMoveSelectedGroup.down}
        onMoveGroupUp={() => {
          if (selectedGroup) {
            runMoveGroup(selectedGroup, "up");
          }
        }}
        onMoveGroupDown={() => {
          if (selectedGroup) {
            runMoveGroup(selectedGroup, "down");
          }
        }}
        onShowGroupId={() => {
          if (selectedGroup) {
            setGroupToShowIdFor(selectedGroup);
          }
        }}
        /*
         * The resource form is the pane's (StatusPageResourceFormFields):
         * one page, the monitor and its display name, the rest folded under
         * Advanced. The page keeps only which picker Add Monitor opens on,
         * so it is the same in every group; Edit opens on what the resource
         * shows.
         */
        isAddingMonitorGroup={addMonitorGroup}
        onIsAddingMonitorGroupChange={setAddMonitorGroup}
        onResourceCountLoaded={onResourceCountLoaded}
        onBack={onBack}
      />
    );
  };

  type GetNavigatorFunction = () => ReactElement;

  const getNavigator: GetNavigatorFunction = (): ReactElement => {
    return (
      <Fragment>
        <div className="relative mb-3">
          <label
            htmlFor="status-page-resource-group-search-input"
            id="status-page-resource-group-search-label"
            className="sr-only"
          >
            {translator.translateText("Search groups by name")}
          </label>
          <div className="pointer-events-none absolute inset-y-0 left-0 z-10 flex items-center pl-3">
            <Icon icon={IconProp.Search} className="h-4 w-4 text-gray-400" />
          </div>
          <Input
            isSearchOrFilter={true}
            id="status-page-resource-group-search-input"
            ariaLabelledby="status-page-resource-group-search-label"
            type={InputType.TEXT}
            placeholder="Search groups..."
            value={searchText}
            dataTestId="status-page-resource-group-search"
            outerDivClassName="relative w-full"
            className="block w-full rounded-lg border border-gray-200 bg-white py-2 pl-9 pr-3 text-sm placeholder-gray-400 shadow-sm focus:border-indigo-500 focus:outline-none focus:ring-1 focus:ring-indigo-500"
            onChange={(value: string) => {
              setSearchText(value);
              setNavigatorRowLimit(
                StatusPageResourceExplorerUtil.MaxNavigatorRows,
              );
            }}
          />
        </div>

        {/*
         * A refetch that failed while the hierarchy was already on screen, or a
         * reorder that the server refused. Neither is a reason to replace a
         * working page with an error - the tree below is still the last thing
         * the server agreed to.
         */}
        {groupActionError || error ? (
          <div className="mb-2">
            <ErrorMessage message={groupActionError || error} />
          </div>
        ) : (
          <></>
        )}

        <ResourceGroupNavigator
          rows={navigatorResult.rows}
          countIndex={countIndex}
          selection={selection}
          searchText={searchText}
          hiddenRowCount={
            navigatorResult.totalRowCount - navigatorResult.rows.length
          }
          onShowMore={() => {
            setNavigatorRowLimit(
              navigatorRowLimit +
                StatusPageResourceExplorerUtil.NavigatorRowsPerPage,
            );
          }}
          onSelect={select}
          onToggleExpand={toggleGroup}
          isCreateable={canCreateGroup}
          isEditable={canEditGroup}
          isDeleteable={canDeleteGroup}
          busyGroupId={busyGroupId}
          onCreateGroup={() => {
            openCreateGroup(null);
          }}
          onAddSubGroup={(statusPageGroup: StatusPageGroup) => {
            openCreateGroup(statusPageGroup._id?.toString() || null);
          }}
          onEditGroup={openEditGroup}
          onDeleteGroup={(statusPageGroup: StatusPageGroup) => {
            setDeleteGroupError("");
            setGroupToDelete(statusPageGroup);
          }}
          onMoveGroupUp={(statusPageGroup: StatusPageGroup) => {
            runMoveGroup(statusPageGroup, "up");
          }}
          onMoveGroupDown={(statusPageGroup: StatusPageGroup) => {
            runMoveGroup(statusPageGroup, "down");
          }}
          onShowGroupId={(statusPageGroup: StatusPageGroup) => {
            setGroupToShowIdFor(statusPageGroup);
          }}
        />

        <div
          className="mt-4 border-t border-gray-200 pt-3 text-xs text-gray-500 tabular-nums"
          data-testid="status-page-resource-stats"
        >
          {translator.translatePlural(
            { one: "{{count}} group", other: "{{count}} groups" },
            groups.length,
            { count: groups.length.toLocaleString(getReaderNumberLocale()) },
          )}
          {countIndex.isComplete
            ? ` · ${translator.translatePlural(
                { one: "{{count}} resource", other: "{{count}} resources" },
                countIndex.totalCount,
                {
                  count: countIndex.totalCount.toLocaleString(
                    getReaderNumberLocale(),
                  ),
                },
              )}`
            : ""}
        </div>
      </Fragment>
    );
  };

  type GetCardButtonsFunction = () => Array<CardButtonSchema | ReactElement>;

  const getCardButtons: GetCardButtonsFunction = (): Array<
    CardButtonSchema | ReactElement
  > => {
    /*
     * The docs page for this screen (#6822), first, as a list's View
     * Documentation is: what a status shows, groups, and monitor rules.
     */
    const buttons: Array<CardButtonSchema | ReactElement> = [
      {
        title: "View Documentation",
        icon: IconProp.Book,
        buttonStyle: ButtonStyleType.HOVER_PRIMARY_OUTLINE,
        buttonSize: ButtonSize.Small,
        className: "max-md:hidden md:flex",
        onClick: () => {
          Navigation.navigate(
            Route.fromString("/docs/status-pages/resources-and-groups"),
            { openInNewTab: true },
          );
        },
      } as CardButtonSchema,
    ];

    if (canCreateGroup) {
      buttons.push({
        title: "New Group",
        buttonStyle: ButtonStyleType.NORMAL,
        icon: IconProp.FolderPlus,
        onClick: () => {
          openCreateGroup(null);
        },
      } as CardButtonSchema);
    }

    const menuItems: Array<ReactElement> = [];

    if (canCreateGroup) {
      menuItems.push(
        <MoreMenuItem
          key="import-from-csv"
          text="Import groups from CSV"
          icon={IconProp.Upload}
          onClick={() => {
            setIsImportModalOpen(true);
          }}
        />,
      );
    }

    menuItems.push(
      <MoreMenuItem
        key="refresh"
        text="Refresh"
        icon={IconProp.Refresh}
        onClick={() => {
          reloadGroups();

          fetchResourceCounts().catch(() => {
            setCountIndex(
              StatusPageResourceExplorerUtil.getEmptyResourceCountIndex(),
            );
            setHasCountIndexLoaded(true);
          });
        }}
      />,
    );

    buttons.push(
      <MoreMenu
        key="status-page-resources-actions"
        menuIcon={IconProp.EllipsisHorizontal}
        text=""
        ariaLabel="More status page resource actions"
        /*
         * Three dots and nothing else. MoreMenu's default trigger is an
         * outlined button, which beside "New Group" reads as a second button
         * whose label failed to load.
         */
        elementToBeShownInsteadOfButton={
          <button
            type="button"
            aria-label={translator.translateText(
              "More status page resource actions",
            )}
            data-testid="status-page-resources-actions"
            className="inline-flex h-9 w-9 items-center justify-center rounded-md text-gray-400 transition-colors hover:bg-gray-100 hover:text-gray-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
          >
            <Icon icon={IconProp.EllipsisHorizontal} className="h-5 w-5" />
          </button>
        }
      >
        {menuItems}
      </MoreMenu>,
    );

    return buttons;
  };

  type GetModalsFunction = () => ReactElement;

  const getModals: GetModalsFunction = (): ReactElement => {
    return (
      <Fragment>
        {groupFormMode ? (
          <ModelFormModal<StatusPageGroup>
            modelType={StatusPageGroup}
            name={
              groupFormMode === GroupFormMode.Create
                ? "Status Page > Resources > Create New Status Page Group"
                : "Status Page > Resources > Edit Status Page Group"
            }
            title={
              groupFormMode === GroupFormMode.Create
                ? "Create New Status Page Group"
                : "Edit Status Page Group"
            }
            submitButtonText={
              groupFormMode === GroupFormMode.Create
                ? "Create Status Page Group"
                : "Save Changes"
            }
            modelIdToEdit={groupIdToEdit || undefined}
            /*
             * "Add a sub group" is the whole point of a hierarchy view: the
             * parent is the group the operator clicked, not something they have
             * to go and find again in a dropdown of every group on the page.
             */
            initialValues={
              groupFormMode === GroupFormMode.Create && parentGroupIdForCreate
                ? {
                    parentStatusPageGroup: parentGroupIdForCreate,
                  }
                : undefined
            }
            onClose={closeGroupForm}
            onBeforeCreate={(
              item: StatusPageGroup,
            ): Promise<StatusPageGroup> => {
              if (!props.currentProject || !props.currentProject._id) {
                throw new BadDataException("Project ID cannot be null");
              }
              item.statusPageId = modelId;
              item.projectId = new ObjectID(props.currentProject._id);
              return Promise.resolve(item);
            }}
            onSuccess={(item: StatusPageGroup) => {
              const wasCreate: boolean = groupFormMode === GroupFormMode.Create;
              const writtenGroupId: string | null =
                item._id?.toString() || null;

              closeGroupForm();

              fetchGroups()
                .then((refreshedGroups: Array<StatusPageGroup>) => {
                  /*
                   * Revealed against the hierarchy that was just read, not
                   * against `groups` - this callback was created a render ago
                   * and closes over the list from before the write, which does
                   * not contain the group it is trying to reveal.
                   *
                   * The whole path down to it is opened, not only its parent: a
                   * group can be created under a parent that is itself inside a
                   * collapsed branch, and a group written, refetched and then
                   * not shown reads exactly like the create having failed.
                   */
                  if (writtenGroupId) {
                    setExpandedGroupIds((current: Set<string>) => {
                      const toReveal: Set<string> =
                        StatusPageResourceExplorerUtil.getGroupIdsToReveal({
                          statusPageGroups: refreshedGroups,
                          statusPageGroupId: writtenGroupId,
                        });

                      if (toReveal.size === 0) {
                        return current;
                      }

                      return new Set<string>([...current, ...toReveal]);
                    });
                  }

                  /*
                   * A group is created in order to put monitors in it, so the
                   * new one is what the pane opens on - the next thing the
                   * operator wants is already on screen.
                   */
                  if (wasCreate && writtenGroupId) {
                    setSelection({
                      type: StatusPageResourceSelectionType.Group,
                      statusPageGroupId: writtenGroupId,
                    });
                    setHasChosenInitialSelection(true);
                    setIsPaneOpenOnMobile(true);
                  }
                })
                .catch((err: Error) => {
                  setError(API.getFriendlyMessage(err));
                  setIsLoading(false);
                });
            }}
            formProps={{
              name: "create-StatusPageGroup-from",
              modelType: StatusPageGroup,
              id: "create-StatusPageGroup-from",
              fields: getGroupFormFields(),
              formType:
                groupFormMode === GroupFormMode.Create
                  ? FormType.Create
                  : FormType.Update,
            }}
          />
        ) : (
          <></>
        )}

        {groupToDelete ? (
          <ConfirmModal
            title={
              groupToDelete.name
                ? translator.translateTemplate("Delete {{name}}", {
                    name: groupToDelete.name,
                  })
                : translator.translateTemplate("Delete Group")
            }
            isTitleTranslated={true}
            description={getDeleteDescription()}
            submitButtonText="Delete"
            submitButtonType={ButtonStyleType.DANGER}
            isLoading={isDeletingGroup}
            error={deleteGroupError || undefined}
            onClose={() => {
              setGroupToDelete(null);
              setDeleteGroupError("");
            }}
            onSubmit={() => {
              deleteGroup().catch((err: Error) => {
                setDeleteGroupError(API.getFriendlyMessage(err));
                setIsDeletingGroup(false);
              });
            }}
          />
        ) : (
          <></>
        )}

        {groupToShowIdFor ? (
          // The same Show ID dialog every table opens: the ID, a copy button.
          <RecordIdModal
            recordId={groupToShowIdFor._id}
            recordName={groupToShowIdFor.name}
            itemName="Status Page Group"
            apiReferencePagePath={getApiReferencePagePath(
              new StatusPageGroup(),
              { isBillingEnabled: BILLING_ENABLED },
            )}
            onClose={() => {
              setGroupToShowIdFor(null);
            }}
          />
        ) : (
          <></>
        )}

        {isImportModalOpen ? (
          <ImportGroupsFromCsvModal
            statusPageId={modelId}
            projectId={projectId}
            onClose={() => {
              setIsImportModalOpen(false);
            }}
            onImportComplete={() => {
              /*
               * Fires while the modal is still open on its results, so the tree
               * behind it is already current when the user closes it.
               */
              reloadGroups();
            }}
          />
        ) : (
          <></>
        )}
      </Fragment>
    );
  };

  type GetBodyFunction = () => ReactElement;

  const getBody: GetBodyFunction = (): ReactElement => {
    /*
     * Only the very first read, when there is nothing on screen to keep. Every
     * later refetch leaves the page standing - a loader in place of the card
     * would unmount the pane, which would then re-read the selected group's
     * resources for no reason at all.
     */
    if (isLoading && groups.length === 0) {
      return <CardListSkeleton count={4} lines={1} />;
    }

    /*
     * Only when there is nothing to fall back to. Once a hierarchy is on screen
     * a failed refetch is reported beside it rather than in place of it - see
     * the navigator's error slot.
     */
    if (error && groups.length === 0) {
      return <ErrorMessage message={error} onRefreshClick={reloadGroups} />;
    }

    /*
     * A status page with no groups is the common, simple case: one flat list of
     * monitors. It gets exactly that, with no navigator beside it - a sidebar
     * holding a single entry is a choice nobody has to make. Creating the first
     * group is still one click away, in the header and in the empty state.
     */
    if (groups.length === 0) {
      return (
        <Card
          title="Resources"
          description="The monitors visitors see on this status page, in the order they see them. Create a group to split a longer page into sections."
          buttons={getCardButtons()}
        >
          {getPanel()}
        </Card>
      );
    }

    return (
      <Card
        title="Resources"
        description="Everything visitors see on this status page. Pick a group on the left to edit what is in it."
        buttons={getCardButtons()}
        /*
         * The workspace runs to the edges of the card rather than sitting in a
         * box inside its padding: the two panes are what this screen is, so the
         * line between them is a full height divider and the hierarchy gets a
         * ground of its own to sit on. The negative margins undo the padding
         * the card puts around its body - it has no prop for an edge to edge
         * one - and lg:min-h keeps the divider a divider on a status page whose
         * selected group holds two monitors.
         */
        bodyClassName="mt-5 -mb-6 -mx-5 border-t border-gray-200 md:-mx-6"
      >
        <div className="lg:grid lg:min-h-[30rem] lg:grid-cols-[17rem_minmax(0,1fr)] xl:grid-cols-[19rem_minmax(0,1fr)]">
          <aside
            className={`${
              isPaneOpenOnMobile ? "max-lg:hidden" : "block"
            } rounded-b-xl bg-gray-50 lg:block lg:rounded-br-none lg:border-r lg:border-gray-200`}
            data-testid="status-page-resource-navigator-pane"
          >
            {/*
             * The hierarchy follows the page down a long list of resources,
             * from the foot of the top bar to the window's own, and scrolls
             * there once its groups are more than fit: a group past the
             * window's edge could not be picked before the list's end, and
             * the monitors of one picked far down a long hierarchy were
             * several screens up.
             */}
            <div className="px-5 py-5 md:px-6 lg:sticky lg:top-[var(--app-header-height,0px)] lg:max-h-[calc(100vh-var(--app-header-height,0px))] lg:overflow-y-auto">
              {getNavigator()}
            </div>
          </aside>

          <section
            className={`${
              isPaneOpenOnMobile ? "block" : "max-lg:hidden"
            } px-5 py-5 lg:block lg:min-w-0 md:px-6`}
            data-testid="status-page-resource-detail-pane"
          >
            {getPanel(() => {
              setIsPaneOpenOnMobile(false);
            })}
          </section>
        </div>
      </Card>
    );
  };

  /*
   * The modals are rendered beside whatever the body turned out to be, never
   * inside a branch of it. A CSV import on a status page with no groups yet
   * refetches the hierarchy the moment it finishes, and an early return keyed
   * on "no groups and loading" would unmount the open modal - taking the
   * per-row results the operator had not read yet with it.
   */
  return (
    <Fragment>
      {getBody()}
      {getModals()}
    </Fragment>
  );
};

export default StatusPageResources;
