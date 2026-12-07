import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import UpdateBy from "../Types/Database/UpdateBy";
import DatabaseService from "./DatabaseService";
import StateOrderGuard from "../Utils/Database/StateOrderGuard";
import ArchivableValueGuard from "../Utils/Database/ArchivableValueGuard";
import {
  ARCHIVABLE_VALUES,
  ArchivableValueType,
} from "../../Utils/ArchivableValues";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import { STATE_LISTS, StateListType } from "../../Utils/StateOrder";
import Model from "../../Models/DatabaseModels/MonitorStatus";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import logger from "../Utils/Logger";
/*
 * Statically imported despite the MonitorService <-> MonitorStatusService
 * cycle: both modules reference each other only from method bodies (never at
 * module-init time), so the default binding is always resolved by the time
 * these methods run. A dynamic import() cannot be used here - the App build's
 * TypeScript module target rejects it (TS1323).
 */
import MonitorService from "./MonitorService";
// The same holds for NetworkSiteService, which reads the statuses back.
import NetworkSiteService from "./NetworkSiteService";

/*
 * What a network site's rollup reads of each status: which status a site
 * rolls up to follows these (NetworkSiteService.recomputeRollupForSite).
 * An edit to any of them marks the project's sites due (#12649).
 */
type ColumnASiteRollupReads =
  | "priority"
  | "isOperationalState"
  | "isOfflineState";

const COLUMNS_A_SITE_ROLLUP_READS: Array<ColumnASiteRollupReads> = [
  "priority",
  "isOperationalState",
  "isOfflineState",
];

// The statuses an update or a delete writes, as they were before it.
interface StatusesBeforeWrite {
  statuses: Array<Model>;
}

// Whether an update's data gives this status another value a site's rollup reads.
function changesWhatSiteRollupsRead(data: {
  status: Model;
  data: JSONObject;
}): boolean {
  const was: Record<ColumnASiteRollupReads, unknown> = {
    priority: data.status.priority,
    isOperationalState: data.status.isOperationalState,
    isOfflineState: data.status.isOfflineState,
  };

  return COLUMNS_A_SITE_ROLLUP_READS.some(
    (column: ColumnASiteRollupReads): boolean => {
      const value: unknown = data.data[column];

      if (value === undefined) {
        return false;
      }

      // The rollup reads a priority as a number, and a flag as true or not.
      return column === "priority"
        ? Number(value) !== Number(was[column])
        : Boolean(value) !== Boolean(was[column]);
    },
  );
}

