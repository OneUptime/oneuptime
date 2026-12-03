import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import InventoryItem from "../../../Models/DatabaseModels/InventoryItem";
import CloudResource from "../../../Models/DatabaseModels/CloudResource";
import { CloudResourceKind } from "../../../Types/Cloud/CloudResourceKind";
import DockerHost from "../../../Models/DatabaseModels/DockerHost";
import IoTDevice from "../../../Models/DatabaseModels/IoTDevice";
import NetworkDevice from "../../../Models/DatabaseModels/NetworkDevice";
import NetworkDeviceRole from "../../../Models/DatabaseModels/NetworkDeviceRole";
import PodmanHost from "../../../Models/DatabaseModels/PodmanHost";
import RumApplication from "../../../Models/DatabaseModels/RumApplication";
import ServerlessFunction from "../../../Models/DatabaseModels/ServerlessFunction";
import DatabaseService from "../../Services/DatabaseService";
import CloudResourceService from "../../Services/CloudResourceService";
import DockerHostService from "../../Services/DockerHostService";
import IoTDeviceService from "../../Services/IoTDeviceService";
import NetworkDeviceService from "../../Services/NetworkDeviceService";
import NetworkDeviceRoleService from "../../Services/NetworkDeviceRoleService";
import PodmanHostService from "../../Services/PodmanHostService";
import RumApplicationService from "../../Services/RumApplicationService";
import ServerlessFunctionService from "../../Services/ServerlessFunctionService";
import InventoryItemService from "../../Services/InventoryItemService";
import GlobalCache from "../../Infrastructure/GlobalCache";
import Query from "../../Types/Database/Query";
import QueryHelper from "../../Types/Database/QueryHelper";
import Select from "../../Types/Database/Select";
import Sort from "../../Types/Database/Sort";
import JobDeadline from "../JobDeadline";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import QueryDeepPartialEntity from "../../../Types/Database/PartialEntity";
import ColumnLength from "../../../Types/Database/ColumnLength";
import Dictionary from "../../../Types/Dictionary";
import ObjectID from "../../../Types/ObjectID";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import EntitySource from "../../../Types/Telemetry/EntitySource";
import EntityType from "../../../Types/Telemetry/EntityType";
import {
  INVENTORY_ENTITY_IDENTITY_ATTRIBUTE,
  keyForInventoryEntity,
} from "../../../Utils/Telemetry/EntityKey";
import {
  INVENTORY_ASSET_ATTRIBUTE_KEYS,
  INVENTORY_POLLED_ADDRESS_ATTRIBUTE_KEY,
  INVENTORY_SITE_ATTRIBUTE_KEY,
  InventoryAssetField,
} from "../../../Utils/Inventory/InventoryAssetDetails";
import {
  NetworkDeviceAssetFacts,
  NetworkDeviceAssetFactsOptions,
  getNetworkDeviceAssetFacts,
  getNetworkDeviceSystemDescription,
  toOtelMacAddress,
} from "../../../Utils/NetworkDevice/NetworkDeviceAssetFacts";
import { TopologyDeviceRoleInput } from "../../../Utils/Monitor/NetworkDeviceRoleCatalog";
import logger from "../Logger";
import { truncateDescriptiveAttributeValue } from "./TelemetryEntity";

/*
 * Moved to the shared asset facts (Utils/NetworkDevice/NetworkDeviceAssetFacts)
 * so the device's own page spells a MAC the way its inventory item does.
 * Re-exported for the callers that import it from here.
 */
export { toOtelMacAddress };

/*
 * Mirrors OneUptime's inventory tables into the InventoryItem registry.
 *
 * The registry began as a projection of OTLP resource attributes, which is
 * why the entity explorer shows a Kubernetes pod but not the switch next to
 * it: half of what OneUptime inventories is collected by pollers (SNMP,
 * cloud APIs, MQTT) that never produce a resource for ingest to extract
 * entities from. Those rows already exist in rich typed tables — they were
 * simply never projected. This module projects them, so "everything we know
 * about the estate" is answerable in one query instead of eight.
 *
 * WHY A RECONCILE RATHER THAN CREATE/DELETE HOOKS ON EACH TABLE
 *
 * Hooks were the obvious approach and are the wrong one here, for three
 * reasons that all bite the same way — a registry that silently disagrees
 * with the inventory it mirrors:
 *
 *   1. Backfill. Hooks only fire on future writes, so every device
 *      registered before this shipped would stay invisible forever.
 *   2. Cascade deletes. Deleting a project (or an IoT fleet) removes its
 *      devices by FK cascade, which fires no per-row service hook — the
 *      mirrored rows would outlive their owners.
 *   3. Seven tables x two hooks is seven chances for a future edit to drop
 *      one, and the resulting drift is invisible until someone notices a
 *      device missing from the explorer.
 *
 * A periodic full reconcile is level-triggered: whatever the inventory
 * says now is what the registry converges to, no matter how it got there.
 * The cost is latency — a newly registered device appears within one cron
 * period rather than instantly — which is an easy trade for inventory that
 * changes on a human timescale.
 *
 * WHAT A PASS READS (#12160)
 *
 * Each table has two phases: the forward one copies every live row into the
 * registry, and the orphan sweep removes what a deleted row left behind.
 *
 *   - The forward phase reads every row, every pass. Reading only rows
 *     changed since the last pass would need a change marker, and the
 *     tables have none that works: `updatedAt` moves on every heartbeat
 *     (ResourceHeartbeat), so nearly every live row looks changed every
 *     pass. Indexing it would also make every heartbeat's update non-HOT
 *     (Docs/migrations/README.md).
 *   - The orphan sweep reads every registry row of the table. A registry
 *     row only becomes an orphan when its table loses a row, and Postgres
 *     counts every row a table loses, cascades included
 *     (readDeletedRowCount). So a table is swept only when that count has
 *     moved since its last complete sweep, and at least once a day
 *     whatever the count says (INVENTORY_ORPHAN_SWEEP_TTL_SECONDS).
 *   - A pass that stops at its deadline keeps its place in Valkey: the
 *     table, the phase and the last row read. The next pass carries on
 *     from there to the last table, rather than starting again with the
 *     first table and never reaching the last ones.
 *
 * Without Valkey, every pass starts with the first table and sweeps every
 * table, as passes did before.
 */

/** Registry rows are read and written in pages of this size. */
export const INVENTORY_SYNC_PAGE_SIZE: number = 1000;

// Where the mirror keeps its place, and each table's last sweep, in Valkey.
export const INVENTORY_MIRROR_CACHE_NAMESPACE: string = "inventory-mirror";

export const INVENTORY_MIRROR_CURSOR_KEY: string = "cursor";

/*
 * A day. A place older than that belongs to a pass so long ago that
 * starting again with the first table costs nothing.
 */
export const INVENTORY_MIRROR_CURSOR_TTL_SECONDS: number = 24 * 60 * 60;

/*
 * How long a table's last complete orphan sweep holds while its table loses
 * no row: a day. When this runs out, the table is swept again, so a row lost
 * without Postgres counting it is caught within a day.
 */
export const INVENTORY_ORPHAN_SWEEP_TTL_SECONDS: number = 24 * 60 * 60;

// The key of a table's last complete orphan sweep.
export function inventoryOrphanSweepKey(resourceType: string): string {
  return `orphan-sweep-${resourceType}`;
}

