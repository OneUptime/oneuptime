import UniqueNameWhenRequired from "../../Types/Database/UniqueNameWhenRequired";
import UNSYNCHRONIZED_INDEX from "../../Types/Database/UnsynchronizedIndex";
import File from "./File";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import AccessControlColumn from "../../Types/Database/AccessControlColumn";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import RelationReaders from "../../Types/Database/RelationReaders";
import SlugifyColumn from "../../Types/Database/SlugifyColumn";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import ServerOwned from "../../Types/Database/ServerOwned";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import { PacketCaptureCapability } from "../../Types/PacketCapture/PacketCaptureCapability";
import { SnmpTrapReceiverReport } from "../../Types/Probe/SnmpTrapReceiver";
import Permission from "../../Types/Permission";
import Version from "../../Types/Version";
import {
  Column,
  Entity,
  Index,
  JoinColumn,
  JoinTable,
  ManyToMany,
  ManyToOne,
} from "typeorm";
import Label from "./Label";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import EnableWorkflow from "../../Types/Database/EnableWorkflow";

/*
 * Who reads a project's probes: the project's members who see its monitors or
 * its settings, and Read Project Probe. They read all of a probe but its key
 * (its owners' and admins') and who created it (its owners'). A project's
 * share of a global probe's SNMP trap receiver report is read by them too
 * (GlobalProbeSnmpTrapReport), as a project probe's own report is.
 */
export const PROBE_READERS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.Viewer,
  Permission.MonitorAdmin,
  Permission.MonitorMember,
  Permission.MonitorViewer,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.SettingsViewer,
  Permission.ReadProjectProbe,
];

/*
 * Who picks a probe, or reads a page that names one: the probe readers, and
 * whoever may create, edit or read monitors (the operational resource
 * wildcards included), a monitor's probes, network devices, their discovery
 * scans, network sites or vCenters (the probe that collects one). They read
 * what tells a project's probes apart in a
 * picker - its name, description, icon, status and whether new monitors start
 * with it - and never its key, its version, its labels or what it reports
 * about the host it runs on.
 */
const PROBE_PICKER_READERS: Array<Permission> = [
  ...PROBE_READERS,
  Permission.CreateProjectMonitor,
  Permission.EditProjectMonitor,
  Permission.ReadProjectMonitor,
  Permission.CreateAllOperationalResources,
  Permission.EditAllOperationalResources,
  Permission.ReadAllOperationalResources,
  Permission.CreateMonitorProbe,
  Permission.EditMonitorProbe,
  Permission.ReadMonitorProbe,
  Permission.CreateNetworkDevice,
  Permission.EditNetworkDevice,
  Permission.ReadNetworkDevice,
  Permission.CreateNetworkDeviceDiscoveryScan,
  Permission.EditNetworkDeviceDiscoveryScan,
  Permission.ReadNetworkDeviceDiscoveryScan,
  Permission.CreateNetworkSite,
  Permission.EditNetworkSite,
  Permission.ReadNetworkSite,
  Permission.CreateVMwareVCenter,
  Permission.EditVMwareVCenter,
  Permission.ReadVMwareVCenter,
];

export enum ProbeConnectionStatus {
  Connected = "connected",
  Disconnected = "disconnected",
}

@EnableDocumentation()
@EnableWorkflow({
  read: true,
})
@TableBillingAccessControl({
  create: PlanType.Growth,
  read: PlanType.Free,
  update: PlanType.Growth,
  delete: PlanType.Free,
})
@TenantColumn("projectId")
@CrudApiEndpoint(new Route("/probe"))
@AccessControlColumn("labels")
@SlugifyColumn("name", "slug")
/*
 * Serves the lookup of a name the project requires to be one of its kind
 * (RequiredUniqueNames, #10761): the project and the name as it reads, an
 * expression index built by migration 1809187640010-AddUniqueNameIndexes
 * that @Index() cannot express. Declared here only so the schema builder
 * leaves it alone (UNSYNCHRONIZED_INDEX).
 */