// The projects of the statuses of `statuses` among `ids`.
function projectsOfStatuses(
  statuses: Array<Model>,
  ids: Array<ObjectID>,
): Array<ObjectID | undefined> {
  const written: Set<string> = new Set<string>(
    ids.map((id: ObjectID): string => {
      return id.toString();
    }),
  );

  return statuses
    .filter((status: Model): boolean => {
      return Boolean(status.id && written.has(status.id.toString()));
    })
    .map((status: Model): ObjectID | undefined => {
      return status.projectId;
    });
}

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  /*
   * A new status with no place goes just above the offline status, so an
   * outage still shows as the worst thing on a status page
   * (Common/Server/Utils/Database/StateOrderGuard). Where it ends up in the
   * list is then kept by DatabaseService (@ListOrderColumn), and it can be
   * moved like any row of a drag-ordered list.
   */
  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await StateOrderGuard.beforeCreate({
      service: this,
      definition: STATE_LISTS[StateListType.MonitorStatus],
      createBy: createBy,
    });

    // The operational and offline statuses are never archived. See ArchivableValueGuard.
    await ArchivableValueGuard.beforeCreate({
      service: this,
      definition: ARCHIVABLE_VALUES[ArchivableValueType.MonitorStatus],
      createBy: createBy,
    });

    return {
      createBy: createBy,
      carryForward: null,
    };
  }

  /*
   * A status added: the network sites of its project may now roll up to it,
   * so they are marked due for the stale-rollup sweep (#12649).
   */
  @CaptureSpan()
  protected override async onCreateSuccess(
    _onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    await NetworkSiteService.markSitesOfProjectsDue([createdItem.projectId]);

    return createdItem;
  }

  /*
   * Archiving retires a value without touching the records that have it
   * (Common/Utils/ArchivableValues). The operational and offline statuses are never archived.
   *
   * An update that writes what a site's rollup reads also reads the
   * statuses as they were, so that onUpdateSuccess can tell whether it
   * changed any of it (#12649).
   */
  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await ArchivableValueGuard.beforeUpdate({
      service: this,
      definition: ARCHIVABLE_VALUES[ArchivableValueType.MonitorStatus],
      updateBy: updateBy,
    });

    const data: JSONObject = updateBy.data as JSONObject;
    const writesWhatSiteRollupsRead: boolean = COLUMNS_A_SITE_ROLLUP_READS.some(
      (column: ColumnASiteRollupReads): boolean => {
        return data[column] !== undefined;
      },
    );

    const carryForward: StatusesBeforeWrite = {
      statuses: writesWhatSiteRollupsRead
        ? await this.findRowsAndHoldUpdateToThem(updateBy, {
            _id: true,
            projectId: true,
            priority: true,
            isOperationalState: true,
            isOfflineState: true,
          })
        : [],
    };

    return { updateBy, carryForward };
  }

  /*
   * A status given another priority, or made or no longer made the
   * operational or the offline one: every network site of its project may
   * now roll up to another status while no device changes. They are marked
   * due for the stale-rollup sweep (#12649). A new name or color, or a write
   * of the values a status already has, marks nothing.
   */
  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    const before: Array<Model> =
      (onUpdate.carryForward as StatusesBeforeWrite | null)?.statuses || [];
    const data: JSONObject = onUpdate.updateBy.data as JSONObject;

    await NetworkSiteService.markSitesOfProjectsDue(
      projectsOfStatuses(
        before.filter((status: Model): boolean => {
          return changesWhatSiteRollupsRead({ status, data });
        }),
        updatedItemIds,
      ),
    );

    return onUpdate;
  }

  /*
   * A status moved in its project's list: its priority changed, and so did
   * those of the statuses it moved past. The project's network sites are
   * marked due, as after an update of a priority (#12649).
   */
  @CaptureSpan()
  protected override async onMoveInListSuccess(data: {
    row: Model;
    changedRows: Array<{ id: string; order: number }>;
    props: DatabaseCommonInteractionProps;
  }): Promise<void> {
    await NetworkSiteService.markSitesOfProjectsDue([data.row.projectId]);
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    if (!deleteBy.query._id && !deleteBy.props.isRoot) {
      throw new BadDataException(
        "_id should be present when deleting Monitor Status. Please try the delete with objectId",
      );
    }

    /*
     * A project always keeps an operational and an offline status. Checked
     * before anything below changes a row, so a refused delete leaves
     * everything as it was.
     */
    await StateOrderGuard.beforeDelete({
      service: this,
      definition: STATE_LISTS[StateListType.MonitorStatus],
      deleteBy: deleteBy,
    });

    /*
     * Clear dangling currentMonitorStatusId references held by ALREADY
     * soft-deleted monitors before the hard-delete runs. A soft-deleted
     * monitor keeps its row and its currentMonitorStatusId foreign key
     * (ON DELETE NO ACTION), so a status a since-deleted monitor last adopted
     * cannot be removed while that reference lingers - the intermittent
     * "Monitor records still reference it" failure. Live monitors are left
     * untouched (see repointDeletedMonitorsAwayFromStatuses).
     */
    const carryForward: StatusesBeforeWrite = {
      statuses: await this.clearDeletedMonitorReferences(deleteBy),
    };

    return {
      deleteBy,
      carryForward,
    };
  }

  /*
   * A status deleted: a network site of its project may have rolled up to
   * it, and now holds no status (ON DELETE SET NULL), or rolls up to
   * another. The project's sites are marked due (#12649).
   */
  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    itemIdsBeforeDelete: Array<ObjectID>,
  ): Promise<OnDelete<Model>> {
    await NetworkSiteService.markSitesOfProjectsDue(
      projectsOfStatuses(
        (onDelete.carryForward as StatusesBeforeWrite | null)?.statuses || [],
        itemIdsBeforeDelete,
      ),
    );

    return onDelete;
  }

  /**
   * Repoints soft-deleted monitors that still reference the statuses matched
   * by `query` to each project's default (lowest-priority) operational status,
   * falling back to any other remaining status when no operational status
   * survives. This keeps the Monitor.currentMonitorStatusId foreign key from
   * blocking a monitor-status delete on dead rows. Returns the statuses the
   * delete removes, with their projects.
   */
  private async clearDeletedMonitorReferences(
    deleteBy: DeleteBy<Model>,
  ): Promise<Array<Model>> {
    // The statuses the delete removes, and the delete held to them.
    const statusesBeingDeleted: Array<Model> =
      await this.findRowsAndHoldDeleteToThem(deleteBy, {
        _id: true,
        projectId: true,
      });

    // Group the statuses being deleted by project.
    const byProject: Map<
      string,
      { projectId: ObjectID; statusIds: Array<ObjectID> }
    > = new Map();

    for (const status of statusesBeingDeleted) {
      if (!status.id || !status.projectId) {
        continue;
      }

      const key: string = status.projectId.toString();

      if (!byProject.has(key)) {
        byProject.set(key, { projectId: status.projectId, statusIds: [] });
      }

      byProject.get(key)!.statusIds.push(status.id);
    }

    if (byProject.size === 0) {
      return statusesBeingDeleted;
    }

    for (const { projectId, statusIds } of byProject.values()) {
      const deletedSet: Set<string> = new Set(
        statusIds.map((id: ObjectID) => {
          return id.toString();
        }),
      );

      const fallbackStatusId: ObjectID | undefined =
        await this.findFallbackStatusId(projectId, deletedSet);

      if (!fallbackStatusId) {
        // Nothing valid to repoint to - leave the referential guard in place.
        continue;
      }

      await MonitorService.repointDeletedMonitorsAwayFromStatuses({
        fromMonitorStatusIds: statusIds,
        toMonitorStatusId: fallbackStatusId,
        projectId: projectId,
      });
    }

    return statusesBeingDeleted;
  }

  /**
   * Picks the status a repointed monitor should fall back to: the project's
   * default (lowest-priority) operational status that is not itself being
   * deleted, or - if none survives - any other remaining status.
   */
  private async findFallbackStatusId(
    projectId: ObjectID,
    deletedStatusIds: Set<string>,
  ): Promise<ObjectID | undefined> {
    const operationalStatuses: Array<Model> = await this.findBy({
      query: {
        projectId: projectId,
        isOperationalState: true,
      },
      select: {
        _id: true,
      },
      sort: {
        priority: SortOrder.Ascending,
        createdAt: SortOrder.Ascending,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    const operationalFallback: ObjectID | undefined = this.firstSurvivingId(
      operationalStatuses,
      deletedStatusIds,
    );

    if (operationalFallback) {
      return operationalFallback;
    }

    // No operational status survives - repoint to any other remaining status.
    const anyStatuses: Array<Model> = await this.findBy({
      query: {
        projectId: projectId,
      },
      select: {
        _id: true,
      },
      sort: {
        priority: SortOrder.Ascending,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    return this.firstSurvivingId(anyStatuses, deletedStatusIds);
  }

  /**
   * The project's default operational status: the operational status with
   * the lowest priority, the oldest one on a tie - the status a new monitor
   * starts in, and the one the dashboard preselects as a monitor's default
   * status. Null when the project has no operational status.
   */
  @CaptureSpan()
  public async findDefaultOperationalStatusId(
    projectId: ObjectID,
  ): Promise<ObjectID | null> {
    const status: Model | null = await this.findOneBy({
      query: {
        projectId: projectId,
        isOperationalState: true,
      },
      select: {
        _id: true,
      },
      sort: {
        priority: SortOrder.Ascending,
        createdAt: SortOrder.Ascending,
      },
      props: {
        isRoot: true,
      },
    });

    return status?.id || null;
  }

  /**
   * findDefaultOperationalStatusId for filling in a missing default: a failed
   * lookup leaves the default unset (and says so) rather than failing the
   * write it was only going to complete.
   */
  public async findDefaultOperationalStatusIdOrNull(
    projectId: ObjectID,
  ): Promise<ObjectID | null> {
    try {
      return await this.findDefaultOperationalStatusId(projectId);
    } catch (err) {
      logger.warn(
        `Could not look up the default operational monitor status of project ${projectId.toString()}; leaving the default monitor status unset.`,
      );
      logger.warn(err);
      return null;
    }
  }

  /**
   * Returns the id of the first status in `statuses` (already priority-sorted)
   * that is not in `deletedStatusIds`, or undefined when none survives.
   */
  private firstSurvivingId(
    statuses: Array<Model>,
    deletedStatusIds: Set<string>,
  ): ObjectID | undefined {
    for (const status of statuses) {
      const id: ObjectID | null | undefined = status.id;

      if (id && !deletedStatusIds.has(id.toString())) {
        return id;
      }
    }

    return undefined;
  }
}
export default new Service();
