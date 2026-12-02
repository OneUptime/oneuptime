import DatabaseService from "./DatabaseService";
import TableView from "../../Models/DatabaseModels/TableView";
import CountBy from "../Types/Database/CountBy";
import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import FindBy from "../Types/Database/FindBy";
import { OnCreate, OnDelete, OnFind, OnUpdate } from "../Types/Database/Hooks";
import UpdateBy from "../Types/Database/UpdateBy";
import CallerPermission from "../Utils/Permission/CallerPermission";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../Types/JSON";
import Permission from "../../Types/Permission";
import PositiveNumber from "../../Types/PositiveNumber";
import { isTableViewSharedWithProject } from "../../Types/TableView/TableViewState";

const VISIBILITY_BATCH_SIZE: number = 200;
const MAX_VISIBILITY_BATCHES: number = 50;

function toNonNegativeInt(value: PositiveNumber | number | undefined): number {
  if (value === undefined) {
    return 0;
  }

  const numeric: number =
    value instanceof PositiveNumber ? value.toNumber() : Number(value);

  if (!Number.isFinite(numeric) || numeric <= 0) {
    return 0;
  }

  return Math.floor(numeric);
}

interface FindVisibilityCarryForward {
  addedCreatedByUserId: boolean;
  addedFacets: boolean;
}

export class Service extends DatabaseService<TableView> {
  private rawCountByFindBy: WeakMap<FindBy<TableView>, number> = new WeakMap();

  public constructor() {
    super(TableView);
  }

  private needsCallerVisibilityFilter(
    props: DatabaseCommonInteractionProps,
  ): boolean {
    return Boolean(!props.isRoot && !props.isMasterAdmin && props.userId);
  }

  public override async findBy(
    findBy: FindBy<TableView>,
  ): Promise<Array<TableView>> {
    if (!this.needsCallerVisibilityFilter(findBy.props)) {
      return super.findBy(findBy);
    }

    const requestedLimit: number = toNonNegativeInt(findBy.limit);
    const requestedSkip: number = toNonNegativeInt(findBy.skip);

    if (requestedLimit === 0) {
      return [];
    }

    /*
     * Visibility (project-shared OR created by caller) is enforced on the
     * JSON `facets` column + `createdByUserId`. Filtering after a single
     * SQL limit/skip silently hides views once a project accumulates more
     * personal views across users than one page (#11894). Batch through
     * super.findBy until we have enough visible rows to satisfy the caller's
     * skip + limit (or reach the end of the table).
     */
    const neededVisible: number = requestedSkip + requestedLimit;
    const batchSize: number = Math.max(requestedLimit, VISIBILITY_BATCH_SIZE);
    const visible: Array<TableView> = [];
    let rawSkip: number = 0;

    for (
      let batch: number = 0;
      batch < MAX_VISIBILITY_BATCHES && visible.length < neededVisible;
      batch++
    ) {
      const batchFindBy: FindBy<TableView> = {
        ...findBy,
        limit: batchSize,
        skip: rawSkip,
      };
      const batchVisible: Array<TableView> = await super.findBy(batchFindBy);
      visible.push(...batchVisible);

      const rawCount: number =
        this.rawCountByFindBy.get(batchFindBy) ?? batchVisible.length;

      if (rawCount < batchSize) {
        break;
      }

      rawSkip += batchSize;
    }

    return visible.slice(requestedSkip, neededVisible);
  }

  public override async countBy(
    countBy: CountBy<TableView>,
  ): Promise<PositiveNumber> {
    if (!this.needsCallerVisibilityFilter(countBy.props)) {
      return super.countBy(countBy);
    }

    const stopAbove: number | undefined =
      countBy.upTo !== undefined ? countBy.upTo : undefined;
    let visibleCount: number = 0;
    let rawSkip: number = 0;

    for (let batch: number = 0; batch < MAX_VISIBILITY_BATCHES; batch++) {
      const batchFindBy: FindBy<TableView> = {
        query: countBy.query,
        select: {
          _id: true,
          createdByUserId: true,
          facets: true,
        },
        sort: {},
        limit: VISIBILITY_BATCH_SIZE,
        skip: rawSkip,
        props: countBy.props,
        ...(countBy.useReadReplica !== undefined
          ? { useReadReplica: countBy.useReadReplica }
          : {}),
      };
      const batchVisible: Array<TableView> = await super.findBy(batchFindBy);
      visibleCount += batchVisible.length;

      if (stopAbove !== undefined && visibleCount > stopAbove) {
        return new PositiveNumber(stopAbove + 1);
      }

      const rawCount: number =
        this.rawCountByFindBy.get(batchFindBy) ?? batchVisible.length;

      if (rawCount < VISIBILITY_BATCH_SIZE) {
        break;
      }

      rawSkip += VISIBILITY_BATCH_SIZE;
    }

    return new PositiveNumber(visibleCount);
  }

  private canManageSharedViews(
    props: DatabaseCommonInteractionProps,
    actionPermission: Permission,
  ): boolean {
    if (props.isRoot || props.isMasterAdmin) {
      return true;
    }

    return CallerPermission.holdsAnyOf(props, [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      actionPermission,
    ]);
  }