// A table's two phases, in the order a pass runs them.
export type InventoryMirrorPhase = "mirror" | "orphans";

/*
 * Where a pass stopped: the table, the phase, and the last row the phase
 * read. Kept in Valkey under INVENTORY_MIRROR_CURSOR_KEY.
 */
export interface InventoryMirrorCursor {
  resourceType: string;
  phase: InventoryMirrorPhase;
  // The last row of the phase's last page read. The next page starts after it.
  afterId?: string | undefined;
  /*
   * For the orphan sweep: the table's deleted-row count when the sweep
   * began. It is recorded when the sweep completes.
   */
  deletedRowCount?: string | undefined;
}

/*
 * One page of an inventory table, read in `_id` order after a cursor: the
 * rows to mirror, and where the next page starts.
 */
export interface InventorySourcePage {
  rows: Array<InventoryRowProjection>;
  /*
   * The `_id` of the last row read, mirrored or not (a row with no project
   * is read and not mirrored): the next page reads after it.
   */
  lastId?: ObjectID | undefined;
  // How many rows the page read. A full page means there may be more.
  readCount: number;
}

/**
 * The projection of one inventory row, as the registry stores it. Pure data
 * so the mapping can be tested without a database.
 */
export interface InventoryRowProjection {
  id: ObjectID;
  projectId: ObjectID;
  displayName: string;
  descriptiveAttributes: Dictionary<string>;
}

/**
 * One inventory table, type-erased at the boundary so the seven specs can
 * live in a single array. `defineInventorySource` below preserves full type
 * safety at each definition site; only the resulting closures are untyped.
 */
export interface ErasedInventorySource {
  entityType: EntityType;
  /** Model name stored in InventoryItem.resourceType. */
  resourceType: string;
  /*
   * The rows after `afterId` (from the first, without one), in `_id` order:
   * a keyset page, so each page is a range of the primary key however far
   * into the table it is. Paged by OFFSET in creation order, as it was,
   * every page scanned and sorted the whole table - nothing indexes
   * createdAt - to throw away the pages before it: a pass over 100,000
   * devices sorted ten million rows, spilling each sort to disk. And a row
   * created during the pass moved every later page by one, so a row on a
   * page boundary was mirrored twice or not at all.
   */
  fetchPage(data: {
    afterId?: ObjectID | undefined;
    limit: number;
  }): Promise<InventorySourcePage>;
  /**
   * The projection of one row, by its id - or null when the row is not
   * mirrored: gone, or archived.
   */
  fetchOne(id: ObjectID): Promise<InventoryRowProjection | null>;
  /** Which of these ids still exist in the owning table. */
  findLiveIds(ids: Array<ObjectID>): Promise<Set<string>>;
  /*
   * How many rows Postgres has counted deleted from the owning table since
   * its statistics began (n_tup_del in pg_stat_user_tables), as text. Null
   * when the table is not found. Every DELETE counts, a cascade's from a
   * deleted project or fleet too. Archiving a row is an update, and the
   * sweep keeps an archived row's registry row anyway.
   *
   * The count is read from the primary, the only server that counts its
   * own deletes. It only grows until the statistics are reset or lost (a
   * crash, a failover), and then it changes. Either way the table is swept.
   * A source without this method is swept every pass.
   */
  readDeletedRowCount?: (() => Promise<string | null>) | undefined;
}

export interface InventorySourceSpec<
  TModel extends BaseModel,
  TPageContext = undefined,
> {
  entityType: EntityType;
  resourceType: string;
  service: DatabaseService<TModel>;
  /**
   * Columns needed by `describe`, beyond `_id` / `projectId` / `name` which
   * are always selected.
   */
  select: Select<TModel>;
  /**
   * Restricts what is mirrored — archived rows are excluded so the explorer
   * reflects the live estate rather than its history.
   */
  query: Query<TModel>;
  /**
   * Lookups `describe` needs beyond the row itself, read ONCE per page of
   * rows rather than once per row - a network device's type is named by its
   * project's device roles. Optional; most sources need nothing.
   */
  loadPageContext?:
    | ((rows: Array<TModel>) => Promise<TPageContext>)
    | undefined;
  /** Non-identifying metadata worth showing on the entity. */
  describe(row: TModel, context: TPageContext | undefined): Dictionary<string>;
}

/**
 * Drops empty values so the stored attribute bag contains only things worth
 * displaying — an inventory row with no OS recorded should have no `os.type`
 * key rather than an empty one.
 */
export function compactAttributes(
  attributes: Dictionary<string | undefined | null>,
): Dictionary<string> {
  const out: Dictionary<string> = {};

  for (const key of Object.keys(attributes)) {
    const value: string | undefined | null = attributes[key];
    if (value === undefined || value === null) {
      continue;
    }
    const text: string = String(value).trim();
    if (text.length === 0) {
      continue;
    }
    out[key] = text;
  }

  return out;
}

/**
 * The asset details of a mirrored network device (issues #4107, #4569).
 *
 * The keys are the ones a host's item uses for the same facts
 * (INVENTORY_ASSET_ATTRIBUTE_KEYS in Utils/Inventory/InventoryAssetDetails,
 * and the `host` entry of descriptiveAttributeKeysByType in
 * Utils/Telemetry/TelemetryEntity), so one CMDB column holds the serial number
 * whether the row is a server or a switch, and Inventory shows both with the
 * same Asset details card:
 *
 *   hostname        host.name                (the device's own name by the
 *                                             naming rule - never its IP)
 *   IP address      host.ip                  (the polled address, when it is
 *                                             one)
 *   MAC             host.mac                 (IEEE RA form, as hosts send)
 *   make / model    device.manufacturer / device.model.name
 *   serial number   host.serial_number
 *   firmware        device.firmware.version  (entPhysicalFirmwareRev; also
 *                                             the IoT device key)
 *   OS / version    os.name / os.version     (entPhysicalSoftwareRev, or
 *                                             what sysDescr names)
 *   sysDescr        os.description           (semconv: "human readable OS
 *                                             version information")
 *   device type     device.type              (its role)
 *   location        device.location          (sysLocation)
 *   site            oneuptime.site.name
 *   DNS name        net.device.dns_name
 *
 * Where each fact comes from, and what wins when two places know it, is
 * NetworkDeviceAssetFacts' business: this only places the facts. That
 * includes what discovery read about a device its own poll has not (issue
 * #5185): a ping-only switch a discovery scan read over SNMP has its make,
 * model, OS and location here too.
 *
 * `net.device.hostname` - the address OneUptime polls, usually an IP address -
 * stays for the syncs that read it before #4569. It is not the hostname, and
 * Inventory no longer shows it as one.
 *
 * Every value is bounded to the length of any other descriptive value: some
 * come from LongText columns (sysDescr, dnsName), and a CMDB column should not
 * depend on which.
 *
 * There is no "available upgrade" version: nothing standard in SNMP reports
 * one, and deriving it from a vendor feed is a different feature.
 */
