import DetectionRule from "./DetectionRule";
import Project from "./Project";
import SecurityCase from "./SecurityCase";
import SecurityEventConnection from "./SecurityEventConnection";
import ThreatIntelFeed from "./ThreatIntelFeed";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import OwnedThrough from "../../Types/Database/AccessControl/OwnedThrough";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import CanAccessIfCanReadOn from "../../Types/Database/CanAccessIfCanReadOn";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import EnableMCP from "../../Types/Database/EnableMCP";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import { JSONArray, JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import SecurityDetectionSource from "../../Types/SecurityCase/SecurityDetectionSource";
import OcsfSeverity from "../../Types/SecurityEvent/OcsfSeverity";

/*
 * One signal in a case: a detection rule's match for one group, a
 * threat-intel hit on one indicator, or an alert a connected product raised.
 * A detection that fires again while its case is open is the same row with
 * a higher count and a later last-seen time, never a new row, so a rule that
 * keeps matching is one line on the case, not hundreds.
 *
 * OneUptime writes detections (there is no create through the API); the
 * Security tiers read them, and deleting one is the Admin tier's, like
 * deleting any security record.
 */
const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.SecurityViewer,
  Permission.ReadSecurityDetection,
];

const deletePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.DeleteSecurityDetection,
];

const columnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: [],
  read: readPermissions,
  update: [],
};

@EnableDocumentation()
@EnableMCP()
@CanAccessIfCanReadOn("securityCase")
@TableBillingAccessControl({
  create: PlanType.Free,
  read: PlanType.Free,
  update: PlanType.Free,
  delete: PlanType.Free,
})
@TenantColumn("projectId")
@TableAccessControl({
  create: [],
  read: readPermissions,
  delete: deletePermissions,
  update: [],
})
@CrudApiEndpoint(new Route("/security-detection"))
@OwnedThrough("securityCaseId", SecurityCase)
@TableMetadata({
  tableName: "SecurityDetection",
  singularName: "Security Detection",
  pluralName: "Security Detections",
  icon: IconProp.Bolt,
  tableDescription:
    "A signal inside a security case: a detection rule's match, a threat intelligence hit, or an alert from a connected security product, with how often it fired.",
})
/*
 * Deleting a threat intelligence feed or a security event connection clears
 * it from the detections it raised (ON DELETE SET NULL). Without an index
 * the database reads the whole table to find them, inside the delete
 * (#12206). Partial, so a row that names neither costs no entry.
 */
