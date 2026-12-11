import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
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
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import UniqueColumnBy from "../../Types/Database/UniqueColumnBy";
import HostCollectionProtocol from "../../Types/HostCollection/HostCollectionProtocol";
import HostCredentialAuthMethod from "../../Types/HostCollection/HostCredentialAuthMethod";
import IconProp from "../../Types/Icon/IconProp";
import SnmpAuthProtocol from "../../Types/Monitor/SnmpMonitor/SnmpAuthProtocol";
import SnmpPrivProtocol from "../../Types/Monitor/SnmpMonitor/SnmpPrivProtocol";
import SnmpSecurityLevel from "../../Types/Monitor/SnmpMonitor/SnmpSecurityLevel";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import { Column, Entity, Index, JoinColumn, ManyToOne } from "typeorm";

/*
 * Reusable credentials for agentless (probe-based) host monitoring, scoped to
 * a project. Supports SSH (Linux/BSD), WinRM/WMI (Windows), SNMP, and Redfish
 * (bare-metal BMC).
 *
 * All secrets (password, sshPrivateKey, sshPassphrase, snmpCommunity,
 * snmpV3AuthKey, snmpV3PrivKey) are encrypted at rest (`encrypted: true`) and
 * write-only (`read: []`): no dashboard user or API caller can read them back.
 * Only OneUptime's server decrypts them in memory when dispatching work to an
 * authenticated custom probe over HTTPS.
 */

const PROFILE_READERS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.Viewer,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.SettingsViewer,
  Permission.ReadHost,
];

const PROFILE_CREATORS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.CreateHost,
];

const PROFILE_EDITORS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.EditHost,
];

const PROFILE_DELETERS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.DeleteHost,
];

export const HOST_CREDENTIAL_PROFILE_BOOKKEEPING_COLUMNS: Array<string> = [
  "isPasswordSet",
  "isSshPrivateKeySet",
  "isSshPassphraseSet",
  "isSnmpCommunitySet",
  "isSnmpV3AuthKeySet",
  "isSnmpV3PrivKeySet",
  "credentialsUpdatedAt",
];

