import Label from "./Label";
import Monitor from "./Monitor";
import MonitorStatus from "./MonitorStatus";
import NetworkDeviceOidTemplate from "./NetworkDeviceOidTemplate";
import NetworkSnmpCredentialProfile from "./NetworkSnmpCredentialProfile";
import NetworkDeviceRole from "./NetworkDeviceRole";
import NetworkSite from "./NetworkSite";
import Probe from "./Probe";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import NetworkDeviceMonitoringMethod from "../../Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import LldpNeighbor from "../../Types/Monitor/SnmpMonitor/LldpNeighbor";
import CdpNeighbor from "../../Types/Monitor/SnmpMonitor/CdpNeighbor";
import SnmpOid from "../../Types/Monitor/SnmpMonitor/SnmpOid";
import {
  SnmpTableDefinition,
  SnmpTableSnapshot,
} from "../../Types/Monitor/SnmpMonitor/SnmpTable";
import { NetworkDeviceTransceiver } from "../../Types/Monitor/SnmpMonitor/SnmpTransceiver";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import AccessControlColumn from "../../Types/Database/AccessControlColumn";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import RelationReaders from "../../Types/Database/RelationReaders";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import SlugifyColumn from "../../Types/Database/SlugifyColumn";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import ServerOwned from "../../Types/Database/ServerOwned";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import UniqueColumnBy from "../../Types/Database/UniqueColumnBy";
import IconProp from "../../Types/Icon/IconProp";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import {
  Column,
  Entity,
  Index,
  JoinColumn,
  JoinTable,
  ManyToMany,
  ManyToOne,
} from "typeorm";

@AccessControlColumn("labels")
@EnableDocumentation()
@TenantColumn("projectId")
@TableAccessControl({
  create: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.SettingsAdmin,
    Permission.SettingsMember,
    Permission.CreateNetworkDevice,
  ],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.Viewer,
    Permission.SettingsAdmin,
    Permission.SettingsMember,
    Permission.SettingsViewer,
    Permission.ReadNetworkDevice,
  ],
  delete: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.SettingsAdmin,
    Permission.SettingsMember,
    Permission.DeleteNetworkDevice,
  ],
  update: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.SettingsAdmin,
    Permission.SettingsMember,
    Permission.EditNetworkDevice,
  ],
})
@CrudApiEndpoint(new Route("/network-device"))
@SlugifyColumn("name", "slug")
/*
 * Indexes for a fleet of eighty thousand devices in one project. Each one is
 * here for a query the product runs constantly, and nothing here is
 * speculative — the columns a poll rewrites every cycle are indexed only
 * where a sequential scan is the alternative.
 */

/*
 * The device list's default page, and every fleet-wide count over it.
 *
 * `createdAt` is the third column because the list has no explicit sort and
 * DatabaseService falls back to `createdAt DESC`: without it, showing the
 * first ten devices means scanning the whole project and top-N sorting eighty
 * thousand rows. The two-column prefix still serves every count and filter
 * that only cares about project and archived-ness, so this replaces the
 * `(projectId, isArchived)` index rather than joining it — a redundant prefix
 * index is pure write amplification on a table every poll updates.
 */
@Index(["projectId", "isArchived", "createdAt"])
/*
 * The Status facet, and the three counts in the summary strip that have to
 * agree with it. `isReachable` partitions the fleet into up / down / never
 * polled, and it only changes when a device actually changes state, so it is
 * cheap to keep sorted.
 *
 * Not `lastSeenAt`, though the Overview's "devices needing attention" list
 * asks for the unreachable devices longest out of contact (OneUptime issue
 * #7921). Every poll that reaches a device moves its `lastSeenAt`, and an
 * update that changes a column any index names cannot be HOT: it writes an
 * entry into every index on this table and leaves a dead one in each for
 * vacuum to find. With `lastSeenAt` here, every reachable poll's verdict did
 * that. Without it, the verdict of a device whose state did not change can
 * be HOT, and the list sorts the project's down devices to return eight. On
 * 80,000 devices that read 5,700 buffers with 5,700 down and 7,100 with
 * 22,600 down, where the index read 10: about one pass over the table, as
 * the fleet tally on the same page already makes. Nor a partial index on
 * the unreachable devices: a partial index's columns block HOT like any
 * other's, whichever rows it holds.
 *
 * `isSnmpReachable` is the fourth column (OneUptime issue #8091), for the
 * Overview's "SNMP failing" list and the device list's SNMP facet: the
 * reachable devices whose last walk failed. With three columns both read
 * the heap row of every reachable device to find the few whose walk is
 * failing - about one pass over the table. The verdict writes it on every
 * poll, but its value changes only when a walk starts or stops failing,
 * and HOT is blocked only by a changed value, so the verdict of a device
 * whose state did not change stays HOT. Not `lastSnmpSeenAt`, which every
 * successful walk moves. The three-column prefix still serves the Status
 * facet and the summary strip's counts.
 */
@Index(["projectId", "isArchived", "isReachable", "isSnmpReachable"])
/*
 * Every per-site rollup, the hierarchy drill-down, and the "unassigned
 * devices" count. A device's site almost never changes, so this is close to
 * free to maintain and the alternative is a full scan per rollup.
 */
@Index(["projectId", "siteId"])
/*
 * "Which devices use this OID Collection Template?" - the count on the
 * template page, the Template column's filter on the device list, and the
 * FK's own ON DELETE SET NULL scan.
 *
 * Project-prefixed and composite, like every other index on this table and
 * for the reason written at the top of this block: a bare column index on a
 * nullable FK is one btree entry per row of the product's hottest table,
 * paid on every poll, to serve queries that all carry a projectId anyway.
 * This is the same shape siteId gets above, and deliberately so.
 */
