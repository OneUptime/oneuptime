import DatabaseService from "./DatabaseService";
import TableView from "../../Models/DatabaseModels/TableView";
import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import FindBy from "../Types/Database/FindBy";
import { OnCreate, OnDelete, OnFind, OnUpdate } from "../Types/Database/Hooks";
import UpdateBy from "../Types/Database/UpdateBy";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../Types/JSON";
import Permission, { UserPermission } from "../../Types/Permission";
import { isTableViewSharedWithProject } from "../../Types/TableView/TableViewState";

interface FindVisibilityCarryForward {
  addedCreatedByUserId: boolean;
  addedFacets: boolean;
}

export class Service extends DatabaseService<TableView> {
  public constructor() {
    super(TableView);
  }

  private canManageSharedViews(
    props: DatabaseCommonInteractionProps,
    actionPermission: Permission,
  ): boolean {
    if (props.isRoot || props.isMasterAdmin) {
      return true;
    }

    const tenantId: string | undefined = props.tenantId?.toString();

    if (!tenantId || !props.userTenantAccessPermission?.[tenantId]) {
      return false;
    }

    const permissions: Array<UserPermission> =
      props.userTenantAccessPermission[tenantId]?.permissions || [];

    return permissions.some((userPerm: UserPermission): boolean => {
      if (userPerm.isBlockPermission) {
        return false;
      }

      return (
        userPerm.permission === Permission.ProjectOwner ||
        userPerm.permission === Permission.ProjectAdmin ||
        userPerm.permission === actionPermission
      );
    });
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

    const targetViews: Array<TableView> = await this.findBy({
      query: updateBy.query,
      select: {
        _id: true,
        createdByUserId: true,
        facets: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
      },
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

    const targetViews: Array<TableView> = await this.findBy({
      query: deleteBy.query,
      select: {
        _id: true,
        createdByUserId: true,
        facets: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
      },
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