  protected override async onBeforeFind(
    findBy: FindBy<TableView>,
  ): Promise<OnFind<TableView>> {
    if (
      findBy.props.isRoot ||
      findBy.props.isMasterAdmin ||
      !findBy.props.userId ||
      !findBy.select
    ) {
      return { findBy, carryForward: null };
    }

    const addedCreatedByUserId: boolean = !findBy.select["createdByUserId"];
    const addedFacets: boolean = !findBy.select["facets"];

    if (addedCreatedByUserId) {
      findBy.select = {
        ...findBy.select,
        createdByUserId: true,
      };
    }

    if (addedFacets) {
      findBy.select = {
        ...findBy.select,
        facets: true,
      };
    }

    const carryForward: FindVisibilityCarryForward = {
      addedCreatedByUserId,
      addedFacets,
    };

    return { findBy, carryForward };
  }

  protected override async onFindSuccess(
    onFind: OnFind<TableView>,
    items: Array<TableView>,
  ): Promise<OnFind<TableView>> {
    const props: DatabaseCommonInteractionProps = onFind.findBy.props;

    if (props.isRoot || props.isMasterAdmin || !props.userId) {
      return { ...onFind, carryForward: items };
    }

    this.rawCountByFindBy.set(onFind.findBy, items.length);

    const callerId: string = props.userId.toString();
    const visibilityMeta: FindVisibilityCarryForward | null =
      (onFind.carryForward as FindVisibilityCarryForward | null) || null;

    const visibleItems: Array<TableView> = items.filter(
      (item: TableView): boolean => {
        if (isTableViewSharedWithProject(item)) {
          return true;
        }

        return item.createdByUserId?.toString() === callerId;
      },
    );

    if (visibilityMeta) {
      for (const item of visibleItems) {
        if (visibilityMeta.addedCreatedByUserId) {
          delete item.createdByUserId;
        }
        if (visibilityMeta.addedFacets) {
          delete item.facets;
        }
      }
    }

    return { ...onFind, carryForward: visibleItems };
  }

  protected override async onBeforeCreate(
    createBy: CreateBy<TableView>,
  ): Promise<OnCreate<TableView>> {
    if (
      isTableViewSharedWithProject(createBy.data) &&
      !this.canManageSharedViews(createBy.props, Permission.CreateTableView)
    ) {
      throw new NotAuthorizedException(
        "Only a Project Owner or Project Admin can share a saved view with the project.",
      );
    }

    return { createBy, carryForward: null };
  }

  protected override async onBeforeUpdate(
    updateBy: UpdateBy<TableView>,
  ): Promise<OnUpdate<TableView>> {
    if (updateBy.props.isRoot || updateBy.props.isMasterAdmin) {
      return { updateBy, carryForward: null };
    }

    const canManageShared: boolean = this.canManageSharedViews(
      updateBy.props,
      Permission.EditTableView,
    );

    const incomingFacets: JSONObject | undefined = (
      updateBy.data as unknown as { facets?: JSONObject }
    ).facets;

    if (
      isTableViewSharedWithProject({ facets: incomingFacets }) &&
      !canManageShared
    ) {
      throw new NotAuthorizedException(
        "Only a Project Owner or Project Admin can share a saved view with the project.",
      );
    }

    const targetViews: Array<TableView> =
      await this.findRowsAndHoldUpdateToThem(updateBy, {
        _id: true,
        createdByUserId: true,
        facets: true,
      });

    const callerId: string | undefined = updateBy.props.userId?.toString();

    for (const view of targetViews) {
      const isShared: boolean = isTableViewSharedWithProject(view);
      const isOwner: boolean =
        Boolean(callerId) && view.createdByUserId?.toString() === callerId;

      if (isShared) {
        if (!canManageShared) {
          throw new NotAuthorizedException(
            "You can only edit your own personal saved views.",
          );
        }
      } else if (!isOwner) {
        throw new NotAuthorizedException(
          "You can only edit your own personal saved views.",
        );
      }
    }

    return { updateBy, carryForward: null };
  }

  protected override async onBeforeDelete(
    deleteBy: DeleteBy<TableView>,
  ): Promise<OnDelete<TableView>> {
    if (deleteBy.props.isRoot || deleteBy.props.isMasterAdmin) {
      return { deleteBy, carryForward: null };
    }

    const canManageShared: boolean = this.canManageSharedViews(
      deleteBy.props,
      Permission.DeleteTableView,
    );

    const targetViews: Array<TableView> =
      await this.findRowsAndHoldDeleteToThem(deleteBy, {
        _id: true,
        createdByUserId: true,
        facets: true,
      });

    const callerId: string | undefined = deleteBy.props.userId?.toString();

    for (const view of targetViews) {
      const isShared: boolean = isTableViewSharedWithProject(view);
      const isOwner: boolean =
        Boolean(callerId) && view.createdByUserId?.toString() === callerId;

      if (isShared) {
        if (!canManageShared) {
          throw new NotAuthorizedException(
            "You can only delete your own personal saved views.",
          );
        }
      } else if (!isOwner) {
        throw new NotAuthorizedException(
          "You can only delete your own personal saved views.",
        );
      }
    }

    return { deleteBy, carryForward: null };
  }
}

export default new Service();