@Index(["projectId", "oidTemplateId"])
/*
 * "Which devices use this SNMP Credential Profile?" - the count the profile
 * delete guard refuses on (NetworkSnmpCredentialProfileService.onBeforeDelete),
 * the Credentials column's filter on the device list, and the FK's own
 * ON DELETE SET NULL scan.
 *
 * Project-prefixed and composite for the reason written at the top of this
 * block, and the reason the oidTemplateId index above is: a bare column
 * index on a nullable FK is one btree entry per row of the product's hottest
 * table, paid on every poll, to serve queries that all carry a projectId
 * anyway.
 */
@Index(["projectId", "snmpCredentialProfileId"])
/*
 * The other half of the Overview's attention list: reachable devices with the
 * most dark ports.
 *
 * PARTIAL, and that is the point — `interfacesDown > 0` is true for a small
 * minority of a healthy fleet, so the index is a fraction of the table's size
 * and, more importantly, an interface flap on a device that has none only
 * touches it when the count crosses zero. A full index on a column every SNMP
 * walk rewrites would be write amplification on the hottest table in the
 * product for the sake of one eight-row list.
 */
@Index(["projectId", "interfacesDown"], {
  where: '"interfacesDown" > 0 AND "isArchived" = false',
})
/*
 * The polling claim loop — `claimDevicesForPolling`, which every probe runs
 * on every cycle: "my devices whose nextPollAt has come, oldest first".
 *
 * The foreign key on `probeId` creates no index of its own in Postgres, so
 * without this each probe scanned the entire NetworkDevice table (every
 * project's devices, not just its own) several times a minute. `nextPollAt`
 * IS rewritten by every claim, which is real write cost — and still by far
 * the cheaper side of the trade at this size.
 */
@Index(["probeId", "nextPollAt"])
/*
 * Restores a UNIQUE index that an autogenerated migration deleted.
 *
 * Declared natively and NAMED. TypeORM's schema builder matches database
 * indexes to entity metadata by name and drops every one it cannot find, which
 * is how the original was lost: it existed only in a migration, so entity
 * metadata never mentioned it and `migration:generate` emitted a DROP. Naming
 * it here keeps the original index name and lets the builder match, compare
 * uniqueness and columns, and keep it.
 */