export function describeNetworkDevice(
  row: NetworkDevice,
  options?: NetworkDeviceAssetFactsOptions | undefined,
): Dictionary<string> {
  type BoundedFunction = (value: string | undefined | null) => string | null;

  const bounded: BoundedFunction = (
    value: string | undefined | null,
  ): string | null => {
    const text: string = String(value || "").trim();
    return text ? truncateDescriptiveAttributeValue(text) : null;
  };

  const facts: NetworkDeviceAssetFacts = getNetworkDeviceAssetFacts(
    row,
    options,
  );
  const key: (field: InventoryAssetField) => string = (
    field: InventoryAssetField,
  ): string => {
    return INVENTORY_ASSET_ATTRIBUTE_KEYS[field];
  };

  return compactAttributes({
    [INVENTORY_POLLED_ADDRESS_ATTRIBUTE_KEY]: bounded(row.hostname),
    [key(InventoryAssetField.DnsName)]: bounded(facts.dnsName),
    [key(InventoryAssetField.Hostname)]: bounded(facts.hostname),
    [key(InventoryAssetField.IpAddress)]: bounded(facts.ipAddress),
    [key(InventoryAssetField.MacAddress)]: bounded(facts.macAddress),
    [key(InventoryAssetField.Manufacturer)]: bounded(facts.manufacturer),
    [key(InventoryAssetField.Model)]: bounded(facts.model),
    [key(InventoryAssetField.SerialNumber)]: bounded(facts.serialNumber),
    [key(InventoryAssetField.FirmwareVersion)]: bounded(facts.firmwareVersion),
    [key(InventoryAssetField.OperatingSystem)]: bounded(facts.operatingSystem),
    [key(InventoryAssetField.OsVersion)]: bounded(facts.osVersion),
    [key(InventoryAssetField.SystemDescription)]: bounded(
      getNetworkDeviceSystemDescription(row),
    ),
    [key(InventoryAssetField.DeviceType)]: bounded(facts.deviceType),
    [key(InventoryAssetField.Location)]: bounded(facts.location),
    [INVENTORY_SITE_ATTRIBUTE_KEY]: bounded(facts.site),
  });
}

/*
 * A project's configured device roles, by project id, for a page of devices
 * from any number of projects (see getNetworkDeviceType).
 */
export type DeviceRolesByProject = Map<string, Array<TopologyDeviceRoleInput>>;

/*
 * The role read's limit, per project on the page. A project is seeded with
 * eleven roles and rarely adds more than a few, so this is room to spare for
 * every project a page of devices spans.
 */
export const MAX_DEVICE_ROLES_READ_PER_PROJECT: number = 500;

/**
 * The device roles of every project a page of devices belongs to, in one
 * query. Best-effort: a failed read leaves each device typed by the built-in
 * role names, the same answer a project without configured roles gets, rather
 * than stalling the mirror of every device on the page.
 */
export async function loadDeviceRolesForDevices(
  rows: Array<NetworkDevice>,
): Promise<DeviceRolesByProject> {
  const rolesByProject: DeviceRolesByProject = new Map<
    string,
    Array<TopologyDeviceRoleInput>
  >();

  const projectIds: Array<string> = Array.from(
    new Set<string>(
      rows
        .map((row: NetworkDevice): string => {
          return row.projectId ? row.projectId.toString() : "";
        })
        .filter((projectId: string): boolean => {
          return Boolean(projectId);
        }),
    ),
  );

  if (projectIds.length === 0) {
    return rolesByProject;
  }

  try {
    const roles: Array<NetworkDeviceRole> =
      await NetworkDeviceRoleService.findBy({
        query: { projectId: QueryHelper.any(projectIds) },
        select: { projectId: true, key: true, name: true },
        skip: 0,
        limit: projectIds.length * MAX_DEVICE_ROLES_READ_PER_PROJECT,
        props: { isRoot: true },
      });

    for (const role of roles) {
      if (!role.projectId || !role.key || !role.name) {
        continue;
      }

      const projectId: string = role.projectId.toString();
      const list: Array<TopologyDeviceRoleInput> =
        rolesByProject.get(projectId) || [];
      list.push({ key: role.key, name: role.name });
      rolesByProject.set(projectId, list);
    }
  } catch (err) {
    logger.warn(
      "InventoryEntityRegistry: could not read device roles; network devices are typed by the built-in role names this pass.",
    );
    logger.warn(err as Error);
  }

  return rolesByProject;
}

/**
 * Key-order-insensitive equality for two attribute bags.
 *
 * The drift check used to compare `JSON.stringify` of the two bags, but
 * `descriptiveAttributes` is a `jsonb` column, and jsonb does not keep
 * insertion order — it stores keys shortest-first. So the bag read back
 * from Postgres serialized differently from the freshly built one as soon
 * as it held two keys of different lengths: every such row counted as
 * drifted, and every reconcile rewrote all of them. The cloud-resource and
 * serverless mirrors have been doing that since they shipped; the
 * network-device bag would have joined them.
 */
export function attributeBagsEqual(
  left: JSONObject | undefined | null,
  right: JSONObject | undefined | null,
): boolean {
  const a: JSONObject = left || {};
  const b: JSONObject = right || {};
  const aKeys: Array<string> = Object.keys(a);

  if (aKeys.length !== Object.keys(b).length) {
    return false;
  }

  return aKeys.every((key: string): boolean => {
    return (
      Object.prototype.hasOwnProperty.call(b, key) &&
      JSON.stringify(a[key]) === JSON.stringify(b[key])
    );
  });
}

/**
 * Builds the registry row for one inventory row. Pure: same inputs, same
 * output, no database — this is the part worth testing exhaustively, since
 * an identity mistake here is what would mint duplicate entities.
 */
export function buildInventoryEntityModel(data: {
  source: Pick<ErasedInventorySource, "entityType" | "resourceType">;
  row: InventoryRowProjection;
  now: Date;
}): InventoryItem {
  const { source, row, now } = data;

  const model: InventoryItem = new InventoryItem();
  model.projectId = row.projectId;
  model.entityType = source.entityType;
  model.entityKey = keyForInventoryEntity(
    row.projectId.toString(),
    source.entityType,
    row.id.toString(),
  );
  model.source = EntitySource.Inventory;
  /*
   * Identity is the owning row's id, not its name: renaming a device in the
   * UI must not orphan its registry row and mint a second one beside it.
   */
  model.identifyingAttributes = {
    [INVENTORY_ENTITY_IDENTITY_ATTRIBUTE]: row.id.toString(),
  } as JSONObject;
  model.displayName = row.displayName.substring(0, ColumnLength.ShortText);
  model.descriptiveAttributes = row.descriptiveAttributes as JSONObject;
  /*
   * The polymorphic pointer back to the rich typed row. Populated here for
   * every mirrored type — previously only `service` entities carried one —
   * so a registry row can be resolved to the page that owns it.
   */
  model.resourceType = source.resourceType;
  model.resourceId = row.id;
  /*
   * Both stamped at mirror time. `lastSeenAt` never advances for these rows
   * (no telemetry heartbeat exists to advance it), which is precisely why
   * PruneStaleEntities excludes EntitySource.Inventory.
   */
  model.firstSeenAt = now;
  model.lastSeenAt = now;

  return model;
}

/**
 * True when a mirrored row has drifted from its owning inventory row and
 * needs rewriting. Compared field by field rather than blindly updating so a
 * steady-state reconcile issues no writes at all.
 */
export function inventoryEntityNeedsUpdate(data: {
  existing: InventoryItem;
  desired: InventoryItem;
}): boolean {
  const { existing, desired } = data;

  if ((existing.displayName || "") !== (desired.displayName || "")) {
    return true;
  }

  if (existing.resourceType !== desired.resourceType) {
    return true;
  }

  if (existing.resourceId?.toString() !== desired.resourceId?.toString()) {
    return true;
  }

  return !attributeBagsEqual(
    existing.descriptiveAttributes,
    desired.descriptiveAttributes,
  );
}

