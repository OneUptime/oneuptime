import Project from "./Project";
import User from "./User";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableAuditLog from "../../Types/Database/EnableAuditLog";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import ServerOwned from "../../Types/Database/ServerOwned";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import UNSYNCHRONIZED_INDEX from "../../Types/Database/UnsynchronizedIndex";
import IconProp from "../../Types/Icon/IconProp";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import EntitySource from "../../Types/Telemetry/EntitySource";
import EntityType from "../../Types/Telemetry/EntityType";
import {
  InventoryLiveness,
  getInventoryLivenessSql,
} from "../../Types/Telemetry/InventoryLiveness";
import AndroidSecurityPatch, {
  AndroidSecurityPatchStatus,
} from "../../Types/Host/AndroidSecurityPatch";
import AndroidAgentPermissions, {
  AndroidAgentPermissionsStatus,
} from "../../Types/Host/AndroidAgentPermissions";
import {
  InventoryPlacementLevel,
  getInventoryPlacementSql,
} from "../../Utils/Inventory/InventoryItemPlacement";
import {
  Column,
  Entity,
  Index,
  JoinColumn,
  ManyToOne,
  VirtualColumn,
} from "typeorm";
import DatabaseBaseModel from "./DatabaseBaseModel/DatabaseBaseModel";

/*
 * Reusable access-control sets. A InventoryItem is a project-scoped
 * catalog row (like Service / MetricType), machine-populated at ingest, so
 * it reuses the telemetry-service permissions rather than introducing a
 * new permission family.
 */
const READ_PERMS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.Viewer,
  Permission.TelemetryAdmin,
  Permission.TelemetryMember,
  Permission.TelemetryViewer,
  Permission.ReadTelemetryService,
];
const CREATE_PERMS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.TelemetryAdmin,
  Permission.CreateTelemetryService,
];
const UPDATE_PERMS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.TelemetryAdmin,
  Permission.EditTelemetryService,
];

/**
 * A discovered OpenTelemetry entity — the generalized, polymorphic catalog
 * behind the multi-entity model (Internal/Docs/OpenTelemetryEntities.md,
 * phase 2). One row per `(projectId, entityType, entityKey)`: a `service`,
 * `host`, `k8s.pod`, `container`, ... derived from resource attributes at
 * ingest. The rich typed tables (Service / Host / DockerHost /
 * KubernetesCluster) remain the specializations; this registry catches the
 * long tail (pods, nodes, processes) and links back to a typed row via the
 * polymorphic `(resourceType, resourceId)` pointer when one exists.
 *
 * Populated forward-only and throttled at ingest (no historical backfill):
 * an active entity re-registers on its next telemetry batch, so the catalog
 * converges within the throttle window without a migration sweep.
 */
@EnableDocumentation()
@TenantColumn("projectId")
@TableAccessControl({
  create: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.CreateTelemetryService,
  ],
  read: READ_PERMS,
  delete: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.DeleteTelemetryService,
  ],
  update: UPDATE_PERMS,
})
@CrudApiEndpoint(new Route("/inventory-item"))
/*
 * Audit logging is scoped to changes a person made.
 *
 * `create` is off because ingest creates one row per discovered entity: on a
 * churning Kubernetes estate that is a new row per pod, and the resulting
 * flood of "created" entries says nothing the `firstSeenAt` column does not
 * already say. `update` and `delete` are on and cost nothing at ingest
 * volume, because the reconciler bumps `lastSeenAt` through
 * `updateColumnsByIdIfUnlockedWithoutHooks` and the prune sweep removes rows
 * through `hardDeleteBy` — neither of which reaches the audit-log hook. What
 * is left is exactly the user-initiated edits and deletions.
 */
@EnableAuditLog({ create: false, update: true, delete: true })
@TableMetadata({
  tableName: "InventoryItem",
  singularName: "Inventory Item",
  pluralName: "Inventory Items",
  icon: IconProp.Cube,
  tableDescription:
    "Catalog of everything OneUptime knows about your estate (service, host, k8s.pod, container, network device, ...), discovered from telemetry resource attributes, mirrored from inventory tables, or registered by hand.",
})
@Entity({ name: "InventoryItem" })
/*
 * Natural key + upsert conflict target for the throttled ingest reconciler,
 * and list-by-type (entity explorer): it leads with ("projectId",
 * "entityType"), whose own index went (#12209).
 */