@EnableAuditLog({
  create: true,
  update: true,
  delete: true,
  ignoreColumns: HOST_CREDENTIAL_PROFILE_BOOKKEEPING_COLUMNS,
})
@EnableDocumentation()
@TenantColumn("projectId")
@TableAccessControl({
  create: PROFILE_CREATORS,
  read: PROFILE_READERS,
  delete: PROFILE_DELETERS,
  update: PROFILE_EDITORS,
})
@CrudApiEndpoint(new Route("/host-credential-profile"))
@TableMetadata({
  tableName: "HostCredentialProfile",
  singularName: "Host Credential Profile",
  pluralName: "Host Credential Profiles",
  icon: IconProp.Key,
  tableDescription:
    "Reusable encrypted credentials for agentless (probe-based) host monitoring over SSH, WinRM, SNMP, or Redfish.",
})
@Entity({
  name: "HostCredentialProfile",
})
export default class HostCredentialProfile extends BaseModel {
  @ColumnAccessControl({
    create: PROFILE_CREATORS,
    read: PROFILE_READERS,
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
    create: PROFILE_CREATORS,
    read: PROFILE_READERS,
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
    create: PROFILE_CREATORS,
    read: PROFILE_READERS,
    update: PROFILE_EDITORS,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Name",
    description:
      "Unique name of this credential profile within the project, shown when attaching credentials to a host.",
    example: "Production Linux SSH (read-only)",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  @UniqueColumnBy("projectId")
  public name?: string = undefined;

  @ColumnAccessControl({
    create: PROFILE_CREATORS,
    read: PROFILE_READERS,
    update: PROFILE_EDITORS,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    title: "Description",
    description: "Friendly description for this credential profile.",
    example: "Dedicated unprivileged oneuptime user for Linux fleet",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public description?: string = undefined;

  @ColumnAccessControl({
    create: PROFILE_CREATORS,
    read: PROFILE_READERS,
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(HostCollectionProtocol),
    canReadOnRelationQuery: true,
    title: "Protocol",
    description:
      "Agentless host monitoring protocol this profile is for: SSH, WinRM, SNMP, or Redfish.",
    example: HostCollectionProtocol.SSH,
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: false,
  })
  public protocol?: HostCollectionProtocol = undefined;

  @ColumnAccessControl({
    create: PROFILE_CREATORS,
    read: PROFILE_READERS,
    update: PROFILE_EDITORS,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(HostCredentialAuthMethod),
    canReadOnRelationQuery: true,
    title: "Authentication Method",
    description:
      "How the probe authenticates to the host (SshKey, SshPassword, WinRmNtlm, WinRmBasic, SnmpV2c, SnmpV3, RedfishBasic).",
    example: HostCredentialAuthMethod.SshKey,
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: false,
  })
  public authMethod?: HostCredentialAuthMethod = undefined;

  @ColumnAccessControl({
    create: PROFILE_CREATORS,
    read: PROFILE_READERS,
    update: PROFILE_EDITORS,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Username",
    description:
      "Account name for SSH, WinRM, SNMPv3, or Redfish authentication.",
    example: "oneuptime",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public username?: string = undefined;

  @ColumnAccessControl({
    create: PROFILE_CREATORS,
    read: PROFILE_READERS,
    update: PROFILE_EDITORS,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "WinRM Domain",
    description:
      "Optional Active Directory domain for WinRM NTLM authentication (leave empty for local or UPN accounts).",
    example: "CORP",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public winRmDomain?: string = undefined;

  // --- Write-only encrypted secrets ---------------------------------------

  @ColumnAccessControl({
    create: PROFILE_CREATORS,
    read: [],
    update: PROFILE_EDITORS,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Password",
    description:
      "Password for SSH password, WinRM, or Redfish authentication. Write-only: encrypted at rest and never returned by the API.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public password?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: PROFILE_READERS,
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "Password Saved",
    description:
      "Whether a password is saved in this profile. Set by the server.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isPasswordSet?: boolean = undefined;

  @ColumnAccessControl({
    create: PROFILE_CREATORS,
    read: [],
    update: PROFILE_EDITORS,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "SSH Private Key",
    description:
      "PEM or OpenSSH private key for SSH authentication. Write-only: encrypted at rest and never returned by the API.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public sshPrivateKey?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: PROFILE_READERS,
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "SSH Private Key Saved",
    description:
      "Whether an SSH private key is saved in this profile. Set by the server.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isSshPrivateKeySet?: boolean = undefined;

  @ColumnAccessControl({
    create: PROFILE_CREATORS,
    read: [],
    update: PROFILE_EDITORS,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "SSH Private Key Passphrase",
    description:
      "Optional passphrase decrypting the SSH private key. Write-only: encrypted at rest and never returned by the API.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public sshPassphrase?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: PROFILE_READERS,
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "SSH Passphrase Saved",
    description:
      "Whether an SSH key passphrase is saved in this profile. Set by the server.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isSshPassphraseSet?: boolean = undefined;

  @ColumnAccessControl({
    create: PROFILE_CREATORS,
    read: [],
    update: PROFILE_EDITORS,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "SNMP Community String",
    description:
      "Community string for SNMPv2c authentication. Write-only: encrypted at rest and never returned by the API.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public snmpCommunity?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: PROFILE_READERS,
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "SNMP Community Saved",
    description:
      "Whether an SNMP community string is saved in this profile. Set by the server.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isSnmpCommunitySet?: boolean = undefined;

  // --- SNMPv3 parameters --------------------------------------------------

  @ColumnAccessControl({
    create: PROFILE_CREATORS,
    read: PROFILE_READERS,
    update: PROFILE_EDITORS,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SnmpSecurityLevel),
    canReadOnRelationQuery: true,
    title: "SNMPv3 Security Level",
    description:
      "SNMPv3 USM security level: noAuthNoPriv, authNoPriv, or authPriv.",
    example: SnmpSecurityLevel.AuthPriv,
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public snmpV3SecurityLevel?: SnmpSecurityLevel = undefined;

  @ColumnAccessControl({
    create: PROFILE_CREATORS,
    read: PROFILE_READERS,
    update: PROFILE_EDITORS,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SnmpAuthProtocol),
    canReadOnRelationQuery: true,
    title: "SNMPv3 Authentication Protocol",
    description: "SNMPv3 authentication hash algorithm (SHA, SHA256, etc.).",
    example: SnmpAuthProtocol.SHA256,
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public snmpV3AuthProtocol?: SnmpAuthProtocol = undefined;

  @ColumnAccessControl({
    create: PROFILE_CREATORS,
    read: [],
    update: PROFILE_EDITORS,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "SNMPv3 Authentication Key",
    description:
      "SNMPv3 authentication passphrase. Write-only: encrypted at rest and never returned by the API.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public snmpV3AuthKey?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: PROFILE_READERS,
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "SNMPv3 Authentication Key Saved",
    description:
      "Whether an SNMPv3 authentication key is saved in this profile. Set by the server.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isSnmpV3AuthKeySet?: boolean = undefined;

  @ColumnAccessControl({
    create: PROFILE_CREATORS,
    read: PROFILE_READERS,
    update: PROFILE_EDITORS,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SnmpPrivProtocol),
    canReadOnRelationQuery: true,
    title: "SNMPv3 Privacy Protocol",
    description: "SNMPv3 encryption cipher (AES, AES256, etc.).",
    example: SnmpPrivProtocol.AES,
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public snmpV3PrivProtocol?: SnmpPrivProtocol = undefined;

  @ColumnAccessControl({
    create: PROFILE_CREATORS,
    read: [],
    update: PROFILE_EDITORS,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "SNMPv3 Privacy Key",
    description:
      "SNMPv3 privacy passphrase. Write-only: encrypted at rest and never returned by the API.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public snmpV3PrivKey?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: PROFILE_READERS,
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "SNMPv3 Privacy Key Saved",
    description:
      "Whether an SNMPv3 privacy key is saved in this profile. Set by the server.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public isSnmpV3PrivKeySet?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: PROFILE_READERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Credentials Changed At",
    description:
      "When the credentials in this profile were last updated. Set by the server.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public credentialsUpdatedAt?: Date = undefined;

  @ColumnAccessControl({
    create: PROFILE_CREATORS,
    read: PROFILE_READERS,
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
    create: PROFILE_CREATORS,
    read: PROFILE_READERS,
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