/**
 * The columns a drifted mirror rewrites.
 *
 * Built as a plain shape and cast once, for the same two reasons as
 * InventoryItemService.buildDescriptiveUpdate: assigning into
 * `QueryDeepPartialEntity<InventoryItem>` directly makes TS instantiate the
 * recursive JSONObject mapping (TS2589), and under this project's
 * `exactOptionalPropertyTypes` an optional model field typed `string |
 * undefined` is not assignable to the update type at all. Keys are therefore
 * assigned only when they have a value rather than being set to undefined —
 * which is also the correct write semantics: absent means "leave it alone",
 * not "null it out".
 */
function buildMirrorUpdate(
  desired: InventoryItem,
): QueryDeepPartialEntity<InventoryItem> {
  const update: {
    displayName?: string;
    descriptiveAttributes?: JSONObject;
    resourceType?: string;
    resourceId?: ObjectID;
  } = {};

  if (desired.displayName !== undefined) {
    update.displayName = desired.displayName;
  }

  if (desired.descriptiveAttributes !== undefined) {
    update.descriptiveAttributes = desired.descriptiveAttributes;
  }

  if (desired.resourceType !== undefined) {
    update.resourceType = desired.resourceType;
  }

  if (desired.resourceId !== undefined) {
    update.resourceId = desired.resourceId;
  }

  return update as unknown as QueryDeepPartialEntity<InventoryItem>;
}

function defineInventorySource<
  TModel extends BaseModel,
  TPageContext = undefined,
>(spec: InventorySourceSpec<TModel, TPageContext>): ErasedInventorySource {
  const select: Select<TModel> = {
    _id: true,
    projectId: true,
    name: true,
    ...spec.select,
  } as Select<TModel>;

  const project: (
    rows: Array<TModel>,
  ) => Promise<Array<InventoryRowProjection>> = async (
    rows: Array<TModel>,
  ): Promise<Array<InventoryRowProjection>> => {
    const projections: Array<InventoryRowProjection> = [];

    const context: TPageContext | undefined =
      spec.loadPageContext && rows.length > 0
        ? await spec.loadPageContext(rows)
        : undefined;

    for (const row of rows) {
      const rowRecord: Record<string, unknown> = row as unknown as Record<
        string,
        unknown
      >;
      const projectId: unknown = rowRecord["projectId"];

      /*
       * A row with no project cannot be mirrored — the entity key folds
       * projectId in, and the registry is tenant-scoped. Should not occur;
       * skipped rather than throwing so one bad row cannot stall the sweep.
       */
      if (!row._id || !projectId) {
        continue;
      }

      const name: unknown = rowRecord["name"];
      const displayName: string = String(name || "").trim();

      projections.push({
        id: new ObjectID(row._id.toString()),
        projectId: new ObjectID(String(projectId)),
        displayName: displayName.length > 0 ? displayName : row._id.toString(),
        descriptiveAttributes: spec.describe(row, context),
      });
    }

    return projections;
  };

  return {
    entityType: spec.entityType,
    resourceType: spec.resourceType,

    fetchPage: async (data: {
      afterId?: ObjectID | undefined;
      limit: number;
    }): Promise<InventorySourcePage> => {
      const rows: Array<TModel> = await spec.service.findBy({
        query: (data.afterId
          ? { ...spec.query, _id: QueryHelper.greaterThan(data.afterId) }
          : spec.query) as Query<TModel>,
        select: select,
        sort: { _id: SortOrder.Ascending } as Sort<TModel>,
        skip: 0,
        limit: data.limit,
        props: { isRoot: true },
      });

      const lastRow: TModel | undefined = rows[rows.length - 1];

      return {
        rows: await project(rows),
        lastId: lastRow?._id ? new ObjectID(lastRow._id.toString()) : undefined,
        readCount: rows.length,
      };
    },

    fetchOne: async (id: ObjectID): Promise<InventoryRowProjection | null> => {
      /*
       * The mirror's own query with the id beside it: a row the sweep would
       * not copy (archived) is not copied here either.
       */
      const rows: Array<TModel> = await spec.service.findBy({
        query: { ...spec.query, _id: id.toString() } as Query<TModel>,
        select: select,
        skip: 0,
        limit: 1,
        props: { isRoot: true },
      });

      return (await project(rows))[0] || null;
    },

    findLiveIds: async (ids: Array<ObjectID>): Promise<Set<string>> => {
      if (ids.length === 0) {
        return new Set<string>();
      }

      /*
       * Deliberately unfiltered by `spec.query`: this answers "does the row
       * still exist", and an archived row still exists. Reusing the mirror
       * query here would make archiving delete the registry row rather than
       * merely stop refreshing it, which is a different (and destructive)
       * behaviour from the one intended.
       */
      const rows: Array<TModel> = await spec.service.findBy({
        query: {
          _id: QueryHelper.any(
            ids.map((id: ObjectID) => {
              return id.toString();
            }),
          ),
        } as Query<TModel>,
        select: { _id: true } as Select<TModel>,
        skip: 0,
        limit: ids.length,
        props: { isRoot: true },
      });

      return new Set<string>(
        rows.map((row: TModel) => {
          return row._id!.toString();
        }),
      );
    },

    readDeletedRowCount: async (): Promise<string | null> => {
      const tableName: string | null = spec.service.getModel().tableName;

      if (!tableName) {
        return null;
      }

      /*
       * A raw query goes to the primary even when a read replica is set up
       * (TypeORM's "master" query runner). A standby counts no delete it
       * replays. to_regclass resolves the name as a query would, and gives
       * null rather than an error for a table that is not there.
       */
      const rows: Array<{ deleted: string | null }> = await spec.service
        .getRepository()
        .manager.query(
          `SELECT pg_stat_get_tuples_deleted(to_regclass($1))::text AS "deleted"`,
          [`"${tableName}"`],
        );

      return rows[0]?.deleted ?? null;
    },
  };
}

/*
 * Archived rows are excluded from every source that has the concept: the
 * explorer is a view of the live estate. IoTDevice is the only source without
 * an archive flag, so it is the only unrestricted query.
 */