@Index(["projectId", "entityType", "entityKey"], { unique: true })
// Reverse lookup from a typed resource row.
@Index(["projectId", "resourceType", "resourceId"])
/*
 * Every list view filters on `isArchived`, so it belongs in the same index as
 * the tenant column rather than being scanned per row.
 */
@Index(["projectId", "isArchived"])
/*
 * The inventory mirror's reverse pass (InventoryEntityRegistry) reads one
 * type's mirrored rows in keyset pages - `entityType = $1 AND source =
 * 'inventory' AND _id > $cursor ORDER BY _id LIMIT 1000` - and each page is
 * a range of this, however many entities telemetry has discovered. Without
 * it a page walked the primary key through every type's rows, or sorted all
 * of its type's. Partial: the entities telemetry discovers - most of the
 * table, and its busiest writes - carry none of it.
 */
@Index(["entityType", "_id"], { where: `"source" = 'inventory'` })
/*
 * What the prune of what telemetry stopped reporting reads
 * (InventoryItem:PruneStaleEntities): of every project's discovered items,
 * one type's last seen before a cutoff a day or more old. It holds
 * coarseLastSeenAt, lastSeenAt a day at a time, not lastSeenAt itself, so
 * the entity registry's bump of lastSeenAt - every item telemetry still
 * reports, every five minutes - changes no indexed column and can be a HOT
 * update (InventoryLastSeen, #12217). Partial: the prune never takes an
 * item mirrored from inventory or made by hand.
 */
@Index(["entityType", "coarseLastSeenAt"], {
  where: `"source" = 'discovered'`,
})
/*
 * Lookup by entity key alone. Relationships name their ends by key, never by
 * type, so every "what is at the other end" join (the Topology API's callee,
 * placement and drawer lookups) resolves keys without knowing the type. The
 * unique index above can only serve that as one probe per type in the
 * project; this serves it in one.
 *
 * Created by migration 1795200000000-AddInventoryItemProjectEntityKeyIndex,
 * which carries the timeouts and the CONCURRENTLY runbook for large installs
 * that a generated migration cannot. `synchronize: false` keeps the schema
 * builder from dropping it or generating a second copy (see
 * UnsynchronizedIndex).
 */
