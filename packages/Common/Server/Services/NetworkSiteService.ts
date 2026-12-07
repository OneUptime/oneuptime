import AlertService from "./AlertService";
import AlertSeverityService from "./AlertSeverityService";
import AlertStateTimelineService from "./AlertStateTimelineService";
import ProjectReferencesService from "./ProjectReferencesService";
import MonitorService from "./MonitorService";
import MonitorStatusService from "./MonitorStatusService";
import NetworkDeviceService from "./NetworkDeviceService";
import NetworkSiteOwnerUserService, {
  NetworkSiteOwners,
} from "./NetworkSiteOwnerUserService";
import NetworkSiteStatusTimelineService from "./NetworkSiteStatusTimelineService";
import NetworkSiteTypeService from "./NetworkSiteTypeService";
import ProbeService from "./ProbeService";
import Model from "../../Models/DatabaseModels/NetworkSite";
import Alert from "../../Models/DatabaseModels/Alert";
import AlertSeverity from "../../Models/DatabaseModels/AlertSeverity";
import AlertStateTimeline from "../../Models/DatabaseModels/AlertStateTimeline";
import Monitor from "../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../Models/DatabaseModels/MonitorStatus";
import NetworkDevice from "../../Models/DatabaseModels/NetworkDevice";
import NetworkSiteStatusTimeline from "../../Models/DatabaseModels/NetworkSiteStatusTimeline";
import NetworkSiteType from "../../Models/DatabaseModels/NetworkSiteType";
import { DisableAutomaticAlertCreation } from "../EnvironmentConfig";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import DeleteOneBy from "../Types/Database/DeleteOneBy";
import FindBy from "../Types/Database/FindBy";
import UpdateBy from "../Types/Database/UpdateBy";
import UpdateOneBy from "../Types/Database/UpdateOneBy";
import Query from "../Types/Database/Query";
import QueryHelper from "../Types/Database/QueryHelper";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import NetworkDeviceHydrationUtil from "../Utils/Monitor/NetworkDeviceHydrationUtil";
import logger, { LogAttributes } from "../Utils/Logger";
import PartialEntity from "../../Types/Database/PartialEntity";
import { NetworkDeviceMonitoringMethodUtil } from "../../Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import ColumnLength from "../../Types/Database/ColumnLength";
import LIMIT_MAX, { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { FindWhereProperty } from "../../Types/BaseDatabase/Query";
import BadDataException from "../../Types/Exception/BadDataException";
import MonitorType from "../../Types/Monitor/MonitorType";
import MonitoringOff, {
  MONITORED_SELECT,
} from "../../Utils/Monitor/MonitoringOff";
import ObjectID from "../../Types/ObjectID";
import OneUptimeDate from "../../Types/Date";
import PositiveNumber from "../../Types/PositiveNumber";
import Text from "../../Types/Text";
import { Raw } from "typeorm";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import MaterializedPathUtil from "../../Utils/NetworkSite/MaterializedPathUtil";
import SiteStatusRollupUtil, {
  DeviceHealthState,
  RollupStatusOption,
} from "../../Utils/NetworkSite/SiteStatusRollupUtil";
import { parseSiteHealthRollupPolicy } from "../../Types/NetworkSite/SiteHealthRollupPolicy";
import NetworkSiteMaintenanceSuppression from "../Utils/NetworkSite/NetworkSiteMaintenanceSuppression";
import NetworkSiteHierarchyLock from "../Utils/NetworkSite/NetworkSiteHierarchyLock";
import NetworkSiteRollupQueue from "../Utils/NetworkSite/NetworkSiteRollupQueue";
import { nextRollupDueAt } from "../Utils/NetworkSite/NetworkSiteRollupDue";
import JobDeadline from "../Utils/JobDeadline";
import NetworkSiteLeafPurge, {
  LeafPurgeShape,
} from "../Utils/NetworkSite/NetworkSiteLeafPurge";
import { AggregateRow } from "../Types/Database/AggregateBy";
import AggregateResultUtil from "../Types/Database/AggregateResultUtil";
import {
  DeviceHealthGroup,
  deviceRollupStateForGroup,
} from "../Utils/NetworkDevice/DeviceHealthAggregation";
import { mdText } from "../../Utils/Markdown/FeedMarkdown";
import SnmpTrapReceiverUsersGeneration from "../Utils/Monitor/SnmpTrapReceiverUsersGeneration";
import HandedOverOwners from "../Utils/RecordCreatedFollowUp/HandedOverOwners";

/**
 * How many sites are stamped with each MonitorStatus. `monitorStatusId` is
 * null for the bucket of sites that have no rollup yet.
 */
export interface SiteStatusCount {
  monitorStatusId: string | null;
  siteCount: number;
}

/*
 * What one pass over a set of sites' rollups did
 * (recomputeRollupsForSitesAndAncestors): how many sites it rolled up, and
 * the sites it had not reached when its deadline passed, lowest first -
 * those it was to roll up by themselves apart, when it was given any.
 */
export interface SiteRollupRun {
  rolledUp: number;
  notReached: Array<ObjectID>;
  notReachedAlone?: Array<ObjectID> | undefined;
}

// A site whose rollup is asked for, with its project (requestRollupsForSitesAndAncestors).
export interface SiteOfProject {
  projectId: ObjectID;
  siteId: ObjectID;
}

/*
 * Every site of the projects ($1) not yet due made due at $2
 * (markSitesOfProjectsDue, #12649). A site already due keeps its moment, and
 * with it its place in the sweep's order. Read through the index on
 * ("projectId", "parentSiteId").
 */
export const MARK_SITES_OF_PROJECTS_DUE_SQL: string = `UPDATE "NetworkSite"
   SET "nextRollupDueAt" = $2
 WHERE "projectId" = ANY($1::uuid[])
   AND "deletedAt" IS NULL
   AND "nextRollupDueAt" > $2`;

/*
 * Both spellings of "this site's parent" in a write payload: the dashboard's
 * site form posts the `parentSite` relation while server-side callers write
 * the `parentSiteId` column. Watching only the column let a re-parent done
 * from the UI skip cycle detection, the same-project guard and the subtree
 * path rebase entirely. See RelationIdUtil.
 */
const PARENT_SITE_KEYS: Array<string> = ["parentSiteId", "parentSite"];

/*
 * Like parentSite, the site's type can be written either as its FK or as the
 * serialised relation produced by dashboard forms. Hierarchy validation must
 * inspect both spellings because TypeORM has not resolved the relation when
 * the before hooks run.
 */
const NETWORK_SITE_TYPE_KEYS: Array<string> = [
  "networkSiteTypeId",
  "networkSiteType",
];

const PROJECT_KEYS: Array<string> = ["projectId", "project"];

/*
 * Both spellings of the site's two monitoring defaults: the probe that polls
 * devices here, and the SNMP credentials they are walked with.
 *
 * Both are references that a device INHERITS - the probe copied onto the
 * device at write (see NetworkDeviceService), the credentials read live at
 * poll time (see NetworkDeviceHydrationUtil.resolveSnmpCredentials). So a
 * cross-project value here is not a cosmetic error on one row: it reaches
 * every device in the subtree. Watching only the FK spelling would leave the
 * dashboard's site form - which posts the relation - unguarded, which is the
 * bug RelationIdUtil exists to document.
 */
const PROBE_KEYS: Array<string> = ["probeId", "probe"];
const SNMP_CREDENTIAL_PROFILE_KEYS: Array<string> = [
  "snmpCredentialProfileId",
  "snmpCredentialProfile",
];

const MATERIALIZED_HIERARCHY_KEYS: Array<string> = [
  "materializedPath",
  "depth",
];

/*
 * Type edits have to inspect every direct child. Keep each read bounded and
 * page until exhaustion so a very wide site cannot hide invalid edges beyond
 * DatabaseService's single-query limit.
 */
const DIRECT_CHILD_TYPE_VALIDATION_PAGE_SIZE: number = 1000;

/*
 * Rebase large subtrees in bounded pages. Each successful rewrite removes the
 * row from the old path prefix, so every page must start at offset zero.
 */
const SUBTREE_REBASE_PAGE_SIZE: number = 1000;

/*
 * What keeps a deleted site from the retention purge: a site row that names
 * it as its parent, deleted or not. That foreign key (parentSiteId, NO
 * ACTION) would refuse the DELETE. Devices, endpoints, status history, links,
 * assignment rules and maintenance links are SET NULL or CASCADE, so they
 * keep nothing. See NetworkSiteLeafPurge. NetworkSitePurgePostgres holds this
 * list to the migrated foreign keys.
 */
export const SITE_PURGE_SHAPE: LeafPurgeShape = {
  rowsName: "network sites",
  parentColumn: "parentSiteId",
  namedBy: [{ table: "NetworkSite", column: "parentSiteId" }],
};

/*
 * How deep a site tree may go, derived from the column that has to hold it:
 * materializedPath is varchar(ColumnLength.LongText) and every segment costs a
 * 36-character id plus its separator, after the leading slash.
 *
 * The bound has to be stated here now. It used to fall out of the placement
 * rule for free - a site's depth was exactly its type's depth in the catalog,
 * because the parent type was pinned recursively. Placement no longer pins
 * anything (a site may sit under one of its own type), so without this a chain
 * of thirteen sites would silently overflow the column: Postgres refuses the
 * write, and it refuses it in onUpdateSuccess, after the parent change has
 * already been committed.
 */
const MAX_SITE_HIERARCHY_PATH_SEGMENTS: number = Math.floor(
  (ColumnLength.LongText - 1) / 37,
);

/*
 * Model instances initialise optional fields to undefined. Those properties
 * are omissions, not requests to clear a relation; null is the explicit
 * clear value and must still run validation.
 */
function isRelationWritten(
  data: Record<string, unknown>,
  keys: Array<string>,
): boolean {
  return keys.some((key: string) => {
    return key in data && data[key] !== undefined;
  });
}

function normalizeId(id: ObjectID | string): string {
  return id.toString().toLowerCase();
}

function sameId(left: ObjectID | string, right: ObjectID | string): boolean {
  return normalizeId(left) === normalizeId(right);
}

/*
 * RelationIdUtil intentionally returns null for anything it cannot resolve.
 * In a hierarchy hook, however, an unresolvable NON-null value cannot mean
 * "clear": TypeORM may still interpret a raw expression or relation-shaped
 * object during the eventual write. Require each supplied spelling to be an
 * explicit clear or a concrete ID before checking cross-spelling agreement.
 */
function readStrictRelationId(data: {
  payload: Record<string, unknown>;
  keys: Array<string>;
  relationTitle: string;
}): ObjectID | null {
  for (const key of data.keys) {
    const value: unknown = data.payload[key];

    if (typeof value === "function") {
      throw new BadDataException(
        `${key} cannot be set to a raw SQL expression because the network site hierarchy must be validated against an actual ID.`,
      );
    }

    const isExplicitClear: boolean = value === null || value === "";

    if (
      value !== undefined &&
      !isExplicitClear &&
      !RelationIdUtil.read(data.payload, [key])
    ) {
      throw new BadDataException(
        `${key} must contain a valid ${data.relationTitle} ID.`,
      );
    }
  }

  return RelationIdUtil.readConsistent(
    data.payload,
    data.keys,
    data.relationTitle,
  );
}

/*
 * Carried from onBeforeUpdate to onUpdateSuccess when an update touches
 * parentSiteId, so the subtree rebase knows each site's previous state.
 */
interface ParentChangeCarryForward {
  previousItems: Array<Model>;
  newParentId: ObjectID | null;
  newParentPath: string | null;
}

/*
 * Carried from onBeforeDelete to onDeleteSuccess. The normal path rejects a
 * delete with surviving children, but retaining the pre-delete hierarchy
 * state lets the success hook repair rows created under older SET NULL
 * schemas or by an in-flight legacy write.
 */
interface DeleteCarryForward {
  sitesToDelete: Array<Model>;
}

/*
 * Why a site's alert was resolved when nothing at the site reports a status
 * any more (NetworkSiteService.recomputeRollupForSite, issue #6965), in the
 * words of the alert a monitor whose monitoring is turned off resolves
 * (Server/Utils/Monitor/MonitorTurnedOff).
 */
export function getNothingReportsRootCause(siteName: string): string {
  return mdText`No device at network site **${siteName}** reports a status any more: the monitors behind its devices have their monitoring turned off, are archived or were deleted. This alert was set to resolve on its own once the site recovered, and nothing checks the site now, so it was resolved now. If a device at the site reports a problem again, a new alert is opened.`.toString();
}

export class Service extends ProjectReferencesService<Model> {
  public constructor() {
    super(Model);
  }

  /*
   * Parent/type validation and the eventual write must observe one serialized
   * project hierarchy. The same distributed lock is used by
   * NetworkSiteTypeService, because changing either table can invalidate the
   * other. It surrounds the whole DatabaseService mutation so success-hook
   * subtree maintenance is protected too and finally always releases it.
   */
  @CaptureSpan()
  public override async create(createBy: CreateBy<Model>): Promise<Model> {
    if (createBy.props.ignoreHooks) {
      return await super.create(createBy);
    }

    const rawData: Record<string, unknown> = createBy.data as unknown as Record<
      string,
      unknown
    >;
    const projectId: ObjectID | null =
      createBy.props.tenantId ||
      RelationIdUtil.readConsistent(
        rawData,
        ["projectId", "project"],
        "Project",
      ) ||
      null;

    return await NetworkSiteHierarchyLock.runExclusive({
      projectIds: projectId ? [projectId] : [],
      operation: async (): Promise<Model> => {
        return await super.create(createBy);
      },
    });
  }

  @CaptureSpan()
  public override async updateOneBy(
    updateOneBy: UpdateOneBy<Model>,
  ): Promise<number> {
    if (
      updateOneBy.props.ignoreHooks ||
      !this.updateTouchesHierarchy(updateOneBy.data)
    ) {
      return await super.updateOneBy(updateOneBy);
    }

    const projectIds: Array<ObjectID | string> =
      await this.findMutationProjectIds({
        query: updateOneBy.query,
        props: updateOneBy.props,
        limit: 1,
        skip: 0,
        isDelete: false,
      });

    return await NetworkSiteHierarchyLock.runExclusive({
      projectIds,
      operation: async (): Promise<number> => {
        return await super.updateOneBy(updateOneBy);
      },
    });
  }

  @CaptureSpan()
  public override async updateBy(updateBy: UpdateBy<Model>): Promise<number> {
    if (
      updateBy.props.ignoreHooks ||
      !this.updateTouchesHierarchy(updateBy.data)
    ) {
      return await super.updateBy(updateBy);
    }

    const projectIds: Array<ObjectID | string> =
      await this.findMutationProjectIds({
        query: updateBy.query,
        props: updateBy.props,
        limit: this.positiveNumberValue(updateBy.limit, LIMIT_MAX),
        skip: this.positiveNumberValue(updateBy.skip, 0),
        isDelete: false,
      });

    return await NetworkSiteHierarchyLock.runExclusive({
      projectIds,
      operation: async (): Promise<number> => {
        return await super.updateBy(updateBy);
      },
    });
  }

  @CaptureSpan()
  public override async deleteOneBy(
    deleteOneBy: DeleteOneBy<Model>,
  ): Promise<number> {
    if (deleteOneBy.props.ignoreHooks) {
      return await super.deleteOneBy(deleteOneBy);
    }

    const projectIds: Array<ObjectID | string> =
      await this.findMutationProjectIds({
        query: deleteOneBy.query,
        props: deleteOneBy.props,
        limit: 1,
        skip: 0,
        isDelete: true,
      });

    return await NetworkSiteHierarchyLock.runExclusive({
      projectIds,
      operation: async (): Promise<number> => {
        return await super.deleteOneBy(deleteOneBy);
      },
    });
  }

  @CaptureSpan()
  public override async deleteBy(deleteBy: DeleteBy<Model>): Promise<number> {
    if (deleteBy.props.ignoreHooks) {
      return await super.deleteBy(deleteBy);
    }

    const projectIds: Array<ObjectID | string> =
      await this.findMutationProjectIds({
        query: deleteBy.query,
        props: deleteBy.props,
        limit: this.positiveNumberValue(deleteBy.limit, LIMIT_MAX),
        skip: this.positiveNumberValue(deleteBy.skip, 0),
        isDelete: true,
      });

    return await NetworkSiteHierarchyLock.runExclusive({
      projectIds,
      operation: async (): Promise<number> => {
        return await super.deleteBy(deleteBy);
      },
    });
  }

  @CaptureSpan()
  public override async hardDeleteBy(
    deleteBy: DeleteBy<Model>,
  ): Promise<number> {
    if (deleteBy.props.ignoreHooks) {
      return await super.hardDeleteBy(deleteBy);
    }

    /*
     * The generic retention cron intentionally queries every tenant at once
     * by deletedAt. Resolve that open-ended query to a closed set of IDs -
     * leaves, or a whole closed cycle - before locking and deleting
     * (hardDeleteClosedLeafBatch). So a limit can never split a parent from
     * a surviving child; the cron's next iteration works upward through the
     * tree.
     */
    if (
      !NetworkSiteHierarchyLock.isSafeRootMutationScope({
        query: deleteBy.query as unknown as Record<string, unknown>,
        props: deleteBy.props,
        tenantScopeIsClosed: true,
      })
    ) {
      return await this.hardDeleteClosedLeafBatch(deleteBy);
    }

    const projectIds: Array<ObjectID | string> =
      await this.findMutationProjectIds({
        query: deleteBy.query,
        props: deleteBy.props,
        limit: this.positiveNumberValue(deleteBy.limit, LIMIT_MAX),
        skip: this.positiveNumberValue(deleteBy.skip, 0),
        isDelete: true,
        withDeleted: true,
      });

    return await NetworkSiteHierarchyLock.runExclusive({
      projectIds,
      operation: async (): Promise<number> => {
        return await super.hardDeleteBy(deleteBy);
      },
    });
  }

  private updateTouchesHierarchy(data: UpdateOneBy<Model>["data"]): boolean {
    const record: Record<string, unknown> = data as unknown as Record<
      string,
      unknown
    >;

    return (
      isRelationWritten(record, PARENT_SITE_KEYS) ||
      isRelationWritten(record, NETWORK_SITE_TYPE_KEYS) ||
      isRelationWritten(record, PROJECT_KEYS) ||
      isRelationWritten(record, MATERIALIZED_HIERARCHY_KEYS)
    );
  }

  private positiveNumberValue(
    value: PositiveNumber | number | undefined,
    fallback: number,
  ): number {
    if (value instanceof PositiveNumber) {
      return value.toNumber();
    }

    return value ?? fallback;
  }

  /*
   * The retention cron's purge (HardDeleteItemsInDatabase): the sites
   * deleted more than 30 days ago, in every project. NetworkSiteLeafPurge
   * chooses them - the sites no site row names as its parent, deleted or
   * not, or else a cycle of deleted sites nothing outside it names - and
   * this deletes exactly the sites it chose, by their ids, as the purge's
   * own delete.
   */
  private async hardDeleteClosedLeafBatch(
    deleteBy: DeleteBy<Model>,
  ): Promise<number> {
    return await NetworkSiteLeafPurge.purgeBatch<Model>({
      shape: SITE_PURGE_SHAPE,
      due: deleteBy.query,
      limit: this.positiveNumberValue(deleteBy.limit, LIMIT_MAX),
      skip: this.positiveNumberValue(deleteBy.skip, 0),
      read: async (findBy: FindBy<Model>): Promise<Array<Model>> => {
        return await this.findByWithDeleted(findBy);
      },
      hardDeleteByIds: async (ids: Array<ObjectID>): Promise<number> => {
        return await super.hardDeleteBy({
          ...deleteBy,
          query: {
            ...deleteBy.query,
            _id: QueryHelper.any(ids),
          },
          limit: ids.length,
          skip: 0,
        });
      },
    });
  }

  /*
   * Of the site types given, the ones some site row still names, the sites
   * deleted before included: a deleted site keeps its networkSiteTypeId
   * until the retention purge removes it, and that foreign key (NO ACTION)
   * holds the type in the table until then. NetworkSiteTypeService asks
   * before a type is deleted.
   *
   * Only the type ids are answered, never the sites. Each read asks only
   * about the types no site row has named yet, so a type that many sites
   * name costs one read, not one per thousand sites.
   */
  public async findSiteTypeIdsNamedBySites(
    networkSiteTypeIds: Array<ObjectID | string>,
  ): Promise<Set<string>> {
    const namedTypeIds: Set<string> = new Set<string>();

    for (
      let offset: number = 0;
      offset < networkSiteTypeIds.length;
      offset += DIRECT_CHILD_TYPE_VALIDATION_PAGE_SIZE
    ) {
      let unanswered: Array<ObjectID | string> = networkSiteTypeIds.slice(
        offset,
        offset + DIRECT_CHILD_TYPE_VALIDATION_PAGE_SIZE,
      );

      while (unanswered.length > 0) {
        const sites: Array<Model> = await this.findByWithDeleted({
          query: {
            networkSiteTypeId: QueryHelper.any(unanswered),
          },
          select: { networkSiteTypeId: true },
          sort: { _id: SortOrder.Ascending },
          limit: DIRECT_CHILD_TYPE_VALIDATION_PAGE_SIZE,
          skip: 0,
          props: { isRoot: true },
        });

        const asked: Set<string> = new Set<string>(
          unanswered.map((typeId: ObjectID | string): string => {
            return normalizeId(typeId);
          }),
        );
        let namedByThisRead: number = 0;

        for (const site of sites) {
          const typeId: string | null = site.networkSiteTypeId
            ? normalizeId(site.networkSiteTypeId)
            : null;

          if (typeId && asked.has(typeId) && !namedTypeIds.has(typeId)) {
            namedTypeIds.add(typeId);
            namedByThisRead++;
          }
        }

        // A short page answered every type it was asked about.
        if (sites.length < DIRECT_CHILD_TYPE_VALIDATION_PAGE_SIZE) {
          break;
        }

        /*
         * A full page names at least one type it was asked about, so the
         * next read asks about fewer. Should one ever name none, the rest
         * are answered as named: a type is never called unused without
         * proof.
         */
        if (namedByThisRead === 0) {
          for (const typeId of asked) {
            namedTypeIds.add(typeId);
          }

          break;
        }

        unanswered = unanswered.filter((typeId: ObjectID | string): boolean => {
          return !namedTypeIds.has(normalizeId(typeId));
        });
      }
    }

    return namedTypeIds;
  }

  private async findMutationProjectIds(data: {
    query: Query<Model>;
    props: DatabaseCommonInteractionProps;
    limit: number;
    skip: number;
    isDelete: boolean;
    // A hard delete's read: rows deleted before count too.
    withDeleted?: boolean | undefined;
  }): Promise<Array<ObjectID | string>> {
    NetworkSiteHierarchyLock.assertSafeRootMutationScope({
      query: data.query as unknown as Record<string, unknown>,
      props: data.props,
      tenantScopeIsClosed: data.isDelete,
    });

    const findBy: FindBy<Model> = {
      query: data.isDelete
        ? this.scopeDeleteQueryToCallerTenant(data.query, data.props)
        : this.scopeQueryToCallerTenant(data.query, data.props),
      select: { projectId: true },
      limit: data.limit,
      skip: data.skip,
      props: { isRoot: true },
    };

    /*
     * A hard delete removes rows deleted before too, and its hook reads
     * them (findRowsAndHoldDeleteToThem): the projects it locks are read
     * the same way, so they are the projects of the rows it removes.
     */
    const sites: Array<Model> = data.withDeleted
      ? await this.findByWithDeleted(findBy)
      : await this.findBy(findBy);

    const projectIds: Array<ObjectID | string> = sites
      .map((site: Model): ObjectID | undefined => {
        return site.projectId;
      })
      .filter((projectId: ObjectID | undefined): projectId is ObjectID => {
        return Boolean(projectId);
      });

    projectIds.push(
      ...NetworkSiteHierarchyLock.getExplicitProjectIds(
        data.query as unknown as Record<string, unknown>,
      ),
    );

    if (projectIds.length === 0 && data.props.tenantId) {
      projectIds.push(data.props.tenantId);
    }

    const seenProjectIds: Set<string> = new Set<string>();

    return projectIds.filter((projectId: ObjectID | string): boolean => {
      const normalizedProjectId: string = normalizeId(projectId);

      if (seenProjectIds.has(normalizedProjectId)) {
        return false;
      }

      seenProjectIds.add(normalizedProjectId);
      return true;
    });
  }

  /**
   * How many sites sit under each rolled-up MonitorStatus, counted in the
   * database.
   *
   * One row per status the project actually uses (plus one for "no rollup
   * yet"), rather than every site row shipped to a browser to be tallied
   * there. Which of those statuses count as UNHEALTHY is deliberately not
   * decided here: `isOperationalState` lives on MonitorStatus, the caller
   * already holds those rows, and duplicating the flag into this query would
   * be a second place for it to be read wrongly.
   */
  @CaptureSpan()
  public async getStatusCounts(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<SiteStatusCount>> {
    const rows: Array<AggregateRow> = await this.aggregateBy({
      query: {
        projectId: data.projectId,
      },
      groupBy: [
        {
          expression: `"NetworkSite"."currentMonitorStatusId"`,
          alias: "monitorStatusId",
        },
      ],
      select: [
        {
          expression: `COUNT(*)`,
          alias: "siteCount",
        },
      ],
      props: data.props,
    });

    return rows.map((row: AggregateRow): SiteStatusCount => {
      return {
        monitorStatusId: AggregateResultUtil.toStringOrNull(
          row,
          "monitorStatusId",
        ),
        siteCount: AggregateResultUtil.toNumber(row, "siteCount"),
      };
    });
  }

  /*
   * ------------------------------------------------------------------
   * Hierarchy maintenance (materializedPath + depth)
   * ------------------------------------------------------------------
   */

  /*
   * Which projects' hierarchy lock an update takes is read before the update
   * runs, from the caller's own query, as root: keep that read in the
   * caller's project, so the update takes no lock outside it. The update's
   * hook then reads the rows it writes, checks them and holds the update to
   * them inside the lock (findRowsAndHoldUpdateToThem).
   */
  private scopeQueryToCallerTenant(
    query: Query<Model>,
    props: DatabaseCommonInteractionProps,
  ): Query<Model> {
    if (props.isRoot || props.isMasterAdmin || !props.tenantId) {
      return query;
    }

    return {
      ...query,
      projectId: props.tenantId,
    };
  }

  /*
   * Root deletes are also tenant-scoped by DeletePermission when tenantId is
   * present. Mirror that exact rule in the preflight read so limit/skip guard
   * the same rows the eventual delete can select.
   */
  private scopeDeleteQueryToCallerTenant(
    query: Query<Model>,
    props: DatabaseCommonInteractionProps,
  ): Query<Model> {
    if (!props.tenantId || props.isMultiTenantRequest) {
      return query;
    }

    return {
      ...query,
      projectId: props.tenantId,
    };
  }

  /*
   * Case-sensitive, un-CAST prefix predicate on materializedPath.
   * QueryHelper.startsWith emits `CAST(alias AS TEXT) ILIKE :x`, and both the
   * cast and the case-insensitive match make the btree index on the column
   * unusable, so every rollup would sequentially scan the table. Paths are
   * built from UUIDs only, so there are no LIKE wildcards to escape.
   */
  private pathStartsWith(path: string): FindWhereProperty<any> {
    const rid: string = Text.generateRandomText(10);

    return Raw(
      (alias: string) => {
        return `(${alias} LIKE :${rid})`;
      },
      {
        [rid]: `${path}%`,
      },
    );
  }

  /*
   * The same prefix predicate for SEVERAL paths at once, OR-ed together, so
   * "every site under any of these" is one statement rather than one per
   * root. Each prefix keeps its own bound parameter; an empty list would
   * produce `()`, which is a syntax error, so callers must not reach here
   * with one (getSubtreeSiteIds guards it).
   */
  private pathStartsWithAny(paths: Array<string>): FindWhereProperty<any> {
    const parameters: Record<string, string> = {};
    const names: Array<string> = [];

    for (const path of paths) {
      const rid: string = Text.generateRandomText(10);
      parameters[rid] = `${path}%`;
      names.push(rid);
    }

    return Raw((alias: string) => {
      return `(${names
        .map((name: string) => {
          return `${alias} LIKE :${name}`;
        })
        .join(" OR ")})`;
    }, parameters);
  }

  /*
   * A stored path is trustworthy only when it agrees with parentSiteId: it
   * must end with the site's own id, and the segment before it must be the
   * parent (nothing before it for a root). A legacy delete that nullified
   * parentSiteId, or a half-applied move, leaves the two disagreeing - and a
   * stale path silently corrupts every prefix query built from it, so treat
   * it as missing and let the caller rebuild.
   */
  private isPathConsistent(site: Model): boolean {
    if (!site.id) {
      return false;
    }

    const segments: Array<string> = MaterializedPathUtil.segmentsOf(
      site.materializedPath,
    );

    if (segments.length === 0) {
      return false;
    }

    if (segments[segments.length - 1] !== site.id.toString()) {
      return false;
    }

    const parentSegment: string | null =
      segments.length > 1 ? segments[segments.length - 2]! : null;
    const parentId: string | null = site.parentSiteId
      ? site.parentSiteId.toString()
      : null;

    return parentSegment === parentId;
  }

  /*
   * Resolve a site type with tenant information and its configured direct
   * parent type. The lookup deliberately runs as root: hook validation occurs
   * before DatabaseService applies the caller's permission-scoped query, so
   * the service must see the referenced row and perform the project check
   * explicitly rather than confuse "foreign" with "missing".
   */
  private async getNetworkSiteTypeForHierarchy(
    networkSiteTypeId: ObjectID,
    cache: Map<string, NetworkSiteType>,
  ): Promise<NetworkSiteType> {
    const networkSiteType: NetworkSiteType | null =
      await this.findNetworkSiteTypeForHierarchy(networkSiteTypeId, cache);

    if (!networkSiteType) {
      throw new BadDataException("Network site type not found.");
    }

    return networkSiteType;
  }

  /*
   * The nullable form, for rows that are read as CONTEXT rather than written.
   * A parent site's type - or a link further up the catalog - can be missing
   * after a direct database edit, and an unresolvable ancestor proves nothing
   * about the proposed edge; refusing the whole write there would strand the
   * site instead of describing a problem the operator can act on.
   */
  private async findNetworkSiteTypeForHierarchy(
    networkSiteTypeId: ObjectID,
    cache: Map<string, NetworkSiteType>,
  ): Promise<NetworkSiteType | null> {
    const key: string = normalizeId(networkSiteTypeId);
    const cached: NetworkSiteType | undefined = cache.get(key);

    if (cached) {
      return cached;
    }

    const networkSiteType: NetworkSiteType | null =
      await NetworkSiteTypeService.findOneById({
        id: networkSiteTypeId,
        select: {
          _id: true,
          name: true,
          projectId: true,
          isUnitLevel: true,
          parentNetworkSiteTypeId: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (networkSiteType) {
      cache.set(key, networkSiteType);
    }

    return networkSiteType;
  }

  /*
   * Assert one proposed site edge against the type hierarchy.
   *
   * The type tree describes which levels sit above which; it does NOT dictate
   * an exact placement. A parent site is always optional, may skip levels, and
   * may be of an unrelated type — the only inversion refused is a parent whose
   * type sits BELOW the child's own type. The stricter reading this replaces
   * (parent must be exactly the configured direct parent type, root types may
   * never have a parent) made whole hierarchies impossible to build: see
   * GitHub issue #3744, where every type in the project was top-level and no
   * parent could be linked at all, by hand or by CSV.
   *
   * A unit-level type is the declared leaf of the hierarchy, so its sites hold
   * devices rather than more sites and can never be a parent here.
   */
  private async validateSiteTypeEdge(data: {
    networkSiteTypeId: ObjectID | null;
    parentSite: Model | null;
    projectId: ObjectID | undefined;
    typeCache: Map<string, NetworkSiteType>;
  }): Promise<void> {
    if (!data.networkSiteTypeId) {
      if (data.parentSite) {
        throw new BadDataException(
          "A network site with a parent must have a network site type.",
        );
      }

      return;
    }

    const networkSiteType: NetworkSiteType =
      await this.getNetworkSiteTypeForHierarchy(
        data.networkSiteTypeId,
        data.typeCache,
      );

    if (
      data.projectId &&
      networkSiteType.projectId &&
      !sameId(networkSiteType.projectId, data.projectId)
    ) {
      throw new BadDataException(
        "Network site type must belong to the same project.",
      );
    }

    if (!data.parentSite) {
      return;
    }

    /*
     * A parent that predates site types belongs to no level, so no inversion
     * can be proven against it. Refusing it would make legacy rows permanently
     * unusable as parents without a data migration nobody can safely write.
     */
    if (!data.parentSite.networkSiteTypeId) {
      return;
    }

    const parentNetworkSiteType: NetworkSiteType | null =
      await this.findNetworkSiteTypeForHierarchy(
        data.parentSite.networkSiteTypeId,
        data.typeCache,
      );

    if (!parentNetworkSiteType) {
      return;
    }

    const childTypeName: string =
      networkSiteType.name || "this site's network site type";
    const parentTypeName: string =
      parentNetworkSiteType.name || "the parent site's network site type";

    if (parentNetworkSiteType.isUnitLevel === true) {
      throw new BadDataException(
        `Sites of network site type "${parentTypeName}" are unit level, so they cannot have child sites.`,
      );
    }

    if (sameId(data.networkSiteTypeId, data.parentSite.networkSiteTypeId)) {
      return;
    }

    /*
     * Walk UP from the parent's type. Reaching the child's type means the
     * parent sits below it, which is the one arrangement that contradicts the
     * configured hierarchy. The visited set bounds a catalog cycle written
     * straight into the database, which must fail the request rather than
     * spin the event loop.
     */
    const visited: Set<string> = new Set<string>([
      normalizeId(data.parentSite.networkSiteTypeId),
    ]);
    let ancestorTypeId: ObjectID | null =
      parentNetworkSiteType.parentNetworkSiteTypeId || null;

    while (ancestorTypeId) {
      if (sameId(ancestorTypeId, data.networkSiteTypeId)) {
        throw new BadDataException(
          `A site of network site type "${childTypeName}" cannot be placed under a site of network site type "${parentTypeName}", because "${parentTypeName}" sits below "${childTypeName}" in the site type hierarchy.`,
        );
      }

      if (visited.has(normalizeId(ancestorTypeId))) {
        break;
      }
      visited.add(normalizeId(ancestorTypeId));

      const ancestorType: NetworkSiteType | null =
        await this.findNetworkSiteTypeForHierarchy(
          ancestorTypeId,
          data.typeCache,
        );

      if (!ancestorType) {
        break;
      }

      ancestorTypeId = ancestorType.parentNetworkSiteTypeId || null;
    }
  }

  /*
   * Changing a site's type also changes what every direct child's type must
   * point at. Validate those reverse edges before the update so one edit
   * cannot strand a previously valid subtree.
   */
  private async validateDirectChildrenForTypeChange(data: {
    site: Model;
    proposedNetworkSiteTypeId: ObjectID | null;
    typeCache: Map<string, NetworkSiteType>;
  }): Promise<void> {
    if (!data.site.id || !data.site.projectId) {
      return;
    }

    const proposedParent: Model = {
      id: data.site.id,
      projectId: data.site.projectId,
      networkSiteTypeId: data.proposedNetworkSiteTypeId || undefined,
    } as Model;

    let skip: number = 0;

    while (true) {
      const children: Array<Model> = await this.findBy({
        query: {
          projectId: data.site.projectId,
          parentSiteId: data.site.id,
        },
        select: {
          _id: true,
          projectId: true,
          networkSiteTypeId: true,
        },
        sort: {
          _id: SortOrder.Ascending,
        },
        limit: DIRECT_CHILD_TYPE_VALIDATION_PAGE_SIZE,
        skip: skip,
        props: {
          isRoot: true,
        },
      });

      for (const child of children) {
        /*
         * An untyped site is tolerated as a parent only where legacy data
         * already made it one. Clearing the type of a site that still owns
         * children would manufacture that shape deliberately, and every
         * placement check below it would then have nothing to compare
         * against.
         */
        if (!data.proposedNetworkSiteTypeId) {
          throw new BadDataException(
            "A network site with child sites must have a network site type.",
          );
        }

        await this.validateSiteTypeEdge({
          networkSiteTypeId: child.networkSiteTypeId || null,
          parentSite: proposedParent,
          projectId: child.projectId || data.site.projectId,
          typeCache: data.typeCache,
        });
      }

      if (children.length < DIRECT_CHILD_TYPE_VALIDATION_PAGE_SIZE) {
        break;
      }

      skip += children.length;
    }
  }

  /*
   * The FK behind `probeId` only requires the Probe row to exist. It does
   * NOT require it to belong to this project, and probe ids reach the server
   * from the browser (the site form's dropdown posts one), so without this
   * check an operator could name another project's probe as this site's
   * default - and NetworkDeviceService would then copy it onto every device
   * created into the site, handing that project's probe a target list inside
   * this one.
   *
   * A GLOBAL probe has no project and is attachable anywhere, which is why
   * this delegates to ProbeService rather than comparing projectIds: the
   * same predicate that decides which probes a monitor may use decides which
   * probe a site may default to.
   */
  private async assertProbeIsAttachableToProject(data: {
    probeId: ObjectID;
    projectId: ObjectID | undefined;
  }): Promise<void> {
    if (!data.projectId) {
      return;
    }

    const isAttachable: boolean = await ProbeService.isProbeAttachableToProject(
      {
        probeId: data.probeId,
        projectId: data.projectId,
      },
    );

    if (!isAttachable) {
      throw new BadDataException(
        "Probe not found or it does not belong to this project.",
      );
    }
  }

  /*
   * The site's default probe, inherited: this site's own `probeId`, or the
   * nearest ancestor that has one.
   *
   * Copy-at-write, not read-through — NetworkDeviceService calls this once,
   * when a device is created into or moved to a site with no probe of its
   * own, and stamps the answer on the device. That is what makes editing a
   * site's default a decision about FUTURE devices only: nothing re-reads
   * this, so no site edit can silently re-point a fleet that is already
   * polling.
   *
   * Nearest ancestor wins, so a Region's probe covers every Market under it
   * while a Market that names its own overrides it for its own subtree.
   * `getAncestorIds` returns root-first, hence the reverse walk.
   */
  @CaptureSpan()
  public async resolveDefaultProbeIdForSite(
    siteId: ObjectID,
  ): Promise<ObjectID | null> {
    const site: Model | null = await this.findOneById({
      id: siteId,
      select: {
        _id: true,
        probeId: true,
        parentSiteId: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!site) {
      return null;
    }

    if (site.probeId) {
      return site.probeId;
    }

    /*
     * A root site has no ancestors, so there is nothing above it to inherit
     * from. Short-circuited here rather than left to getAncestorIds because
     * that call is not free: it resolves — and, for a row whose path is
     * missing or stale, REBUILDS AND PERSISTS — the materialized path. This
     * runs on the device create path, where most sites are roots and no
     * device write should be paying for hierarchy maintenance it cannot use.
     */
    if (!site.parentSiteId) {
      return null;
    }

    const ancestorIds: Array<ObjectID> = await this.getAncestorIds(siteId);

    if (ancestorIds.length === 0) {
      return null;
    }

    const ancestors: Array<Model> = await this.findBy({
      query: {
        _id: QueryHelper.any(
          ancestorIds.map((ancestorId: ObjectID) => {
            return ancestorId.toString();
          }),
        ),
      },
      select: {
        _id: true,
        probeId: true,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    const probeIdBySiteId: Map<string, ObjectID> = new Map();

    for (const ancestor of ancestors) {
      if (ancestor.id && ancestor.probeId) {
        probeIdBySiteId.set(ancestor.id.toString(), ancestor.probeId);
      }
    }

    for (let index: number = ancestorIds.length - 1; index >= 0; index--) {
      const probeId: ObjectID | undefined = probeIdBySiteId.get(
        ancestorIds[index]!.toString(),
      );

      if (probeId) {
        return probeId;
      }
    }

    return null;
  }

  /*
   * The default probe is checked by this service's own hooks with
   * ProbeService.isProbeAttachableToProject: the project's own probes and
   * the global ones, in one answer for an id from another project and one
   * that matches nothing. Everything else a site names - its parent site,
   * its type, its SNMP Credential Profile (read live at poll time for every
   * device in the site without credentials of its own), its severity - is
   * checked by ProjectReferencesService, before the hierarchy below reads
   * any of them.
   */
  protected override getRelationsCheckedByService(): Array<string> {
    return ["probe"];
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    await super.onBeforeCreate(createBy);

    let parentPath: string | null = null;
    let parentSite: Model | null = null;
    const rawData: Record<string, unknown> = createBy.data as unknown as Record<
      string,
      unknown
    >;
    const projectId: ObjectID | undefined =
      createBy.props.tenantId ||
      RelationIdUtil.readConsistent(
        rawData,
        ["projectId", "project"],
        "Project",
      ) ||
      undefined;

    /*
     * Both spellings: the dashboard's site form posts the `parentSite`
     * relation, not the `parentSiteId` column. See RelationIdUtil.
     */
    const parentSiteId: ObjectID | null = readStrictRelationId({
      payload: rawData,
      keys: PARENT_SITE_KEYS,
      relationTitle: "Parent Site",
    });
    const networkSiteTypeId: ObjectID | null = readStrictRelationId({
      payload: rawData,
      keys: NETWORK_SITE_TYPE_KEYS,
      relationTitle: "Network Site Type",
    });

    if (parentSiteId) {
      parentSite = await this.findOneById({
        id: parentSiteId,
        select: {
          _id: true,
          projectId: true,
          networkSiteTypeId: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (!parentSite) {
        throw new BadDataException("Parent site not found.");
      }

      if (
        projectId &&
        parentSite.projectId &&
        !sameId(parentSite.projectId, projectId)
      ) {
        throw new BadDataException(
          "Parent site must belong to the same project.",
        );
      }
    }

    await this.validateSiteTypeEdge({
      networkSiteTypeId: networkSiteTypeId,
      parentSite: parentSite,
      projectId: projectId,
      typeCache: new Map<string, NetworkSiteType>(),
    });

    /*
     * The monitoring defaults are tenant-checked on the way in, in both
     * spellings. See the constants for why a bad value here is not confined
     * to this row.
     */
    const probeId: ObjectID | null = readStrictRelationId({
      payload: rawData,
      keys: PROBE_KEYS,
      relationTitle: "Probe",
    });

    if (probeId) {
      await this.assertProbeIsAttachableToProject({
        probeId: probeId,
        projectId: projectId,
      });
    }

    // Conflicting spellings are refused; the project check ran above.
    readStrictRelationId({
      payload: rawData,
      keys: SNMP_CREDENTIAL_PROFILE_KEYS,
      relationTitle: "SNMP Credential Profile",
    });

    if (parentSiteId) {
      parentPath = await this.getMaterializedPathForSite(parentSiteId);
      this.assertHierarchyDepthFits({
        parentPath: parentPath,
        additionalSegments: 1,
      });
    }

    return {
      createBy: createBy,
      carryForward: {
        parentPath: parentPath,
      },
    };
  }

  /*
   * Refuse a placement whose resulting path would not fit the column, before
   * anything is written. `additionalSegments` is the height of what is being
   * hung off this parent: 1 for a new leaf, and for a move the moved site plus
   * the deepest thing already under it.
   */
  private assertHierarchyDepthFits(data: {
    parentPath: string | null;
    additionalSegments: number;
  }): void {
    const parentSegments: number = MaterializedPathUtil.segmentsOf(
      data.parentPath,
    ).length;

    if (
      parentSegments + data.additionalSegments <=
      MAX_SITE_HIERARCHY_PATH_SEGMENTS
    ) {
      return;
    }

    throw new BadDataException(
      `A network site hierarchy can be at most ${MAX_SITE_HIERARCHY_PATH_SEGMENTS} levels deep, and this placement would make it deeper. Move the sites below it first, or attach this one higher up.`,
    );
  }

  /*
   * How many levels the subtree rooted at `site` occupies, itself included, so
   * a move can be measured before it is made rather than discovered when the
   * post-commit rebase writes an over-long path.
   */
  private async getSubtreeHeight(site: Model): Promise<number> {
    if (!site.materializedPath || !site.projectId) {
      return 1;
    }

    const ownSegments: number = MaterializedPathUtil.segmentsOf(
      site.materializedPath,
    ).length;

    /*
     * Ordering on the maintained `depth` column keeps this to one row. Rows
     * with no depth at all are excluded rather than sorted first: such a row
     * predates path maintenance and would otherwise answer the question with a
     * shallow path, and leaving the bound permissive for already-broken data
     * is better than refusing a move the operator can see is fine.
     */
    const deepest: Array<Model> = await this.findBy({
      query: {
        projectId: site.projectId,
        materializedPath: this.pathStartsWith(site.materializedPath),
        depth: QueryHelper.notNull(),
      },
      select: {
        _id: true,
        materializedPath: true,
      },
      sort: {
        depth: SortOrder.Descending,
      },
      limit: 1,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    const deepestSegments: number = MaterializedPathUtil.segmentsOf(
      deepest[0]?.materializedPath,
    ).length;

    return Math.max(1, deepestSegments - ownSegments + 1);
  }

  @CaptureSpan()
  protected override async onCreateSuccess(
    onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    if (!createdItem.id) {
      return createdItem;
    }

    const parentPath: string | null =
      (onCreate.carryForward?.parentPath as string | null) || null;

    const path: string = MaterializedPathUtil.buildPath(
      parentPath,
      createdItem.id.toString(),
    );

    await this.updateColumnsByIdWithoutHooks({
      id: createdItem.id,
      data: {
        materializedPath: path,
        depth: MaterializedPathUtil.depthOf(path),
      },
    });

    createdItem.materializedPath = path;
    createdItem.depth = MaterializedPathUtil.depthOf(path);

    /*
     * A site created with a Default Probe hands that probe its default
     * credential profile, when that is SNMPv3, from the probe's next ask
     * (SnmpTrapReceiverUsersGeneration, #12308). Never throws.
     */
    await SnmpTrapReceiverUsersGeneration.bumpProbes([createdItem.probeId]);

    return createdItem;
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    await super.onBeforeUpdate(updateBy);

    const rawData: Record<string, unknown> = updateBy.data as unknown as Record<
      string,
      unknown
    >;
    const touchesParent: boolean = isRelationWritten(rawData, PARENT_SITE_KEYS);
    const touchesNetworkSiteType: boolean = isRelationWritten(
      rawData,
      NETWORK_SITE_TYPE_KEYS,
    );
    const touchesProject: boolean = isRelationWritten(rawData, PROJECT_KEYS);
    const touchesMaterializedHierarchy: boolean = isRelationWritten(
      rawData,
      MATERIALIZED_HIERARCHY_KEYS,
    );
    /*
     * These two have to be named in the early return, and that is the whole
     * reason they are here. Setting a site's default probe or credential
     * profile touches neither the parent nor the type, so a tenancy guard
     * placed below the return would be dead code on exactly the write it
     * exists for — the shape the site settings form actually posts.
     */
    const touchesProbe: boolean = isRelationWritten(rawData, PROBE_KEYS);
    const touchesSnmpCredentialProfile: boolean = isRelationWritten(
      rawData,
      SNMP_CREDENTIAL_PROFILE_KEYS,
    );

    if (
      !touchesParent &&
      !touchesNetworkSiteType &&
      !touchesProject &&
      !touchesMaterializedHierarchy &&
      !touchesProbe &&
      !touchesSnmpCredentialProfile
    ) {
      return { updateBy, carryForward: null };
    }

    if (touchesMaterializedHierarchy) {
      throw new BadDataException(
        "materializedPath and depth are managed by the Network Site hierarchy and cannot be updated directly.",
      );
    }

    const proposedProjectId: ObjectID | null = touchesProject
      ? readStrictRelationId({
          payload: rawData,
          keys: PROJECT_KEYS,
          relationTitle: "Project",
        })
      : null;

    if (touchesProject && !proposedProjectId) {
      throw new BadDataException(
        "A Network Site cannot be moved to another project.",
      );
    }

    const newParentId: ObjectID | null = touchesParent
      ? readStrictRelationId({
          payload: rawData,
          keys: PARENT_SITE_KEYS,
          relationTitle: "Parent Site",
        })
      : null;
    const newNetworkSiteTypeId: ObjectID | null = touchesNetworkSiteType
      ? readStrictRelationId({
          payload: rawData,
          keys: NETWORK_SITE_TYPE_KEYS,
          relationTitle: "Network Site Type",
        })
      : null;
    const previousItems: Array<Model> = await this.findRowsAndHoldUpdateToThem(
      updateBy,
      {
        _id: true,
        projectId: true,
        parentSiteId: true,
        networkSiteTypeId: true,
        materializedPath: true,
      },
    );

    if (touchesProject) {
      for (const item of previousItems) {
        if (
          !item.projectId ||
          !proposedProjectId ||
          !sameId(item.projectId, proposedProjectId)
        ) {
          throw new BadDataException(
            "A Network Site cannot be moved to another project.",
          );
        }
      }
    }

    /*
     * Same-project assertion for EVERY parentSiteId write, including the
     * detach case (parentSiteId: null) which has no parent to compare
     * against: onUpdateSuccess rewrites each matched site's whole subtree, so
     * a site outside the caller's project must never reach it.
     */
    if (updateBy.props.tenantId) {
      for (const item of previousItems) {
        if (
          item.projectId &&
          !sameId(item.projectId, updateBy.props.tenantId)
        ) {
          throw new BadDataException(
            "Network site must belong to the same project.",
          );
        }
      }
    }

    /*
     * The probe: one check per DISTINCT project in the matched set, because
     * a single updateBy can span more than one project when a root caller
     * issues it, and the payload names one probe for all of them. (The SNMP
     * Credential Profile was checked by the generic check above.) Reading
     * the ids here (rather than above the previousItems read) keeps a
     * conflicting-spelling payload refused on every write shape.
     */
    if (touchesProbe || touchesSnmpCredentialProfile) {
      const newProbeId: ObjectID | null = touchesProbe
        ? readStrictRelationId({
            payload: rawData,
            keys: PROBE_KEYS,
            relationTitle: "Probe",
          })
        : null;

      if (touchesSnmpCredentialProfile) {
        readStrictRelationId({
          payload: rawData,
          keys: SNMP_CREDENTIAL_PROFILE_KEYS,
          relationTitle: "SNMP Credential Profile",
        });
      }

      // A clear (null) points at nothing and has nothing to check.
      if (newProbeId) {
        const checkedProjectIds: Set<string> = new Set();

        for (const item of previousItems) {
          if (
            !item.projectId ||
            checkedProjectIds.has(normalizeId(item.projectId))
          ) {
            continue;
          }
          checkedProjectIds.add(normalizeId(item.projectId));

          await this.assertProbeIsAttachableToProject({
            probeId: newProbeId,
            projectId: item.projectId,
          });
        }
      }
    }

    if (!touchesParent && !touchesNetworkSiteType) {
      return { updateBy, carryForward: null };
    }

    let newParentPath: string | null = null;
    let newParent: Model | null = null;

    if (touchesParent && newParentId) {
      newParent = await this.findOneById({
        id: newParentId,
        select: {
          _id: true,
          projectId: true,
          networkSiteTypeId: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (!newParent) {
        throw new BadDataException("Parent site not found.");
      }

      for (const item of previousItems) {
        if (item.id && sameId(item.id, newParentId)) {
          throw new BadDataException("A site cannot be its own parent.");
        }

        if (
          item.projectId &&
          newParent.projectId &&
          !sameId(item.projectId, newParent.projectId)
        ) {
          throw new BadDataException(
            "Parent site must belong to the same project.",
          );
        }
      }

      newParentPath = await this.getMaterializedPathForSite(newParentId);

      for (const item of previousItems) {
        if (
          item.id &&
          MaterializedPathUtil.wouldCreateCycle(
            item.id.toString(),
            newParentPath,
          )
        ) {
          throw new BadDataException(
            "Cannot move a site under itself or one of its own descendants.",
          );
        }

        /*
         * The whole subtree moves with the site, so the deepest row in it is
         * what decides whether the move fits. Measuring it here is the only
         * chance: the rebase that writes those paths runs after the parent
         * change has been committed.
         */
        this.assertHierarchyDepthFits({
          parentPath: newParentPath,
          additionalSegments: await this.getSubtreeHeight(item),
        });
      }
    }

    const typeCache: Map<string, NetworkSiteType> = new Map();
    const existingParents: Map<string, Model> = new Map();

    for (const item of previousItems) {
      let proposedParent: Model | null = null;

      if (touchesParent) {
        proposedParent = newParent;
      } else if (item.parentSiteId) {
        const currentParentId: string = normalizeId(item.parentSiteId);
        proposedParent = existingParents.get(currentParentId) || null;

        if (!proposedParent) {
          proposedParent = await this.findOneById({
            id: item.parentSiteId,
            select: {
              _id: true,
              projectId: true,
              networkSiteTypeId: true,
            },
            props: {
              isRoot: true,
            },
          });

          if (!proposedParent) {
            throw new BadDataException("Parent site not found.");
          }

          existingParents.set(currentParentId, proposedParent);
        }

        if (
          item.projectId &&
          proposedParent.projectId &&
          !sameId(item.projectId, proposedParent.projectId)
        ) {
          throw new BadDataException(
            "Parent site must belong to the same project.",
          );
        }
      }

      const proposedNetworkSiteTypeId: ObjectID | null = touchesNetworkSiteType
        ? newNetworkSiteTypeId
        : item.networkSiteTypeId || null;

      await this.validateSiteTypeEdge({
        networkSiteTypeId: proposedNetworkSiteTypeId,
        parentSite: proposedParent,
        projectId: item.projectId,
        typeCache: typeCache,
      });

      const previousNetworkSiteTypeId: string | null = item.networkSiteTypeId
        ? normalizeId(item.networkSiteTypeId)
        : null;
      const proposedNetworkSiteTypeIdString: string | null =
        proposedNetworkSiteTypeId
          ? normalizeId(proposedNetworkSiteTypeId)
          : null;

      if (
        touchesNetworkSiteType &&
        previousNetworkSiteTypeId !== proposedNetworkSiteTypeIdString
      ) {
        await this.validateDirectChildrenForTypeChange({
          site: item,
          proposedNetworkSiteTypeId: proposedNetworkSiteTypeId,
          typeCache: typeCache,
        });
      }
    }

    if (!touchesParent) {
      return { updateBy, carryForward: null };
    }

    const carryForward: ParentChangeCarryForward = {
      previousItems: previousItems,
      newParentId: newParentId,
      newParentPath: newParentPath,
    };

    return { updateBy, carryForward };
  }

  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    /*
     * A site's Default Probe or default credential profile is what its
     * devices' probes, and the probe it names, hand their trap receivers:
     * which probes those are takes reads to tell, and such writes are rare,
     * so every probe's users are read again at its next ask
     * (SnmpTrapReceiverUsersGeneration, #12308). Never throws.
     */
    if (
      updatedItemIds.length > 0 &&
      SnmpTrapReceiverUsersGeneration.isSiteWrite(
        Object.keys(onUpdate.updateBy.data || {}),
      )
    ) {
      await SnmpTrapReceiverUsersGeneration.bumpEveryProbe();
    }

    /*
     * Editing the rollup POLICY (or its threshold) changes what the site's
     * existing devices add up to, without touching a device or the tree. The
     * five-minute stale sweep would eventually notice, but a settings page
     * that leaves the status it just changed reading the old value for
     * minutes looks broken, so the project's rollup job rolls the sites up
     * a few seconds later (requestRollupsForSitesAndAncestors). Failures
     * are logged: the sweep is still the backstop, and a rollup must not
     * fail the save.
     */
    const policyKeys: Array<string> = [
      "healthRollupPolicy",
      "offlineThresholdPercent",
    ];
    const touchesPolicy: boolean = policyKeys.some((key: string): boolean => {
      return (
        (onUpdate.updateBy.data as Record<string, unknown>)[key] !== undefined
      );
    });

    if (touchesPolicy && updatedItemIds.length > 0) {
      try {
        // Their projects, which the update names only by the caller's tenant.
        const editedSites: Array<Model> = await this.findBy({
          query: {
            _id: QueryHelper.any(updatedItemIds),
          },
          select: {
            _id: true,
            projectId: true,
          },
          limit: updatedItemIds.length,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

        await this.requestRollupsForSitesAndAncestors(
          editedSites
            .filter((site: Model): boolean => {
              return Boolean(site.id && site.projectId);
            })
            .map((site: Model): SiteOfProject => {
              return { projectId: site.projectId!, siteId: site.id! };
            }),
        );
      } catch (error) {
        logger.error(
          `NetworkSiteService.onUpdateSuccess: could not ask for the rollups of the sites whose rollup policy changed: ${error}`,
          {
            siteIds: updatedItemIds
              .map((siteId: ObjectID): string => {
                return siteId.toString();
              })
              .join(","),
          } as LogAttributes,
        );
      }
    }

    const parentChange: ParentChangeCarryForward | null =
      (onUpdate.carryForward as ParentChangeCarryForward | null) || null;

    if (!parentChange) {
      return onUpdate;
    }

    /*
     * DatabaseService calls onUpdateSuccess even when the tenant-scoped
     * UPDATE matched zero rows, so the carried previousItems are not proof
     * that anything was written. Only rows the UPDATE actually matched may be
     * rebased here.
     */
    const updatedIds: Set<string> = new Set(
      updatedItemIds.map((id: ObjectID) => {
        return id.toString();
      }),
    );

    /*
     * A bulk update can include both an ancestor and one of its descendants.
     * Move the deepest roots first; otherwise rebasing the ancestor changes
     * the descendant branch away from the latter's old prefix before its own
     * subtree has been processed.
     */
    const previousItemsDeepestFirst: Array<Model> = [
      ...parentChange.previousItems,
    ].sort((left: Model, right: Model): number => {
      return (
        MaterializedPathUtil.segmentsOf(right.materializedPath).length -
        MaterializedPathUtil.segmentsOf(left.materializedPath).length
      );
    });

    // The sites whose rollups the moves changed.
    const sitesToRollUp: Array<SiteOfProject> = [];

    for (const previousItem of previousItemsDeepestFirst) {
      if (!previousItem.id || !updatedIds.has(previousItem.id.toString())) {
        continue;
      }

      const oldPath: string | null = previousItem.materializedPath || null;
      const newPath: string = MaterializedPathUtil.buildPath(
        parentChange.newParentPath,
        previousItem.id.toString(),
      );

      if (oldPath === newPath) {
        continue;
      }

      // Rebase the moved site itself...
      await this.updateColumnsByIdWithoutHooks({
        id: previousItem.id,
        data: {
          materializedPath: newPath,
          depth: MaterializedPathUtil.depthOf(newPath),
        },
      });

      // ...then its entire subtree in one prefix query.
      if (oldPath) {
        while (true) {
          const descendants: Array<Model> = await this.findBy({
            query: {
              projectId: previousItem.projectId!,
              materializedPath: this.pathStartsWith(oldPath),
            },
            select: {
              _id: true,
              materializedPath: true,
            },
            sort: {
              _id: SortOrder.Ascending,
            },
            limit: SUBTREE_REBASE_PAGE_SIZE,
            skip: 0,
            props: {
              isRoot: true,
            },
          });

          for (const descendant of descendants) {
            if (
              !descendant.id ||
              !descendant.materializedPath ||
              descendant.id.toString() === previousItem.id.toString()
            ) {
              continue;
            }

            const rebasedPath: string = MaterializedPathUtil.rebasePaths(
              oldPath,
              newPath,
              [descendant.materializedPath],
            )[0]!;

            await this.updateColumnsByIdWithoutHooks({
              id: descendant.id,
              data: {
                materializedPath: rebasedPath,
                depth: MaterializedPathUtil.depthOf(rebasedPath),
              },
            });
          }

          if (descendants.length < SUBTREE_REBASE_PAGE_SIZE) {
            break;
          }
        }
      }

      /*
       * Moving a subtree changes the rollup of both the new ancestor chain
       * (via the moved site) and the old one (via the old parent).
       */
      if (previousItem.projectId) {
        sitesToRollUp.push({
          projectId: previousItem.projectId,
          siteId: previousItem.id,
        });

        if (previousItem.parentSiteId) {
          sitesToRollUp.push({
            projectId: previousItem.projectId,
            siteId: previousItem.parentSiteId,
          });
        }
      }
    }

    /*
     * Asked for once every move is written, so the sites are rolled up in
     * the tree as it now is. Rollup failures must never fail the move
     * itself - the cron backstop reconciles.
     */
    if (sitesToRollUp.length > 0) {
      try {
        await this.requestRollupsForSitesAndAncestors(sitesToRollUp);
      } catch (error) {
        logger.error(
          `NetworkSiteService.onUpdateSuccess: could not ask for the rollups after a site move: ${error}`,
          {
            siteIds: sitesToRollUp
              .map((site: SiteOfProject): string => {
                return site.siteId.toString();
              })
              .join(","),
          } as LogAttributes,
        );
      }
    }

    return onUpdate;
  }

  /*
   * Deletes are hard deletes, so the rows' hierarchy state has to be captured
   * before they disappear. Scoped to the caller's tenant, as the delete's own
   * permission check scopes it, because this hook runs before that check.
   */
  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    // The sites the delete removes, and the delete held to them.
    const sitesToDelete: Array<Model> = await this.findRowsAndHoldDeleteToThem(
      deleteBy,
      {
        _id: true,
        projectId: true,
        parentSiteId: true,
        materializedPath: true,
      },
    );

    const deletingSiteIds: Set<string> = new Set(
      sitesToDelete
        .map((site: Model): string | null => {
          return site.id ? normalizeId(site.id) : null;
        })
        .filter((siteId: string | null): siteId is string => {
          return Boolean(siteId);
        }),
    );

    const deletingSiteIdList: Array<string> = Array.from(deletingSiteIds);
    const deletingProjectIdList: Array<string> = Array.from(
      new Set(
        sitesToDelete
          .map((site: Model): string | null => {
            return site.projectId ? normalizeId(site.projectId) : null;
          })
          .filter((projectId: string | null): projectId is string => {
            return Boolean(projectId);
          }),
      ),
    );

    /*
     * Reject the delete unless every direct child is part of this same bulk
     * delete.
     *
     * This used to be argued from the type rule - promoting an orphan to root
     * or to its grandparent was said to be impossible without breaking its
     * type. That argument no longer holds: a parent is optional now, and a
     * grandparent is usually a legal parent. The guard stays on its own terms.
     * Deleting one site is not permission to silently restructure the tree
     * underneath it, and the operator, not the repair loop, should decide
     * where those sites belong.
     *
     * Parent ids and result rows are both batched so neither a wide delete nor
     * a wide site is silently truncated at a service query limit.
     *
     * A child deleted before counts too: its row still names its parent, and
     * the foreign key (parentSiteId, NO ACTION) would refuse the DELETE
     * anyway, with the database's generic "records still reference it"
     * message. Refusing here gives the answer a live child gets, and counts
     * the same rows as the retention purge's choice (NetworkSiteLeafPurge).
     * A child the same delete removes holds nothing, so a closed cycle the
     * purge removes in one delete goes whole.
     */
    for (
      let parentIdOffset: number = 0;
      parentIdOffset < deletingSiteIdList.length;
      parentIdOffset += DIRECT_CHILD_TYPE_VALIDATION_PAGE_SIZE
    ) {
      const parentIdBatch: Array<string> = deletingSiteIdList.slice(
        parentIdOffset,
        parentIdOffset + DIRECT_CHILD_TYPE_VALIDATION_PAGE_SIZE,
      );
      let childSkip: number = 0;

      while (true) {
        const directChildren: Array<Model> = await this.findByWithDeleted({
          query: {
            projectId: QueryHelper.any(deletingProjectIdList),
            parentSiteId: QueryHelper.any(parentIdBatch),
          },
          select: {
            _id: true,
            parentSiteId: true,
          },
          sort: {
            _id: SortOrder.Ascending,
          },
          limit: DIRECT_CHILD_TYPE_VALIDATION_PAGE_SIZE,
          skip: childSkip,
          props: {
            isRoot: true,
          },
        });

        const hasSurvivingChild: boolean = directChildren.some(
          (child: Model): boolean => {
            return !child.id || !deletingSiteIds.has(normalizeId(child.id));
          },
        );

        if (hasSurvivingChild) {
          throw new BadDataException(
            "A network site with child sites cannot be deleted. Move or delete its child sites first.",
          );
        }

        if (directChildren.length < DIRECT_CHILD_TYPE_VALIDATION_PAGE_SIZE) {
          break;
        }

        childSkip += directChildren.length;
      }
    }

    const carryForward: DeleteCarryForward = {
      sitesToDelete: sitesToDelete,
    };

    return { deleteBy, carryForward };
  }

  /*
   * New schemas use a non-nullifying foreign key and onBeforeDelete rejects
   * surviving children, so this repair is normally a no-op. Keep it as a
   * defensive bridge for a database that has not applied the FK migration
   * yet, or for a legacy write already in flight during an upgrade: reattach
   * any detached children and rebase their subtree paths so parentSiteId and
   * materializedPath agree.
   */
  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    itemIdsBeforeDelete: Array<ObjectID>,
  ): Promise<OnDelete<Model>> {
    // A site gone takes its default credential profile from every probe that had it (#12308).
    if (itemIdsBeforeDelete.length > 0) {
      await SnmpTrapReceiverUsersGeneration.bumpEveryProbe();
    }

    const carryForward: DeleteCarryForward | null =
      (onDelete.carryForward as DeleteCarryForward | null) || null;

    if (!carryForward) {
      return onDelete;
    }

    // Only rows the permission-checked delete actually removed.
    const deletedIds: Set<string> = new Set(
      itemIdsBeforeDelete.map((id: ObjectID) => {
        return id.toString();
      }),
    );

    for (const deletedSite of carryForward.sitesToDelete) {
      if (
        !deletedSite.id ||
        !deletedSite.projectId ||
        !deletedIds.has(deletedSite.id.toString())
      ) {
        continue;
      }

      /*
       * Repair failures must never fail the delete itself - the row is
       * already gone, and getMaterializedPathForSite self-heals a stranded
       * path on next use.
       */
      try {
        await this.reattachOrphanedSubtree(deletedSite);
      } catch (error) {
        logger.error(
          `NetworkSiteService.onDeleteSuccess: subtree repair after deleting site ${deletedSite.id.toString()} failed: ${error}`,
          {
            projectId: deletedSite.projectId.toString(),
            siteId: deletedSite.id.toString(),
          } as LogAttributes,
        );
      }
    }

    return onDelete;
  }

  /*
   * Rewrites the deleted site's former subtree so the '/deletedId/' segment
   * is dropped from every path, and re-points its direct children at the
   * deleted site's parent.
   *
   * onBeforeDelete refuses a delete that would leave a surviving child, so
   * this only runs for rows that got past it - a hard delete, or a child
   * created in the window between the check and the write. It writes the
   * promotion without re-checking the placement rule: the grandparent it
   * promotes to is almost always legal, the alternative is leaving a site
   * pointing at a row that no longer exists, and the result is visible and
   * fixable in the parent picker. A repair prefers a whole tree to a
   * perfectly modelled one.
   */
  private async reattachOrphanedSubtree(deletedSite: Model): Promise<void> {
    const oldPath: string | null = deletedSite.materializedPath || null;

    if (!oldPath || !deletedSite.id) {
      return;
    }

    const parentPath: string | null = deletedSite.parentSiteId
      ? await this.getMaterializedPathForSite(deletedSite.parentSiteId)
      : null;

    const deletedDepth: number =
      MaterializedPathUtil.segmentsOf(oldPath).length;

    while (true) {
      const descendants: Array<Model> = await this.findBy({
        query: {
          projectId: deletedSite.projectId!,
          materializedPath: this.pathStartsWith(oldPath),
        },
        select: {
          _id: true,
          materializedPath: true,
        },
        sort: {
          _id: SortOrder.Ascending,
        },
        limit: SUBTREE_REBASE_PAGE_SIZE,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

      for (const descendant of descendants) {
        if (
          !descendant.id ||
          !descendant.materializedPath ||
          descendant.id.toString() === deletedSite.id.toString()
        ) {
          continue;
        }

        const tailSegments: Array<string> = MaterializedPathUtil.segmentsOf(
          descendant.materializedPath,
        ).slice(deletedDepth);

        if (tailSegments.length === 0) {
          continue;
        }

        let rebasedPath: string | null = parentPath;
        for (const segment of tailSegments) {
          rebasedPath = MaterializedPathUtil.buildPath(rebasedPath, segment);
        }

        const updateData: Record<string, unknown> = {
          materializedPath: rebasedPath!,
          depth: MaterializedPathUtil.depthOf(rebasedPath!),
        };

        // A direct child is the one the FK just detached - give it a parent back.
        if (tailSegments.length === 1) {
          updateData["parentSiteId"] = deletedSite.parentSiteId || null;
        }

        await this.updateColumnsByIdWithoutHooks({
          id: descendant.id,
          data: updateData as any,
        });
      }

      if (descendants.length < SUBTREE_REBASE_PAGE_SIZE) {
        break;
      }
    }

    /*
     * The deleted site's own devices were detached by their FK too, so the
     * surviving ancestor chain's rollup is now stale.
     */
    if (deletedSite.parentSiteId && deletedSite.projectId) {
      await this.requestRollupsForSitesAndAncestors([
        {
          projectId: deletedSite.projectId,
          siteId: deletedSite.parentSiteId,
        },
      ]);
    }
  }

  /*
   * Returns the site's materialized path, rebuilding (and persisting) it by
   * walking up the parent chain when the stored value is missing OR no longer
   * agrees with parentSiteId - a row created before path maintenance existed,
   * one whose maintenance write failed, or one stranded by a deleted
   * ancestor, self-heals on first use.
   */
  @CaptureSpan()
  public async getMaterializedPathForSite(
    siteId: ObjectID,
  ): Promise<string | null> {
    const site: Model | null = await this.findOneById({
      id: siteId,
      select: {
        _id: true,
        parentSiteId: true,
        materializedPath: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!site || !site.id) {
      return null;
    }

    if (site.materializedPath && this.isPathConsistent(site)) {
      return site.materializedPath;
    }

    /*
     * Walk up until a parent with a stored path (or a root) is found. The
     * visited set guards against pre-existing cycles in the data - without
     * it a corrupted parent chain would loop forever.
     */
    const chain: Array<Model> = [site];
    const visited: Set<string> = new Set([site.id.toString()]);
    let prefixPath: string | null = null;

    let cursor: Model = site;
    while (cursor.parentSiteId) {
      if (visited.has(cursor.parentSiteId.toString())) {
        logger.error(
          `NetworkSiteService.getMaterializedPathForSite: cycle detected in parent chain of site ${siteId.toString()}; treating ${cursor.id?.toString()} as a root.`,
        );
        break;
      }

      const parent: Model | null = await this.findOneById({
        id: cursor.parentSiteId,
        select: {
          _id: true,
          parentSiteId: true,
          materializedPath: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (!parent || !parent.id) {
        break;
      }

      // A stale ancestor path would poison every path rebuilt from it.
      if (parent.materializedPath && this.isPathConsistent(parent)) {
        prefixPath = parent.materializedPath;
        break;
      }

      visited.add(parent.id.toString());
      chain.push(parent);
      cursor = parent;
    }

    // Fold back down, persisting the healed paths as we go.
    let path: string | null = prefixPath;
    for (let i: number = chain.length - 1; i >= 0; i--) {
      const chainSite: Model = chain[i]!;
      path = MaterializedPathUtil.buildPath(path, chainSite.id!.toString());
      await this.updateColumnsByIdWithoutHooks({
        id: chainSite.id!,
        data: {
          materializedPath: path,
          depth: MaterializedPathUtil.depthOf(path),
        },
      });
    }

    return path;
  }

  // Ancestor IDs from root to direct parent (excludes the site itself).
  @CaptureSpan()
  public async getAncestorIds(siteId: ObjectID): Promise<Array<ObjectID>> {
    const path: string | null = await this.getMaterializedPathForSite(siteId);
    if (!path) {
      return [];
    }

    return MaterializedPathUtil.segmentsOf(path)
      .filter((segment: string) => {
        return segment !== siteId.toString();
      })
      .map((segment: string) => {
        return new ObjectID(segment);
      });
  }

  /*
   * Strict descendant IDs (excludes the site itself), via path prefix query.
   * projectId is required by every production caller: without it the prefix
   * scan has no indexable predicate and reads every tenant's rows.
   */
  @CaptureSpan()
  public async getDescendantSiteIds(
    siteId: ObjectID,
    projectId?: ObjectID | undefined,
  ): Promise<Array<ObjectID>> {
    const path: string | null = await this.getMaterializedPathForSite(siteId);
    if (!path) {
      return [];
    }

    const query: Query<Model> = {
      materializedPath: this.pathStartsWith(path),
    };

    if (projectId) {
      query.projectId = projectId;
    }

    const descendants: Array<Model> = await this.findBy({
      query: query,
      select: {
        _id: true,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    return descendants
      .filter((descendant: Model) => {
        return descendant.id && descendant.id.toString() !== siteId.toString();
      })
      .map((descendant: Model) => {
        return descendant.id!;
      });
  }

  /*
   * Which of `siteIds` have a site under them, deleted ones included: a
   * deleted child still names its parent until the retention purge removes
   * it, and a delete of the parent is refused until then (onBeforeDelete).
   * Ids in lower case. Read as OneUptime: a child the caller may not read
   * holds its parent all the same (NetworkSiteUsage).
   */
  @CaptureSpan()
  public async findSiteIdsWithChildren(data: {
    projectId: ObjectID;
    siteIds: Array<string>;
  }): Promise<Set<string>> {
    const parents: Set<string> = new Set<string>();
    const asked: Set<string> = new Set<string>(
      data.siteIds.map((siteId: string): string => {
        return siteId.toLowerCase();
      }),
    );
    const askedList: Array<string> = Array.from(asked);

    for (
      let offset: number = 0;
      offset < askedList.length;
      offset += DIRECT_CHILD_TYPE_VALIDATION_PAGE_SIZE
    ) {
      const batch: Array<string> = askedList.slice(
        offset,
        offset + DIRECT_CHILD_TYPE_VALIDATION_PAGE_SIZE,
      );
      let skip: number = 0;

      while (true) {
        const children: Array<Model> = await this.findByWithDeleted({
          query: {
            projectId: data.projectId,
            parentSiteId: QueryHelper.any(batch),
          },
          select: {
            _id: true,
            parentSiteId: true,
          },
          sort: {
            _id: SortOrder.Ascending,
          },
          limit: DIRECT_CHILD_TYPE_VALIDATION_PAGE_SIZE,
          skip: skip,
          props: {
            isRoot: true,
          },
        });

        for (const child of children) {
          const parentId: string =
            child.parentSiteId?.toString().toLowerCase() || "";

          if (asked.has(parentId)) {
            parents.add(parentId);
          }
        }

        if (children.length < DIRECT_CHILD_TYPE_VALIDATION_PAGE_SIZE) {
          break;
        }

        skip += children.length;
      }
    }

    return parents;
  }

  /*
   * Every site id in the subtrees rooted at `siteIds`, INCLUDING the roots
   * themselves.
   *
   * Two statements regardless of how many roots are passed: one to read the
   * roots' materialized paths, one prefix scan OR-ing those paths together.
   * The obvious loop over getDescendantSiteIds is two statements PER root,
   * and the caller that needs this - expanding a maintenance window attached
   * to a Region into the units it covers - can legitimately be handed
   * hundreds of roots.
   *
   * Roots whose row is missing or whose path is unset contribute only
   * themselves: a site with no path has no discoverable subtree, and
   * silently dropping it would quietly un-cover a maintenance window.
   */
  @CaptureSpan()
  public async getSubtreeSiteIds(data: {
    siteIds: Array<ObjectID>;
    projectId: ObjectID;
  }): Promise<Set<string>> {
    const result: Set<string> = new Set<string>();

    for (const siteId of data.siteIds) {
      result.add(siteId.toString());
    }

    if (result.size === 0) {
      return result;
    }

    const roots: Array<Model> = await this.findBy({
      query: {
        projectId: data.projectId,
        _id: QueryHelper.any(data.siteIds),
      },
      select: {
        _id: true,
        materializedPath: true,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    const paths: Array<string> = [];

    for (const root of roots) {
      if (root.materializedPath) {
        paths.push(root.materializedPath);
      }
    }

    if (paths.length === 0) {
      return result;
    }

    const descendants: Array<Model> = await this.findBy({
      query: {
        projectId: data.projectId,
        materializedPath: this.pathStartsWithAny(paths),
      },
      select: {
        _id: true,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    for (const descendant of descendants) {
      if (descendant.id) {
        result.add(descendant.id.toString());
      }
    }

    return result;
  }

  /*
   * ------------------------------------------------------------------
   * Persisted rollup engine
   * ------------------------------------------------------------------
   */

  /*
   * Recomputes the rollup for one site from the devices in its subtree,
   * persisting currentMonitorStatusId + lastRollupAt and keeping the
   * NetworkSiteStatusTimeline in sync (close the open row, open a new one)
   * whenever the status actually changes.
   *
   * WHICH rule turns those devices into one status is the site's own
   * healthRollupPolicy - worst-of by default, or a share-of-devices-down
   * threshold. See Types/NetworkSite/SiteHealthRollupPolicy.
   *
   * Descendants inside an ongoing scheduled maintenance window are dropped
   * from the subtree first, so planned work on one unit does not turn its
   * region red. The maintained site's OWN rollup keeps every device,
   * including its own: someone looking at that unit must still see it is
   * down. See NetworkSiteMaintenanceSuppression.
   */
  @CaptureSpan()
  public async recomputeRollupForSite(siteId: ObjectID): Promise<void> {
    const site: Model | null = await this.findOneById({
      id: siteId,
      select: {
        _id: true,
        projectId: true,
        currentMonitorStatusId: true,
        name: true,
        shouldAlertWhenUnhealthy: true,
        alertSeverityId: true,
        currentActiveAlertId: true,
        healthRollupPolicy: true,
        offlineThresholdPercent: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!site || !site.id || !site.projectId) {
      return;
    }

    const subtreeSiteIds: Array<ObjectID> = [
      site.id,
      ...(await this.getDescendantSiteIds(site.id, site.projectId)),
    ];

    /*
     * Sites silenced by an ongoing maintenance window. A site that is itself
     * inside one suppresses nothing - not even its own descendants - because
     * its rollup is supposed to show the planned outage. Only an ancestor
     * looking down past a maintained subtree drops it.
     */
    const maintainedSiteIds: Set<string> =
      await NetworkSiteMaintenanceSuppression.getSiteIdsUnderOngoingMaintenance(
        site.projectId,
      );

    const isSiteUnderMaintenance: boolean = maintainedSiteIds.has(
      site.id.toString(),
    );

    const suppressesDescendants: boolean =
      !isSiteUnderMaintenance && maintainedSiteIds.size > 0;

    const contributingSiteIds: Array<ObjectID> = suppressesDescendants
      ? subtreeSiteIds.filter((id: ObjectID) => {
          return !maintainedSiteIds.has(id.toString());
        })
      : subtreeSiteIds;

    /*
     * The suppressed part of THIS subtree. Their devices do not vote, but
     * they are still counted, because a share needs a denominator that does
     * not move when a window opens - see SiteStatusRollupUtil.
     * deviceHealthShare for what goes wrong otherwise.
     */
    const suppressedSiteIds: Array<ObjectID> = suppressesDescendants
      ? subtreeSiteIds.filter((id: ObjectID) => {
          return maintainedSiteIds.has(id.toString());
        })
      : [];

    const now: Date = OneUptimeDate.getCurrentDate();

    /*
     * The subtree's devices, as health BUCKETS rather than rows.
     *
     * This used to read the devices themselves, capped at LIMIT_MAX. A
     * franchise estate whose root site has more than ten thousand devices
     * under it therefore rolled up from an arbitrary ten-thousand-row sample:
     * the one dark switch in store 12,000 could not turn its region red, and
     * nothing said so. Bucketing runs over the whole subtree however large it
     * is, and returns a handful of rows to classify.
     *
     * Archived devices are decommissioned: they keep their siteId but must
     * not vote in the rollup. An archived, never-monitored device otherwise
     * falls through to the freshness fallback (stale lastSeenAt -> Offline)
     * and pins its whole ancestor chain red forever, with the drill-down
     * showing zero devices because that query excludes archived rows.
     */
    const deviceGroups: Array<DeviceHealthGroup> =
      await NetworkDeviceService.getHealthGroupsForSites({
        projectId: site.projectId,
        siteIds: contributingSiteIds,
        // When the answer can next change with no event (#12374).
        withFreshUntil: true,
        now: now,
        props: {
          isRoot: true,
        },
      });

    /*
     * When the stale-rollup sweep next rolls this site up, if nothing marks
     * it due first: when one of the voting devices on the freshness
     * fallback goes stale, or the site's safety net (NetworkSiteRollupDue).
     * A maintained descendant's devices are left out: their staleness moves
     * them between up and down, both of which only pad the share, and the
     * window's end marks the site due anyway.
     */
    const dueAt: Date = nextRollupDueAt({
      siteId: site.id,
      groups: deviceGroups,
      now: now,
    });

    /*
     * One extra aggregate, and only while a window is actually running: the
     * common path (no ongoing maintenance anywhere in the project) skips it
     * entirely. Classified below, once the status ladder is known.
     */
    const suppressedGroups: Array<DeviceHealthGroup> =
      suppressedSiteIds.length > 0
        ? await NetworkDeviceService.getHealthGroupsForSites({
            projectId: site.projectId,
            siteIds: suppressedSiteIds,
            now: now,
            props: {
              isRoot: true,
            },
          })
        : [];

    const statuses: Array<MonitorStatus> = await MonitorStatusService.findBy({
      query: {
        projectId: site.projectId,
      },
      select: {
        _id: true,
        name: true,
        priority: true,
        isOperationalState: true,
        isOfflineState: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    const priorityByStatusId: Map<string, number> = new Map();
    const isOperationalByStatusId: Map<string, boolean> = new Map();
    let operationalStatus: RollupStatusOption | null = null;
    let offlineStatus: RollupStatusOption | null = null;
    /*
     * The rung between the two, for the threshold policy: the WORST status
     * that is neither operational nor offline (highest priority wins, the
     * same direction worst-of reads the ladder). Projects that never created
     * one leave this null and "some devices down" falls through to offline.
     */
    let degradedStatus: RollupStatusOption | null = null;

    for (const status of statuses) {
      if (!status.id || typeof status.priority !== "number") {
        continue;
      }
      priorityByStatusId.set(status.id.toString(), status.priority);
      isOperationalByStatusId.set(
        status.id.toString(),
        Boolean(status.isOperationalState),
      );
      if (status.isOperationalState && !operationalStatus) {
        operationalStatus = {
          monitorStatusId: status.id.toString(),
          priority: status.priority,
        };
      }
      if (status.isOfflineState && !offlineStatus) {
        offlineStatus = {
          monitorStatusId: status.id.toString(),
          priority: status.priority,
        };
      }
      if (
        !status.isOperationalState &&
        !status.isOfflineState &&
        (!degradedStatus || status.priority > degradedStatus.priority)
      ) {
        degradedStatus = {
          monitorStatusId: status.id.toString(),
          priority: status.priority,
        };
      }
    }

    /*
     * The middle rung has to sit BELOW the offline rung, or the ladder is
     * upside down. A project is free to define a status that is neither
     * operational nor offline and give it a priority ABOVE its offline row
     * ("Critical", say, at priority 4 next to Offline at 3) — and then a
     * sub-threshold outage would stamp the WORSE status while crossing the
     * threshold stamped the milder one. Nothing stops a project doing that,
     * so the rollup has to.
     */
    if (
      degradedStatus &&
      offlineStatus &&
      degradedStatus.priority >= offlineStatus.priority
    ) {
      let milder: RollupStatusOption | null = null;
      for (const status of statuses) {
        if (
          !status.id ||
          typeof status.priority !== "number" ||
          status.isOperationalState ||
          status.isOfflineState ||
          status.priority >= offlineStatus.priority
        ) {
          continue;
        }
        if (!milder || status.priority > milder.priority) {
          milder = {
            monitorStatusId: status.id.toString(),
            priority: status.priority,
          };
        }
      }
      degradedStatus = milder;
    }

    const deviceStates: Array<DeviceHealthState> = deviceGroups.map(
      (group: DeviceHealthGroup) => {
        return deviceRollupStateForGroup({
          group: group,
          monitorStatusPriority: group.monitorStatusId
            ? priorityByStatusId.get(group.monitorStatusId)
            : undefined,
          monitorStatusIsOperational: group.monitorStatusId
            ? isOperationalByStatusId.get(group.monitorStatusId)
            : undefined,
          now: now,
        });
      },
    );

    /*
     * Sized with SiteStatusRollupUtil's own rule, not by summing
     * `deviceCount`.
     *
     * A suppressed bucket of never-polled devices has a count like any
     * other, but the share deliberately drops never-reported devices from
     * BOTH sides of the fraction. Adding their raw count back as
     * "suppressed" would pad the denominator with devices nothing was ever
     * measuring — a region with 200 undiscovered devices under a window and
     * 6 of 10 real ones dark would read 2.9% and call itself Degraded while
     * more than half of everything that has ever answered is offline.
     */
    const suppressedDeviceCount: number =
      SiteStatusRollupUtil.reportingDeviceCount(
        suppressedGroups.map((group: DeviceHealthGroup) => {
          return deviceRollupStateForGroup({
            group: group,
            monitorStatusPriority: group.monitorStatusId
              ? priorityByStatusId.get(group.monitorStatusId)
              : undefined,
            monitorStatusIsOperational: group.monitorStatusId
              ? isOperationalByStatusId.get(group.monitorStatusId)
              : undefined,
            now: now,
          });
        }),
        now,
      );

    const rolledUpStatusId: string | null = SiteStatusRollupUtil.rollupStatus({
      policy: parseSiteHealthRollupPolicy(site.healthRollupPolicy),
      deviceStates: deviceStates,
      ladder: {
        operationalStatus: operationalStatus,
        degradedStatus: degradedStatus,
        offlineStatus: offlineStatus,
      },
      offlineThresholdPercent: site.offlineThresholdPercent,
      suppressedDeviceCount: suppressedDeviceCount,
      now: now,
    });
    const currentStatusId: string | null =
      site.currentMonitorStatusId?.toString() || null;

    /*
     * The subtree has devices and not one of them reports anything any
     * more - none has a verdict, and none is held back by a maintenance
     * window - while the site still holds the status they last rolled up
     * to. That status is frozen: nothing will ever move it again. It
     * happens when the monitor behind every device here has its monitoring
     * turned off or is archived (issue #6965), or was deleted. So the site
     * goes back to no status, and its open alert is resolved - as
     * MonitorTurnedOff resolves a monitor's own - rather than an "Offline"
     * nothing checks staying on the map and the alert staying open. A
     * device that reports again rolls the site up again, and opens a new
     * alert if it is unhealthy.
     *
     * Only then. A subtree with no devices at all keeps its status, as it
     * always has; so does a project whose statuses could not be read, as
     * a stamp is only a verdict once its status row is known - a device
     * with one would otherwise read as one that reports nothing.
     */
    if (
      !rolledUpStatusId &&
      currentStatusId &&
      deviceStates.length > 0 &&
      priorityByStatusId.size > 0 &&
      suppressedDeviceCount === 0 &&
      SiteStatusRollupUtil.reportingDeviceCount(deviceStates, now) === 0
    ) {
      await this.clearStatusNothingReports({
        site: site,
        now: now,
        nextRollupDueAt: dueAt,
      });
      return;
    }

    // Nothing to change -> leave the status alone, just stamp the run.
    if (!rolledUpStatusId || rolledUpStatusId === currentStatusId) {
      await this.updateColumnsByIdWithoutHooks({
        id: site.id,
        data: {
          lastRollupAt: now,
          nextRollupDueAt: dueAt,
        },
      });
      return;
    }

    await this.updateColumnsByIdWithoutHooks({
      id: site.id,
      data: {
        currentMonitorStatusId: new ObjectID(rolledUpStatusId),
        lastRollupAt: now,
        nextRollupDueAt: dueAt,
      },
    });

    // Close every open timeline row, then open one for the new status.
    await NetworkSiteStatusTimelineService.updateBy({
      query: {
        siteId: site.id,
        endsAt: QueryHelper.isNull(),
      },
      data: {
        endsAt: now,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    const timeline: NetworkSiteStatusTimeline = new NetworkSiteStatusTimeline();
    timeline.projectId = site.projectId;
    timeline.siteId = site.id;
    timeline.monitorStatusId = new ObjectID(rolledUpStatusId);
    timeline.startsAt = now;

    await NetworkSiteStatusTimelineService.create({
      data: timeline,
      props: {
        isRoot: true,
      },
    });

    /*
     * Site alerting rides the same transition the timeline records. Alert
     * bookkeeping must never break the rollup itself.
     */
    try {
      await this.syncSiteAlertForStatusTransition({
        site: site,
        newStatus:
          statuses.find((status: MonitorStatus) => {
            return status.id?.toString() === rolledUpStatusId;
          }) || null,
      });
    } catch (err) {
      logger.error(
        `Network site rollup: error syncing alert for site ${site.id.toString()}:`,
      );
      logger.error(err);
    }
  }

  /*
   * A site nothing at it reports on any more (see recomputeRollupForSite)
   * goes back to no status: the status, the open timeline row and the
   * tracked alert all end now. The alert is resolved with the reason, and
   * the tracked id is cleared, so the next transition to an unhealthy
   * status opens a new one. Alert bookkeeping never breaks the rollup.
   */
  private async clearStatusNothingReports(data: {
    site: Model;
    now: Date;
    nextRollupDueAt: Date;
  }): Promise<void> {
    const site: Model = data.site;

    if (!site.id || !site.projectId) {
      return;
    }

    await this.updateColumnsByIdWithoutHooks({
      id: site.id,
      data: {
        currentMonitorStatusId: null,
        lastRollupAt: data.now,
        nextRollupDueAt: data.nextRollupDueAt,
      },
    });

    await NetworkSiteStatusTimelineService.updateBy({
      query: {
        siteId: site.id,
        endsAt: QueryHelper.isNull(),
      },
      data: {
        endsAt: data.now,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    if (!site.currentActiveAlertId) {
      return;
    }

    try {
      await this.resolveSiteAlert({
        projectId: site.projectId,
        alertId: site.currentActiveAlertId,
        rootCause: getNothingReportsRootCause(site.name || "site"),
      });

      await this.updateColumnsByIdWithoutHooks({
        id: site.id,
        data: {
          currentActiveAlertId: null,
        },
      });
    } catch (err) {
      logger.error(
        `Network site rollup: error resolving the alert of site ${site.id.toString()}, which nothing reports on any more:`,
      );
      logger.error(err);
    }
  }

  /*
   * Opens an alert when a site's rollup TRANSITIONS to a non-operational
   * status (and alerting is enabled on the site), and auto-resolves that
   * alert when the site transitions back to operational. Transition-only
   * by design: enabling alerting on an already-unhealthy site arms the
   * next transition instead of retro-alerting, and a manually resolved
   * alert is not reopened until the site recovers and degrades again
   * (a transition clears the tracked id).
   */
  @CaptureSpan()
  private async syncSiteAlertForStatusTransition(data: {
    site: Model;
    newStatus: MonitorStatus | null;
  }): Promise<void> {
    const site: Model = data.site;

    if (!site.id || !site.projectId || !data.newStatus) {
      return;
    }

    const isNowOperational: boolean = Boolean(
      data.newStatus.isOperationalState,
    );

    // Recovery: resolve the open site alert, if one is tracked.
    if (isNowOperational) {
      if (!site.currentActiveAlertId) {
        return;
      }

      await this.resolveSiteAlert({
        projectId: site.projectId,
        alertId: site.currentActiveAlertId,
        rootCause:
          mdText`**Recovered:** Network site **${site.name || "site"}** rolled back up to ${data.newStatus.name || "an operational status"}.`.toString(),
      });

      await this.updateColumnsByIdWithoutHooks({
        id: site.id,
        data: {
          currentActiveAlertId: null,
        },
      });

      return;
    }

    // Degradation between two unhealthy statuses keeps the existing alert.
    if (
      !site.shouldAlertWhenUnhealthy ||
      site.currentActiveAlertId ||
      DisableAutomaticAlertCreation
    ) {
      return;
    }

    let alertSeverityId: ObjectID | undefined = site.alertSeverityId;

    if (!alertSeverityId) {
      // Same default the monitor alert path uses: the most severe first.
      const severity: AlertSeverity | null =
        await AlertSeverityService.findOneBy({
          query: {
            projectId: site.projectId,
            // A default OneUptime picks itself: never an archived severity.
            isArchived: false,
          },
          sort: {
            order: SortOrder.Ascending,
          },
          select: {
            _id: true,
          },
          props: {
            isRoot: true,
          },
        });

      if (!severity || !severity.id) {
        logger.warn(
          `Network site alerting: project ${site.projectId.toString()} has no alert severity; skipping site alert.`,
        );
        return;
      }

      alertSeverityId = severity.id;
    }

    const statusName: string = data.newStatus.name || "Unhealthy";

    const alert: Alert = new Alert();
    alert.projectId = site.projectId;
    alert.title = `Network site ${site.name || site.id.toString()} is ${statusName}`;
    alert.description = mdText`The health rollup of network site **${
      site.name || site.id.toString()
    }** changed to **${statusName}**, rolled up from the devices at this site and every site below it. This alert auto-resolves when the site rolls back up to an operational status.`.toString();
    alert.alertSeverityId = alertSeverityId;
    alert.rootCause =
      mdText`Network site **${site.name || site.id.toString()}** rolled up to **${statusName}**.`.toString();

    /*
     * The site's owners own its alert (#10188), so they hear of it. They go
     * with the create (#12642): the alert's own first steps add them,
     * notified, before its owners' "Alert Created" notification goes out
     * (CreatedNotificationHold), and its follow-up job adds them should this
     * server stop right after the create (RecordCreatedFollowUp). Added once
     * the create had returned, a stop in between lost them.
     */
    const owners: NetworkSiteOwners | null =
      await this.readSiteOwnersForAlert(site);

    const createdAlert: Alert = await AlertService.create({
      data: alert,
      miscDataProps: owners
        ? HandedOverOwners.toMiscDataProps({
            userIds: owners.ownerUserIds,
            teamIds: owners.ownerTeamIds,
          })
        : {},
      props: {
        isRoot: true,
      },
    });

    if (createdAlert.id) {
      await this.updateColumnsByIdWithoutHooks({
        id: site.id,
        data: {
          currentActiveAlertId: createdAlert.id,
        },
      });
    }
  }

  /*
   * Who owns a site, for the alert it raises. A failed read never costs the
   * site its alert: logged, and the alert is raised without them, to the
   * project's owners as an alert nobody owns is.
   */
  private async readSiteOwnersForAlert(
    site: Model,
  ): Promise<NetworkSiteOwners | null> {
    if (!site.id || !site.projectId) {
      return null;
    }

    try {
      return await NetworkSiteOwnerUserService.getSiteOwners({
        projectId: site.projectId,
        networkSiteId: site.id,
      });
    } catch (err) {
      logger.error(
        `Network site alerting: could not read the owners of site ${site.id.toString()}; its alert is raised without them.`,
      );
      logger.error(err);
      return null;
    }
  }

  // Moves a site alert to the project's resolved state, if not already there.
  private async resolveSiteAlert(data: {
    projectId: ObjectID;
    alertId: ObjectID;
    rootCause: string;
  }): Promise<void> {
    const alert: Alert | null = await AlertService.findOneById({
      id: data.alertId,
      select: {
        _id: true,
        currentAlertStateId: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!alert || !alert.id) {
      // Deleted by hand — nothing to resolve.
      return;
    }

    const resolvedStateId: ObjectID =
      await AlertStateTimelineService.getResolvedStateIdForProject(
        data.projectId,
      );

    if (alert.currentAlertStateId?.toString() === resolvedStateId.toString()) {
      // Already resolved manually.
      return;
    }

    const alertStateTimeline: AlertStateTimeline = new AlertStateTimeline();
    alertStateTimeline.alertId = alert.id;
    alertStateTimeline.alertStateId = resolvedStateId;
    alertStateTimeline.projectId = data.projectId;
    alertStateTimeline.rootCause = data.rootCause;

    await AlertStateTimelineService.create({
      data: alertStateTimeline,
      props: {
        isRoot: true,
      },
    });
  }

  /*
   * The sites the stale-rollup sweep has rolled up
   * (NetworkSite:RecomputeStaleRollups), at most `limit`, in that order,
   * each with its project (#12374):
   *
   *   - every site never rolled up, the oldest first. A new site is due at
   *     once anyway, but it goes first: right after an upgrade every site is
   *     due, and a site that has never had a verdict must not wait behind
   *     the ones that only have an old one;
   *   - then the sites whose rollup is due (nextRollupDueAt): one of their
   *     devices went stale with no event to say so, or the safety net came
   *     round. The longest due first, so a sweep that cannot take them all
   *     leaves the newest for the next one.
   *
   * Every other change marks its sites due when it happens
   * (requestRollupsForSitesAndAncestors), so a site whose answer nothing
   * can change on its own is not read again until the safety net.
   */
  @CaptureSpan()
  public async findSitesDueForRollup(data: {
    limit: number;
    now: Date;
  }): Promise<Array<Model>> {
    const neverRolledUp: Array<Model> = await this.findBy({
      query: {
        lastRollupAt: QueryHelper.isNull(),
      },
      select: {
        _id: true,
        projectId: true,
      },
      sort: {
        createdAt: SortOrder.Ascending,
      },
      limit: data.limit,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    const remaining: number = data.limit - neverRolledUp.length;

    if (remaining <= 0) {
      return neverRolledUp;
    }

    const due: Array<Model> = await this.findBy({
      query: {
        nextRollupDueAt: QueryHelper.lessThanEqualTo(data.now),
        // Not the sites never rolled up: due from the moment they were made, they were taken above.
        lastRollupAt: QueryHelper.notNull(),
      },
      select: {
        _id: true,
        projectId: true,
      },
      sort: {
        nextRollupDueAt: SortOrder.Ascending,
      },
      limit: remaining,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    return [...neverRolledUp, ...due];
  }

  /*
   * Has these sites, and every site above them, rolled up by their
   * project's rollup job (NetworkSiteRollupQueue): marks them due, and the
   * job rolls up each due site and each site above them once, a few
   * seconds later, however many changes marked them.
   *
   * Every change to what a site rolls up asks here: a monitor's status
   * change, a probe's poll verdict that changes, a device added, archived,
   * restored, removed, moved or stamped again from its monitor, a site
   * moved or deleted, a rollup policy edited, a maintenance window starting
   * or ending. The stale-rollup sweep marks its sites due the same way. So
   * only the project's job rolls a site up, one job at a time per project,
   * and two rollups of one site never run at once (#12526). Two that did
   * could both read the site's old status and both write a transition: two
   * open timeline rows, or a second alert that took the site's
   * currentActiveAlertId from the first, which then never resolved.
   *
   * A project whose sites cannot be marked - no Valkey, or the queue cannot
   * take its job - has them rolled up here and now instead, each once.
   * Never throws: neither marking nor that pass does.
   */
  @CaptureSpan()
  public async requestRollupsForSitesAndAncestors(
    sites: Array<SiteOfProject>,
  ): Promise<void> {
    // Each project's sites, each once.
    const sitesByProject: Map<
      string,
      { projectId: ObjectID; siteIds: Map<string, ObjectID> }
    > = new Map();

    for (const site of sites) {
      const projectKey: string = site.projectId.toString();

      const project: { projectId: ObjectID; siteIds: Map<string, ObjectID> } =
        sitesByProject.get(projectKey) || {
          projectId: site.projectId,
          siteIds: new Map<string, ObjectID>(),
        };

      project.siteIds.set(site.siteId.toString(), site.siteId);
      sitesByProject.set(projectKey, project);
    }

    for (const project of sitesByProject.values()) {
      const siteIds: Array<ObjectID> = Array.from(project.siteIds.values());

      if (
        await NetworkSiteRollupQueue.markDue({
          projectId: project.projectId,
          siteIds: siteIds,
        })
      ) {
        continue;
      }

      await this.recomputeRollupsForSitesAndAncestors({ siteIds: siteIds });
    }
  }

  /*
   * Rolls up each of the sites, and each site above them, once, the lowest
   * first. Sites that share ancestors, such as the stores of one market,
   * roll the shared ones up once between them, not once each as walking
   * each site's chain would. Each rollup reads the devices of its whole
   * subtree, never the rollups below it, so the order is only the one a
   * single chain is walked in.
   *
   * Then each of `siteIdsAlone` by itself, without the sites above it: the
   * stale-rollup sweep's (#12374), each due on its own, as each site above
   * it is. One the walk above reached already is not rolled up again.
   *
   * Errors are logged per site and the rest go on. A site whose rollup
   * failed is due at once for the five-minute stale-rollup sweep
   * (markRollupDueNow), its backstop, as for a maintenance change.
   *
   * Once the deadline has passed, the sites not reached yet are returned
   * for the next run (recomputeDueRollups).
   */
  @CaptureSpan()
  public async recomputeRollupsForSitesAndAncestors(data: {
    siteIds: Array<ObjectID>;
    siteIdsAlone?: Array<ObjectID> | undefined;
    deadline?: JobDeadline | undefined;
  }): Promise<SiteRollupRun> {
    // Each site to roll up, by id, and how deep it sits: how many sites are above it.
    const depthBySiteId: Map<string, number> = new Map<string, number>();

    for (const siteId of data.siteIds) {
      const key: string = siteId.toString();

      /*
       * Already there as the ancestor of a site below it. That site's path
       * holds this site's whole path, so the sites above this one are
       * there too.
       */
      if (depthBySiteId.has(key)) {
        continue;
      }

      let ancestorIds: Array<ObjectID> = [];

      try {
        ancestorIds = await this.getAncestorIds(siteId);
      } catch (error) {
        logger.error(
          `NetworkSiteService.recomputeRollupsForSitesAndAncestors: could not read the sites above site ${key}, so it is rolled up without them: ${error}`,
          {
            siteId: key,
          } as LogAttributes,
        );
      }

      depthBySiteId.set(key, ancestorIds.length);

      // Root first: each ancestor's index is its depth.
      ancestorIds.forEach((ancestorId: ObjectID, depth: number): void => {
        if (!depthBySiteId.has(ancestorId.toString())) {
          depthBySiteId.set(ancestorId.toString(), depth);
        }
      });
    }

    // The deepest first; sites at one depth in the order they came.
    const ordered: Array<string> = Array.from(depthBySiteId.entries())
      .sort((a: [string, number], b: [string, number]): number => {
        return b[1] - a[1];
      })
      .map((entry: [string, number]): string => {
        return entry[0];
      });

    // Then the sites to roll up by themselves, each once, that the walk does not reach.
    const alone: Array<string> = Array.from(
      new Set(
        (data.siteIdsAlone || []).map((siteId: ObjectID): string => {
          return siteId.toString();
        }),
      ),
    ).filter((siteId: string): boolean => {
      return !depthBySiteId.has(siteId);
    });

    const toIds: (siteIds: Array<string>) => Array<ObjectID> = (
      siteIds: Array<string>,
    ): Array<ObjectID> => {
      return siteIds.map((siteId: string): ObjectID => {
        return new ObjectID(siteId);
      });
    };

    const sites: Array<string> = [...ordered, ...alone];
    let rolledUp: number = 0;

    for (let index: number = 0; index < sites.length; index++) {
      if (data.deadline?.hasPassed()) {
        return {
          rolledUp: rolledUp,
          notReached: toIds(ordered.slice(index)),
          ...(data.siteIdsAlone
            ? {
                notReachedAlone: toIds(
                  alone.slice(Math.max(index - ordered.length, 0)),
                ),
              }
            : {}),
        };
      }

      const siteId: string = sites[index]!;

      try {
        await this.recomputeRollupForSite(new ObjectID(siteId));
        rolledUp++;
      } catch (error) {
        logger.error(
          `NetworkSiteService.recomputeRollupsForSitesAndAncestors: rollup failed for site ${siteId}: ${error}`,
          {
            siteId: siteId,
          } as LogAttributes,
        );

        await this.markRollupDueNow(new ObjectID(siteId));
      }
    }

    return {
      rolledUp: rolledUp,
      notReached: [],
      ...(data.siteIdsAlone ? { notReachedAlone: [] } : {}),
    };
  }

  /*
   * A rollup that failed wrote nothing, so the site is not due again until
   * whatever its last rollup set - up to the safety net away (#12374). This
   * makes it due at once, for the stale-rollup sweep to try again on its
   * next run, as the sweep that rolled every site up used to. Never throws.
   */
  private async markRollupDueNow(siteId: ObjectID): Promise<void> {
    try {
      await this.updateColumnsByIdWithoutHooks({
        id: siteId,
        data: {
          nextRollupDueAt: OneUptimeDate.getCurrentDate(),
        },
      });
    } catch (error) {
      logger.error(
        `NetworkSiteService: could not mark site ${siteId.toString()} due for the stale-rollup sweep after its rollup failed: ${error}`,
        {
          siteId: siteId.toString(),
        } as LogAttributes,
      );
    }
  }

  /*
   * Makes every site of these projects due for the stale-rollup sweep, in
   * one statement (#12649). A site rolls up to one of its project's monitor
   * statuses, picked by their priorities and by which is the operational and
   * which the offline one (recomputeRollupForSite). So an edit to them can
   * change what every site of the project rolls up to while no device
   * changes, and nothing else marks the sites (MonitorStatusService). The
   * sweep then rolls them up, 500 a run, as it does any due site. Such edits
   * are rare and made by hand, so nothing finer is needed. Never throws: the
   * edit stands either way, and each site still comes due at its safety
   * net.
   */
  @CaptureSpan()
  public async markSitesOfProjectsDue(
    projectIds: Array<ObjectID | null | undefined>,
  ): Promise<void> {
    const ids: Array<string> = Array.from(
      new Set<string>(
        projectIds
          .filter((projectId: ObjectID | null | undefined): boolean => {
            return Boolean(projectId);
          })
          .map((projectId: ObjectID | null | undefined): string => {
            return projectId!.toString();
          }),
      ),
    );

    if (ids.length === 0) {
      return;
    }

    try {
      await this.getRepository().manager.query(MARK_SITES_OF_PROJECTS_DUE_SQL, [
        ids,
        OneUptimeDate.getCurrentDate(),
      ]);
    } catch (error) {
      logger.error(
        `NetworkSiteService: could not mark the sites of project(s) ${ids.join(", ")} due for the stale-rollup sweep after an edit to their monitor statuses: ${error}`,
        {
          projectId: ids[0],
        } as LogAttributes,
      );
    }
  }

  /*
   * The project's rollup job (NetworkSiteRollupQueue, #12355). It takes
   * every site whose rollup was marked due (requestRollupsForSitesAndAncestors),
   * and rolls up each of them and each site above them once - and each site
   * the stale-rollup sweep marked due by itself (#12374). Sites not reached
   * before the deadline are due again, and the project's next job is queued
   * for them.
   *
   * Throws when Valkey cannot be read or written, so BullMQ runs the job
   * again. The sites it took stay taken until then.
   */
  @CaptureSpan()
  public async recomputeDueRollups(data: {
    projectId: ObjectID;
    deadline?: JobDeadline | undefined;
  }): Promise<SiteRollupRun> {
    const siteIds: Array<ObjectID> = await NetworkSiteRollupQueue.takeDueSites(
      data.projectId,
    );
    const siteIdsAlone: Array<ObjectID> =
      await NetworkSiteRollupQueue.takeDueSitesAlone(data.projectId);

    if (siteIds.length === 0 && siteIdsAlone.length === 0) {
      return { rolledUp: 0, notReached: [] };
    }

    /*
     * Which sites are under maintenance is cached per process for a few
     * seconds. A window that has just started or ended marks its sites due
     * from the process that changed its state, which dropped its own cached
     * answer (recomputeRollupsAfterMaintenanceChange); the worker running
     * this job may still hold the answer from before. So each job reads it
     * afresh, once, and rolls those sites up against the window as it is
     * now.
     */
    NetworkSiteMaintenanceSuppression.invalidateCache(data.projectId);

    const run: SiteRollupRun = await this.recomputeRollupsForSitesAndAncestors({
      siteIds: siteIds,
      siteIdsAlone: siteIdsAlone,
      deadline: data.deadline,
    });

    await NetworkSiteRollupQueue.finish({
      projectId: data.projectId,
      notReached: run.notReached,
      notReachedAlone: run.notReachedAlone || [],
    });

    if (run.notReached.length > 0 || (run.notReachedAlone || []).length > 0) {
      // Out of time: the rest go on right after this job, not a burst later.
      await NetworkSiteRollupQueue.queueJob({
        projectId: data.projectId,
        delayInMs: 0,
      });
    }

    return run;
  }

  /*
   * Has the sites a maintenance window just started or stopped covering
   * rolled up again, by the project's rollup job
   * (requestRollupsForSitesAndAncestors): every site of each attached
   * site's subtree, and every site above them.
   *
   * The sites above an attached site stop or start counting its devices
   * (see recomputeRollupForSite), and the sites below it change verdict too
   * (below). Each is rolled up once, however many chains share it -
   * attaching a Region and one of its Markets to the same window shares
   * the Market's whole chain.
   *
   * Never throws for a rollup: the job logs a site that fails, and the
   * five-minute stale-rollup sweep is the backstop, so a maintenance event
   * never fails to start because one site's rollup did.
   */
  @CaptureSpan()
  public async recomputeRollupsAfterMaintenanceChange(data: {
    projectId: ObjectID;
    siteIds: Array<ObjectID>;
  }): Promise<void> {
    if (data.siteIds.length === 0) {
      return;
    }

    /*
     * The suppression set is cached for a few seconds; a window that has
     * just flipped state must not be rolled up against the previous
     * answer. This drops this process's; the project's job drops the
     * worker's before it rolls up (recomputeDueRollups).
     */
    NetworkSiteMaintenanceSuppression.invalidateCache(data.projectId);

    /*
     * Descendants of an attached site change verdict too, which is easy to
     * miss because the attached site itself does not. While the window runs,
     * a descendant D is maintained (coverage is inherited downward), so D
     * suppresses nothing of its own. The moment the window ends D stops
     * being maintained and starts suppressing ITS maintained descendants —
     * a different answer, from the same devices. Nested and overlapping
     * windows are ordinary on a franchise estate, so this is not a corner.
     */
    const subtreeIds: Set<string> = await this.getSubtreeSiteIds({
      siteIds: data.siteIds,
      projectId: data.projectId,
    });

    await this.requestRollupsForSitesAndAncestors(
      Array.from(subtreeIds).map((id: string): SiteOfProject => {
        return { projectId: data.projectId, siteId: new ObjectID(id) };
      }),
    );
  }

  /*
   * ------------------------------------------------------------------
   * Monitor status bridge
   * ------------------------------------------------------------------
   */

  /*
   * Called after a monitor's current status persists - from
   * MonitorStatusTimelineService.onCreateSuccess / onDeleteSuccess (the one
   * path every status change, probe-driven or manual, passes through) and
   * from MonitorService.refreshMonitorCurrentStatus when a repair moves the
   * id. Resolves which NetworkDevices these monitors report on, stamps those
   * devices' currentMonitorStatusId, then marks every affected site's rollup
   * due. The project's rollup job rolls up those sites and the sites above
   * them, once for a whole burst (NetworkSiteRollupQueue). Without Valkey or
   * the queue, they are rolled up here. Never throws - a rollup failure must
   * never break a monitor status change.
   *
   * A device is reached two ways, and both are checked:
   *
   *   - a Network Device monitor names it inside its step data. This is the
   *     SNMP path: the device is polled by its probe and the monitor exists
   *     to alert on what the walk reports.
   *   - the device points AT a monitor through monitorId. This is the
   *     monitor-backed path (monitoringMethod "Monitor") for gear that does
   *     not speak SNMP, so ANY monitor type qualifies — a Ping monitor on an
   *     access point is the whole point of it.
   *
   * What gets stamped depends on how the device is monitored:
   *
   *   - every device gets currentMonitorStatusId, which the pill, the site
   *     rollup and the topology node read.
   *   - a MONITOR-BACKED device also gets isReachable, derived from the
   *     status row (`!isOfflineState`, the same offline-end reading
   *     DeviceReachabilityUtil uses). Nothing polls such a device, so the
   *     column is NULL forever otherwise - and the device list's summary
   *     tiles and its Status filter count and filter on isReachable in SQL,
   *     which is why a bound ping-only device sat under "Pending" there while
   *     its own pill said Up. The server keeps the two in sync so the list
   *     agrees with itself.
   *   - an SNMP device's isReachable is left alone: the walk owns it
   *     (NetworkInventoryUtil.updateFromWalk), and a Network Device monitor
   *     going Degraded must not overwrite what the probe actually found.
   *
   * The status row is read at most once per call, and only when at least one
   * collected device is monitor-backed, so an all-SNMP estate costs no extra
   * query.
   *
   * A monitor that is not checked - its monitoring turned off, or archived
   * (MonitoringOff.isMonitored) - can still change status: by hand, or by an
   * incident someone declares on it. That status is no verdict on anything
   * (issue #6965), so:
   *
   *   - a monitor-backed device bound to it is stamped empty - no status,
   *     isReachable NULL, Pending - just as refreshStampedMonitorStatus
   *     stamps it, so its site rolls up without it;
   *   - a device it reaches only through its steps, or a probe-polled device
   *     that names it in monitorId, is not stamped at all: its poll decides
   *     its health, and the status a checked monitor stamped stays.
   */
  @CaptureSpan()
  public async onMonitorStatusChanged(data: {
    projectId: ObjectID;
    monitorIds: Array<ObjectID>;
    monitorStatusId: ObjectID;
  }): Promise<void> {
    try {
      if (data.monitorIds.length === 0) {
        return;
      }

      const monitors: Array<Monitor> = await MonitorService.findBy({
        query: {
          _id: QueryHelper.any(data.monitorIds),
          projectId: data.projectId,
          monitorType: MonitorType.NetworkDevice,
        },
        select: {
          _id: true,
          monitorType: true,
          monitorSteps: true,
          ...MONITORED_SELECT,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

      /*
       * Whether each monitor is checked, by id. The Network Device monitors
       * are known from the read above; any other monitor a device is bound
       * to is read below, once, and only if a device is bound to one.
       */
      const isMonitoredById: Map<string, boolean> = new Map<string, boolean>();

      for (const monitor of monitors) {
        if (monitor.id) {
          isMonitoredById.set(
            monitor.id.toString(),
            MonitoringOff.isMonitored(monitor),
          );
        }
      }

      // Only a checked Network Device monitor stamps the devices its steps name.
      const checkedNetworkDeviceMonitors: Array<Monitor> = monitors.filter(
        (monitor: Monitor): boolean => {
          return MonitoringOff.isMonitored(monitor);
        },
      );

      const referencedDeviceIds: Array<string> =
        checkedNetworkDeviceMonitors.length > 0
          ? NetworkDeviceHydrationUtil.getReferencedNetworkDeviceIds(
              checkedNetworkDeviceMonitors,
            )
          : [];

      const referencedByCheckedMonitor: Set<string> = new Set<string>(
        referencedDeviceIds,
      );

      /*
       * Deduplicated by id, because a device can legitimately be reached
       * both ways — an SNMP-polled device may also carry a monitorId — and
       * stamping it twice would double every rollup it triggers.
       */
      const devicesById: Map<string, NetworkDevice> = new Map<
        string,
        NetworkDevice
      >();

      const collect: (rows: Array<NetworkDevice>) => void = (
        rows: Array<NetworkDevice>,
      ): void => {
        for (const row of rows) {
          if (row.id) {
            devicesById.set(row.id.toString(), row);
          }
        }
      };

      if (referencedDeviceIds.length > 0) {
        collect(
          await NetworkDeviceService.findBy({
            query: {
              _id: QueryHelper.any(referencedDeviceIds),
              projectId: data.projectId,
            },
            select: {
              _id: true,
              siteId: true,
              // Decides whether isReachable is stamped alongside the status.
              monitoringMethod: true,
              // Which monitor's verdict a monitor-backed device takes.
              monitorId: true,
            },
            limit: LIMIT_MAX,
            skip: 0,
            props: {
              isRoot: true,
            },
          }),
        );
      }

      collect(
        await NetworkDeviceService.findBy({
          query: {
            monitorId: QueryHelper.any(data.monitorIds),
            projectId: data.projectId,
          },
          select: {
            _id: true,
            siteId: true,
            // Decides whether isReachable is stamped alongside the status.
            monitoringMethod: true,
            // Which monitor's verdict a monitor-backed device takes.
            monitorId: true,
          },
          limit: LIMIT_MAX,
          skip: 0,
          props: {
            isRoot: true,
          },
        }),
      );

      const devices: Array<NetworkDevice> = Array.from(devicesById.values());

      if (devices.length === 0) {
        return;
      }

      const changedMonitorIds: Set<string> = new Set<string>(
        data.monitorIds.map((monitorId: ObjectID): string => {
          return monitorId.toString();
        }),
      );

      // The changed monitor a device is bound to through monitorId, if any.
      const getBoundChangedMonitorId: (
        device: NetworkDevice,
      ) => string | null = (device: NetworkDevice): string | null => {
        const boundMonitorId: string | undefined = device.monitorId?.toString();

        return boundMonitorId && changedMonitorIds.has(boundMonitorId)
          ? boundMonitorId
          : null;
      };

      const boundMonitorIdsToRead: Array<string> = Array.from(
        new Set<string>(
          devices
            .map((device: NetworkDevice): string | null => {
              return getBoundChangedMonitorId(device);
            })
            .filter((monitorId: string | null): monitorId is string => {
              return monitorId !== null && !isMonitoredById.has(monitorId);
            }),
        ),
      );

      if (boundMonitorIdsToRead.length > 0) {
        const boundMonitors: Array<Monitor> = await MonitorService.findBy({
          query: {
            _id: QueryHelper.any(boundMonitorIdsToRead),
            projectId: data.projectId,
          },
          select: {
            _id: true,
            ...MONITORED_SELECT,
          },
          limit: LIMIT_MAX,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

        for (const monitor of boundMonitors) {
          if (monitor.id) {
            isMonitoredById.set(
              monitor.id.toString(),
              MonitoringOff.isMonitored(monitor),
            );
          }
        }
      }

      /*
       * What each device gets: the status, an empty stamp (its own monitor
       * is not checked), or nothing (only a monitor that is not checked
       * reaches it). A monitor not found here counts as checked, as
       * isMonitored reads it.
       */
      const devicesToStamp: Array<NetworkDevice> = [];
      const devicesToEmpty: Array<NetworkDevice> = [];

      for (const device of devices) {
        if (!device.id) {
          continue;
        }

        const boundMonitorId: string | null = getBoundChangedMonitorId(device);
        const isBoundMonitorUnchecked: boolean =
          boundMonitorId !== null &&
          isMonitoredById.get(boundMonitorId) === false;

        if (!isBoundMonitorUnchecked) {
          devicesToStamp.push(device);
        } else if (
          NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
            device.monitoringMethod,
          )
        ) {
          devicesToEmpty.push(device);
        } else if (referencedByCheckedMonitor.has(device.id.toString())) {
          devicesToStamp.push(device);
        }
      }

      /*
       * Resolve the status row lazily - once, and only if a monitor-backed
       * device is in the set - because it is only needed to derive
       * isReachable, and the SNMP-only case must stay one query cheaper.
       *
       * `undefined` afterwards means "do not touch isReachable": either no
       * device needs it, or the row could not be found in this project (a
       * status deleted between the timeline write and this call, or one
       * from another tenant). The id is still stamped in that case so the
       * pill keeps moving; a stale reachability is the lesser harm next to
       * a device that stops reporting altogether.
       */
      const hasMonitorBackedDevice: boolean = devicesToStamp.some(
        (device: NetworkDevice) => {
          return NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
            device.monitoringMethod,
          );
        },
      );

      let monitorBackedIsReachable: boolean | undefined = undefined;

      if (hasMonitorBackedDevice) {
        const status: MonitorStatus | null =
          await MonitorStatusService.findOneBy({
            query: {
              _id: data.monitorStatusId,
              projectId: data.projectId,
            },
            select: {
              _id: true,
              isOfflineState: true,
            },
            props: {
              isRoot: true,
            },
          });

        if (status) {
          monitorBackedIsReachable = !status.isOfflineState;
        } else {
          logger.warn(
            `NetworkSiteService.onMonitorStatusChanged: monitor status ${data.monitorStatusId.toString()} was not found in project ${data.projectId.toString()}; stamping the status id on the bound network devices but leaving isReachable unchanged.`,
            {
              projectId: data.projectId.toString(),
              monitorStatusId: data.monitorStatusId.toString(),
            } as LogAttributes,
          );
        }
      }

      // Its own monitor is not checked: no verdict, as if nothing were bound.
      for (const device of devicesToEmpty) {
        await NetworkDeviceService.updateColumnsByIdWithoutHooks({
          id: device.id!,
          data: {
            currentMonitorStatusId: null,
            isReachable: null,
          },
        });
      }

      for (const device of devicesToStamp) {
        const stamp: PartialEntity<NetworkDevice> = {
          currentMonitorStatusId: data.monitorStatusId,
        };

        /*
         * Only a monitor-backed device gets isReachable from here. The key
         * is left OUT of the payload for an SNMP device rather than set to
         * undefined, so the walk's verdict is provably untouched.
         */
        if (
          monitorBackedIsReachable !== undefined &&
          NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
            device.monitoringMethod,
          )
        ) {
          stamp.isReachable = monitorBackedIsReachable;
        }

        await NetworkDeviceService.updateColumnsByIdWithoutHooks({
          id: device.id!,
          data: stamp,
        });
      }

      const sitesToRollUp: Array<SiteOfProject> = [];

      for (const device of [...devicesToEmpty, ...devicesToStamp]) {
        if (device.siteId) {
          sitesToRollUp.push({
            projectId: data.projectId,
            siteId: device.siteId,
          });
        }
      }

      /*
       * The status change only marks the sites due. The project's rollup
       * job rolls them up, once for a whole burst of status changes
       * (requestRollupsForSitesAndAncestors, #12355).
       */
      if (sitesToRollUp.length > 0) {
        await this.requestRollupsForSitesAndAncestors(sitesToRollUp);
      }
    } catch (error) {
      logger.error(
        `NetworkSiteService.onMonitorStatusChanged: failed to update network site rollups: ${error}`,
        {
          projectId: data.projectId.toString(),
          monitorStatusId: data.monitorStatusId.toString(),
        } as LogAttributes,
      );
    }
  }
}

export default new Service();
