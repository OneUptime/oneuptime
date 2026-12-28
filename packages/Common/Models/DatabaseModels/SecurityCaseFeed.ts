import Project from "./Project";
import SecurityCase from "./SecurityCase";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import Color from "../../Types/Color";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import OwnedThrough from "../../Types/Database/AccessControl/OwnedThrough";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import CanAccessIfCanReadOn from "../../Types/Database/CanAccessIfCanReadOn";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TimeOrderedIds from "../../Types/Database/TimeOrderedIds";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";

// What a feed item records. Each value is its own name, like IncidentFeedEventType.
export enum SecurityCaseFeedEventType {
  CaseOpened = "CaseOpened",
  DetectionAdded = "DetectionAdded",
  StatusChanged = "StatusChanged",
  PriorityChanged = "PriorityChanged",
  AssigneeChanged = "AssigneeChanged",
  CaseUpdated = "CaseUpdated",
  PrivateNote = "PrivateNote",
  PlaybookRun = "PlaybookRun",
  PlaybookStep = "PlaybookStep",
  ApprovalRequested = "ApprovalRequested",
  ApprovalDecided = "ApprovalDecided",
  ThreatIntel = "ThreatIntel",
  EntityActivity = "EntityActivity",
  Notification = "Notification",
  IncidentDeclared = "IncidentDeclared",
  ResponseAction = "ResponseAction",
  // OneUptime AI's triage report (SecurityCaseTriageRunner).
  AiTriage = "AiTriage",
  // A task added, done, opened again, handed on or deleted (SecurityCaseTaskService).
  Task = "Task",
  // Evidence added or removed (SecurityCaseEvidenceService).
  Evidence = "Evidence",
  // A response target about to be missed, or missed (SecurityCaseTargetCheck).
  ResponseTarget = "ResponseTarget",
  // A Response Plan step OneUptime saw done stopped holding (SecurityCaseStepCheckRunner).
  StepCheck = "StepCheck",
  /*
   * OneUptime AI working the case (#10352): it took the case, marked a step
   * done, left one for a person, asked a person, closed the case with its
   * report, or handed the case to people.
   */
  AiResponse = "AiResponse",
  /*
   * The case's exposure assessment (#10377): started - by Data Security on
   * its own, or a person - written up by OneUptime AI, a part edited, or
   * where the people live said. Never what it says: the assessment is for
   * the case's readers who may read the store's findings.
   */
  ExposureAssessment = "ExposureAssessment",
  // Which notes writing it up read: the project's, and the AI rules'.
  AiContext = "AiContext",
}

/*
 * The case's timeline: everything that happened to it and on it, written by
 * OneUptime as it happens - the detections that joined, every change of
 * status, priority and assignee, notes, and each step a playbook took. Read
 * like an incident's feed, by the same feed components; nobody edits or
 * deletes an entry, because a timeline that can be rewritten is no record.
 */
const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.SecurityViewer,
  Permission.ReadSecurityCaseFeed,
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
  delete: [],
  update: [],
})
@CrudApiEndpoint(new Route("/security-case-feed"))
@OwnedThrough("securityCaseId", SecurityCase)
@TimeOrderedIds()
@TableMetadata({
  tableName: "SecurityCaseFeed",
  singularName: "Security Case Feed Item",
  pluralName: "Security Case Feed Items",
  icon: IconProp.List,
  tableDescription:
    "The timeline of a security case: detections joining, changes of status, priority and assignee, notes, and every step a playbook took.",
})
export default class SecurityCaseFeed extends BaseModel {
  @ColumnAccessControl(columnAccess)
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to the project this feed item belongs to.",
  })
  public project?: Project = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the project this feed item belongs to.",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    manyToOneRelationColumn: "securityCaseId",
    type: TableColumnType.Entity,
    modelType: SecurityCase,
    title: "Security Case",
    description: "The case this feed item is about.",
  })
  public securityCase?: SecurityCase = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Security Case ID",
    description: "ID of the case this feed item is about.",
  })
  public securityCaseId?: ObjectID = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    required: true,
    type: TableColumnType.Markdown,
    title: "Feed Info (in Markdown)",
    description: "What happened, in Markdown.",
  })
  public feedInfoInMarkdown?: string = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.Markdown,
    title: "More Information (in Markdown)",
    description: "Detail behind the entry, shown when it is expanded.",
  })
  public moreInformationInMarkdown?: string = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SecurityCaseFeedEventType),
    title: "Event Type",
    description: "What kind of thing happened.",
  })
  public securityCaseFeedEventType?: SecurityCaseFeedEventType = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    required: true,
    type: TableColumnType.Color,
    title: "Color",
    description: "The color the entry is drawn in.",
  })
  public displayColor?: Color = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    manyToOneRelationColumn: "userId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "User",
    description: "The person who did it, when a person did.",
  })
  public user?: User = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "User ID",
    description: "ID of the person who did it.",
  })
  public userId?: ObjectID = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    title: "Posted At",
    description: "When it happened.",
  })
  public postedAt?: Date = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created By User",
    description: "The person whose action wrote the entry.",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl(columnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created By User ID",
    description: "ID of the person whose action wrote the entry.",
  })
  public createdByUserId?: ObjectID = undefined;
}
