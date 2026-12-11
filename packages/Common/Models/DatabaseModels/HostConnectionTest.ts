import Host from "./Host";
import HostCredentialProfile from "./HostCredentialProfile";
import Probe from "./Probe";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import HostCollectionErrorCode from "../../Types/HostCollection/HostCollectionErrorCode";
import HostCollectionProtocol from "../../Types/HostCollection/HostCollectionProtocol";
import HostConnectionTestStatus from "../../Types/HostCollection/HostConnectionTestStatus";
import HostCredentialAuthMethod from "../../Types/HostCollection/HostCredentialAuthMethod";
import {
  HostCollectionSummary,
  HostPresentedIdentity,
} from "../../Types/HostCollection/HostProbeCollection";
import IconProp from "../../Types/Icon/IconProp";
import SnmpAuthProtocol from "../../Types/Monitor/SnmpMonitor/SnmpAuthProtocol";
import SnmpPrivProtocol from "../../Types/Monitor/SnmpMonitor/SnmpPrivProtocol";
import SnmpSecurityLevel from "../../Types/Monitor/SnmpMonitor/SnmpSecurityLevel";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import { Column, Entity, Index, JoinColumn, ManyToOne } from "typeorm";

/*
 * On-demand "Test connection" request for agentless host monitoring.
 *
 * A test is short-lived (pruned after 1 day). Inline test-only secrets are
 * encrypted at rest, never returned by read APIs, and wiped from the row the
 * moment the assigned probe claims the test.
 */

const TESTERS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.CreateHost,
  Permission.EditHost,
];

/*
 * The testers who may read the project's credential profiles: they read a
 * test's saved profile through the test, as a host's profile is read
 * through the host (Host.hostCredentialProfile). Create Host and Edit Host
 * read no profile, and name none (RelationListPermission's credential
 * settings): they test with credentials typed into the form.
 */
const PROFILE_READING_TESTERS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
];

