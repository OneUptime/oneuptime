import UniqueNameWhenRequired from "../../Types/Database/UniqueNameWhenRequired";
import Project from "./Project";
import SecurityCasePriority from "./SecurityCasePriority";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableAuditLog from "../../Types/Database/EnableAuditLog";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import EnableMCP from "../../Types/Database/EnableMCP";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import { JSONArray } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import SecurityDetectionSource from "../../Types/SecurityCase/SecurityDetectionSource";
import SecurityPlaybookTrigger from "../../Types/SecurityPlaybook/SecurityPlaybookTrigger";

/*
 * A playbook is a security team's standard response, written down once and
 * run on every case it fits: assign it, look its entities up, tell the right
 * channel, page on-call, contain the account or the host. It runs when a
 * case opens or gains a detection (when the case matches its conditions), or
 * by hand from a case.
 *
 * Writing one is the Admin tier's: a playbook acts through the project's
 * connections - suspending accounts, cutting hosts off the network - with
 * nobody at the keyboard. The Member tier runs them on cases and approves
 * the steps marked for approval, which is where a person decides.
 */
const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.SecurityViewer,
  Permission.ReadSecurityPlaybook,
];

const createPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.CreateSecurityPlaybook,
];

const updatePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.EditSecurityPlaybook,
];

const deletePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.DeleteSecurityPlaybook,
];

const editableColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: createPermissions,
  read: readPermissions,
  update: updatePermissions,
};

@EnableDocumentation()
@EnableMCP()
@EnableAuditLog()
@TableBillingAccessControl({
  create: PlanType.Free,
  read: PlanType.Free,
  update: PlanType.Free,
  delete: PlanType.Free,
})
@TenantColumn("projectId")
@TableAccessControl({
  create: createPermissions,
  read: readPermissions,
  delete: deletePermissions,
  update: updatePermissions,
})
@CrudApiEndpoint(new Route("/security-playbook"))
/*
 * Serves the lookup of a name the project requires to be one of its kind
 * (RequiredUniqueNames, #10761): the project and the name as it reads, an
 * expression index built by migration 1809187640010-AddUniqueNameIndexes
 * that @Index() cannot express. Declared here only so the schema builder
 * leaves it alone (UNSYNCHRONIZED_INDEX).
 */
@TableMetadata({
  tableName: "SecurityPlaybook",
  singularName: "Security Playbook",
  pluralName: "Security Playbooks",
  icon: IconProp.Bolt,
  tableDescription:
    "Automated responses to security cases: steps that assign, investigate, notify, escalate and contain, run when a matching case opens or by hand.",
})
export default class SecurityPlaybook extends BaseModel {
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
    description: "Relation to the project this playbook belongs to.",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the project this playbook belongs to.",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @UniqueNameWhenRequired()
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Name",
    description: "What the playbook does, in a few words.",
  })
  public name?: string = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    title: "Description",
    description: "When to use the playbook and what it is for.",
  })
  public description?: string = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "Enabled",
    description:
      "Whether the playbook can run. A disabled playbook runs neither by itself nor by hand. A run that has started goes on.",
    defaultValue: true,
    isDefaultValueColumn: true,
  })
  public isEnabled?: boolean = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    /*
     * A playbook's: never OneUptime AI's own runs' (SecurityPlaybookTrigger.OneUptimeAi).
     * SECURITY_PLAYBOOK_TRIGGERS, its members as written, so the subset is read where it is.
     */
    allowedValues: [
      SecurityPlaybookTrigger.CaseOpened,
      SecurityPlaybookTrigger.DetectionAdded,
      SecurityPlaybookTrigger.TriagedAsLikelyMalicious,
      SecurityPlaybookTrigger.Manual,
    ],
    canReadOnRelationQuery: true,
    title: "Trigger",
    description:
      "When the playbook runs on its own: Case Opened, Detection Added (a new detection joins an open case), Triaged as Likely Malicious (OneUptime AI's triage reads the case so), or Manual (only when somebody runs it).",
    defaultValue: SecurityPlaybookTrigger.CaseOpened,
    isDefaultValueColumn: true,
  })
  public trigger?: SecurityPlaybookTrigger = undefined;

  /*
   * Run only on cases at this priority or above, by the priority's place in
   * the project's ranked list (Common/Utils/SecurityCase/
   * SecurityCasePriorities). A priority a playbook names cannot be deleted
   * (the key refuses it, NO ACTION): the playbook would quietly start
   * running on every case.
   */
  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "minimumSecurityCasePriorityId",
    type: TableColumnType.Entity,
    modelType: SecurityCasePriority,
    title: "Minimum Priority",
    description:
      "Run only on cases at this priority or above. Empty runs on every priority.",
  })
  public minimumSecurityCasePriority?: SecurityCasePriority = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.ObjectID,
    canReadOnRelationQuery: true,
    title: "Minimum Priority ID",
    description:
      "ID of the lowest case priority the playbook runs on by itself. Empty runs on every priority.",
  })
  public minimumSecurityCasePriorityId?: ObjectID = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SecurityDetectionSource),
    canReadOnRelationQuery: true,
    title: "Detection Source",
    description:
      "Run only on cases raised by this source: Detection Rule, Threat Intel, Connected Product, Manual (somebody opened the case), Entity Risk or Data Security. Empty runs on every source.",
  })
  public detectionSource?: SecurityDetectionSource = undefined;

  /*
   * Rule ids rather than a relation list: the rules are security records a
   * project member at large cannot read, and the playbook service holds
   * every id to the project when it is saved (getJsonReferenceColumns).
   */
  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Detection Rule IDs",
    description:
      "Run only on cases with a detection from one of these detection rules. Empty runs on cases from any rule.",
  })
  public detectionRuleIds?: Array<string> = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Steps",
    description:
      "The steps the playbook takes, in order. Each has an action, its settings, and whether it needs approval, may fail without stopping the run, or runs only when threat intel matched.",
  })
  public steps?: JSONArray = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    volatile: true,
    type: TableColumnType.Number,
    computed: true,
    title: "Run Count",
    description: "How many times the playbook has been run.",
    defaultValue: 0,
    isDefaultValueColumn: true,
  })
  public runCount?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Last Run At",
    description: "When the playbook last started a run.",
  })
  public lastRunAt?: Date = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created By User",
    description: "The person who created the playbook.",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created By User ID",
    description: "ID of the person who created the playbook.",
  })
  public createdByUserId?: ObjectID = undefined;
}
