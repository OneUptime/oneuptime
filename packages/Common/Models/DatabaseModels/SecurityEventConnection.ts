import UniqueNameWhenRequired from "../../Types/Database/UniqueNameWhenRequired";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import RelationReaders from "../../Types/Database/RelationReaders";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import { JSONObject } from "../../Types/JSON";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import SecurityEventConnectorProvider from "../../Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";

/*
 * Connecting a source means holding a credential that reads someone's
 * security product, so it stays on the Admin tiers plus SecurityAdmin;
 * every Security tier can read the connection's health. The credential
 * column itself is write-only.
 */
const adminPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
];

/*
 * Through a relation too (#10310). A threat-intel feed names the connection
 * it reads through, and a custom role that reads feeds reads the feed: of
 * the connection, which one it is - its name, its provider and whether it
 * is on - and nothing of how it polls or what it last read. Every other
 * column a relation reads is held to the connection's own read
 * (RelationReaders.ColumnReaders): its cursor, its errors, its poll times
 * and its settings.
 */
const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.SecurityViewer,
];

/*
 * One managed pull connection to a security product (Google SecOps,
 * Microsoft Sentinel, Defender XDR, CrowdStrike Falcon, Splunk, Elastic
 * Security, AWS Security Hub, Okta ...). The provider decides which keys
 * `config` and `secrets` carry — see SecurityEventConnectorCatalog — and
 * which server connector polls it. A Workers cron polls each enabled
 * connection on its interval, by the source's record CREATION time, and
 * ingests the records as normalized security events.
 */
@EnableDocumentation()
@TableBillingAccessControl({
  create: PlanType.Free,
  read: PlanType.Free,
  update: PlanType.Free,
  delete: PlanType.Free,
})
@TenantColumn("projectId")
@CrudApiEndpoint(new Route("/security-event-connection"))
/*
 * Serves the lookup of a name the project requires to be one of its kind
 * (RequiredUniqueNames, #10761): the project and the name as it reads, an
 * expression index built by migration 1809187640010-AddUniqueNameIndexes
 * that @Index() cannot express. Declared here only so the schema builder
 * leaves it alone (UNSYNCHRONIZED_INDEX).
 */