export const INVENTORY_SOURCES: ReadonlyArray<ErasedInventorySource> = [
  defineInventorySource<NetworkDevice, DeviceRolesByProject>({
    entityType: EntityType.NetworkDevice,
    resourceType: "NetworkDevice",
    service: NetworkDeviceService,
    select: {
      hostname: true,
      dnsName: true,
      sysName: true,
      discoveredName: true,
      discoveredNameSource: true,
      macAddress: true,
      vendor: true,
      deviceModel: true,
      serialNumber: true,
      firmwareVersion: true,
      softwareVersion: true,
      sysDescr: true,
      sysObjectId: true,
      sysLocation: true,
      site: { name: true },
      networkDeviceRole: { key: true, name: true },
      /*
       * What discovery read about the device (issue #5185), and when its own
       * poll last read it: of two automatic readings the newer wins.
       */
      discoveredDetails: true,
      lastSnmpSeenAt: true,
      isMacAddressLearned: true,
    },
    query: { isArchived: false },
    loadPageContext: loadDeviceRolesForDevices,
    describe: (
      row: NetworkDevice,
      rolesByProject: DeviceRolesByProject | undefined,
    ): Dictionary<string> => {
      return describeNetworkDevice(row, {
        roles: rolesByProject?.get(row.projectId?.toString() || ""),
      });
    },
  }),
  defineInventorySource<CloudResource>({
    entityType: EntityType.CloudResource,
    resourceType: "CloudResource",
    service: CloudResourceService,
    select: {
      resourceIdentifier: true,
      cloudResourceKind: true,
      cloudResourceType: true,
      providerResourceId: true,
      cloudProvider: true,
      cloudRegion: true,
      cloudAccountId: true,
    },
    query: { isArchived: false },
    describe: (row: CloudResource): Dictionary<string> => {
      /*
       * A resource discovered from cloud monitoring is identified by the
       * provider's own id (its ARM id, ARN or full resource name) - what a
       * CMDB matches on - not by its resourceIdentifier, a hash.
       */
      if (row.cloudResourceKind === CloudResourceKind.Resource) {
        return compactAttributes({
          "cloud.resource.id": row.providerResourceId,
          "cloud.resource.type": row.cloudResourceType,
          "cloud.provider": row.cloudProvider,
          "cloud.region": row.cloudRegion,
          "cloud.account.id": row.cloudAccountId,
        });
      }
      return compactAttributes({
        "cloud.resource.id": row.resourceIdentifier,
        "cloud.provider": row.cloudProvider,
        "cloud.region": row.cloudRegion,
        "cloud.account.id": row.cloudAccountId,
      });
    },
  }),
  defineInventorySource<ServerlessFunction>({
    entityType: EntityType.ServerlessFunction,
    resourceType: "ServerlessFunction",
    service: ServerlessFunctionService,
    select: {
      functionIdentifier: true,
      cloudProvider: true,
      cloudRegion: true,
      runtimeName: true,
    },
    query: { isArchived: false },
    describe: (row: ServerlessFunction): Dictionary<string> => {
      return compactAttributes({
        "faas.name": row.functionIdentifier,
        "cloud.provider": row.cloudProvider,
        "cloud.region": row.cloudRegion,
        "process.runtime.name": row.runtimeName,
      });
    },
  }),
  defineInventorySource<RumApplication>({
    entityType: EntityType.RumApplication,
    resourceType: "RumApplication",
    service: RumApplicationService,
    select: { appIdentifier: true, clientType: true, sdkLanguage: true },
    query: { isArchived: false },
    describe: (row: RumApplication): Dictionary<string> => {
      return compactAttributes({
        "rum.app.id": row.appIdentifier,
        "rum.client.type": row.clientType,
        "telemetry.sdk.language": row.sdkLanguage,
      });
    },
  }),
  defineInventorySource<IoTDevice>({
    entityType: EntityType.IoTDevice,
    resourceType: "IoTDevice",
    service: IoTDeviceService,
    select: { externalId: true, deviceType: true, firmwareVersion: true },
    query: {},
    describe: (row: IoTDevice): Dictionary<string> => {
      return compactAttributes({
        "device.id": row.externalId,
        "device.type": row.deviceType,
        "device.firmware.version": row.firmwareVersion,
      });
    },
  }),
  defineInventorySource<DockerHost>({
    entityType: EntityType.DockerHost,
    resourceType: "DockerHost",
    service: DockerHostService,
    select: { hostIdentifier: true, osType: true, osVersion: true },
    query: { isArchived: false },
    describe: (row: DockerHost): Dictionary<string> => {
      return compactAttributes({
        "host.name": row.hostIdentifier,
        "os.type": row.osType,
        "os.version": row.osVersion,
      });
    },
  }),
  defineInventorySource<PodmanHost>({
    entityType: EntityType.PodmanHost,
    resourceType: "PodmanHost",
    service: PodmanHostService,
    select: { hostIdentifier: true, osType: true, osVersion: true },
    query: { isArchived: false },
    describe: (row: PodmanHost): Dictionary<string> => {
      return compactAttributes({
        "host.name": row.hostIdentifier,
        "os.type": row.osType,
        "os.version": row.osVersion,
      });
    },
  }),
];

export interface InventorySyncResult {
  created: number;
  updated: number;
  deleted: number;
  /**
   * Orphans that were archived rather than deleted because they carried custom
   * field values. Counted apart from `deleted` so the job log distinguishes
   * "the projection went away" from "we kept someone's data".
   */
  archived: number;
}

// A whole pass: what it wrote, and whether it stopped at its deadline.
export interface InventorySyncPassResult extends InventorySyncResult {
  /*
   * The pass reached its deadline and stopped where it was. The next pass
   * carries on from there (InventoryMirrorCursor).
   */
  stoppedAtDeadline: boolean;
}

/*
 * Where a phase starts, and what to do once each page is read and before it
 * is written: keep the pass's place.
 */
interface InventoryPhaseStart {
  afterId?: ObjectID | undefined;
  onPage?: ((lastId: ObjectID) => Promise<void>) | undefined;
}

/*
 * One page of projections into the registry: a row with no registry row gets
 * one, and one that has drifted (renamed, re-tagged) is rewritten. A row
 * that cannot be written is logged and left to the next pass.
 */
async function writeProjections(
  source: ErasedInventorySource,
  rows: Array<InventoryRowProjection>,
): Promise<{ created: number; updated: number }> {
  let created: number = 0;
  let updated: number = 0;

  if (rows.length === 0) {
    return { created, updated };
  }

  const now: Date = OneUptimeDate.getCurrentDate();

  const desiredByKey: Map<string, InventoryItem> = new Map<
    string,
    InventoryItem
  >();

  for (const row of rows) {
    const model: InventoryItem = buildInventoryEntityModel({
      source,
      row,
      now,
    });
    desiredByKey.set(model.entityKey!, model);
  }

  const existingRows: Array<InventoryItem> = await InventoryItemService.findBy({
    query: {
      entityType: source.entityType,
      entityKey: QueryHelper.any(Array.from(desiredByKey.keys())),
    },
    select: {
      _id: true,
      entityKey: true,
      displayName: true,
      descriptiveAttributes: true,
      resourceType: true,
      resourceId: true,
    },
    skip: 0,
    limit: desiredByKey.size,
    props: { isRoot: true },
  });

  const existingByKey: Map<string, InventoryItem> = new Map<
    string,
    InventoryItem
  >();
  for (const existing of existingRows) {
    existingByKey.set(existing.entityKey!, existing);
  }

  for (const [key, desired] of desiredByKey.entries()) {
    const existing: InventoryItem | undefined = existingByKey.get(key);

    try {
      if (!existing) {
        await InventoryItemService.create({
          data: desired,
          props: { isRoot: true },
        });
        created++;
        continue;
      }

      if (inventoryEntityNeedsUpdate({ existing, desired })) {
        await InventoryItemService.updateOneById({
          id: existing.id!,
          data: buildMirrorUpdate(desired),
          props: { isRoot: true },
        });
        updated++;
      }
    } catch (err) {
      /*
       * One unmirrorable row must not stall the rest of the estate. The
       * next run retries it, so a transient failure self-heals.
       */
      logger.error(
        `InventoryEntityRegistry: failed to mirror ${source.resourceType} row for entity key ${key}:`,
      );
      logger.error(err as Error);
    }
  }

  return { created, updated };
}

/**
 * Forward pass: every live inventory row gets a registry row, and one that
 * has drifted (renamed, re-tagged) is rewritten. Keyset pages
 * (ErasedInventorySource.fetchPage), the deadline checked before each.
 * From the first row, or after `from.afterId`. `finished` is false when the
 * deadline stopped it before the table's end.
 */
