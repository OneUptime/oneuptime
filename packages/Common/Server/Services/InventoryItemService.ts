import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/InventoryItem";
import Service from "../../Models/DatabaseModels/Service";
import ServiceService from "./ServiceService";
import QueryHelper from "../Types/Database/QueryHelper";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import ObjectID from "../../Types/ObjectID";
import OneUptimeDate from "../../Types/Date";
import ColumnLength from "../../Types/Database/ColumnLength";
import QueryDeepPartialEntity from "../../Types/Database/PartialEntity";
import CreateBy from "../Types/Database/CreateBy";
import { OnCreate } from "../Types/Database/Hooks";
import { AggregateRow } from "../Types/Database/AggregateBy";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../Types/Exception/BadDataException";
import Dictionary from "../../Types/Dictionary";
import { JSONObject } from "../../Types/JSON";
import EntitySource from "../../Types/Telemetry/EntitySource";
import EntityType from "../../Types/Telemetry/EntityType";
import { MANUAL_ENTITY_TYPES } from "../../Types/Telemetry/EntityTypeGroups";
import { XcpNgTelemetryUtil } from "../../Types/XcpNg/XcpNgTelemetry";
import {
  canonicalizeEntityValue,
  computeEntityKey,
  MANUAL_ENTITY_IDENTITY_ATTRIBUTE,
} from "../../Utils/Telemetry/EntityKey";
import logger from "../Utils/Logger";
import {
  INVENTORY_OVERVIEW_GROUP_BY,
  INVENTORY_OVERVIEW_SELECT,
  InventoryOverviewCounts,
  readInventoryOverviewGroups,
} from "../Utils/Inventory/InventoryOverviewAggregation";
import {
  INVENTORY_PLACEMENT_OPTIONS_ORDER,
  INVENTORY_PLACEMENT_OPTIONS_SELECT,
  InventoryPlacementOption,
  getInventoryPlacementOptionsGroupBy,
  readInventoryPlacementOptions,
} from "../Utils/Inventory/InventoryPlacementOptions";
import {
  INVENTORY_PLACEMENT_LEVEL_COLUMNS,
  InventoryPlacementLevel,
} from "../../Utils/Inventory/InventoryItemPlacement";
import NotNull from "../../Types/BaseDatabase/NotNull";
import Search from "../../Types/BaseDatabase/Search";
import Query from "../Types/Database/Query";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import { ExtractedEntity } from "../Utils/Telemetry/TelemetryEntity";
import {
  getEntityBudget,
  reconcileByNaturalKey,
  REGISTRY_PROMOTED_TYPES,
  shouldWarnEntityBudgetOnce,
} from "../Utils/Telemetry/EntityRegistry";
import {
  CoarseLastSeenAtBackfillPage,
  CoarseLastSeenAtBackfillStatement,
  buildCoarseLastSeenAtBackfillStatement,
  readCoarseLastSeenAtBackfillPage,
} from "../Utils/Telemetry/InventoryLastSeen";

/*
 * WHAT EACH KIND OF DISCOVERED ITEM IS CALLED IN INVENTORY (#11254).
 *
 * An item is named by its own name, by kind: a virtual machine by
 * vcenter.vm.name, an ESXi host by vcenter.host.name. `keys` are tried in
 * order, each from the item's descriptive attributes first - the producer's
 * spelling - and then from its identity, trimmed and lowercased. The last of
 * them, or `unnamed`, is what an item nothing names is called: its id, which
 * at least tells it apart from every other item of its kind.
 *
 * Before these rules every kind but Kubernetes pods and nodes was named by
 * the generic rule (deriveFallbackDisplayName), the longest `*.name` key of
 * its identity. That is a parent's name for any kind whose identity folds its
 * parents in, and the only name there is when the item's own name is not
 * identity: vcenter.datacenter.name is longer than vcenter.host.name,
 * vcenter.cluster.name and vcenter.datastore.name, so every ESXi host,
 * cluster and datastore was named after its datacenter, and a VM's identity
 * holds only vmware.vcenter.name and its UUID, so hundreds of VMs were all
 * named after their vCenter. Proxmox nodes and guests read as their cluster,
 * OpenStack instances as their cloud, an XCP-ng pool as its UUID.
 *
 * Every kind ingest promotes needs a rule: InventoryDisplayNameRules (a
 * Common test) fails for one without.
 */
export interface InventoryDisplayNameRule {
  keys: ReadonlyArray<string>;
  // What an item none of `keys` names is called, from its identity.
  unnamed?: ((identity: Record<string, string>) => string) | undefined;
}

export const INVENTORY_DISPLAY_NAME_RULES: ReadonlyMap<
  EntityType,
  InventoryDisplayNameRule