export default class SecurityDetection extends BaseModel {
  @ColumnAccessControl(columnAccess)
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to the project this detection belongs to.",
  })
  public project?: Project = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the project this detection belongs to.",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    manyToOneRelationColumn: "securityCaseId",
    type: TableColumnType.Entity,
    modelType: SecurityCase,
    title: "Security Case",
    description: "The case this detection belongs to.",
  })
  public securityCase?: SecurityCase = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Security Case ID",
    description: "ID of the case this detection belongs to.",
  })
  public securityCaseId?: ObjectID = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    required: true,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    title: "Title",
    description:
      "What fired, about what: the rule's name and the value it grouped on.",
  })
  public title?: string = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.Markdown,
    title: "Description",
    description: "What the detection saw, in Markdown.",
  })
  public description?: string = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(OcsfSeverity),
    canReadOnRelationQuery: true,
    title: "Severity",
    description:
      "OCSF severity of the detection: Informational, Low, Medium, High, Critical or Fatal.",
    defaultValue: OcsfSeverity.Medium,
    isDefaultValueColumn: true,
  })
  public severity?: OcsfSeverity = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SecurityDetectionSource),
    canReadOnRelationQuery: true,
    title: "Source",
    description:
      "What raised it: a Detection Rule, Threat Intel, a Connected Product, Entity Risk, or a person (Manual).",
  })
  public source?: SecurityDetectionSource = undefined;

  /*
   * Stable for "the same signal": a rule and the group value it fired for,
   * a feed and the indicator, a product and its alert id. Repeats while the
   * case is open fold into this row.
   */
  @ColumnAccessControl(columnAccess)
  @TableColumn({
    required: true,
    type: TableColumnType.LongText,
    title: "Fingerprint",
    description:
      "Identifies the same signal across repeats: the source and what it fired for.",
  })
  public fingerprint?: string = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    title: "Rule Name",
    description:
      "The name of what fired: the detection rule, the threat intel feed, or the connected product's own rule.",
  })
  public ruleName?: string = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    manyToOneRelationColumn: "detectionRuleId",
    type: TableColumnType.Entity,
    modelType: DetectionRule,
    title: "Detection Rule",
    description: "The detection rule that fired, for a rule's detection.",
  })
  public detectionRule?: DetectionRule = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    canReadOnRelationQuery: true,
    title: "Detection Rule ID",
    description: "ID of the detection rule that fired.",
  })
  public detectionRuleId?: ObjectID = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    manyToOneRelationColumn: "threatIntelFeedId",
    type: TableColumnType.Entity,
    modelType: ThreatIntelFeed,
    title: "Threat Intel Feed",
    description: "The feed whose indicator matched, for a threat intel hit.",
  })
  public threatIntelFeed?: ThreatIntelFeed = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    canReadOnRelationQuery: true,
    title: "Threat Intel Feed ID",
    description: "ID of the feed whose indicator matched.",
  })
  public threatIntelFeedId?: ObjectID = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    manyToOneRelationColumn: "securityEventConnectionId",
    type: TableColumnType.Entity,
    modelType: SecurityEventConnection,
    title: "Security Event Connection",
    description:
      "The connection the alert was imported through, for a connected product's alert.",
  })
  public securityEventConnection?: SecurityEventConnection = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    canReadOnRelationQuery: true,
    title: "Security Event Connection ID",
    description: "ID of the connection the alert was imported through.",
  })
  public securityEventConnectionId?: ObjectID = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    title: "Group Value",
    description:
      "The value the rule grouped its matches by, such as the host or IP address they share.",
  })
  public groupValue?: string = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Entities",
    description:
      "The users, hosts, IP addresses, domains and files the detection names, each as { type, value }.",
  })
  public entities?: JSONArray = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "MITRE ATT&CK Tactics",
    description: "ATT&CK tactic ids the detection is tagged with.",
  })
  public mitreTactics?: Array<string> = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "MITRE ATT&CK Techniques",
    description: "ATT&CK technique ids the detection is tagged with.",
  })
  public mitreTechniques?: Array<string> = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    title: "Event Count",
    description:
      "How many security events are behind the detection, over every time it fired.",
    defaultValue: 0,
    isDefaultValueColumn: true,
  })
  public eventCount?: number = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.Number,
    title: "Fire Count",
    description: "How many times the detection fired while its case was open.",
    defaultValue: 1,
    isDefaultValueColumn: true,
  })
  public fireCount?: number = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    canReadOnRelationQuery: true,
    title: "First Seen At",
    description: "When the detection first fired.",
  })
  public firstSeenAt?: Date = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    canReadOnRelationQuery: true,
    title: "Last Seen At",
    description: "When the detection last fired.",
  })
  public lastSeenAt?: Date = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    title: "Sample Message",
    description: "The message of one of the events behind the detection.",
  })
  public sampleMessage?: string = undefined;

  /*
   * The event behind the detection in the events table: the Detection
   * Finding a rule or feed wrote, or the connected product's own alert.
   * Opens it in the Events explorer.
   */
  @ColumnAccessControl(columnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Event UID",
    description:
      "eventUid of the security event that records the detection: the Detection Finding a rule or feed wrote, or the imported alert.",
  })
  public eventUid?: string = undefined;

  /*
   * The events the detection matched, kept when it fired
   * (Types/SecurityCase/SecurityDetectionMatchedEvents): at most 25, and
   * 64 KB, the earliest first, with how far their requests got. The case
   * shows them as they were matched, after a rule is edited and after the
   * events pass their retention (#9619).
   *
   * Read by OneUptime alone, never through the API: a Security role scoped
   * to some sources reads a case's detections, not every source's events,
   * so the case's "Why This Case Was Opened" route checks each kept event's
   * source against the reader's own access before it shows one
   * (Server/Utils/SecurityCase/Context/SecurityCaseMatches).
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Matched Events",
    description:
      "The events the detection matched when it fired, as OneUptime kept them, with how far their requests got.",
  })
  public matchedEvents?: JSONObject = undefined;

  /*
   * The firings the detection took last, by the names their source gave
   * them (SecurityDetectionSignal.firingKey): at most
   * SECURITY_DETECTION_FIRING_KEYS_KEPT, the latest last. A source that can
   * judge the same events twice - a detection rule's run judged again after
   * a worker stopped before it recorded where it got to (#10489) - hands the
   * same firing under the same name, and a firing the detection took
   * already adds nothing: its counts go up once.
   *
   * Read by OneUptime alone, never through the API.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Recent Firing Keys",
    description:
      "The names of the latest firings the detection took, so that one handed again is taken once.",
  })
  public recentFiringKeys?: JSONArray = undefined;
}
