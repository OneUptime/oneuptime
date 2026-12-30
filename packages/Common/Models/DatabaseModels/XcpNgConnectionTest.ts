import Probe from "./Probe";
import Project from "./Project";
import User from "./User";
import XcpNgConnection from "./XcpNgConnection";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import XcpNgCollectionErrorCode from "../../Types/XcpNg/XcpNgCollectionError";
import XcpNgConnectionTestStatus from "../../Types/XcpNg/XcpNgConnectionTestStatus";
import XcpNgConnectionType from "../../Types/XcpNg/XcpNgConnectionType";
import {
  XcpNgCollectionSummary,
  XcpNgPresentedCertificate,
} from "../../Types/XcpNg/XcpNgProbeCollection";

/*
 * Who tests an XCP-ng connection: whoever may connect one or change one.
 * Only they read the result - it says what a probe could reach on their
 * network.
 */
const TESTERS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.SettingsAdmin,
  Permission.SettingsMember,
  Permission.CreateXcpNgPool,
  Permission.EditXcpNgPool,
];

/*
 * "Test connection" in the dashboard's XCP-ng connection form: the address,
 * secrets and certificate a person is about to save, tried by the probe they
 * picked, before anything is saved - a vCenter's connection test
 * (VMwareVCenterConnectionTest), for a Xen Orchestra or a pool's XAPI.
 *
 * A test is a short-lived request. The probe asks for work every ten
 * seconds and is handed the pending tests that name it; the secrets are
 * wiped from the row the moment the probe is handed them, and tests are
 * deleted a day after they were started. The dashboard polls the row until
 * the probe reports Succeeded (the pools it sees, with how many hosts, VMs
 * and storage repositories; the token's expiry; for XAPI the account) or
 * Failed (with exactly why, and - for a certificate that is not trusted -
 * the certificate, so it can be trusted).
 *
 * A test of a connection that is already set up may leave the secrets out:
 * the connection's saved ones are used, under the same rule as an update -
 * only for the address, probe and certificate they were saved for.
 */
@TenantColumn("projectId")
@TableAccessControl({
  create: TESTERS,
  read: TESTERS,
  delete: TESTERS,
  update: [],
})
@CrudApiEndpoint(new Route("/xcp-ng-connection-test"))
@TableMetadata({
  tableName: "XcpNgConnectionTest",
  singularName: "XCP-ng Connection Test",
  pluralName: "XCP-ng Connection Tests",
  icon: IconProp.XcpNg,
  tableDescription:
    "Tests of an XCP-ng connection's address and secrets, run by the probe that will read it, before the connection is saved.",
})
export default class XcpNgConnectionTest extends BaseModel {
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
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of your OneUptime Project in which this object belongs",
  })
  public projectId?: ObjectID = undefined;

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
  public createdByUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "xcpNgConnectionId",
    type: TableColumnType.Entity,
    modelType: XcpNgConnection,
    title: "XCP-ng Connection",
    description:
      "The connection being changed, when the test is for one that already exists. Its saved secrets are used when the test carries none.",
  })
  public xcpNgConnection?: XcpNgConnection = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "XCP-ng Connection ID",
    description:
      "ID of the connection being changed, when the test is for one that already exists.",
  })
  public xcpNgConnectionId?: ObjectID = undefined;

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
    description: "The probe that runs the test.",
  })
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
    description: "ID of the probe that runs the test.",
  })
  public probeId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(XcpNgConnectionType),
    title: "Connection Type",
    description: "What is tested: a Xen Orchestra, or a pool's XAPI.",
  })
  public connectionType?: XcpNgConnectionType = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.LongText,
    title: "Address",
    description: "The address being tested, as https://host[:port].",
  })
  public address?: string = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "XAPI User Name",
    description: "The XAPI user name being tested.",
  })
  public username?: string = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "OpenMetrics Secret",
    description:
      "The plugin's secret being tested. Write-only, encrypted at rest, and wiped as soon as the probe is handed the test.",
  })
  public openMetricsSecret?: string = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "API Token",
    description:
      "The Xen Orchestra API token being tested. Write-only, encrypted at rest, and wiped as soon as the probe is handed the test.",
  })
  public apiToken?: string = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "XAPI Password",
    description:
      "The XAPI password being tested. Write-only, encrypted at rest, and wiped as soon as the probe is handed the test.",
  })
  public password?: string = undefined;

  @ColumnAccessControl({
    create: TESTERS,
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Trusted Certificate Fingerprint",
    description:
      "The SHA-256 fingerprint of the certificate the test accepts at the address, when it is not from a public authority.",
  })
  public trustedCertificateFingerprint?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(XcpNgConnectionTestStatus),
    title: "Status",
    description:
      "Pending (waiting for the probe), Running, Succeeded or Failed. Written by the server and the probe.",
    forceGetDefaultValueOnCreate: (): XcpNgConnectionTestStatus => {
      return XcpNgConnectionTestStatus.Pending;
    },
  })
  public status?: XcpNgConnectionTestStatus = undefined;

  @ColumnAccessControl({
    create: [],
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(XcpNgCollectionErrorCode),
    title: "Error Code",
    description:
      "Why the test failed, as a code (WrongSecret, PluginNotLoaded, UntrustedCertificate, InvalidLogin, ...).",
  })
  public errorCode?: XcpNgCollectionErrorCode = undefined;

  @ColumnAccessControl({
    create: [],
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Error Message",
    description: "Why the test failed, in words.",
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
    title: "Presented Certificate",
    description:
      "The certificate the address presented when the test did not trust it.",
  })
  public presentedCertificate?: XcpNgPresentedCertificate = undefined;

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
      "What the test found: the pools it sees, with how many hosts, VMs and storage repositories; the API token's expiry and what it may do; for XAPI, the pool master and the account.",
  })
  public summary?: XcpNgCollectionSummary = undefined;

  @ColumnAccessControl({
    create: [],
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Claimed At",
    description: "When the probe picked the test up.",
  })
  public claimedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: TESTERS,
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Completed At",
    description: "When the test finished.",
  })
  public completedAt?: Date = undefined;
}