> = new Map<EntityType, InventoryDisplayNameRule>([
  [EntityType.Service, { keys: ["service.name"] }],
  [EntityType.Host, { keys: ["host.name"] }],
  [EntityType.KubernetesCluster, { keys: ["k8s.cluster.name"] }],
  [EntityType.KubernetesNamespace, { keys: ["k8s.namespace.name"] }],
  // A node or pod is keyed by its uid only when no name is reported.
  [EntityType.KubernetesNode, { keys: ["k8s.node.name", "k8s.node.uid"] }],
  [EntityType.KubernetesPod, { keys: ["k8s.pod.name", "k8s.pod.uid"] }],
  [EntityType.KubernetesDeployment, { keys: ["k8s.deployment.name"] }],
  [EntityType.ProxmoxCluster, { keys: ["proxmox.cluster.name"] }],
  [EntityType.ProxmoxNode, { keys: ["proxmox.node.name"] }],
  // As Proxmox's own tree shows a guest with no name: by its VMID.
  [
    EntityType.ProxmoxGuest,
    { keys: ["proxmox.guest.name", "proxmox.guest.vmid"] },
  ],
  [EntityType.OpenStackCloud, { keys: ["openstack.cloud.name"] }],
  [EntityType.OpenStackHypervisor, { keys: ["openstack.hypervisor.name"] }],
  [
    EntityType.OpenStackInstance,
    { keys: ["openstack.instance.name", "openstack.instance.id"] },
  ],
  [EntityType.CephCluster, { keys: ["ceph.cluster.name"] }],
  [EntityType.StorageArray, { keys: ["storage.array.name"] }],
  [
    EntityType.XcpNgPool,
    {
      keys: ["xcp_ng.pool.name"],
      // "Pool 3f2a9c1e", as the XCP-ng pages call a pool XAPI names nothing.
      unnamed: (identity: Record<string, string>): string => {
        const poolIdentifier: string = identity["xcp_ng.pool.id"] || "";
        return poolIdentifier
          ? XcpNgTelemetryUtil.getDefaultPoolName({
              poolName: null,
              poolIdentifier,
            })
          : "";
      },
    },
  ],
  [EntityType.DockerSwarmCluster, { keys: ["docker.swarm.cluster.name"] }],
  [EntityType.VMwareVCenter, { keys: ["vmware.vcenter.name"] }],
  [EntityType.VMwareCluster, { keys: ["vcenter.cluster.name"] }],
  [EntityType.VMwareHost, { keys: ["vcenter.host.name"] }],
  // A template is a VM; a VM vCenter reports no name for, its instance UUID.
  [
    EntityType.VMwareVirtualMachine,
    { keys: ["vcenter.vm.name", "vcenter.vm_template.name", "vcenter.vm.id"] },
  ],
  [EntityType.VMwareDatastore, { keys: ["vcenter.datastore.name"] }],
]);

// A database node's port, as its calls named it (deriveDatabaseDisplayName).
const PORT_REGEX: RegExp = /^\d{1,5}$/;
// A bare IPv6 address - bracketed before a port.
const IPV6_LITERAL_REGEX: RegExp = /^[0-9a-f:.]+$/i;

// A host a device's serial number names: what findHostsBySerialNumber reads.
export interface SerialNumberHost {
  id: string;
  // Its host.serial_number, trimmed and lowercased; "" when it has none.
  serialNumber: string;
  // Its host.name, trimmed and lowercased.
  hostName: string;
}

/*
 * findHostsBySerialNumber's query: $1 the project, $2 the host entity type,
 * $3 the serial numbers (trimmed and lowercased), $4 the limit. Exported so
 * InventoryHostsBySerialNumberPostgres runs this very text.
 */
export const FIND_HOSTS_BY_SERIAL_NUMBER_SQL: string = `
      SELECT ii."_id",
        lower(btrim(ii."descriptiveAttributes" ->> 'host.serial_number')) AS "serialNumber",
        lower(btrim(ii."identifyingAttributes" ->> 'host.name')) AS "hostName"
      FROM "InventoryItem" AS ii
      WHERE ii."projectId" = $1
        AND ii."entityType" = $2
        AND ii."deletedAt" IS NULL
        AND (
          lower(btrim(ii."descriptiveAttributes" ->> 'host.serial_number')) = ANY($3::text[])
          OR lower(btrim(ii."identifyingAttributes" ->> 'host.name')) = ANY($3::text[])
        )
      LIMIT $4
    `;