@TableMetadata({
  tableName: "SecurityEventConnection",
  singularName: "Security Event Connection",
  pluralName: "Security Event Connections",
  icon: IconProp.ShieldCheck,
  tableDescription:
    "Managed connections to SIEM, EDR, cloud security and identity products. Records are polled on an interval and ingested as security events.",
})
@TableAccessControl({
  create: adminPermissions,
  read: readPermissions,
  delete: adminPermissions,
  update: adminPermissions,
})
export default class SecurityEventConnection extends BaseModel {
  @ColumnAccessControl({
    create: adminPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to the project this connection belongs to.",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: adminPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the project this connection belongs to.",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: adminPermissions,
    read: readPermissions,
    update: adminPermissions,
  })
  @UniqueNameWhenRequired()
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Name",
    description: "Friendly name for this connection.",
  })
  public name?: string = undefined;

  @ColumnAccessControl({
    create: adminPermissions,
    read: readPermissions,
    update: adminPermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Description",
    description: "What this connection imports and why.",
  })
  public description?: string = undefined;

  @ColumnAccessControl({
    create: adminPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SecurityEventConnectorProvider),
    canReadOnRelationQuery: true,
    title: "Provider",
    description:
      "Which security product this connection polls, e.g. 'microsoft-sentinel' or 'crowdstrike-falcon'. Fixed once created.",
  })
  public provider?: SecurityEventConnectorProvider = undefined;

  @ColumnAccessControl({
    create: adminPermissions,
    read: readPermissions,
    update: adminPermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Configuration",
    description:
      "Provider-specific, non-secret settings such as tenant, workspace, region or base URL. Keys are defined by the provider catalog.",
  })
  public config?: JSONObject = undefined;

  @ColumnAccessControl({
    create: adminPermissions,
    read: [],
    update: adminPermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Credentials",
    description:
      "Provider-specific secrets (client secret, API token, secret access key) as a JSON object, or {} for a connection that has none. Encrypted at rest and never returned by the API.",
  })
  public secrets?: string = undefined;

  @ColumnAccessControl({
    create: adminPermissions,
    read: readPermissions,
    update: adminPermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "Enabled",
    description: "Whether this connection is polled on its schedule.",
    defaultValue: true,
    isDefaultValueColumn: true,
  })
  public isEnabled?: boolean = undefined;

  @ColumnAccessControl({
    create: adminPermissions,
    read: readPermissions,
    update: adminPermissions,
  })
  @TableColumn({
    title: "Poll Interval (Minutes)",
    required: true,
    type: TableColumnType.Number,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    description: "How often new records are polled, in minutes.",
    defaultValue: 5,
    isDefaultValueColumn: true,
  })
  public pollIntervalInMinutes?: number = undefined;

  @ColumnAccessControl({
    create: adminPermissions,
    read: readPermissions,
    update: adminPermissions,
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    required: true,
    title: "Alerting Records Only",
    description:
      "For providers that distinguish alerting from non-alerting records: import only the alerting ones.",
    defaultValue: true,
    isDefaultValueColumn: true,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
  })
  public alertingOnly?: boolean = undefined;

  /*
   * The alerts a connected product raised are signals a security team works
   * like its own rules' detections: an imported finding at or above this
   * severity opens a security case, or joins the open case about the same
   * entity. Empty imports findings as events only. High by default, so the
   * product's real alerts reach the case queue and its informational noise
   * stays in the events.
   */
  @ColumnAccessControl({
    create: adminPermissions,
    read: readPermissions,
    update: adminPermissions,
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    title: "Open Cases From Severity",
    description:
      "Imported alerts at or above this severity (Low, Medium, High or Critical) open security cases. Empty imports them as events only.",
    defaultValue: "High",
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
  })
  public caseMinimumSeverity?: string = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    required: false,
    title: "Last Successful Poll",
    description:
      "When a complete poll last finished successfully, including an empty result.",
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
  })
  public lastSuccessfulPollAt?: Date = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    required: false,
    title: "Last Event Imported",
    description:
      "When a new security event was last imported from this connection.",
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
  })
  public lastEventIngestedAt?: Date = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    volatile: true,
    type: TableColumnType.JSON,
    required: false,
    title: "Last Poll Result",
    description:
      "The latest scheduled or on-demand poll result with counts and warnings.",
  })
  public lastPollResult?: JSONObject = undefined;

  /*
   * Blocking at the provider (#10343): whether it is on, the zones it is on
   * in and the work asked of OneUptime - written only by the connection's
   * blocking routes, which check write access first and take the caller's
   * permission to change the connection, never by a plain update.
   */
  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Blocking Settings",
    description:
      "Whether OneUptime enforces your blocklist through this connection, and in which zones. Changed through the connection's blocking routes.",
  })
  public blockingSettings?: JSONObject = undefined;

  /*
   * What OneUptime found at the provider the last time it set blocking up or
   * checked it: each action's mechanism and why, each zone's rules, how
   * much of the plan the blocks use, and what failed.
   */
  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    volatile: true,
    type: TableColumnType.JSON,
    required: false,
    title: "Blocking Status",
    description:
      "What OneUptime last found of its lists and rules at the provider, written by OneUptime.",
  })
  public blockingStatus?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    volatile: true,
    title: "Last Polled At",
    required: false,
    type: TableColumnType.Date,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    description:
      "When this connection was last polled. Null means it has never run.",
  })
  public lastPolledAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    title: "Cursor",
    required: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    description:
      "Poll cursor: the end of the last completely processed creation-time window, as an ISO string.",
  })
  public cursor?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    volatile: true,
    title: "Last Error",
    required: false,
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    description:
      "The most recent poll error with credentials redacted, if any. Cleared on the next successful poll.",
  })
  public lastError?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created By User",
    description: "Relation to the user who created this connection.",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created By User ID",
    description: "ID of the user who created this connection.",
  })
  public createdByUserId?: ObjectID = undefined;
}