async function mirrorRows(
  source: ErasedInventorySource,
  deadline?: JobDeadline | undefined,
  from?: InventoryPhaseStart | undefined,
): Promise<{ created: number; updated: number; finished: boolean }> {
  let created: number = 0;
  let updated: number = 0;
  let afterId: ObjectID | undefined = from?.afterId;

  for (;;) {
    if (deadline?.hasPassed()) {
      return { created, updated, finished: false };
    }

    const page: InventorySourcePage = await source.fetchPage({
      afterId,
      limit: INVENTORY_SYNC_PAGE_SIZE,
    });

    /*
     * The place moves before the page is written, as JobRotation's does: a
     * page whose writes bring the worker down is passed over by the next
     * pass, not tried first every time. The next full pass reaches it again.
     */
    if (page.lastId && from?.onPage) {
      await from.onPage(page.lastId);
    }

    const written: { created: number; updated: number } =
      await writeProjections(source, page.rows);
    created += written.created;
    updated += written.updated;

    if (page.readCount < INVENTORY_SYNC_PAGE_SIZE || !page.lastId) {
      return { created, updated, finished: true };
    }

    afterId = page.lastId;
  }
}

export type MirrorInventoryRowOutcome =
  | "created"
  | "updated"
  | "unchanged"
  | "notMirrored";

/**
 * Copies ONE inventory row into the registry now, rather than at the next
 * fifteen-minute pass: a network device someone asked to read again
 * (Refresh) is copied as soon as that reading lands, so its Inventory item
 * - its list columns, its CSV row, what a CMDB sync reads - says what the
 * device's own page says. Writes only when the item drifted, exactly as the
 * pass would. "notMirrored" for a row the pass would not copy (unknown
 * kind, gone, archived).
 */
export async function mirrorInventoryRow(data: {
  resourceType: string;
  resourceId: ObjectID;
}): Promise<MirrorInventoryRowOutcome> {
  const source: ErasedInventorySource | undefined = INVENTORY_SOURCES.find(
    (candidate: ErasedInventorySource): boolean => {
      return candidate.resourceType === data.resourceType;
    },
  );

  if (!source) {
    return "notMirrored";
  }

  const row: InventoryRowProjection | null = await source.fetchOne(
    data.resourceId,
  );

  if (!row) {
    return "notMirrored";
  }

  const written: { created: number; updated: number } = await writeProjections(
    source,
    [row],
  );

  if (written.created > 0) {
    return "created";
  }

  return written.updated > 0 ? "updated" : "unchanged";
}

/**
 * Does this row carry anything a person typed?
 *
 * The `customFields` bag is the only user-authored content a mirrored row can
 * hold — every other column on it is rewritten from the owning table on each
 * pass — so it is the whole test for "deleting this loses work".
 *
 * An empty bag counts as nothing: the UI leaves `{}` behind when the last
 * value is cleared, and a row whose fields were all emptied is not one anyone
 * is keeping. A key explicitly set to null or "" is likewise not a value.
 */
export type HasCustomFieldValuesFunction = (row: InventoryItem) => boolean;

export const hasCustomFieldValues: HasCustomFieldValuesFunction = (
  row: InventoryItem,
): boolean => {
  const bag: JSONObject | undefined = row.customFields;

  if (!bag || typeof bag !== "object") {
    return false;
  }

  return Object.keys(bag).some((key: string) => {
    const value: unknown = (bag as JSONObject)[key];

    if (value === undefined || value === null || value === "") {
      return false;
    }

    return !(Array.isArray(value) && value.length === 0);
  });
};

export interface OrphanPartition {
  /** Orphans safe to remove outright — pure projections, nothing typed. */
  deletableIds: Array<ObjectID>;
  /** Orphans that must be kept, because they carry user-authored values. */
  archivableIds: Array<ObjectID>;
}

export type PartitionOrphanRowsFunction = (data: {
  rows: Array<InventoryItem>;
  /** Ids still present in the owning table, from `findLiveIds`. */
  liveResourceIds: Set<string>;
}) => OrphanPartition;

/**
 * The whole decision the reverse pass makes, as a pure function of one page of
 * registry rows and the set of owning-table ids that still exist.
 *
 * Split out from the IO because this is where a mistake destroys data and
 * where a test can actually reach: getting it wrong either hard-deletes rows
 * holding the only copy of someone's serial numbers, or lets the registry
 * accumulate projections of devices that no longer exist.
 */
export const partitionOrphanRows: PartitionOrphanRowsFunction = (data: {
  rows: Array<InventoryItem>;
  liveResourceIds: Set<string>;
}): OrphanPartition => {
  const deletableIds: Array<ObjectID> = [];
  const archivableIds: Array<ObjectID> = [];

  for (const row of data.rows || []) {
    if (!row.id) {
      continue;
    }

    /*
     * A mirrored row with no pointer cannot be matched back to anything, so
     * it is orphaned by definition.
     */
    const isOrphan: boolean =
      !row.resourceId || !data.liveResourceIds.has(row.resourceId.toString());

    if (!isOrphan) {
      continue;
    }

    if (!hasCustomFieldValues(row)) {
      deletableIds.push(row.id);
      continue;
    }

    /*
     * Already archived on an earlier sweep. Re-archiving would rewrite
     * `archivedAt` on every 15-minute pass, so the timestamp would report the
     * most recent sweep rather than when the device went away.
     */
    if (row.isArchived) {
      continue;
    }

    archivableIds.push(row.id);
  }

  return { deletableIds, archivableIds };
};

/**
 * Reverse pass: a mirrored row whose owning inventory row is gone stops being
 * part of the live estate. This is what catches cascade deletes, which fire no
 * service hook.
 *
 * Orphans split two ways, on whether the row holds anything a person typed:
 *
 *  - nothing typed: hard-deleted, as before. The row was a pure projection of
 *    a table row that no longer exists, so there is nothing to keep.
 *
 *  - custom field values present: ARCHIVED, not deleted. Those values are the
 *    only copy — serial numbers, warranty dates, owning team — and they live
 *    on the registry row rather than on the device, so deleting the projection
 *    destroys them with no undo and no audit trail (`hardDeleteBy` bypasses
 *    the audit hook). Archiving takes the row out of the default list, which
 *    is the visible behaviour the delete was there to produce, and leaves the
 *    data recoverable from the Archived tab.
 *
 * The cost of being wrong differs by orders of magnitude between the two, which
 * is why the split is here and not left to an operator's retention policy.
 *
 * Keyset pages of the registry rows, in `_id` order, the deadline checked
 * before each: each page is a range of the index on mirrored rows by type
 * (AddInventoryItemMirrorKeysetIndex1809164100000), however many entities
 * telemetry has discovered beside them. Each page's orphans are written
 * before the next page is read: a keyset page starts after the last row
 * read, so deleting rows behind it moves nothing ahead of it - which an
 * OFFSET page did, and why the orphans used to be collected across the
 * whole pass first. From the first registry row, or after `from.afterId`.
 * `finished` is false when the deadline stopped it before the last row.
 */