@Index(
  "IDX_PROBE_PROJECT_NAME_KEY",
  ["projectId", "name"],
  UNSYNCHRONIZED_INDEX,
)
@Entity({
  name: "Probe",
})
@TableMetadata({
  tableName: "Probe",
  singularName: "Probe",
  pluralName: "Probes",
  icon: IconProp.Settings,
  tableDescription:
    "Manages custom probes. Deploy probes anywhere in the world and connect it to your project.",
})
@TableAccessControl({
  create: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.SettingsAdmin,
    Permission.SettingsMember,
    Permission.CreateProjectProbe,
  ],
  /*
   * Whoever may pick a probe reads the table, and of a probe what a picker
   * shows (PROBE_PICKER_READERS); the rest of a probe is its readers'
   * (PROBE_READERS), and its key its owners' and admins'.
   */
  read: PROBE_PICKER_READERS,
  delete: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.SettingsAdmin,
    Permission.SettingsMember,
    Permission.DeleteProjectProbe,
  ],
  update: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.SettingsAdmin,
    Permission.SettingsMember,
    Permission.EditProjectProbe,
  ],
})
export default class Probe extends BaseModel {
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectProbe,
    ],
    read: [Permission.ProjectOwner, Permission.ProjectAdmin],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditProjectProbe,
    ],
  })
  @TableColumn({
    secret: true,
    encrypted: true,
    presentedKey: true,
    required: false,
    unique: true,
    type: TableColumnType.ShortText,
    description:
      "The secret the probe connects with, its PROBE_KEY. Leave it out and OneUptime generates one.",
  })
  @Column({
    type: ColumnType.ShortText,
    nullable: false,
    unique: true,
  })
  public key?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectProbe,
    ],
    read: PROBE_PICKER_READERS,
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditProjectProbe,
    ],
  })
  @UniqueNameWhenRequired()
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    example: "US East Coast Probe",
    description: "Any friendly name of this object",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public name?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectProbe,
    ],
    read: PROBE_PICKER_READERS,
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditProjectProbe,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    example: "Monitors services from the US East Coast region",
    description: "Friendly description that will help you remember",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public description?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: PROBE_PICKER_READERS,
    update: [],
  })
  @TableColumn({
    required: true,
    unique: true,
    type: TableColumnType.Slug,
    computed: true,
    title: "Slug",
    description: "Friendly globally unique name for your object",
    example: "us-east-coast-probe",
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
      Permission.CreateProjectProbe,
    ],
    read: PROBE_READERS,
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditProjectProbe,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Version,
    description: "A version label for the probe. Leave it out and it is 1.0.0.",
  })
  @Column({
    nullable: false,
    type: ColumnType.Version,
    length: ColumnLength.Version,
    transformer: Version.getDatabaseTransformer(),
  })
  public probeVersion?: Version = undefined;

  /*
   * The release the probe says it runs (OneUptime issue #9759): what its
   * requests last said, kept with its liveness stamp - the release, or the
   * text a build that is no release sends, or nothing for a probe older
   * than FIRST_PROBE_VERSION_WITH_TOTP_CODES, which says none
   * (Types/Probe/ProbeReportedVersion). probeVersion above is a label
   * someone may type, and no probe ever set it. Written by OneUptime alone,
   * and read by the probe's readers, as probeVersion is.
   */
  @ColumnAccessControl({
    create: [],
    read: PROBE_READERS,
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: false,
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Reported Version",
    description:
      "The OneUptime release this probe last said it runs. Set by OneUptime from the probe's own requests. Empty until the probe connects, and for a probe older than 17.1.0, which does not say.",
    example: "17.1.0",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public reportedVersion?: string = undefined;

  /*
   * The major release of OneUptime this probe's owners were last told it is
   * behind (OneUptime issue #9977; Types/Probe/ProbeMajorReleaseNotice): 18
   * when they were told a probe on 17.x is behind OneUptime 18. Once a day
   * Workers' Probe:NotifyMajorReleaseBehind tells them of a major release
   * they were not told of yet, and keeps it here, so a probe that stays
   * behind is not told of again; it forgets it once the probe runs
   * OneUptime's major release again, so one that falls behind later is told
   * again. Written by OneUptime alone, and read by the probe's readers.
   */
  @ColumnAccessControl({
    create: [],
    read: PROBE_READERS,
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: false,
    required: false,
    computed: true,
    type: TableColumnType.Number,
    canReadOnRelationQuery: false,
    title: "Major Version Behind Notified For",
    description:
      "The major release of OneUptime this probe's owners were last told the probe is behind. Set by OneUptime once a day; empty while the probe runs OneUptime's major release.",
    example: 18,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public majorVersionBehindNotifiedFor?: number = undefined;

  /*
   * The address the probe's requests reach OneUptime from (#10338): what
   * the server sees when the probe checks in, kept with its liveness stamp.
   * A probe's checks leave from it, so the blocklist never blocks it: a
   * block of the probe's own address would fail every monitor it checks.
   * Written by OneUptime alone, and read by the probe's readers only: no
   * page that names a probe - an alert's, a monitor's, a device's - reads
   * where it checks in from.
   */
  @ColumnAccessControl({
    create: [],
    read: PROBE_READERS,
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: false,
    required: false,
    computed: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: false,
    title: "Egress IP Address",
    description:
      "The IP address this probe last checked in from, as OneUptime saw it. Set by OneUptime from the probe's own requests; the blocklist never blocks it.",
    example: "203.0.113.7",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public egressIpAddress?: string = undefined;

  /*
   * The addresses on the probe's own network interfaces, as it last listed
   * them when it checked in (#10429; Types/Probe/ProbeInterfaceAddresses):
   * comma-separated, each written the one way blocks are. The flows the
   * project's routers export show the probe's polls, discovery sweeps and
   * port checks coming from these - a LAN address, not the NAT's the probe
   * checks in from - so Security Events knows that traffic for the probe's
   * own work (TelemetryScan/ProbeOwnTraffic), and the blocklist never blocks
   * them. What the probe says of itself: kept for the project's own probes
   * only, written by OneUptime alone, and read by the probe's readers only,
   * as the address it checks in from is.
   */
  @ColumnAccessControl({
    create: [],
    read: PROBE_READERS,
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: false,
    required: false,
    computed: true,
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: false,
    title: "Interface IP Addresses",
    description:
      "The IP addresses on this probe's own network interfaces, as the probe last listed them when it checked in, separated by commas. Set by OneUptime from the probe's own requests; Security Events knows the probe's own polls and checks by them, and the blocklist never blocks them.",
    example: "10.0.0.5, 2001:db8::5",
  })
  @Column({
    nullable: true,
    type: ColumnType.VeryLongText,
  })
  public interfaceIpAddresses?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectProbe,
    ],
    read: PROBE_PICKER_READERS,
    update: [],
  })
  @TableColumn({
    volatile: true,
    isDefaultValueColumn: false,
    required: false,
    type: TableColumnType.Date,
    canReadOnRelationQuery: true,
    description: "When the probe last checked in. Set by OneUptime.",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public lastAlive?: Date = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectProbe,
    ],
    read: PROBE_PICKER_READERS,
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditProjectProbe,
    ],
  })
  @TableColumn({
    manyToOneRelationColumn: "iconFileId",
    type: TableColumnType.Entity,
    modelType: File,
    title: "Icon",
    description: "Probe Icon",
  })
  @ManyToOne(
    () => {
      return File;
    },
    {
      eager: false,
      nullable: true,
      /*
       * Deleting the icon's file keeps the probe, without its
       * icon (issue #9069).
       */
      onDelete: "SET NULL",
      orphanedRowAction: "delete",
    },
  )
  @JoinColumn({ name: "iconFileId" })
  public iconFile?: File = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectProbe,
    ],
    read: PROBE_PICKER_READERS,
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditProjectProbe,
    ],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Icon",
    description: "Probe Page Icon File ID",
    canReadOnRelationQuery: true,
    example: "c3d4e5f6-a7b8-9012-cdef-123456789012",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public iconFileId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectProbe,
    ],
    read: PROBE_PICKER_READERS,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Entity,
    required: false,
    modelType: Project,
  })
  @ManyToOne(
    () => {
      return Project;
    },
    {
      cascade: false,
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
      Permission.CreateProjectProbe,
    ],
    read: PROBE_PICKER_READERS,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e",
    description:
      "ID of the project the probe belongs to. A global probe belongs to none.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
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
      Permission.CreateProjectProbe,
    ],
    read: [Permission.ProjectOwner],
    update: [],
  })
  @TableColumn({ type: TableColumnType.Entity, modelType: User })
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
      Permission.CreateProjectProbe,
    ],
    read: [Permission.ProjectOwner],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
    example: "e5f6a7b8-c9d0-1234-ef12-345678901234",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public createdByUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    unique: false,
    default: false,
  })
  public isGlobalProbe?: boolean = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectProbe,
    ],
    read: PROBE_PICKER_READERS,
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditProjectProbe,
    ],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    title: "Auto Enable Probe",
    description: "Auto Enable Probe on New Monitors",
    type: TableColumnType.Boolean,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    unique: false,
    default: false,
  })
  public shouldAutoEnableProbeOnNewMonitors?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: PROBE_PICKER_READERS,
    update: [],
  })
  @TableColumn({
    volatile: true,
    isDefaultValueColumn: false,
    required: false,
    title: "Connection Status",
    description: "Connection Status of the Probe",
    type: TableColumnType.ShortText,
    allowedValues: Object.values(ProbeConnectionStatus),
    canReadOnRelationQuery: true,
  })
  @Column({
    type: ColumnType.ShortText,
    nullable: true,
    unique: false,
  })
  public connectionStatus?: ProbeConnectionStatus = undefined;

  /*
   * Whether the probe is behind - its monitors checked later than their
   * interval (OneUptime issue #9488): the first and the latest of the
   * once-a-minute readings that found one of its monitors waiting more than
   * a minute past its check time. Types/Probe/ProbeBehind says when that
   * makes the probe behind; Workers' Probe:UpdateBehind keeps them, and
   * clears them once the probe is on time again or not connected. Read as
   * its status is read, never written by a request.
   */
  @ColumnAccessControl({
    create: [],
    read: PROBE_PICKER_READERS,
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: false,
    required: false,
    type: TableColumnType.Date,
    title: "Checks Late Since",
    description:
      "When this probe's monitors started waiting more than a minute past their check time. Set by OneUptime; empty while they are checked on time.",
    canReadOnRelationQuery: true,
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public checksLateSince?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: PROBE_PICKER_READERS,
    update: [],
  })
  @TableColumn({
    volatile: true,
    isDefaultValueColumn: false,
    required: false,
    type: TableColumnType.Date,
    title: "Checks Last Late At",
    description:
      "When OneUptime last found one of this probe's monitors waiting more than a minute past its check time. Set by OneUptime.",
    canReadOnRelationQuery: true,
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public checksLastLateAt?: Date = undefined;

  /*
   * How far behind the probe is: when its longest-waiting monitor check was
   * due, at the latest reading that found one late - so a list can say
   * "Behind by 15 minutes", not only since when (checksLastLateAt minus
   * this, Types/Probe/ProbeBehind). Kept and cleared with the two above.
   */
  @ColumnAccessControl({
    create: [],
    read: PROBE_PICKER_READERS,
    update: [],
  })
  @TableColumn({
    volatile: true,
    isDefaultValueColumn: false,
    required: false,
    type: TableColumnType.Date,
    title: "Checks Last Late Due At",
    description:
      "When the longest-waiting of this probe's monitor checks was due, at the latest reading that found one waiting more than a minute past its check time: how far behind the probe is. Set by OneUptime.",
    canReadOnRelationQuery: true,
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public checksLastLateDueAt?: Date = undefined;

  /*
   * The same for the network devices the probe polls (OneUptime issue
   * #9499): the first and the latest of the once-a-minute readings that
   * found one of its devices waiting more than a minute past its poll
   * time. Kept apart from the monitors' so its page can say which falls
   * behind, and what lets it catch up. Read and kept as the two above are.
   */
  @ColumnAccessControl({
    create: [],
    read: PROBE_PICKER_READERS,
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: false,
    required: false,
    type: TableColumnType.Date,
    title: "Device Polls Late Since",
    description:
      "When the network devices this probe polls started waiting more than a minute past their poll time. Set by OneUptime; empty while they are polled on time.",
    canReadOnRelationQuery: true,
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public devicePollsLateSince?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: PROBE_PICKER_READERS,
    update: [],
  })
  @TableColumn({
    volatile: true,
    isDefaultValueColumn: false,
    required: false,
    type: TableColumnType.Date,
    title: "Device Polls Last Late At",
    description:
      "When OneUptime last found one of the network devices this probe polls waiting more than a minute past its poll time. Set by OneUptime.",
    canReadOnRelationQuery: true,
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public devicePollsLastLateAt?: Date = undefined;

  // How far behind its device polls are, as checksLastLateDueAt is.
  @ColumnAccessControl({
    create: [],
    read: PROBE_PICKER_READERS,
    update: [],
  })
  @TableColumn({
    volatile: true,
    isDefaultValueColumn: false,
    required: false,
    type: TableColumnType.Date,
    title: "Device Polls Last Late Due At",
    description:
      "When the longest-waiting of the network device polls this probe does was due, at the latest reading that found one waiting more than a minute past its poll time: how far behind the probe is. Set by OneUptime.",
    canReadOnRelationQuery: true,
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public devicePollsLastLateDueAt?: Date = undefined;

  /*
   * What the probe last said about packet capture: whether whoever runs it
   * turned captures on (PROBE_PACKET_CAPTURE_ENABLED), whether tcpdump is
   * installed, the interfaces it can capture on and the limits its operator
   * set (Types/PacketCapture/PacketCaptureCapability). Written by the probe's
   * report, never by a request; empty for a probe older than packet capture.
   * Only project probes keep one: a global probe never captures.
   */
  @ColumnAccessControl({
    create: [],
    read: PROBE_READERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Packet Capture",
    description:
      "What the probe last reported about packet capture: whether it is turned on (PROBE_PACKET_CAPTURE_ENABLED on the probe), whether tcpdump is installed, the network interfaces it can capture on, and the limits its operator set. Managed by the probe.",
    /*
     * A network device's Traffic page reads its probe's report through the
     * device (NetworkDevice.probe), held to the read list above.
     */
    canReadOnRelationQuery: true,
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public packetCaptureCapability?: PacketCaptureCapability = undefined;

  /*
   * What the probe last said about its SNMP trap receiver (#11005;
   * Types/Probe/SnmpTrapReceiver): whether it is on and on which port, its
   * SNMPv3 engine ID - which a device sending informs needs - how many
   * SNMPv3 users it accepts, and the SNMPv3 traps it refused, counted by
   * source address, reason and user name, each with the devices OneUptime
   * found it came from (#11406). Written by the probe's report, never by a
   * request; empty for a probe older than SNMPv3 traps. Only project probes
   * keep their refusals: a global probe's would be other projects'
   * addresses, user names and devices.
   */
  @ColumnAccessControl({
    create: [],
    read: PROBE_READERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "SNMP Trap Receiver",
    description:
      "What the probe last reported about its SNMP trap receiver: whether it is on and its UDP port, its SNMPv3 engine ID, how many SNMPv3 users it accepts traps from, and the SNMPv3 traps it refused in the last day, by source address, reason and user name, each with the devices it came from. Managed by the probe.",
    /*
     * A network device's Overview reads its probe's report through the
     * device (NetworkDevice.probe), to say when the device's own SNMPv3
     * traps are refused. Every relation holds it to the read list above
     * (#11234): who reads an alert, an incident, a data store or a monitor
     * test reads which probe it came from, not the addresses and user names
     * that probe refused.
     */
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public snmpTrapReceiver?: SnmpTrapReceiverReport = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateProjectProbe,
    ],
    read: PROBE_READERS,
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditProjectProbe,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: Label,
    title: "Labels",
    description: "Labels to group and filter by.",
  })
  @ManyToMany(
    () => {
      return Label;
    },
    { eager: false },
  )
  @JoinTable({
    name: "ProbeLabel",
    inverseJoinColumn: {
      name: "labelId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "probeId",
      referencedColumnName: "_id",
    },
  })
  public labels?: Array<Label> = undefined;
}