@Index("IDX_network_device_slug", ["slug"], {
  unique: true,
  where: '"deletedAt" IS NULL',
})
@TableMetadata({
  tableName: "NetworkDevice",
  singularName: "Network Device",
  pluralName: "Network Devices",
  icon: IconProp.Signal,
  tableDescription:
    "Network Devices (routers, switches, firewalls) that are being monitored in this project via SNMP polling and traps.",
})
@Entity({
  name: "NetworkDevice",
})
export default class NetworkDevice extends BaseModel {
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to Project Resource in which this object belongs",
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

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [],
  })
  /*
   * No bare @Index() here on purpose: five composites declared on the class
   * lead with this column, and serve every read by it and the ON DELETE
   * CASCADE of a project. Another would cost every update this table cannot
   * make HOT - every poll's claim - one more index write for nothing
   * (OneUptime issue #7921).
   */
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of your OneUptime Project in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Name",
    description: "Friendly name for this network device",
    example: "core-switch-1",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  @UniqueColumnBy("projectId")
  public name?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    unique: true,
    type: TableColumnType.Slug,
    computed: true,
    title: "Slug",
    description: "Friendly globally unique name for your object",
  })
  @Column({
    nullable: false,
    type: ColumnType.Slug,
    length: ColumnLength.Slug,
  })
  public slug?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    title: "Description",
    description: "Friendly description for this network device",
    example: "Core switch in the US East datacenter",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public description?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @Index()
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Hostname",
    description:
      "IP address or hostname the probe polls; also matches SNMP trap sources",
    example: "10.0.0.1",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public hostname?: string = undefined;

  /*
   * The device's fully qualified DNS name, kept apart from its name
   * (OneUptime issue #3678).
   *
   * A discovered host is named by its reverse-DNS record when SNMP gives no
   * sysName, and until this column existed that FQDN lived nowhere but
   * `name`. So the moment an operator wanted the clean short name —
   * "wb-0660-kds01" rather than "wb-0660-kds01.wbhq.com" — the DNS name had
   * to be thrown away to get it. This is where it goes instead: discovery
   * import writes the PTR name here whatever the device ends up being called,
   * and the bulk "shorten names" action moves a full name here before it cuts
   * the name down.
   *
   * It is a record, not an address. `hostname` is still what the probe dials
   * and what traps are matched against; this is what the device can be
   * searched for by, and what a site-assignment hostname pattern is also tried
   * against, so a rule written as "*.store-0660.wbhq.com" keeps placing a
   * device whose name no longer carries the domain.
   *
   * Not refreshed by later scans: it is the name DNS gave the host when it was
   * imported (or when its name was shortened). Nullable and optional — most
   * hand-made devices never have one.
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    title: "DNS Name",
    description:
      "Fully qualified DNS name of this device, from its reverse-DNS (PTR) record when it was discovered, or its previous full name when its name was shortened to the hostname. Kept so the device can still be found, and matched by site-assignment hostname patterns, by the name DNS gives it.",
    example: "core-sw-01.corp.example.com",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public dnsName?: string = undefined;

  /*
   * The other IP addresses this device sends from - a loopback, a
   * management interface, the interface facing the probe.
   *
   * Traps, syslog and flow records are matched to a device by the address
   * they come from, and a router often sends them from an address other
   * than the one it is polled on (Cisco exports flows from the interface
   * facing the collector unless told to use a loopback). Without a second
   * address, such a device's flows landed nowhere and its traps matched
   * nothing. The Traffic pages write here when someone says "these flows
   * are this device's"; it can be edited on the device's settings too.
   *
   * Addresses only (no DNS names), separated by commas: saved canonical and
   * without duplicates (NetworkDeviceOtherAddresses). `hostname` stays the
   * address the probe polls.
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    title: "Other Addresses",
    description:
      "Other IP addresses this device sends traps, syslog and flow records from - a loopback or another interface - separated by commas. Records from its hostname always match; these match too.",
    example: "10.255.0.1, 192.168.1.1",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public otherAddresses?: string = undefined;

  /*
   * The name discovery gave this device, and where it came from (OneUptime
   * issue #4518).
   *
   * Discovery names a device by the best name it can find: the device's own
   * name (its SNMP system name, or the NetBIOS name a Windows host reports),
   * then its DNS name, then its address (Utils/NetworkDevice/DeviceNameRule.ts).
   * A scan does not always find the best one the first time — a NetBIOS reply
   * is lost, a partial snapshot of a running sweep carries no names at all —
   * so a later scan that finds a BETTER name renames the device to it, the
   * same name a fresh import would have given it.
   *
   * Only while the device is still called exactly `discoveredName`. That is
   * the whole of "never overwrite a name a person typed", and it needs no
   * record of who wrote what: any rename — Settings, the API, Terraform, the
   * Shorten Names to Hostname action, even one that only changes the case —
   * leaves `name` different from `discoveredName`, and from then on the name
   * is the person's. A re-save of the same name changes nothing.
   *
   * Set at import (the builder fills both, and NetworkDeviceService records
   * the name the device is finally created under) and by the rename itself;
   * empty on devices made by hand, and on devices imported before #4518,
   * whose names are left exactly as they are. `discoveredName` is kept after a
   * person renames the device: it stays the record of what discovery found.
   *
   * Created with the same access as `name`, because the Review dialog
   * imports with the operator's own permissions and the create hook writes
   * `discoveredName` beside the name before the column permissions are
   * checked. Never UPDATED by anyone but the server: the rename pass writes
   * both as root, and nothing else needs to. Were they editable, a user could
   * mark a name they typed as discovered — and a later scan would rename it —
   * or leave a stale `discoveredName` that the Overview's Name Source row and
   * the rename pass would read differently. Left out of the Terraform
   * configuration the dashboard writes (TerraformSchema
   * SERVER_MANAGED_COLUMNS_BY_TABLE): it is the server's record, not a
   * setting.
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    // Server-managed after create: see above.
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Discovered Name",
    description:
      "The name a discovery scan gave this device. While the device is still called exactly this, a later scan that finds a better name for it (its own name instead of its DNS name or IP address) renames it. Rename the device yourself and discovery never changes its name again.",
    example: "WB0024KDS03",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public discoveredName?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    // Server-managed after create: see above.
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Discovered Name Source",
    description:
      "Where the discovered name came from: system-name (the name the device reports over SNMP), netbios-name (the computer name a Windows or Samba host reports over NetBIOS), dns-name (its reverse-DNS record) or address (its IP address). Empty for devices discovery did not name.",
    example: "netbios-name",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public discoveredNameSource?: string = undefined;

  /*
   * The name a naming rule gave this device (OneUptime issue #6619), kept so
   * the rules can tell their own names from a person's: while the device is
   * still called exactly this, the rules decide its name - applying them
   * again after a rule changes renames it, and a later scan's better
   * discovered name leaves it alone. Rename the device yourself and it is
   * yours: the rules list it as named by a person, unticked.
   *
   * Created with the same access as `discoveredName`, for the same reason:
   * the import names a device with its operator's permissions. Never UPDATED
   * by anyone but the server: applying the rules writes it beside the name as
   * root, after asking the person may rename every device. Were it editable,
   * a user could mark a name they typed as the rules' own. Left out of the
   * Terraform configuration the dashboard writes: it is the server's record,
   * not a setting.
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    // Server-managed after create: see above.
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Rule-Assigned Name",
    description:
      "The name a naming rule gave this device. While the device is still called exactly this, applying the naming rules again may rename it when the rules change. Rename the device yourself and the naming rules leave it alone unless you choose to rename it.",
    example: "UN1216MNUPLR01",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public ruleAssignedName?: string = undefined;

  /*
   * What discovery found out about this device, where and when (OneUptime
   * issue #5185) - see Types/NetworkDevice/NetworkDeviceDiscoveredDetails.
   *
   * A device's own columns say what its SNMP poll read and what people saved
   * on it. A device that is only pinged has few of them, while the discovery
   * scan that sweeps its subnet reads its SNMP system group, its reverse-DNS
   * name and its NetBIOS name, a walked router's ARP table its MAC, and its
   * probe the address its DNS name resolves to. Those readings are kept HERE
   * rather than in the columns, each with how it was read, by which scan,
   * device or probe, and when - so nothing a person saved, and nothing the
   * device's own poll read, is ever overwritten by them. The device's asset
   * facts (Utils/NetworkDevice/NetworkDeviceAssetFacts) take a discovered
   * value for a detail the device has none for, and say where it came from.
   *
   * Written by the server only: the discovery engine after each completed
   * scan, the ARP learner, and the poll pipeline, each merging its own keys
   * hook-free (NetworkDeviceService.mergeDiscoveredDetails). A discovery
   * import creates the device with what its scan read, which is why create
   * carries the same access as the name: the Review dialog imports with the
   * operator's own permissions. Anything a create carries that OneUptime
   * would not have written is dropped on the way in. Cleared when the
   * device's address changes, since every reading was of the old address.
   * Left out of the Terraform configuration the dashboard writes: it is the
   * server's record, not a setting.
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    // Server-managed after create: see above.
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Discovered Details",
    description:
      "What discovery found out about this device and has not been saved on it: the SNMP system information and the reverse-DNS and NetBIOS names a discovery scan read at its address, the MAC address a walked router's ARP table gave it, and the IP address its probe resolved its DNS name to - each with how it was read, by which scan, device or probe, and when. Managed by the server; it never changes the device's own details.",
    example: {
      sysName: {
        value: "core-sw-01",
        method: "snmp",
        readBy: {
          type: "discoveryScan",
          id: "6f1c1b6e-4d0e-4a7a-9b9a-2f3f8f0b9a10",
          name: "Office LAN",
        },
        readAt: "2026-10-23T09:00:00.000Z",
      },
    },
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.JSON,
  })
  public discoveredDetails?: JSONObject = undefined;

  /*
   * --- Which switch port is this device on? ---
   *
   * LLDP and CDP answer that for a device that speaks them. A device that
   * does not - a POS register, a handset, a kiosk, anything monitored by
   * ping alone - is invisible to both, and until now the only way to draw
   * its cable on the map was a NetworkDeviceLink somebody typed in and then
   * had to keep true by hand (issue #3489).
   *
   * The switches already know. Every walked switch reports its forwarding
   * table, and the server keeps one NetworkEndpoint row per MAC it learned
   * with the switch and port that learned it. This column is what lets a
   * device be recognised in that inventory: a device whose MAC matches an
   * endpoint's is drawn on the port that endpoint was learned on, and the
   * link moves with the device when it is re-cabled, because the next walk
   * learns the MAC somewhere else.
   *
   * Optional twice over. A device whose hostname is an IP address that a
   * walked device's ARP table resolves is matched by address without it,
   * and the MAC learned that way is written here so the match survives the
   * ARP entry ageing out. The server fills an EMPTY value, and corrects a
   * value it learned itself when the table later binds the address to a
   * different MAC (isMacAddressLearned says which); anything an operator
   * typed is left alone. Normalised to lowercase colon form on write; any
   * of the usual spellings is accepted.
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "MAC Address",
    description:
      "MAC address of this device. Lets the topology map find the switch port it is plugged into from the forwarding tables of walked switches, for a device that speaks neither LLDP nor CDP (one monitored by ping alone). Optional: a device whose hostname is an IP address that a walked router's ARP table resolves is matched by address, and the MAC learned that way is stored here.",
    example: "aa:bb:cc:dd:ee:ff",
    serverOwned: ServerOwned.Shared,
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public macAddress?: string = undefined;

  /*
   * Where the MAC above came from, when the server wrote it.
   *
   * A MAC an operator typed is theirs and is never touched. A MAC the ARP
   * pass learned is only as good as the router's table was on the walk
   * that learned it - an address re-leased to a laptop the day before the
   * register was plugged in stamps the laptop's MAC on the register - so
   * the pass may correct its OWN answer when a later walk binds the
   * address to a different MAC, and this flag is what tells the two apart.
   * Set by the learner's write, cleared by any write of macAddress that
   * comes through the API (see NetworkDeviceService).
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "MAC Address Learned",
    description:
      "True when the MAC Address was filled in from a walked device's ARP table rather than typed. A learned MAC is corrected when a later walk binds the device's address to a different MAC; a typed one is never touched.",
    defaultValue: false,
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.Boolean,
    default: false,
  })
  public isMacAddressLearned?: boolean = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    manyToOneRelationColumn: "probeId",
    type: TableColumnType.Entity,
    modelType: Probe,
    title: "Polling Probe",
    description: "Relation to the Probe that polls this network device",
  })
  @ManyToOne(
    () => {
      return Probe;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "probeId" })
  public probe?: Probe = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Polling Probe ID",
    description: "ID of the Probe that polls this network device",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public probeId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    manyToOneRelationColumn: "siteId",
    type: TableColumnType.Entity,
    modelType: NetworkSite,
    title: "Network Site",
    description: "Relation to the Network Site this network device belongs to",
  })
  @ManyToOne(
    () => {
      return NetworkSite;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "siteId" })
  public site?: NetworkSite = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Network Site ID",
    description: "ID of the Network Site this network device belongs to",
    serverOwned: ServerOwned.Shared,
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public siteId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    manyToOneRelationColumn: "oidTemplateId",
    type: TableColumnType.Entity,
    modelType: NetworkDeviceOidTemplate,
    title: "OID Collection Template",
    description:
      "The OID Collection Template this device collects, on top of any device-specific Health OIDs below. The link is live: editing the template changes what this device collects on its next poll.",
  })
  @ManyToOne(
    () => {
      return NetworkDeviceOidTemplate;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "oidTemplateId" })
  public oidTemplate?: NetworkDeviceOidTemplate = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  /*
   * No column-level index here on purpose - the composite
   * (projectId, oidTemplateId) declared at the top of the class serves every
   * reader. See the comment there.
   */
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "OID Collection Template ID",
    description: "ID of the OID Collection Template this device collects",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public oidTemplateId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    manyToOneRelationColumn: "snmpCredentialProfileId",
    type: TableColumnType.Entity,
    modelType: NetworkSnmpCredentialProfile,
    title: "SNMP Credential Profile",
    description:
      "The reusable SNMP credential set this device is walked with when it carries no credentials of its own. Resolution at poll time: the device's own credentials, then this profile, then the profile on the device's site; with none of the three the device is pinged only. The link is live: editing the profile changes the next poll of every device using it.",
  })
  @ManyToOne(
    () => {
      return NetworkSnmpCredentialProfile;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "snmpCredentialProfileId" })
  public snmpCredentialProfile?: NetworkSnmpCredentialProfile = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  /*
   * No bare @Index() here on purpose: the composite
   * (projectId, snmpCredentialProfileId) declared on the class serves every
   * query that reads this column, and all of them carry a projectId.
   */
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "SNMP Credential Profile ID",
    description: "ID of the SNMP Credential Profile this device is walked with",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public snmpCredentialProfileId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    manyToOneRelationColumn: "currentMonitorStatusId",
    type: TableColumnType.Entity,
    modelType: MonitorStatus,
    title: "Current Monitor Status",
    description:
      "Whats the current status of this network device? Stamped from the monitor that polls it.",
  })
  @ManyToOne(
    () => {
      return MonitorStatus;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "currentMonitorStatusId" })
  public currentMonitorStatus?: MonitorStatus = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Current Monitor Status ID",
    description:
      "Whats the current status ID of this network device? Stamped from the monitor that polls it.",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public currentMonitorStatusId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Monitoring Method",
    description:
      "How this device's health is established: SNMP (an assigned probe walks it on a schedule) or Monitor (no polling — the linked monitor's status is the device's status). Devices created before this existed are SNMP.",
    example: "SNMP",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    default: NetworkDeviceMonitoringMethod.Probe,
  })
  public monitoringMethod?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  /*
   * DEPRECATED. Device roles used to be a fixed union stored inline as a
   * string; they are now the per-project NetworkDeviceRole lookup table
   * below, so a project can rename them, change what each is drawn as, or add
   * roles of its own. This column is retained ONLY so the
   * BackfillNetworkDeviceRoles data migration can read the old value and
   * point networkDeviceRoleId at the matching role row. It is dropped in a
   * follow-up PR - do not read or write it from new code.
   */
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Device Role (Deprecated)",
    description:
      "Deprecated legacy device role key. Use the Network Device Role relation instead; this column exists only for the backfill migration and will be removed.",
    example: "switch",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public deviceRole?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  /*
   * The operator's own answer to what this device is, when they gave one.
   *
   * Empty is not "unknown": it means "no answer given", and the SNMP
   * classifier is left to work the role out from the device's own identity.
   * That is the better source when there IS an identity to read, which is
   * why this is left empty on SNMP devices by default. On a device nothing
   * walks - a ping-only device, a monitor-backed one - the classifier has
   * only a hostname to go on, so this is the only statement about the role
   * available at all, and it decides both the shape the device is drawn with
   * and where it sits in the topology hierarchy.
   *
   * SET NULL on delete, deliberately: removing a role from the project's
   * settings must not remove the devices that were using it. They simply go
   * back to being classified from their SNMP identity.
   */
  @TableColumn({
    manyToOneRelationColumn: "networkDeviceRoleId",
    type: TableColumnType.Entity,
    modelType: NetworkDeviceRole,
    title: "Device Role",
    description:
      "What this device does on the network - Router, Switch, Wireless AP and so on. Configured per project in Network > Settings > Device Roles.",
  })
  @ManyToOne(
    () => {
      return NetworkDeviceRole;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "networkDeviceRoleId" })
  public networkDeviceRole?: NetworkDeviceRole = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @Index()
  @TableColumn({
    required: false,
    type: TableColumnType.ObjectID,
    canReadOnRelationQuery: true,
    title: "Device Role ID",
    description: "ID of the Network Device Role this device is assigned.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public networkDeviceRoleId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    manyToOneRelationColumn: "monitorId",
    type: TableColumnType.Entity,
    // Lazy: Monitor and NetworkDevice import each other (see modelTypeThunk).
    modelTypeThunk: () => {
      return Monitor;
    },
    title: "Monitor",
    description:
      "The monitor that reports this device's health when its monitoring method is Monitor. Any monitor type works — Ping and IP are the usual choices for gear that does not speak SNMP.",
  })
  @ManyToOne(
    () => {
      return Monitor;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "monitorId" })
  public monitor?: Monitor = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Monitor ID",
    description:
      "ID of the monitor that reports this device's health when its monitoring method is Monitor.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public monitorId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "SNMP Version",
    description: "SNMP version to use when polling this device (V1, V2c, V3)",
    example: "V2c",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    default: "V2c",
  })
  public snmpVersion?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  /*
   * THE DEVICE'S SNMP CREDENTIALS ARE KEPT ENCRYPTED AT REST (#9014), as a
   * credential profile's are: this community string, the two v3 keys below
   * and the legacy snmpV3Auth object's keys. DatabaseService encrypts each on
   * every write and decrypts it on every read, so the probe's poll
   * (NetworkDeviceHydrationUtil), the Settings form and both import paths
   * read them as written; they stay readable to whom reads them today. All
   * of them together, and the discovery scans' they are copied from too, so
   * no copy of a credential is left as written beside its encrypted one. The
   * EncryptSnmpCredentials data migration encrypts the values stored before.
   * Text, as a ciphertext is longer than its value.
   */
  @TableColumn({
    secret: true,
    encrypted: true,
    required: false,
    type: TableColumnType.VeryLongText,
    title: "SNMP Community String",
    description:
      "Community string used for SNMP v1/v2c polling. Kept encrypted at rest.",
    example: "public",
  })
  @Column({
    nullable: true,
    type: ColumnType.VeryLongText,
  })
  public snmpCommunityString?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "SNMP Port",
    description: "UDP port used for SNMP polling",
    example: "161",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
    default: 161,
  })
  public snmpPort?: number = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    /*
     * The narrow list snmpV3AuthKey and snmpV3PrivKey have: this object
     * carries the same two keys. Viewer and Settings Viewer, who read the
     * device but not its credentials, read them here until #9014.
     */
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  // Its two keys kept encrypted at rest, its other fields as written.
  @TableColumn({
    secret: true,
    encrypted: true,
    encryptedFields: ["authKey", "privKey"],
    type: TableColumnType.JSON,
    required: false,
    title: "SNMP v3 Authentication",
    description:
      "Deprecated: SNMP v3 auth is now stored in the snmpV3* columns below. Retained for reading legacy devices. Its authKey and privKey are kept encrypted at rest.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public snmpV3Auth?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "SNMP v3 Security Level",
    description:
      "SNMP v3 security level: noAuthNoPriv, authNoPriv, or authPriv",
    example: "authPriv",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public snmpV3SecurityLevel?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "SNMP v3 Username",
    description: "Security name (username) used for SNMP v3 polling",
    example: "monitoring",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public snmpV3Username?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "SNMP v3 Authentication Protocol",
    description: "SNMP v3 authentication protocol: MD5, SHA, SHA256, or SHA512",
    example: "SHA",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public snmpV3AuthProtocol?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  // Kept encrypted at rest, as snmpCommunityString is.
  @TableColumn({
    secret: true,
    encrypted: true,
    required: false,
    type: TableColumnType.VeryLongText,
    title: "SNMP v3 Authentication Key",
    description: "SNMP v3 authentication passphrase. Kept encrypted at rest.",
  })
  @Column({
    nullable: true,
    type: ColumnType.VeryLongText,
  })
  public snmpV3AuthKey?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "SNMP v3 Privacy Protocol",
    description: "SNMP v3 privacy (encryption) protocol: DES, AES, or AES256",
    example: "AES",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public snmpV3PrivProtocol?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  // Kept encrypted at rest, as snmpCommunityString is.
  @TableColumn({
    secret: true,
    encrypted: true,
    required: false,
    type: TableColumnType.VeryLongText,
    title: "SNMP v3 Privacy Key",
    description:
      "SNMP v3 privacy (encryption) passphrase. Kept encrypted at rest.",
  })
  @Column({
    nullable: true,
    type: ColumnType.VeryLongText,
  })
  public snmpV3PrivKey?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  /*
   * Which SNMPv3 context the device is polled in. Not a credential: it names
   * the device, not who reads it. A Brocade chassis with Virtual Fabrics
   * answers each logical switch only in its own context ("VF:128"), so each
   * logical switch is a device of its own, at the chassis's address, with
   * its context here. It applies whichever credential the device's SNMPv3
   * user comes from (its own, its credential profile or its site's), and
   * only to SNMPv3: v1 and v2c have no context. Empty, the agent's default
   * context. Through a relation, only the device's own readers read it, as
   * nobody else reads its other SNMPv3 settings (#11234): an alert's or an
   * incident's readers see which device it is, not how it is polled.
   */
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "SNMP v3 Context",
    description:
      "SNMPv3 context the device is polled in, such as VF:128 for a Brocade logical switch. Empty for the agent's default context.",
    example: "VF:128",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public snmpV3ContextName?: string = undefined;

  /*
   * --- Polling configuration ---
   * The device owns its own polling: the assigned probe walks every
   * polling-enabled device on this schedule, independent of any Monitor.
   * Monitors reference the device only to alert on what these walks (and
   * traps) report.
   */

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    title: "Polling Enabled",
    description:
      "Whether the assigned probe polls this device on a schedule. Disable to pause SNMP polling without deleting the device.",
    defaultValue: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: true,
  })
  public isPollingEnabled?: boolean = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Polling Interval (Minutes)",
    description:
      "How often, in minutes, the assigned probe polls this device via SNMP",
    example: "5",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
    default: 5,
  })
  public pollingIntervalInMinutes?: number = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    title: "Walk Interfaces",
    description:
      "Walk the IF-MIB interface tables on each poll to inventory interfaces, bandwidth, and errors. Also collects LLDP/CDP neighbors for the topology graph.",
    defaultValue: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: true,
  })
  public walkInterfaces?: boolean = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    title: "Collect Connected Endpoints",
    description:
      "Also walk the device's ARP cache and bridge forwarding database on each poll to discover endpoints (laptops, printers, POS terminals) attached to it. Strictly opt-in: costs extra SNMP table walks per poll. Only meaningful when Walk Interfaces is on.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public collectEndpoints?: boolean = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Device-Specific Health OIDs",
    description:
      "SNMP OIDs collected on each poll for this device ALONE, on top of whatever its OID Collection Template collects. Values are recorded as metrics and can be alerted on through monitor criteria. If several devices need the same OID, put it on a template instead.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public snmpOids?: Array<SnmpOid> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Device-Specific SNMP Tables",
    description:
      "SNMP tables walked on each poll for this device alone, on top of its OID Collection Template's tables. A table with the same key as a template table replaces it on this device.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public snmpTables?: Array<SnmpTableDefinition> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    required: true,
    title: "Auto-Apply Vendor Health Template",
    description:
      "When the device's vendor is fingerprinted from its SNMP sysObjectID and no Health OIDs are configured yet, apply the matching vendor health template automatically on the next poll. Off by default for hand-made devices — the vendor template banner stays the manual path; auto-imported devices enable it so the zero-touch pipeline ends with health metrics, not an empty OID list.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public autoApplyVendorHealthTemplate?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    /*
     * Editable so the dashboard can offer "Poll Now" — setting this to the
     * current time makes the assigned probe pick the device up on its next
     * claim cycle.
     */
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    volatile: true,
    /*
     * The database fills this in, and no caller may supply it (the create
     * access control below is deliberately empty). Without this flag
     * `DatabaseService.checkRequiredFields` rejects every create — from the
     * dashboard form, the CRUD API and the discovery auto-import alike — for a
     * column nobody is allowed to set. Same pairing as `isPollingEnabled`.
     */
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Date,
    title: "Next Poll At",
    description:
      "When the assigned probe should next poll this device. Advanced by the claim cycle; a device created now is due immediately.",
    serverOwned: ServerOwned.Always,
  })
  /*
   * NOT NULL, defaulting to now — and that is a performance decision as much
   * as a modelling one.
   *
   * It used to be nullable, with NULL meaning "poll as soon as possible", so
   * the claim query had to read `(nextPollAt IS NULL OR nextPollAt <= now)`
   * ordered `ASC NULLS FIRST`. A btree is ASC NULLS LAST, so that ordering
   * could not be served by the (probeId, nextPollAt) index no matter what:
   * every claim cycle sequentially scanned the probe's whole slice of the
   * fleet and top-N sorted it — 117ms and 2,702 buffers for one probe with
   * 40,000 devices, measured, once a minute, forever, inside a transaction
   * already holding FOR UPDATE row locks.
   *
   * `now()` says exactly what NULL said — this device is due — in a value the
   * index can order. The same claim is 0.85ms and 86 buffers.
   */
  @Column({
    nullable: false,
    type: ColumnType.Date,
    default: () => {
      return "now()";
    },
  })
  public nextPollAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.ReadNetworkDevice,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    type: TableColumnType.JSON,
    required: false,
    title: "Last Walk Log",
    description:
      "The previous poll's interface counters. Kept so interface rates (bandwidth, utilization, errors/sec) can be computed as counter deltas between polls, and stores nothing else - the rest of the walk response has no reader and this column is rewritten on every poll of every device. Managed by the server.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public lastWalkLog?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    title: "System Description",
    description:
      "System description (sysDescr) enriched from SNMP walks of this device",
    example: "Cisco IOS Software, C2960 Software",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public sysDescr?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "System Name",
    description:
      "System name (sysName) enriched from SNMP walks of this device",
    example: "core-sw-01.example.com",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public sysName?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "System Object ID",
    description:
      "sysObjectID — the vendor's registered OID for this device model, enriched from SNMP walks. Used to fingerprint the vendor and suggest an OID template.",
    example: "1.3.6.1.4.1.9.1.1208",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public sysObjectId?: string = undefined;

  /*
   * The SNMP engine ID the device's own agent answered with when its probe
   * last polled it over SNMPv3 (OneUptime issue #11172), as hex in
   * capitals. An agent sends its traps as that engine, so it tells apart
   * the devices that send SNMPv3 traps from one address - behind a NAT, or
   * blades behind their chassis's address - when they share a credential
   * too (SnmpTrapDeviceSelection). Read from the poll every time, so a
   * replaced device's new ID is taken at its next poll, and never typed:
   * a device that is not polled over SNMPv3 has none. Read on the device's
   * own pages only, never through a relation.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: false,
    title: "SNMPv3 Engine ID",
    description:
      "The SNMP engine ID the device's agent answered with when it was last polled over SNMPv3, as hex. Tells apart devices that send SNMPv3 traps from one address. Set by OneUptime.",
    example: "800000090300C0FFEE0001",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public snmpEngineId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "System Location",
    description:
      "System location (sysLocation) enriched from SNMP walks of this device",
    example: "DC1, Rack 14",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public sysLocation?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "System Contact",
    description:
      "System contact (sysContact) enriched from SNMP walks of this device",
    example: "netops@example.com",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public sysContact?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Vendor",
    description:
      "Hardware vendor, from ENTITY-MIB or derived from sysObjectID. Managed by the probe.",
    example: "Cisco",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public vendor?: string = undefined;

  /*
   * Who made the device, as OneUptime names it everywhere (issue #9363): the
   * maker the Devices list's Vendor / Model column, the device's page and
   * its Inventory item show, worked out by the very function they draw it
   * with (Utils/NetworkDevice/NetworkDeviceStoredManufacturer). That is the
   * vendor above when it names a maker, and otherwise what the device's SNMP
   * identity, its network controller or the Discovered Devices list names -
   * a printer imported from that list is "Sunnovo International" here and
   * has no vendor at all above.
   *
   * Kept, not worked out on each read, because Postgres cannot work it out:
   * part of it is read off the sysDescr and the sysObjectID by OneUptime's own
   * rules. The service writes it again whenever one of the columns it is
   * worked out from changes (NetworkDeviceService.refreshManufacturer), so the
   * lists' Vendor filter and sort - which read this column - find each device
   * under the maker they show for it. Nobody writes it but the server.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    computed: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Manufacturer",
    description:
      "Who made the device, as OneUptime shows it: the vendor saved on the device or read by its SNMP poll, or else the maker its SNMP identity, its network controller or the Discovered Devices list names. Worked out by the server from the device's details and kept up to date as they change; read-only.",
    example: "Cisco",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public manufacturer?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    // Named "Model" in the API, and as a machine's model on screen (MeaningKeys).
    title: "Model (hardware model)",
    description:
      "Hardware model from ENTITY-MIB (entPhysicalModelName). Managed by the probe.",
    example: "WS-C2960X-48TS-L",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public deviceModel?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Serial Number",
    description:
      "Chassis serial number from ENTITY-MIB (entPhysicalSerialNum). Managed by the probe.",
    example: "FOC1932X0K1",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public serialNumber?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Firmware Version",
    description:
      "Firmware revision from ENTITY-MIB (entPhysicalFirmwareRev). Managed by the probe.",
    example: "15.2(2)E7",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public firmwareVersion?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Software Version",
    description:
      "Operating system / software revision from ENTITY-MIB (entPhysicalSoftwareRev). Managed by the probe.",
    example: "15.2(2)E7",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public softwareVersion?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.Date,
    canReadOnRelationQuery: true,
    title: "Last Rebooted At",
    description:
      "Device boot time computed from sysUpTime on each walk. Managed by the probe.",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public lastRebootedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "CDP Neighbors",
    description:
      "CDP neighbors discovered on the last SNMP walk, complementing LLDP for the topology graph. Managed by the probe.",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.JSON,
  })
  public cdpNeighbors?: Array<CdpNeighbor> = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "LLDP Neighbors",
    description:
      "LLDP neighbors discovered on the last SNMP walk, used to build the network topology graph. Managed by the probe.",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.JSON,
  })
  public lldpNeighbors?: Array<LldpNeighbor> = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.JSON,
    title: "SNMP Table Snapshot",
    description:
      "The rows of every SNMP table collected on the last successful walk - tunnels, radios, neighbours and so on - with their values. Managed by the probe.",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.JSON,
  })
  public snmpTableSnapshot?: Array<SnmpTableSnapshot> = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.JSON,
    title: "Transceiver Snapshot",
    description:
      "The transceivers (SFP, SFP+, QSFP and similar optics) in this device's ports: who made each one, its temperature, supply voltage, bias current and transmit and receive power against the device's own warning and alarm thresholds, its health, whether it is still detected, and a month of daily received power averages. Managed by the probe.",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.JSON,
  })
  public transceiverSnapshot?: Array<NetworkDeviceTransceiver> = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.Date,
    canReadOnRelationQuery: true,
    title: "Last Seen At",
    description: "When SNMP data was last received from this device",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public lastSeenAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.Date,
    canReadOnRelationQuery: true,
    title: "Last Polled At",
    description:
      'When the assigned probe last ATTEMPTED an SNMP walk of this device, whether or not the device answered. Paired with lastSeenAt (which only moves on a successful walk) this is what separates "the device did not answer" from "we have not asked recently". Managed by the probe.',
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public lastPolledAt?: Date = undefined;

  /*
   * The receipt time of the poll whose verdict the row holds, which is what
   * keeps an older poll from overwriting a newer one (OneUptime issue #7389).
   * Written with the verdict, in one statement that only writes a poll
   * received after this time (NetworkDeviceService.writePollVerdict) - and
   * with the poll's rate baseline and SNMP table and transceiver snapshots,
   * which ride in the same statement (issue #7393).
   *
   * lastPolledAt cannot do this job. It is stamped when OneUptime processed
   * the poll, because the stale-poll check, the topology and the stale pill
   * all read it to tell whether polls are still coming through, and a queue
   * backlog does not stop them.
   *
   * Read-only for everyone: only the poll pipeline writes it.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.Date,
    title: "Last Poll Received At",
    description:
      "When OneUptime received the poll whose result this device shows (isReachable, isSnmpReachable, the interface counts, the SNMP table and transceiver snapshots). A poll received earlier never overwrites that result: a retried poll, or one that waited longer in the queue than the poll after it. Managed by OneUptime.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public lastPollReceivedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "Is Reachable",
    description:
      "Whether the most recent SNMP walk reached this device. NULL means it has never been polled. This — not the age of lastSeenAt — is what the device list, the topology graph and the site rollup read, so a device whose last poll succeeded is never shown as down just because the probe is behind schedule. Managed by the probe.",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.Boolean,
  })
  public isReachable?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "Is SNMP Reachable",
    description:
      "Whether the most recent SNMP walk of this device succeeded. Separate from isReachable, which is the ping verdict: a device that answers ping but not SNMP is Up with a failing SNMP walk, which almost always means wrong credentials or SNMP disabled on the device. NULL means no walk was attempted — the device has no usable SNMP credentials (it is pinged only) or has never been polled. Managed by the probe.",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.Boolean,
  })
  public isSnmpReachable?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.Date,
    canReadOnRelationQuery: true,
    title: "Last SNMP Seen At",
    description:
      "When the last SUCCESSFUL SNMP walk of this device completed — the moment its interfaces, inventory and health OIDs were last refreshed. Only moves on a successful walk, so it stays honest while lastSeenAt keeps moving on ping alone. Managed by the probe.",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public lastSnmpSeenAt?: Date = undefined;

  /*
   * When someone last asked for the device to be read again now - Refresh on
   * its Inventory card, or on its Inventory item's Asset Details. Written by
   * the refresh route alone (NetworkDeviceRefreshAPI), as root: no API write
   * may set it. The device's probe reads it within a minute, and its
   * Inventory item is copied again as soon as that poll lands; a network
   * controller connection that describes the device writes its reading again
   * on its next read (NetworkControllerInventory). Kept, not cleared: each
   * reader compares it with its own last reading.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Refresh Requested At",
    description:
      "When someone last asked for this device to be read again now (Refresh). Its probe reads it within a minute. Managed by the server.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public refreshRequestedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Interfaces Total",
    description: "Cached total count of interfaces on this device",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
    default: 0,
  })
  public interfacesTotal?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Interfaces Up",
    description: "Cached count of operationally up interfaces on this device",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
    default: 0,
  })
  public interfacesUp?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    type: TableColumnType.Number,
    title: "Interfaces Down",
    description: "Cached count of operationally down interfaces on this device",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
    default: 0,
  })
  public interfacesDown?: number = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created by User",
    description:
      "Relation to User who created this object (if this object was created by a User)",
  })
  @ManyToOne(
    () => {
      return User;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "createdByUserId" })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public createdByUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    title: "Is Archived",
    description:
      "Is this network device archived? Archived network devices are hidden from lists but keep collecting telemetry.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isArchived?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Archived At",
    description: "When was this network device archived?",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public archivedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [],
  })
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
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "archivedByUserId" })
  public archivedByUser?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [],
  })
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

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkDevice,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkDevice,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkDevice,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: Label,
    title: "Labels",
    description: "Labels to group and filter by.",
    serverOwned: ServerOwned.Shared,
  })
  @ManyToMany(
    () => {
      return Label;
    },
    { eager: false },
  )
  @JoinTable({
    name: "NetworkDeviceLabel",
    inverseJoinColumn: {
      name: "labelId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "networkDeviceId",
      referencedColumnName: "_id",
    },
  })
  public labels?: Array<Label> = undefined;
}