async function removeOrphans(
  source: ErasedInventorySource,
  deadline?: JobDeadline | undefined,
  from?: InventoryPhaseStart | undefined,
): Promise<{ deleted: number; archived: number; finished: boolean }> {
  let deleted: number = 0;
  let archived: number = 0;
  let afterId: ObjectID | undefined = from?.afterId;

  for (;;) {
    if (deadline?.hasPassed()) {
      return { deleted, archived, finished: false };
    }

    const rows: Array<InventoryItem> = await InventoryItemService.findBy({
      query: {
        entityType: source.entityType,
        source: EntitySource.Inventory,
        ...(afterId ? { _id: QueryHelper.greaterThan(afterId) } : {}),
      },
      select: {
        _id: true,
        resourceId: true,
        customFields: true,
        isArchived: true,
      },
      sort: { _id: SortOrder.Ascending },
      skip: 0,
      limit: INVENTORY_SYNC_PAGE_SIZE,
      props: { isRoot: true },
    });

    if (rows.length === 0) {
      return { deleted, archived, finished: true };
    }

    const lastId: ObjectID | undefined = rows[rows.length - 1]?._id
      ? new ObjectID(rows[rows.length - 1]!._id!.toString())
      : undefined;

    // The place moves before the page is written, as in mirrorRows.
    if (lastId && from?.onPage) {
      await from.onPage(lastId);
    }

    const resourceIds: Array<ObjectID> = [];
    for (const row of rows) {
      if (row.resourceId) {
        resourceIds.push(row.resourceId);
      }
    }

    const liveIds: Set<string> = await source.findLiveIds(resourceIds);
    const partition: OrphanPartition = partitionOrphanRows({
      rows: rows,
      liveResourceIds: liveIds,
    });

    const written: { deleted: number; archived: number } =
      await writeOrphans(partition);
    deleted += written.deleted;
    archived += written.archived;

    if (rows.length < INVENTORY_SYNC_PAGE_SIZE || !lastId) {
      return { deleted, archived, finished: true };
    }

    afterId = lastId;
  }
}

// One page's orphans: the pure projections deleted, the rest archived.
async function writeOrphans(
  partition: OrphanPartition,
): Promise<{ deleted: number; archived: number }> {
  const deletableIds: Array<ObjectID> = partition.deletableIds;
  const archivableIds: Array<ObjectID> = partition.archivableIds;

  if (deletableIds.length > 0) {
    await InventoryItemService.hardDeleteBy({
      query: {
        _id: QueryHelper.any(
          deletableIds.map((id: ObjectID) => {
            return id.toString();
          }),
        ),
        // Re-asserted so a bug upstream can never widen this into a broad delete.
        source: EntitySource.Inventory,
      },
      limit: deletableIds.length,
      skip: 0,
      props: { isRoot: true },
    });
  }

  if (archivableIds.length > 0) {
    await InventoryItemService.updateBy({
      query: {
        _id: QueryHelper.any(
          archivableIds.map((id: ObjectID) => {
            return id.toString();
          }),
        ),
        // Same reason as the delete above: never widen past mirrored rows.
        source: EntitySource.Inventory,
      },
      data: { isArchived: true },
      limit: archivableIds.length,
      skip: 0,
      props: { isRoot: true },
    });
  }

  return { deleted: deletableIds.length, archived: archivableIds.length };
}

/**
 * Reconciles one inventory table into the registry. With a deadline, checks
 * it before every page and stops at the first page after it has passed.
 */
export async function syncInventorySource(
  source: ErasedInventorySource,
  deadline?: JobDeadline | undefined,
): Promise<InventorySyncResult> {
  const { created, updated } = await mirrorRows(source, deadline);
  const { deleted, archived } = await removeOrphans(source, deadline);
  return { created, updated, deleted, archived };
}

// A place read back from Valkey, or null when it is not one.
export function parseInventoryMirrorCursor(
  value: string,
): InventoryMirrorCursor | null {
  let parsed: unknown;

  try {
    parsed = JSON.parse(value);
  } catch {
    return null;
  }

  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return null;
  }

  const record: Record<string, unknown> = parsed as Record<string, unknown>;
  const resourceType: unknown = record["resourceType"];
  const phase: unknown = record["phase"];
  const afterId: unknown = record["afterId"];
  const deletedRowCount: unknown = record["deletedRowCount"];

  if (
    typeof resourceType !== "string" ||
    (phase !== "mirror" && phase !== "orphans") ||
    (afterId !== undefined &&
      (typeof afterId !== "string" || !ObjectID.isValidUUID(afterId))) ||
    (deletedRowCount !== undefined && typeof deletedRowCount !== "string")
  ) {
    return null;
  }

  return {
    resourceType,
    phase,
    ...(afterId !== undefined ? { afterId: afterId as string } : {}),
    ...(deletedRowCount !== undefined
      ? { deletedRowCount: deletedRowCount as string }
      : {}),
  };
}

/*
 * A pass's place in Valkey (InventoryMirrorCursor), each table's last
 * complete orphan sweep, and each table's deleted-row count. Each read or
 * write that fails is taken as "unknown": the pass starts with the first
 * table, and a table it cannot judge is swept, as every pass did before.
 * The first such failure of a pass is logged.
 */
class InventoryMirrorPlace {
  private warned: boolean = false;

  public async read(): Promise<InventoryMirrorCursor | null> {
    try {
      const value: string | null = await GlobalCache.getString(
        INVENTORY_MIRROR_CACHE_NAMESPACE,
        INVENTORY_MIRROR_CURSOR_KEY,
      );

      return value ? parseInventoryMirrorCursor(value) : null;
    } catch (err) {
      this.warn(
        "where the last pass stopped could not be read, so this pass starts with the first table",
        err,
      );
      return null;
    }
  }

  public async save(cursor: InventoryMirrorCursor): Promise<void> {
    try {
      await GlobalCache.setString(
        INVENTORY_MIRROR_CACHE_NAMESPACE,
        INVENTORY_MIRROR_CURSOR_KEY,
        JSON.stringify(cursor),
        { expiresInSeconds: INVENTORY_MIRROR_CURSOR_TTL_SECONDS },
      );
    } catch (err) {
      this.warn(
        "where this pass is could not be kept, so the next pass may start with the first table",
        err,
      );
    }
  }

  public async clear(): Promise<void> {
    try {
      await GlobalCache.deleteKey(
        INVENTORY_MIRROR_CACHE_NAMESPACE,
        INVENTORY_MIRROR_CURSOR_KEY,
      );
    } catch (err) {
      this.warn(
        "this pass's place could not be cleared, so the next pass may carry on from it",
        err,
      );
    }
  }

  public async readDeletedRowCount(
    source: ErasedInventorySource,
  ): Promise<string | null> {
    if (!source.readDeletedRowCount) {
      return null;
    }

    try {
      return await source.readDeletedRowCount();
    } catch (err) {
      this.warn(
        `how many rows ${source.resourceType} has lost could not be read, so its orphans are swept`,
        err,
      );
      return null;
    }
  }

  /*
   * Whether the table's orphans are swept this pass: yes unless its last
   * complete sweep, in the last day, began at this same deleted-row count.
   */
  public async isOrphanSweepDue(
    source: ErasedInventorySource,
    deletedRowCount: string | null,
  ): Promise<boolean> {
    if (deletedRowCount === null) {
      return true;
    }

    try {
      return (
        (await GlobalCache.getString(
          INVENTORY_MIRROR_CACHE_NAMESPACE,
          inventoryOrphanSweepKey(source.resourceType),
        )) !== deletedRowCount
      );
    } catch (err) {
      this.warn(
        `${source.resourceType}'s last orphan sweep could not be read, so its orphans are swept`,
        err,
      );
      return true;
    }
  }