@TenantColumn("projectId")
@TableAccessControl({
  create: TESTERS,
  read: TESTERS,
  delete: TESTERS,
  update: [],
})
@CrudApiEndpoint(new Route("/host-connection-test"))
@Entity({
  name: "HostConnectionTest",
})
@TableMetadata({
  tableName: "HostConnectionTest",
  singularName: "Host Connection Test",
  pluralName: "Host Connection Tests",
  icon: IconProp.Server,
  tableDescription:
    "Tests of an agentless host's address, identity fingerprint, and credentials, run by the assigned probe before saving.",
})
@Index(["probeId", "status"])
export default class HostConnectionTest extends BaseModel {
  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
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
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @Index()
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
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "probeId",
    type: TableColumnType.Entity,
    modelType: Probe,
    title: "Probe",
    description: "The OneUptime probe that runs this connection test.",
  })
  @ManyToOne(
    () => {
      return Probe;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "probeId" })
  public probe?: Probe = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    title: "Probe ID",
    description: "ID of the OneUptime probe that runs this connection test.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public probeId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "hostId",
    type: TableColumnType.Entity,
    modelType: Host,
    title: "Host",
    description:
      "Optional existing host whose saved settings are being tested.",
  })
  @ManyToOne(
    () => {
      return Host;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "hostId" })
  public host?: Host = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Host ID",
    description:
      "ID of an existing host whose settings are being tested (optional).",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public hostId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: PROFILE_READING_TESTERS,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "hostCredentialProfileId",
    type: TableColumnType.Entity,
    modelType: HostCredentialProfile,
    title: "Host Credential Profile",
    description: "Optional saved credential profile to test against this host.",
  })
  @ManyToOne(
    () => {
      return HostCredentialProfile;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "hostCredentialProfileId" })
  public hostCredentialProfile?: HostCredentialProfile = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Host Credential Profile ID",
    description: "ID of the saved credential profile to use for this test.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public hostCredentialProfileId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(HostCollectionProtocol),
    title: "Protocol",
    description: "Agentless protocol to test: SSH, WinRM, SNMP, or Redfish.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: false,
  })
  public protocol?: HostCollectionProtocol = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(HostCredentialAuthMethod),
    title: "Authentication Method",
    description:
      "Authentication method for inline test credentials (derived from profile when hostCredentialProfileId is given).",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public authMethod?: HostCredentialAuthMethod = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.LongText,
    title: "Address",
    description: "Hostname or IP address the probe connects to.",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: false,
  })
  public address?: string = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Port",
    description:
      "TCP/UDP port the probe connects to. Defaults to the protocol default.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public port?: number = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Boolean,
    title: "Use TLS",
    description: "Whether to use TLS/HTTPS (WinRM HTTPS or Redfish).",
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
  })
  public useTls?: boolean = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Trusted Identity Fingerprint",
    description:
      "Optional SHA-256 SSH host key or TLS certificate fingerprint trusted for this test.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public trustedIdentityFingerprint?: string = undefined;

  // --- Optional inline test credentials (write-only, wiped on claim) ------

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Username",
    description: "Inline username for testing before saving a profile.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public username?: string = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "WinRM Domain",
    description: "Optional Active Directory domain for inline WinRM testing.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public winRmDomain?: string = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Password",
    description:
      "Inline password for testing. Write-only, encrypted, and wiped when the probe claims this test.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public password?: string = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "SSH Private Key",
    description:
      "Inline SSH private key for testing. Write-only, encrypted, and wiped when the probe claims this test.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public sshPrivateKey?: string = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "SSH Passphrase",
    description:
      "Inline SSH key passphrase for testing. Write-only, encrypted, and wiped when the probe claims this test.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public sshPassphrase?: string = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "SNMP Community String",
    description:
      "Inline SNMPv2c community string for testing. Write-only, encrypted, and wiped on claim.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public snmpCommunity?: string = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SnmpSecurityLevel),
    title: "SNMPv3 Security Level",
    description: "Inline SNMPv3 security level for testing.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public snmpV3SecurityLevel?: SnmpSecurityLevel = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SnmpAuthProtocol),
    title: "SNMPv3 Authentication Protocol",
    description: "Inline SNMPv3 authentication protocol for testing.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public snmpV3AuthProtocol?: SnmpAuthProtocol = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "SNMPv3 Authentication Key",
    description:
      "Inline SNMPv3 auth key for testing. Write-only, encrypted, and wiped on claim.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public snmpV3AuthKey?: string = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SnmpPrivProtocol),
    title: "SNMPv3 Privacy Protocol",
    description: "Inline SNMPv3 privacy protocol for testing.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public snmpV3PrivProtocol?: SnmpPrivProtocol = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "SNMPv3 Privacy Key",
    description:
      "Inline SNMPv3 privacy key for testing. Write-only, encrypted, and wiped on claim.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public snmpV3PrivKey?: string = undefined;

  // --- Result (written by server & probe only) ----------------------------

  @ColumnAccessControl({
    create: [],
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(HostConnectionTestStatus),
    title: "Status",
    description: "Where this connection test stands.",
    defaultValue: HostConnectionTestStatus.Pending,
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: false,
    default: HostConnectionTestStatus.Pending,
  })
  public status?: HostConnectionTestStatus = undefined;

  @ColumnAccessControl({
    create: [],
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(HostCollectionErrorCode),
    title: "Error Code",
    description: "Why the connection test failed, as a structured error code.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public errorCode?: HostCollectionErrorCode = undefined;

  @ColumnAccessControl({
    create: [],
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Error Message",
    description: "Human-readable explanation when the connection test failed.",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
  })
  public errorMessage?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Presented Identity",
    description:
      "The SSH host key or TLS certificate presented by the host when untrusted or changed, so the operator can verify its fingerprint and trust it.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public presentedIdentity?: HostPresentedIdentity = undefined;

  @ColumnAccessControl({
    create: [],
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Summary",
    description:
      "What the probe observed on the host when the connection test succeeded (OS, CPU, memory, filesystems, hardware info).",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public summary?: HostCollectionSummary = undefined;

  @ColumnAccessControl({
    create: [],
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Started At",
    description: "When the probe claimed this test.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public startedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Completed At",
    description: "When the probe reported the test result.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public completedAt?: Date = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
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
      createForeignKeyConstraints: false,
    },
  )
  @JoinColumn({ name: "createdByUserId" })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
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
}
