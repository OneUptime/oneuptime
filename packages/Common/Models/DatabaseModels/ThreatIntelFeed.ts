import UniqueNameWhenRequired from "../../Types/Database/UniqueNameWhenRequired";
import UNSYNCHRONIZED_INDEX from "../../Types/Database/UnsynchronizedIndex";
import Project from "./Project";
import User from "./User";
import AlertSeverity from "./AlertSeverity";
import IncidentSeverity from "./IncidentSeverity";
import SecurityEventConnection from "./SecurityEventConnection";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import EnableWorkflow from "../../Types/Database/EnableWorkflow";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import RelationReaders from "../../Types/Database/RelationReaders";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import ThreatIntelFeedType from "../../Types/SecurityEvent/ThreatIntelFeedType";
import { Column, Entity, Index, JoinColumn, ManyToOne } from "typeorm";

/*
 * Part of the SIEM, so it reads and is administered through the Security
 * tiers rather than the Telemetry ones it used to share a list with. A
 * detection rule and a threat-intel subscription describe what a project is
 * watching for and what it believes it is up against, which is security
 * posture rather than observability configuration.
 */
const createPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.CreateProjectThreatIntelFeed,
];

/*
 * Through a relation too (#10310). A watchlist names the feed it follows,
 * and a custom role that reads detection rules reads the watchlists: of the
 * feed, it reads which feed it is - its name, its kind and whether it is on -
 * and nothing it is reached by or how it is doing. Every other column a
 * relation reads is held to the feed's own read
 * (RelationReaders.ColumnReaders): a list feed's URL or a TAXII API root can
 * carry a token in its query string, and its cursor, page token, errors and
 * poll summary say what it last fetched. Before, every reader of a
 * watchlist read them through it.
 */
const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.SecurityViewer,
  Permission.ReadProjectThreatIntelFeed,
];

const updatePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.EditProjectThreatIntelFeed,
];

/*
 * A threat-intelligence feed subscription, polled on an interval, from one
 * of three sources (feedType, ThreatIntelFeedType):
 *
 *   - a TAXII 2.1 collection: STIX indicator objects;
 *   - a list at an https address: one indicator a line, such as abuse.ch's
 *     Feodo Tracker or the Tor exit nodes;
 *   - Google SecOps: the indicators its threat intelligence found in the
 *     events it holds, read through a Google SecOps connection.
 *
 * Indicators are normalized into IOC rows (the ThreatIntelIndicator
 * ClickHouse table); a matcher cron then joins recent security events
 * against the active indicators, and matches open deduped alerts and write
 * Threat Intel finding rows — the same downstream machinery as Sigma
 * detection rules.
 */
@EnableDocumentation()
@EnableWorkflow({
  create: true,
  delete: true,
  update: true,
  read: true,
})
@TableBillingAccessControl({
  create: PlanType.Free,
  read: PlanType.Free,
  update: PlanType.Free,
  delete: PlanType.Free,
})
@TenantColumn("projectId")
@CrudApiEndpoint(new Route("/threat-intel-feed"))
/*
 * Serves the lookup of a name the project requires to be one of its kind
 * (RequiredUniqueNames, #10761): the project and the name as it reads, an
 * expression index built by migration 1809187640010-AddUniqueNameIndexes
 * that @Index() cannot express. Declared here only so the schema builder
 * leaves it alone (UNSYNCHRONIZED_INDEX).
 */