  // A complete sweep, which began at this deleted-row count.
  public async recordOrphanSweep(
    source: ErasedInventorySource,
    deletedRowCount: string | null,
  ): Promise<void> {
    if (deletedRowCount === null) {
      return;
    }

    try {
      await GlobalCache.setString(
        INVENTORY_MIRROR_CACHE_NAMESPACE,
        inventoryOrphanSweepKey(source.resourceType),
        deletedRowCount,
        { expiresInSeconds: INVENTORY_ORPHAN_SWEEP_TTL_SECONDS },
      );
    } catch (err) {
      this.warn(
        `${source.resourceType}'s orphan sweep could not be recorded, so the next pass sweeps it again`,
        err,
      );
    }
  }

  private warn(what: string, err: unknown): void {
    if (this.warned) {
      return;
    }

    this.warned = true;
    logger.warn(
      `InventoryEntityRegistry: ${what}: ${err instanceof Error ? err.message : String(err)}`,
    );
  }
}

function objectIdOf(id: string | undefined): ObjectID | undefined {
  return id ? new ObjectID(id) : undefined;
}

/*
 * One table's turn in a pass (syncAllInventorySources): its rows, then its
 * orphan sweep when one is due. Each phase starts where the last pass
 * stopped in it (`resume`), or from the start. The place moves on as each
 * page is read. `finished` is false when the deadline stopped the turn.
 */
async function syncInventorySourceInPass(data: {
  source: ErasedInventorySource;
  deadline: JobDeadline;
  place: InventoryMirrorPlace;
  resume?: InventoryMirrorCursor | undefined;
}): Promise<InventorySyncResult & { finished: boolean }> {
  const { source, deadline, place, resume } = data;
  const resourceType: string = source.resourceType;
  const turn: InventorySyncResult & { finished: boolean } = {
    created: 0,
    updated: 0,
    deleted: 0,
    archived: 0,
    finished: false,
  };

  if (resume?.phase !== "orphans") {
    const rowsAfter: (afterId: string | undefined) => InventoryMirrorCursor = (
      afterId: string | undefined,
    ): InventoryMirrorCursor => {
      return {
        resourceType,
        phase: "mirror",
        ...(afterId ? { afterId } : {}),
      };
    };

    await place.save(rowsAfter(resume?.afterId));

    const mirrored: { created: number; updated: number; finished: boolean } =
      await mirrorRows(source, deadline, {
        afterId: objectIdOf(resume?.afterId),
        onPage: (lastId: ObjectID): Promise<void> => {
          return place.save(rowsAfter(lastId.toString()));
        },
      });
    turn.created = mirrored.created;
    turn.updated = mirrored.updated;

    if (!mirrored.finished) {
      return turn;
    }
  }

  let deletedRowCount: string | null = null;
  let sweepAfterId: string | undefined = undefined;

  if (resume?.phase === "orphans") {
    // A sweep the last pass stopped in is carried on, due or not.
    deletedRowCount = resume.deletedRowCount ?? null;
    sweepAfterId = resume.afterId;
  } else {
    // Read before the sweep: a row lost during it moves the count past it.
    deletedRowCount = await place.readDeletedRowCount(source);

    if (!(await place.isOrphanSweepDue(source, deletedRowCount))) {
      turn.finished = true;
      return turn;
    }
  }

  const sweepAfter: (afterId: string | undefined) => InventoryMirrorCursor = (
    afterId: string | undefined,
  ): InventoryMirrorCursor => {
    return {
      resourceType,
      phase: "orphans",
      ...(afterId ? { afterId } : {}),
      ...(deletedRowCount !== null ? { deletedRowCount } : {}),
    };
  };

  await place.save(sweepAfter(sweepAfterId));

  const swept: { deleted: number; archived: number; finished: boolean } =
    await removeOrphans(source, deadline, {
      afterId: objectIdOf(sweepAfterId),
      onPage: (lastId: ObjectID): Promise<void> => {
        return place.save(sweepAfter(lastId.toString()));
      },
    });
  turn.deleted = swept.deleted;
  turn.archived = swept.archived;

  if (!swept.finished) {
    return turn;
  }

  await place.recordOrphanSweep(source, deletedRowCount);
  turn.finished = true;
  return turn;
}

/**
 * Reconciles every inventory table. Each source is isolated: a failure in
 * one leaves the others to complete, because a broken cloud integration
 * should not stop network devices being mirrored.
 *
 * One pass runs at a time: RunCron's lock on the job (CronLock) keeps a
 * second run from starting beside it, and the pass checks its deadline - its
 * time limit, or the moment its run lost that lock - before every page, and
 * stops at it. Paged by OFFSET, as it was, a pass that outlived its fifteen
 * minutes went on beside the next one.
 *
 * A pass that stops part way keeps what it wrote, and its place
 * (InventoryMirrorCursor): the next pass carries on from there to the last
 * table, and the one after that starts with the first table again. Each
 * pass gets through at least the page it starts on, so the last table is
 * reached within as many passes as it takes to read every table once. A
 * pass that reaches the end of the last table clears the place.
 */
export async function syncAllInventorySources(
  deadline: JobDeadline = JobDeadline.none(),
): Promise<InventorySyncPassResult> {
  const total: InventorySyncPassResult = {
    created: 0,
    updated: 0,
    deleted: 0,
    archived: 0,
    stoppedAtDeadline: false,
  };

  const place: InventoryMirrorPlace = new InventoryMirrorPlace();
  const cursor: InventoryMirrorCursor | null = await place.read();
  // A place naming a table no longer mirrored is passed over.
  const resumeIndex: number = cursor
    ? INVENTORY_SOURCES.findIndex((source: ErasedInventorySource): boolean => {
        return source.resourceType === cursor.resourceType;
      })
    : -1;
  const start: number = Math.max(resumeIndex, 0);

  if (cursor && resumeIndex >= 0) {
    logger.debug(
      `InventoryEntityRegistry: carrying on with ${cursor.resourceType}'s ${cursor.phase === "orphans" ? "orphan sweep" : "rows"}, where the last pass stopped.`,
    );
  }

  let finished: boolean = true;

  for (let index: number = start; index < INVENTORY_SOURCES.length; index++) {
    const source: ErasedInventorySource = INVENTORY_SOURCES[index]!;
    const resume: InventoryMirrorCursor | undefined =
      index === resumeIndex && cursor ? cursor : undefined;

    if (deadline.hasPassed()) {
      // The next pass starts with this table, where this one would have.
      await place.save(
        resume || { resourceType: source.resourceType, phase: "mirror" },
      );
      finished = false;
      break;
    }

    try {
      const turn: InventorySyncResult & { finished: boolean } =
        await syncInventorySourceInPass({ source, deadline, place, resume });
      total.created += turn.created;
      total.updated += turn.updated;
      total.deleted += turn.deleted;
      total.archived += turn.archived;

      if (!turn.finished) {
        finished = false;
        break;
      }
    } catch (err) {
      logger.error(
        `InventoryEntityRegistry: sync failed for ${source.resourceType}:`,
      );
      logger.error(err as Error);
    }
  }

  if (finished) {
    // Every table read to its end: the next pass starts with the first.
    await place.clear();
  }

  total.stoppedAtDeadline = !finished || deadline.hasPassed();

  return total;
}