@Index(
  "IDX_INVENTORY_ITEM_PROJECT_ENTITY_KEY",
  ["projectId", "entityKey"],
  UNSYNCHRONIZED_INDEX,
)
export default class InventoryItem extends DatabaseBaseModel {
  @ColumnAccessControl({ create: CREATE_PERMS, read: READ_PERMS, update: [] })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to Project Resource in which this object belongs",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e",
  })
  @ManyToOne(
    () => {
      return Project;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "projectId" })
  public project?: Project = undefined;

  @ColumnAccessControl({ create: CREATE_PERMS, read: READ_PERMS, update: [] })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of your OneUptime Project in which this object belongs",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({ create: CREATE_PERMS, read: READ_PERMS, update: [] })
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(EntityType),
    required: true,
    canReadOnRelationQuery: true,
    title: "Entity Type",
    description:
      "The OpenTelemetry entity type (service, host, k8s.pod, container, ...).",
    example: "k8s.pod",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: false,
  })
  public entityType?: EntityType = undefined;

  @ColumnAccessControl({ create: CREATE_PERMS, read: READ_PERMS, update: [] })
  @TableColumn({
    type: TableColumnType.ShortText,
    required: true,
    canReadOnRelationQuery: true,
    title: "Entity Key",
    description:
      "Stable identity hash derived from the entity's identifying attributes (matches the keys stamped into signal entityKeys columns).",
    example: "210dac24142f1baa",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: false,
  })
  public entityKey?: string = undefined;

  @ColumnAccessControl({
    create: CREATE_PERMS,
    read: READ_PERMS,
    update: UPDATE_PERMS,
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    title: "Display Name",
    description: "Human-readable name shown in the Inventory list.",
    example: "checkout-7d9f",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public displayName?: string = undefined;

  /*
   * Immutable after create (`update: []`): the value decides whether
   * PruneStaleEntities may reap the row, so letting it be edited would let a
   * user flip a manual CI into a TTL-pruned one — or quietly make a
   * discovered row immortal. Re-create the row instead.
   */
  @ColumnAccessControl({ create: CREATE_PERMS, read: READ_PERMS, update: [] })
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(EntitySource),
    required: true,
    title: "Source",
    description:
      "How this row came to exist: discovered from telemetry, mirrored from a OneUptime inventory table, or created manually by a user. Determines whether stale-entity pruning applies.",
    example: "discovered",
    serverOwned: ServerOwned.Always,
  })
  @Index()
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: false,
    default: EntitySource.Discovered,
  })
  public source?: EntitySource = undefined;

  @ColumnAccessControl({
    create: CREATE_PERMS,
    read: READ_PERMS,
    update: UPDATE_PERMS,
  })
  @TableColumn({
    type: TableColumnType.LongText,
    required: false,
    title: "Description",
    description:
      "Free-text description. Primarily for manually created entities, where there are no telemetry attributes to explain what the thing is.",
    example: "Stripe payments API - vendor managed, no telemetry.",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
  })
  public description?: string = undefined;

  @ColumnAccessControl({
    create: CREATE_PERMS,
    read: READ_PERMS,
    update: UPDATE_PERMS,
  })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Identifying Attributes",
    description:
      "The immutable identifying attribute set (the entity's identity). Descriptive attributes are deliberately excluded so they can change without changing the entity key.",
    serverOwned: ServerOwned.Always,
  })
  @Column({ type: ColumnType.JSON, nullable: true })
  public identifyingAttributes?: JSONObject = undefined;

  @ColumnAccessControl({
    create: CREATE_PERMS,
    read: READ_PERMS,
    update: UPDATE_PERMS,
  })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Descriptive Attributes",
    description:
      "Mutable descriptive metadata (image tag, version, IP, ...) merged last-writer-wins. Never part of the identity.",
    serverOwned: ServerOwned.Always,
  })
  @Column({ type: ColumnType.JSON, nullable: true })
  public descriptiveAttributes?: JSONObject = undefined;

  @ColumnAccessControl({
    create: CREATE_PERMS,
    read: READ_PERMS,
    update: UPDATE_PERMS,
  })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Labels",
    description:
      "Labels observed on this entity's telemetry (e.g. promoted from oneuptime.label.* resource attributes), merged as a set union. Simple string array in v1 — a relation to the Label table is a follow-up.",
    serverOwned: ServerOwned.Always,
  })
  @Column({ type: ColumnType.JSON, nullable: true })
  public labels?: Array<string> = undefined;

  @ColumnAccessControl({
    create: CREATE_PERMS,
    read: READ_PERMS,
    update: UPDATE_PERMS,
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    title: "Resource Type",
    description:
      "Polymorphic pointer type to a rich typed row, if one exists (Service / Host / DockerHost / KubernetesCluster).",
    example: "Host",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public resourceType?: string = undefined;

  @ColumnAccessControl({
    create: CREATE_PERMS,
    read: READ_PERMS,
    update: UPDATE_PERMS,
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Resource ID",
    description:
      "Polymorphic pointer id to the rich typed row named by resourceType, if any.",
    example: "d4e5f6a7-b8c9-0123-def1-234567890123",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public resourceId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: CREATE_PERMS,
    read: READ_PERMS,
    update: UPDATE_PERMS,
  })
  @TableColumn({
    type: TableColumnType.Date,
    required: false,
    title: "First Seen At",
    description: "When this entity was first observed in telemetry.",
    example: "2025-12-10T08:15:00.000Z",
    serverOwned: ServerOwned.Always,
  })
  @Column({ type: ColumnType.Date, nullable: true })
  public firstSeenAt?: Date = undefined;

  @ColumnAccessControl({
    create: CREATE_PERMS,
    read: READ_PERMS,
    update: UPDATE_PERMS,
  })
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    required: false,
    title: "Last Seen At",
    description:
      "Most recent time this entity was observed in telemetry (bumped, throttled). Drives staleness pruning.",
    example: "2025-12-12T16:20:00.000Z",
    serverOwned: ServerOwned.Always,
  })
  @Column({ type: ColumnType.Date, nullable: true })
  public lastSeenAt?: Date = undefined;

  /*
   * lastSeenAt, a day at a time: a bump moves it only when lastSeenAt is a
   * day or more past it (EntityRegistry's reconcileByNaturalKey), so it is
   * never later than lastSeenAt and never a day behind it. The prune of what
   * telemetry stopped reporting finds its candidates by this column's index
   * and checks lastSeenAt on the row (InventoryLastSeen). lastSeenAt itself
   * is in no index, so a bump that leaves this alone changes no indexed
   * column and can be a HOT update; this column changes about once a day an
   * item. A bump writes it whatever the item's source, but only discovered
   * items are in its index.
   *
   * The server's alone: nobody reads or writes it through the API.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Coarse Last Seen At",
    description:
      "When this item was last seen, to within a day. Managed by the server, for removing what telemetry stopped reporting.",
    hideColumnInDocumentation: true,
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public coarseLastSeenAt?: Date = undefined;

  /**
   * Computed at read time so filters, counts and pagination use the same
   * status without persisting a value that becomes stale as time passes.
   * A virtual column needs no schema migration and is never written.
   *
   * The SQL is shared with the Inventory Overview's "Gone Quiet" count — see
   * getInventoryLivenessSql for the boundary rules.
   */
  @ColumnAccessControl({ create: [], read: READ_PERMS, update: [] })
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(InventoryLiveness),
    required: false,
    title: "Status",
    description:
      "Current heartbeat status: live, recent, stale, never seen, or not tracked.",
  })
  @VirtualColumn({
    type: ColumnType.ShortText,
    query: (alias: string): string => {
      return getInventoryLivenessSql(alias);
    },
  })
  public inventoryStatus?: InventoryLiveness = undefined;

  /*
   * Whether an Android device is behind on its security patches (#9965):
   * its patch level (android.os.security_patch, in descriptiveAttributes)
   * more than 90 days old, against the database's clock. Computed at read
   * time as inventoryStatus is, so the Security Patch Level filter, a count
   * and a page agree, and nothing goes stale overnight. Empty for an item
   * with no patch level. The rule is Types/Host/AndroidSecurityPatch's.
   */
  @ColumnAccessControl({ create: [], read: READ_PERMS, update: [] })
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(AndroidSecurityPatchStatus),
    required: false,
    title: "Security Patch Status",
    description:
      "An Android device's security patch: up to date when its patch level is 90 days old or newer, out of date when older.",
  })
  @VirtualColumn({
    type: ColumnType.ShortText,
    query: (alias: string): string => {
      return AndroidSecurityPatch.getStatusSql(alias);
    },
  })
  public securityPatchStatus?: AndroidSecurityPatchStatus = undefined;

  /*
   * Whether the OneUptime Android agent still lacks a grant on the device
   * (#9967): READ_LOGS, READ_DROPBOX_DATA or usage access, as its reports
   * say (oneuptime.agent.permissions.missing, in descriptiveAttributes).
   * Computed at read time, as the status above; empty for anything the
   * agent does not run on. The rule is Types/Host/AndroidAgentPermissions'.
   */
  @ColumnAccessControl({ create: [], read: READ_PERMS, update: [] })
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(AndroidAgentPermissionsStatus),
    required: false,
    title: "Agent Permissions Status",
    description:
      "Whether the OneUptime Android agent still lacks a grant on the device - READ_LOGS, READ_DROPBOX_DATA or usage access - or has them all.",
  })
  @VirtualColumn({
    type: ColumnType.ShortText,
    query: (alias: string): string => {
      return AndroidAgentPermissions.getStatusSql(alias);
    },
  })
  public agentPermissionsStatus?: AndroidAgentPermissionsStatus = undefined;

  /*
   * Where the item sits (#11470): the cluster, the host and the datacenter
   * it is in, as the list says under its name - a VM's ESXi host and
   * cluster, a pod's Kubernetes cluster (Utils/Inventory/
   * InventoryItemPlacement). Computed at read time from its attributes, as
   * the statuses above are, so the Cluster, Host and Datacenter filters, a
   * count and a page agree however many items there are. Empty for an item
   * whose kind sits nowhere at that level, or that reports no place there.
   */
  @ColumnAccessControl({ create: [], read: READ_PERMS, update: [] })
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    title: "Cluster",
    description:
      "The cluster the item is in, read from its attributes: a VMware VM's or ESXi host's cluster, a Proxmox node's or guest's, or a Kubernetes namespace's, node's, pod's or deployment's.",
  })
  @VirtualColumn({
    type: ColumnType.ShortText,
    query: (alias: string): string => {
      return getInventoryPlacementSql(alias, InventoryPlacementLevel.Cluster);
    },
  })
  public placementCluster?: string = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMS, update: [] })
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    title: "Host",
    description:
      "The host the item runs on, read from its attributes: a VMware VM's ESXi host, or an OpenStack instance's hypervisor.",
  })
  @VirtualColumn({
    type: ColumnType.ShortText,
    query: (alias: string): string => {
      return getInventoryPlacementSql(alias, InventoryPlacementLevel.Host);
    },
  })
  public placementHost?: string = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMS, update: [] })
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    title: "Datacenter",
    description:
      "The vSphere datacenter the item is in, read from its attributes: a VMware VM's, ESXi host's, cluster's or datastore's.",
  })
  @VirtualColumn({
    type: ColumnType.ShortText,
    query: (alias: string): string => {
      return getInventoryPlacementSql(
        alias,
        InventoryPlacementLevel.Datacenter,
      );
    },
  })
  public placementDatacenter?: string = undefined;

  /*
   * Archiving is the disposal route that actually works for this table.
   *
   * Deleting a discovered or mirrored row does not stick — ingest re-creates
   * it on the next reconcile, the poller re-mirrors it on the next sweep. So
   * "I have seen this and I do not want it in my list" had no expression at
   * all before this column: the only button available was one that undoes
   * itself. Archiving is a user annotation the reconciler never writes (its
   * update is the `lastSeenAt` bump plus an attribute merge, and neither
   * touches this), so it survives re-registration.
   *
   * The row keeps its identity and keeps collecting telemetry; it is only
   * hidden from the default list.
   */
  @ColumnAccessControl({
    create: CREATE_PERMS,
    read: READ_PERMS,
    update: UPDATE_PERMS,
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    title: "Is Archived",
    description:
      "Is this item archived? Archived items are hidden from the default list but keep their identity and keep collecting telemetry.",
    defaultValue: false,
    serverOwned: ServerOwned.Shared,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isArchived?: boolean = undefined;

  /*
   * Stamped server-side from the `isArchived` write (see
   * DatabaseService.sanitizeCreateOrUpdate), which is why these two are
   * read-only to the client.
   */
  @ColumnAccessControl({ create: [], read: READ_PERMS, update: [] })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Archived At",
    description: "When this item was archived.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public archivedAt?: Date = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMS, update: [] })
  @TableColumn({
    manyToOneRelationColumn: "archivedByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Archived by User",
    description:
      "Relation to User who archived this object (if this object was archived by a User)",
  })
  @ManyToOne(
    () => {
      return User;
    },
    {
      eager: false,
      nullable: true,
      createForeignKeyConstraints: false,
    },
  )
  @JoinColumn({ name: "archivedByUserId" })
  public archivedByUser?: User = undefined;

  @ColumnAccessControl({ create: [], read: READ_PERMS, update: [] })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Archived by User ID",
    description:
      "User ID who archived this object (if this object was archived by a User)",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public archivedByUserId?: ObjectID = undefined;

  /*
   * Project-defined fields, whose shape lives in InventoryItemCustomField.
   * Useful here in a way it is not on most tables: an estate catalog is
   * exactly where an organisation wants to hang its own vocabulary — owner
   * team, cost centre, compliance scope — on rows OneUptime discovered
   * rather than rows a person filled in.
   */
  @ColumnAccessControl({
    create: CREATE_PERMS,
    read: READ_PERMS,
    update: UPDATE_PERMS,
  })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Custom Fields",
    description: "Custom fields on this item.",
  })
  @Column({ type: ColumnType.JSON, nullable: true })
  public customFields?: JSONObject = undefined;

  @ColumnAccessControl({ create: CREATE_PERMS, read: READ_PERMS, update: [] })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created by User",
    description:
      "Relation to User who created this object (if this object was created by a User)",
    example: "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
  })
  @ManyToOne(
    () => {
      return User;
    },
    {
      eager: false,
      nullable: true,
      createForeignKeyConstraints: false,
    },
  )
  @JoinColumn({ name: "createdByUserId" })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({ create: CREATE_PERMS, read: READ_PERMS, update: [] })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
    example: "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public createdByUserId?: ObjectID = undefined;
}