export class InventoryItemService extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  /**
   * Completes a manually created CI.
   *
   * Every machine writer — the ingest reconciler and the inventory mirror —
   * computes `entityKey` itself and passes an explicit `source`, because
   * both derive identity from something the user never sees (a canonicalized
   * semconv attribute set, or the owning row's id). A create arriving
   * WITHOUT a key is therefore a user create by construction, and this hook
   * is what turns the two fields a human can reasonably supply (type and
   * name) into the identity the registry needs.
   *
   * Deriving the key here rather than in the dashboard keeps it enforced for
   * API clients too, and keeps the one identity rule — canonicalize, then
   * hash — in the module that owns it.
   */
  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    const data: Model = createBy.data;

    /*
     * Who is calling decides this, not what they sent.
     *
     * The two machine writers — the ingest reconciler and the inventory
     * mirror — construct the model themselves and create it with
     * `props: { isRoot: true }`. Everything else is a person or an API
     * client. Keying the branch on "did the payload include an entityKey"
     * instead let any caller opt out of every check below simply by sending
     * one: the manual-type restriction, the required display name, the
     * canonicalize-then-hash identity derivation and the firstSeenAt /
     * lastSeenAt stamp were all skipped, and a hand-supplied
     * `source: "discovered"` was taken at face value — putting a row in
     * Inventory that claims to have been discovered from telemetry, of a type
     * only ingest is supposed to create, which the prune sweep then treats as
     * TTL-reapable.
     */
    if (createBy.props.isRoot !== true) {
      delete data.entityKey;
      data.source = EntitySource.Manual;
    }

    if (!data.entityKey) {
      data.source = EntitySource.Manual;
    }

    if (data.source !== EntitySource.Manual) {
      return { createBy, carryForward: null };
    }

    if (!data.projectId) {
      throw new BadDataException("Project ID is required.");
    }

    if (!data.entityType) {
      throw new BadDataException("Entity Type is required.");
    }

    /*
     * Confined to the manual-only vocabulary. A hand-made row of an
     * observable type would key off the manual identity attribute and so
     * could never converge with the row ingest derives for the same thing —
     * it would just sit beside it forever. See MANUAL_ENTITY_TYPES.
     */
    if (!MANUAL_ENTITY_TYPES.has(data.entityType)) {
      throw new BadDataException(
        `Entities of type ${data.entityType} are discovered automatically and cannot be created manually. Manually creatable types are: ${Array.from(
          MANUAL_ENTITY_TYPES,
        ).join(", ")}.`,
      );
    }

    const displayName: string = (data.displayName || "").trim();

    if (!displayName) {
      throw new BadDataException(
        "Name is required for a manually created entity.",
      );
    }

    data.displayName = displayName.substring(0, ColumnLength.ShortText);

    const identifyingAttributes: Dictionary<string> = {
      [MANUAL_ENTITY_IDENTITY_ATTRIBUTE]: canonicalizeEntityValue(displayName),
    };
    data.identifyingAttributes = identifyingAttributes as JSONObject;

    data.entityKey = computeEntityKey({
      projectId: data.projectId.toString(),
      entityType: data.entityType,
      identifyingAttributes,
    });

    /*
     * Stamped so the explorer can sort manual CIs alongside discovered ones
     * on the same columns. `lastSeenAt` never moves again for these rows —
     * it means "created", not "observed" — which is exactly why the prune
     * sweep excludes them.
     */
    const now: Date = OneUptimeDate.getCurrentDate();
    data.firstSeenAt = data.firstSeenAt || now;
    data.lastSeenAt = data.lastSeenAt || now;

    return { createBy, carryForward: null };
  }

  /**
   * The hosts of a project that carry one of these serial numbers: as their
   * `host.serial_number`, or as their `host.name` (an Android agent told
   * `device_name: ${esper.serialNumber}`), compared trimmed and lowercased.
   * How a device management connection finds the host a device's apps or
   * the Android agent report under a name that is not the device's
   * (ManagedDeviceInventory, issue #9586).
   *
   * One query over the project's hosts, by the (projectId, entityType)
   * index; the serial number is read from each host's descriptive bag, the
   * name from its identity.
   */
  @CaptureSpan()
  public async findHostsBySerialNumber(data: {
    projectId: ObjectID;
    serialNumbers: Array<string>;
    limit: number;
  }): Promise<Array<SerialNumberHost>> {
    const serialNumbers: Array<string> = Array.from(
      new Set<string>(
        data.serialNumbers
          .map((value: string): string => {
            return canonicalizeEntityValue(value);
          })
          .filter(Boolean),
      ),
    );

    if (serialNumbers.length === 0) {
      return [];
    }

    const rows: Array<{
      _id: string;
      serialNumber: string | null;
      hostName: string | null;
    }> = await this.getRepository().manager.query(
      FIND_HOSTS_BY_SERIAL_NUMBER_SQL,
      [
        data.projectId.toString(),
        EntityType.Host,
        serialNumbers,
        Math.max(1, Math.floor(data.limit)),
      ],
    );

    return rows.map(
      (row: {
        _id: string;
        serialNumber: string | null;
        hostName: string | null;
      }): SerialNumberHost => {
        return {
          id: String(row._id),
          serialNumber: row.serialNumber || "",
          hostName: row.hostName || "",
        };
      },
    );
  }

  /**
   * The Inventory Overview's tiles and per-type breakdown, counted over the
   * project's whole unarchived estate. See INVENTORY_OVERVIEW_SELECT.
   *
   * Archived rows are excluded because every tile drills into the live Items
   * list, which excludes them too.
   *
   * The GROUP BY carries no limit: capping it would cap the totals summed
   * from it. The number of groups is bounded by the entity-type vocabulary —
   * ingest maps to a fixed set of types, manual creates are confined to
   * MANUAL_ENTITY_TYPES, and the column is not updatable.
   */
  @CaptureSpan()
  public async getOverviewCounts(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<InventoryOverviewCounts> {
    const rows: Array<AggregateRow> = await this.aggregateBy({
      query: {
        projectId: data.projectId,
        isArchived: false,
      },
      groupBy: INVENTORY_OVERVIEW_GROUP_BY,
      select: INVENTORY_OVERVIEW_SELECT,
      props: data.props,
    });

    return readInventoryOverviewGroups(rows);
  }

  /**
   * The clusters, hosts or datacenters the project's items sit in, for the
   * Inventory list's Cluster, Host and Datacenter chips (#11470): each with
   * how many items are there, in name order, narrowed by what was typed.
   * See InventoryPlacementOptions.
   *
   * Read as the caller may read the list: the same permission pipeline as
   * the list's own read, so a chip never offers a place only items the
   * caller cannot see are in.
   */
  @CaptureSpan()
  public async getPlacementOptions(data: {
    projectId: ObjectID;
    level: InventoryPlacementLevel;
    search: string;
    isArchived: boolean;
    limit: number;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<InventoryPlacementOption>> {
    const query: Query<Model> = {
      projectId: data.projectId,
      isArchived: data.isArchived,
    };
    (query as Record<string, unknown>)[
      INVENTORY_PLACEMENT_LEVEL_COLUMNS[data.level]
    ] = data.search ? new Search(data.search) : new NotNull();

    const rows: Array<AggregateRow> = await this.aggregateBy({
      query: query,
      groupBy: getInventoryPlacementOptionsGroupBy(data.level),
      select: INVENTORY_PLACEMENT_OPTIONS_SELECT,
      orderBy: INVENTORY_PLACEMENT_OPTIONS_ORDER,
      limit: data.limit,
      props: data.props,
    });

    return readInventoryPlacementOptions(rows);
  }

  /**
   * Forward-only registry reconciliation: upsert a catalog row per
   * discovered entity, bump `lastSeenAt`, merge descriptive attributes
   * (last-writer-wins) and union labels. High-churn membership-only
   * types (container / process / service.instance / telemetry.sdk — see
   * `REGISTRY_PROMOTED_TYPES`) are skipped: their keys still flow into
   * the `entityKeys` column on signals, they just never mint registry
   * rows. New rows are additionally gated by a per-(project, type)
   * entity budget. Resilient by design — a registry failure must never break
   * signal ingest, so every error is swallowed (logged). Callers are
   * expected to throttle this (it should not run on every batch); see
   * `reconcileEntityRegistryThrottled` in
   * `Common/Server/Utils/Telemetry/EntityRegistry`.
   */
  @CaptureSpan()
  public async reconcileEntities(data: {
    projectId: ObjectID;
    entities: Array<ExtractedEntity>;
  }): Promise<void> {
    /*
     * Per-reconcile budget count cache: at most one countBy per entity
     * type per reconcile (the fence already throttles reconciles to one
     * per entity-set per window, so this stays cheap). Creates within
     * this reconcile increment the cached count so a single batch cannot
     * blow past the budget.
     */
    const countByType: Map<EntityType, number> = new Map<EntityType, number>();

    for (const entity of data.entities) {
      /*
       * Both promotion gates, repeated at the write boundary. The caller
       * applies them too, but this method is public and the cost of a missed
       * gate here is a registry row that should never have existed — see
       * `ExtractedEntity.membershipOnly` and `.linkOnly` for what the
       * per-entity flags mean.
       */
      if (
        entity.membershipOnly ||
        entity.linkOnly ||
        !REGISTRY_PROMOTED_TYPES.has(entity.entityType)
      ) {
        continue;
      }
      try {
        await this.upsertEntity({
          projectId: data.projectId,
          entity,
          countByType,
        });
      } catch (err) {
        logger.error(
          `InventoryItemService: failed to upsert entity ${entity.entityType}/${entity.entityKey}:`,
        );
        logger.error(err as Error);
      }
    }
  }

  /**
   * The polymorphic (resourceType, resourceId) pointer for Service
   * entities: resolve the backing Service row by name (case-insensitive —
   * entity display names are canonicalized to lowercase while Service
   * rows keep their original casing, the same matching ingest itself
   * uses). This is the single place the name join happens; everything
   * downstream (traces links, overlays) reads the pointer instead of
   * re-matching names. Best-effort: no Service row means no pointer.
   */
  private async resolveServiceResourceId(data: {
    projectId: ObjectID;
    entity: ExtractedEntity;
  }): Promise<ObjectID | null> {
    if (data.entity.entityType !== EntityType.Service) {
      return null;
    }
    const name: string = InventoryItemService.deriveDisplayName(data.entity);
    if (!name) {
      return null;
    }
    try {
      /*
       * createdAt ASC mirrors ingest's findOrCreateTelemetryService: if
       * case-variant duplicate Service rows exist, telemetry keys to the
       * OLDEST row, so the pointer must resolve to the same one.
       */
      const service: Service | null = await ServiceService.findOneBy({
        query: {
          projectId: data.projectId,
          name: QueryHelper.findWithSameText(name),
        },
        select: { _id: true },
        sort: { createdAt: SortOrder.Ascending },
        props: { isRoot: true },
      });
      return service?._id ? new ObjectID(service._id.toString()) : null;
    } catch (err) {
      logger.error(
        `InventoryItemService: failed to resolve Service row for entity name "${name}":`,
      );
      logger.error(err as Error);
      return null;
    }
  }

  private async upsertEntity(data: {
    projectId: ObjectID;
    entity: ExtractedEntity;
    countByType: Map<EntityType, number>;
  }): Promise<void> {
    const { projectId, entity, countByType } = data;
    const now: Date = OneUptimeDate.getCurrentDate();

    const serviceResourceId: ObjectID | null =
      await this.resolveServiceResourceId({ projectId, entity });

    await reconcileByNaturalKey({
      service: this,
      query: {
        projectId,
        entityType: entity.entityType,
        entityKey: entity.entityKey,
      },
      lastSeenAt: now,
      describe: `entity ${entity.entityType}/${entity.entityKey}`,
      rowFenceId: `${projectId.toString()}:${entity.entityType}:${entity.entityKey}`,
      select: {
        displayName: true,
        descriptiveAttributes: true,
        labels: true,
        resourceId: true,
      },
      buildUpdate: (existing: Model): QueryDeepPartialEntity<Model> => {
        const update: QueryDeepPartialEntity<Model> =
          InventoryItemService.buildDescriptiveUpdate(entity, existing);
        /*
         * Stamp / refresh the pointer on the throttled bump too, so
         * pre-existing rows converge and a deleted+recreated Service
         * (new id, same name) heals instead of pointing at a dead row.
         */
        if (
          serviceResourceId &&
          existing.resourceId?.toString() !== serviceResourceId.toString()
        ) {
          (update as { resourceType?: string }).resourceType = "Service";
          (update as { resourceId?: ObjectID }).resourceId = serviceResourceId;
        }
        return update;
      },
      /*
       * Entity budget (doc §Edge Cases): existing rows always get their
       * bump above; only NEW rows are gated. Counted via the
       * (projectId, entityType) index; over budget the row is skipped —
       * its key still flows in `entityKeys` on signals.
       */
      beforeCreate: async (): Promise<boolean> => {
        const budget: number = getEntityBudget(entity.entityType);

        let count: number | undefined = countByType.get(entity.entityType);
        if (count === undefined) {
          count = (
            await this.countBy({
              query: {
                projectId,
                entityType: entity.entityType,
                /*
                 * The budget exists to bound rows minted by ingest, so it
                 * counts only those. Manual CIs and inventory mirrors are
                 * bounded by their own creators and must not consume it —
                 * otherwise registering enough devices could stop new
                 * telemetry entities being recorded at all.
                 */
                source: EntitySource.Discovered,
              },
              props: { isRoot: true },
            })
          ).toNumber();
          countByType.set(entity.entityType, count);
        }

        if (count < budget) {
          countByType.set(entity.entityType, count + 1);
          return true;
        }

        if (
          await shouldWarnEntityBudgetOnce({
            projectId,
            entityType: entity.entityType,
          })
        ) {
          logger.warn(
            `InventoryItemService: entity budget reached for project ${projectId.toString()} type ${entity.entityType} (${count} >= ${budget}); skipping new registry rows. Membership keys still flow on signals.`,
          );
        }
        return false;
      },
      buildModel: () => {
        const model: Model = new Model();
        model.projectId = projectId;
        model.entityType = entity.entityType;
        model.entityKey = entity.entityKey;
        /*
         * Explicit rather than leaning on the column default: this is the
         * flag that makes the row eligible for stale-entity pruning, and a
         * silently-defaulted value is a poor way to carry that.
         */
        model.source = EntitySource.Discovered;
        model.identifyingAttributes = entity.identifyingAttributes;
        if (
          entity.descriptiveAttributes &&
          Object.keys(entity.descriptiveAttributes).length > 0
        ) {
          model.descriptiveAttributes = entity.descriptiveAttributes;
        }
        if (entity.labels && entity.labels.length > 0) {
          model.labels = InventoryItemService.normalizeLabels(entity.labels);
        }
        // varchar(ShortText) column; k8s names can run to 253 chars.
        model.displayName = InventoryItemService.deriveDisplayName(
          entity,
        ).substring(0, ColumnLength.ShortText);
        if (serviceResourceId) {
          model.resourceType = "Service";
          model.resourceId = serviceResourceId;
        }
        model.firstSeenAt = now;
        model.lastSeenAt = now;
        // The prune's copy of lastSeenAt (InventoryLastSeen): found from the start.
        model.coarseLastSeenAt = now;
        return model;
      },
    });
  }

  /**
   * Extra fields for the `lastSeenAt` bump on an existing row: a display name
   * OneUptime generated converges to what the item's naming rule calls it
   * now, descriptive attributes merge last-writer-wins per key, and labels
   * merge as a set union. Each is written ONLY when it actually changes, so a
   * stable resource keeps its bump a one-column update (no text/jsonb churn).
   */
  private static buildDescriptiveUpdate(
    entity: ExtractedEntity,
    existing: Model,
  ): QueryDeepPartialEntity<Model> {
    /*
     * Built as a plain shape and cast once on return: assigning into
     * QueryDeepPartialEntity<Model> directly forces TS to instantiate the
     * recursive JSONObject mapping (TS2589).
     */
    const update: {
      displayName?: string;
      descriptiveAttributes?: JSONObject;
      labels?: Array<string>;
    } = {};

    const renamed: string | null = InventoryItemService.getGeneratedNameUpdate(
      entity,
      existing,
    );
    if (renamed !== null) {
      update.displayName = renamed;
    }

    /*
     * A database dependency node named by the old rule - its bare namespace,
     * "orders" for every Postgres a project calls - is renamed to
     * "<namespace> @ <server>" the next time it is seen. Same guard as
     * getGeneratedNameUpdate's: only a name this service generated is
     * replaced, never one a person typed, and a later sighting that cannot
     * name the port does not undo a name that has it.
     */
    if (entity.entityType === EntityType.Database) {
      const desiredDisplayName: string =
        InventoryItemService.deriveDatabaseDisplayName(entity).substring(
          0,
          ColumnLength.ShortText,
        );
      const existingDisplayName: string = existing.displayName || "";
      const generatedBefore: Array<string> = [
        InventoryItemService.deriveLegacyDatabaseDisplayName(entity),
        InventoryItemService.deriveDatabaseDisplayName(entity, {
          withPort: false,
        }),
      ].map((name: string): string => {
        return name.substring(0, ColumnLength.ShortText);
      });

      if (
        desiredDisplayName &&
        existingDisplayName !== desiredDisplayName &&
        (!existingDisplayName || generatedBefore.includes(existingDisplayName))
      ) {
        update.displayName = desiredDisplayName;
      }
    }

    const incoming: Record<string, string> = entity.descriptiveAttributes || {};
    if (Object.keys(incoming).length > 0) {
      const current: Record<string, unknown> =
        (existing.descriptiveAttributes as Record<string, unknown>) || {};

      const differs: boolean = Object.keys(incoming).some((key: string) => {
        return current[key] !== incoming[key];
      });

      if (differs) {
        update.descriptiveAttributes = {
          ...current,
          ...incoming,
        } as JSONObject;
      }
    }

    const incomingLabels: Array<string> = entity.labels || [];
    if (incomingLabels.length > 0) {
      const currentLabels: Array<string> = existing.labels || [];
      const currentSet: Set<string> = new Set<string>(currentLabels);

      const hasNew: boolean = incomingLabels.some((label: string) => {
        return !currentSet.has(label);
      });

      if (hasNew) {
        update.labels = InventoryItemService.normalizeLabels([
          ...currentLabels,
          ...incomingLabels,
        ]);
      }
    }

    return update as unknown as QueryDeepPartialEntity<Model>;
  }

  /** Sorted + deduped for a stable stored value. */
  private static normalizeLabels(labels: Array<string>): Array<string> {
    return Array.from(new Set<string>(labels)).sort();
  }

  /**
   * Human-readable name for Inventory: what the item's own kind calls it
   * (INVENTORY_DISPLAY_NAME_RULES), a database by its namespace and server,
   * a remote endpoint by the name its callers gave it. The generic rule
   * (deriveFallbackDisplayName) is left only for a kind no rule covers.
   */
  public static deriveDisplayName(entity: ExtractedEntity): string {
    if (entity.entityType === EntityType.Database) {
      const databaseName: string = this.deriveDatabaseDisplayName(entity);
      if (databaseName) {
        return databaseName;
      }
    }

    const ruleName: string = this.deriveRuleDisplayName(entity);
    if (ruleName) {
      return ruleName;
    }

    const id: Record<string, string> = entity.identifyingAttributes || {};
    for (const key of this.dependencyDisplayNameOrderByType[
      entity.entityType
    ] || []) {
      if (id[key]) {
        return id[key]!;
      }
    }

    return this.deriveFallbackDisplayName(entity);
  }

  /*
   * What the item's kind calls it (INVENTORY_DISPLAY_NAME_RULES), or '' for
   * a kind with no rule, or an item none of its rule's attributes name. Each
   * attribute is read from the descriptive attributes first, where the
   * producer's spelling is kept, then from the identity, which is trimmed
   * and lowercased.
   */
  private static deriveRuleDisplayName(entity: ExtractedEntity): string {
    const rule: InventoryDisplayNameRule | undefined =
      INVENTORY_DISPLAY_NAME_RULES.get(entity.entityType);
    if (!rule) {
      return "";
    }

    const id: Record<string, string> = entity.identifyingAttributes || {};
    const descriptive: Record<string, string> =
      entity.descriptiveAttributes || {};

    for (const key of rule.keys) {
      const value: string = (
        InventoryItemService.stringOrEmpty(descriptive[key]) ||
        InventoryItemService.stringOrEmpty(id[key])
      ).trim();
      if (value) {
        return value;
      }
    }

    return rule.unnamed ? rule.unnamed(id) : "";
  }

  /*
   * The name an existing row takes now that it is seen again, or null to
   * keep the one it has.
   *
   * Only a name OneUptime generated is replaced, never one a person typed on
   * the item's Settings page. A generated name is the one the generic rule
   * gave every kind before its kind had a rule of its own (#11254: every VM
   * named after its vCenter, every ESXi host, cluster and datastore after its
   * datacenter), or the one its rule gave it from what the row held - so a VM
   * renamed in vCenter is renamed here too, and a name read from the identity
   * alone (lowercased, or the item's id) takes the producer's own spelling
   * once that arrives.
   *
   * The new name is read from everything the row holds after this sighting:
   * its descriptive attributes merge and never lose a key, so a sighting that
   * does not name the item cannot undo a name learned before.
   */
  private static getGeneratedNameUpdate(
    entity: ExtractedEntity,
    existing: Model,
  ): string | null {
    if (!INVENTORY_DISPLAY_NAME_RULES.has(entity.entityType)) {
      return null;
    }

    const bound: (name: string) => string = (name: string): string => {
      return name.substring(0, ColumnLength.ShortText);
    };
    const held: Record<string, string> = InventoryItemService.stringAttributes(
      existing.descriptiveAttributes,
    );

    const desired: string = bound(
      InventoryItemService.deriveDisplayName({
        ...entity,
        descriptiveAttributes: {
          ...held,
          ...(entity.descriptiveAttributes || {}),
        },
      }),
    );
    const current: string = existing.displayName || "";

    if (!desired || current === desired) {
      return null;
    }
    if (!current) {
      return desired;
    }

    const generated: Set<string> = new Set<string>(
      [
        InventoryItemService.deriveFallbackDisplayName(entity),
        InventoryItemService.deriveDisplayName({
          ...entity,
          descriptiveAttributes: held,
        }),
        InventoryItemService.deriveDisplayName({
          ...entity,
          descriptiveAttributes: {},
        }),
      ].map(bound),
    );

    return generated.has(current) ? desired : null;
  }

  // The string values of a stored jsonb bag: what a naming rule can read.
  private static stringAttributes(
    attributes: JSONObject | undefined | null,
  ): Record<string, string> {
    const out: Record<string, string> = {};
    if (!attributes || typeof attributes !== "object") {
      return out;
    }
    for (const [key, value] of Object.entries(attributes)) {
      if (typeof value === "string") {
        out[key] = value;
      }
    }
    return out;
  }

  private static stringOrEmpty(value: unknown): string {
    return typeof value === "string" ? value : "";
  }

  /*
   * A database dependency node is named after the logical database AND the
   * server it lives on: "<db.namespace> @ <host[:port]>". The namespace alone
   * ("orders") is shared by every copy of an application's schema - an e2e
   * project showed ten different PostgreSQL servers all named "orders" on
   * the Service Map and in Inventory. The host is the node's identifying
   * `server.address`; the port is the descriptive `server.port` its calls
   * named (left off when they named none, or several). Only the name
   * changes: the node's identity (engine, host, namespace) does not.
   * Without a namespace it is the server alone, without a host the
   * namespace, and with neither the engine. '' when nothing names it.
   */
  public static deriveDatabaseDisplayName(
    entity: ExtractedEntity,
    options?: { withPort?: boolean | undefined },
  ): string {
    const id: Record<string, string> = entity.identifyingAttributes || {};
    const descriptive: Record<string, string> =
      entity.descriptiveAttributes || {};

    const namespace: string = (id["db.namespace"] || "").trim();
    const host: string = (id["server.address"] || "").trim();
    const port: string = (descriptive["server.port"] || "").trim();

    let server: string = host;
    if (host && options?.withPort !== false && PORT_REGEX.test(port)) {
      if (!host.includes(":")) {
        server = `${host}:${port}`;
      } else if (IPV6_LITERAL_REGEX.test(host)) {
        // A bare IPv6 address takes brackets before a port.
        server = `[${host}]:${port}`;
      }
      // Anything else with a colon (a host list) already names its ports.
    }

    if (namespace && server) {
      return `${namespace} @ ${server}`;
    }

    return server || namespace || (id["db.system.name"] || "").trim();
  }

  /*
   * What deriveDisplayName named a database node before it named the server
   * too: the first of namespace, host, engine. Only a row still carrying
   * this (or the port-less new name) is renamed - see buildDescriptiveUpdate.
   */
  private static deriveLegacyDatabaseDisplayName(
    entity: ExtractedEntity,
  ): string {
    const id: Record<string, string> = entity.identifyingAttributes || {};

    for (const key of this.dependencyDisplayNameOrderByType[
      EntityType.Database
    ] || []) {
      if (id[key]) {
        return id[key]!;
      }
    }

    return this.deriveFallbackDisplayName(entity);
  }

  /*
   * Dependency endpoints have composite identities in which the most
   * recognisable part is not a `*.name` key. A database is named by
   * deriveDatabaseDisplayName; its order here is the old rule (namespace,
   * then host, then engine), which deriveLegacyDatabaseDisplayName reads to
   * recognise the names it generated. Remote endpoints read best as the
   * service name their callers gave them, then their host.
   */
  private static readonly dependencyDisplayNameOrderByType: Partial<
    Record<EntityType, Array<string>>
  > = {
    [EntityType.Database]: ["db.namespace", "server.address", "db.system.name"],
    [EntityType.RemoteService]: [
      "peer.service",
      "server.address",
      "rpc.service",
      "messaging.system",
    ],
  };

  /*
   * The generic rule: the longest `*.name` key of the identity, else its
   * last key, else the entity key. It names only a kind no rule covers (see
   * INVENTORY_DISPLAY_NAME_RULES for why it cannot name the rest), and is
   * kept as it was because it is also how getGeneratedNameUpdate recognises
   * the names it gave before: they are replaced the next time the item is
   * seen.
   */
  private static deriveFallbackDisplayName(entity: ExtractedEntity): string {
    const id: Record<string, string> = entity.identifyingAttributes || {};

    const nameKeys: Array<string> = Object.keys(id)
      .filter((k: string) => {
        return k.endsWith(".name");
      })
      .sort((a: string, b: string) => {
        return b.length - a.length;
      });

    if (nameKeys.length > 0 && id[nameKeys[0]!]) {
      return id[nameKeys[0]!]!;
    }

    const keys: Array<string> = Object.keys(id);
    if (keys.length > 0 && id[keys[keys.length - 1]!]) {
      return id[keys[keys.length - 1]!]!;
    }

    return entity.entityKey;
  }

  /*
   * One page of the coarseLastSeenAt backfill, for the data migration
   * BackfillInventoryCoarseLastSeenAt: see
   * buildCoarseLastSeenAtBackfillStatement.
   */
  @CaptureSpan()
  public async backfillCoarseLastSeenAtPage(data: {
    afterId?: string | undefined;
    limit: number;
  }): Promise<CoarseLastSeenAtBackfillPage> {
    const statement: CoarseLastSeenAtBackfillStatement =
      buildCoarseLastSeenAtBackfillStatement({
        tableName: "InventoryItem",
        afterId: data.afterId,
        limit: data.limit,
      });

    return readCoarseLastSeenAtBackfillPage(
      await this.getRepository().manager.query(statement.sql, statement.params),
    );
  }
}

export default new InventoryItemService();