@Index(
  "IDX_THREATINTELFEED_PROJECT_NAME_KEY",
  ["projectId", "name"],
  UNSYNCHRONIZED_INDEX,
)
@Entity({
  name: "ThreatIntelFeed",
})
@TableMetadata({
  tableName: "ThreatIntelFeed",
  singularName: "Threat Intel Feed",
  pluralName: "Threat Intel Feeds",
  icon: IconProp.ShieldCheck,
  tableDescription:
    "Threat-intelligence feeds: TAXII 2.1 collections, lists of indicators and Google SecOps. Indicators are polled and matched against security events.",
})
@TableAccessControl({
  create: createPermissions,
  read: readPermissions,
  delete: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.SecurityAdmin,
    Permission.SecurityMember,
    Permission.DeleteProjectThreatIntelFeed,
  ],
  update: updatePermissions,
})
export default class ThreatIntelFeed extends BaseModel {
  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to the project this feed belongs to.",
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
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the project this feed belongs to.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @UniqueNameWhenRequired()
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Name",
    description: "Friendly name for this feed, e.g. 'Corporate MISP'.",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public name?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Description",
    description: "What this feed carries and why it is subscribed.",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public description?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(ThreatIntelFeedType),
    canReadOnRelationQuery: true,
    title: "Source",
    description:
      "Where the indicators come from: a TAXII 2.1 collection (taxii), a list at an https address (list), Google SecOps (google-secops) or the decisions of a CrowdSec Local API (crowdsec).",
    defaultValue: ThreatIntelFeedType.Taxii,
    isDefaultValueColumn: true,
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    default: ThreatIntelFeedType.Taxii,
  })
  public feedType?: ThreatIntelFeedType = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "TAXII API Root URL",
    description:
      "The TAXII 2.1 API root, e.g. https://taxii.example.com/api1/. Collections are addressed beneath it. For a CrowdSec feed: the Local API's URL, as a bouncer's api_url, e.g. http://127.0.0.1:8080.",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public apiRootUrl?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "List URL",
    description:
      "For a list feed: the https address of the list, one IP address, domain, URL or file hash a line.",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public listUrl?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Confidence",
    description:
      "For a list or a CrowdSec feed: how sure its source is, 1 to 100, given to each of its indicators. It sets the severity of a match.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public indicatorConfidence?: number = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    manyToOneRelationColumn: "securityEventConnectionId",
    type: TableColumnType.Entity,
    modelType: SecurityEventConnection,
    title: "Google SecOps Connection",
    description:
      "For a Google SecOps feed: the connection whose key reads Google SecOps's indicator matches.",
  })
  @ManyToOne(
    () => {
      return SecurityEventConnection;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "securityEventConnectionId" })
  public securityEventConnection?: SecurityEventConnection = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Google SecOps Connection ID",
    description:
      "For a Google SecOps feed: the ID of the connection whose key reads Google SecOps's indicator matches.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public securityEventConnectionId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Collection ID",
    description: "ID of the TAXII collection to poll for indicator objects.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public collectionId?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: [],
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "API Token",
    description:
      "Bearer token for token-authenticated collections, or a CrowdSec feed's bouncer API key. Encrypted at rest and never returned by the API. Leave empty for anonymous or basic-auth collections.",
  })
  @Column({
    nullable: true,
    type: ColumnType.VeryLongText,
  })
  public apiToken?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Basic Auth Username",
    description:
      "Username for a basic-auth collection, or a list behind a sign-in. Leave empty for anonymous or token-authenticated feeds.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public basicAuthUsername?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: [],
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Basic Auth Password",
    description:
      "Password for a basic-auth collection, or a list behind a sign-in. Encrypted at rest and never returned by the API.",
  })
  @Column({
    nullable: true,
    type: ColumnType.VeryLongText,
  })
  public basicAuthPassword?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @Index()
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "Enabled",
    description: "Whether this feed is polled and matched.",
    defaultValue: true,
    isDefaultValueColumn: true,
  })
  @Column({
    nullable: false,
    type: ColumnType.Boolean,
    default: true,
  })
  public isEnabled?: boolean = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    title: "Poll Interval (Minutes)",
    required: true,
    type: TableColumnType.Number,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    description: "How often the collection is polled for new indicators.",
    defaultValue: 60,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 60,
  })
  public pollIntervalInMinutes?: number = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    title: "Minimum Confidence",
    required: true,
    type: TableColumnType.Number,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    description:
      "Skip indicators whose STIX confidence is below this (0-100). 0 ingests everything; indicators that carry no confidence always pass.",
    defaultValue: 0,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 0,
  })
  public minimumConfidence?: number = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Create Alerts",
    description: "Whether indicator matches open OneUptime alerts.",
    defaultValue: true,
    isDefaultValueColumn: true,
  })
  @Column({
    nullable: false,
    type: ColumnType.Boolean,
    default: true,
  })
  public shouldCreateAlert?: boolean = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Write Threat Intel Findings",
    description:
      "Whether matches also write a Detection Finding security event back into the events table.",
    defaultValue: true,
    isDefaultValueColumn: true,
  })
  @Column({
    nullable: false,
    type: ColumnType.Boolean,
    default: true,
  })
  public shouldWriteDetectionFinding?: boolean = undefined;

  /*
   * Default FALSE, same reasoning as DetectionRule.shouldCreateIncident:
   * incidents are the heavy machinery (on-call, SLAs, status pages), and
   * a freshly subscribed public feed must not open one per matched
   * indicator unless somebody chose that. The matcher gates on === true.
   */
  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Create Incidents",
    description:
      "Whether matches also open OneUptime incidents. Off by default: incidents drive on-call, SLAs and status pages, so opt in per feed.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  @Column({
    nullable: false,
    type: ColumnType.Boolean,
    default: false,
  })
  public shouldCreateIncident?: boolean = undefined;

  // On by default, like a detection rule's: see DetectionRule.shouldCreateCase.
  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Open Security Cases",
    description:
      "Whether matches open security cases (or join the open case about the same entity), where the security team works them and playbooks respond.",
    defaultValue: true,
    isDefaultValueColumn: true,
  })
  @Column({
    nullable: false,
    type: ColumnType.Boolean,
    default: true,
  })
  public shouldCreateCase?: boolean = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    manyToOneRelationColumn: "alertSeverityId",
    type: TableColumnType.Entity,
    modelType: AlertSeverity,
    title: "Alert Severity",
    description:
      "Severity of alerts opened by this feed. Defaults from the indicator's STIX confidence, mapped onto this project's severities, when unset.",
  })
  @ManyToOne(
    () => {
      return AlertSeverity;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "alertSeverityId" })
  public alertSeverity?: AlertSeverity = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Alert Severity ID",
    description: "ID of the alert severity for alerts opened by this feed.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public alertSeverityId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    manyToOneRelationColumn: "incidentSeverityId",
    type: TableColumnType.Entity,
    modelType: IncidentSeverity,
    title: "Incident Severity",
    description:
      "Severity of incidents opened by this feed. Defaults from the indicator's STIX confidence, mapped onto this project's incident severities, when unset.",
  })
  @ManyToOne(
    () => {
      return IncidentSeverity;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "incidentSeverityId" })
  public incidentSeverity?: IncidentSeverity = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Incident Severity ID",
    description:
      "ID of the incident severity for incidents opened by this feed.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public incidentSeverityId?: ObjectID = undefined;

  /*
   * Poller-owned state. Written only by the Workers cron.
   */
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
    description: "When this feed was last polled. Null means it has never run.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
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
      "Poll cursor: for a TAXII feed the added_after timestamp already ingested, for a list feed the hash of the list last written and when, for a Google SecOps feed the end of the window last read.",
  })
  @Column({
    type: ColumnType.LongText,
    nullable: true,
    length: ColumnLength.LongText,
  })
  public cursor?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    volatile: true,
    title: "Next Page Token",
    required: false,
    /*
     * Unbounded: TAXII next tokens are opaque and some servers encode
     * whole query state into them.
     */
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    description:
      "Resume token for a poll that ended mid-pagination on a server that sends no X-TAXII-Date-Added-Last header. Cleared once the collection drains or the cursor advances.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public nextPageToken?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    volatile: true,
    title: "Last Poll Summary",
    required: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    description:
      "What the most recent successful poll did: objects fetched, indicators ingested, unsupported patterns skipped.",
  })
  @Column({
    type: ColumnType.LongText,
    nullable: true,
    length: ColumnLength.LongText,
  })
  public lastPollSummary?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    volatile: true,
    title: "Last Error",
    required: false,
    /*
     * Unbounded text, not LongText's varchar(500): a TAXII server failure
     * is a prefix plus up to 500 characters of echoed response body,
     * which overflows 500 — the exact failure mode documented on
     * SecurityEventConnection.lastError. The poller still clamps what it
     * stores.
     */
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    description:
      "The most recent poll error, if any. Cleared on the next successful poll.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public lastError?: string = undefined;

  /*
   * Matcher-owned state. Written only by the indicator-match cron, kept
   * separate from the poller's columns so a broken TAXII server and a
   * broken match query are distinguishable at a glance.
   */
  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    volatile: true,
    title: "Last Evaluated At",
    required: false,
    type: TableColumnType.Date,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    description:
      "When the matcher last evaluated security events against this feed's indicators. Null means it has never run.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public lastEvaluatedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    volatile: true,
    title: "Last Match At",
    required: false,
    type: TableColumnType.Date,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    description:
      "When this feed's indicators most recently matched security events. Null means they never have.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public lastMatchAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    volatile: true,
    title: "Last Match Error",
    required: false,
    /*
     * Unbounded for the same reason as lastError: ClickHouse errors echo
     * the failing query back, which overflows a varchar(500).
     */
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    description:
      "The most recent matcher error, if any. Cleared on the next successful evaluation.",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public lastMatchError?: string = undefined;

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
    description: "Relation to the user who created this feed.",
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
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created By User ID",
    description: "ID of the user who created this feed.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public createdByUserId?: ObjectID = undefined;
}
