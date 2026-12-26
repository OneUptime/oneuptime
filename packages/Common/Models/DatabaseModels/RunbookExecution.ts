import Alert from "./Alert";
import Incident from "./Incident";
import Project from "./Project";
import Runbook from "./Runbook";
import ScheduledMaintenance from "./ScheduledMaintenance";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import OwnedThrough from "../../Types/Database/AccessControl/OwnedThrough";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import ServerOwned from "../../Types/Database/ServerOwned";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import { JSONArray, JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import RunbookExecutionStatus from "../../Types/Runbook/RunbookExecutionStatus";
import RunbookTriggerType from "../../Types/Runbook/RunbookTriggerType";

@EnableDocumentation()
@OwnedThrough("runbookId", Runbook)
@TenantColumn("projectId")
@TableAccessControl({
  create: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.CreateRunbookExecution,
    Permission.ProjectMember,
    Permission.RunbookAdmin,
    Permission.RunbookMember,
  ],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.Viewer,
    Permission.RunbookAdmin,
    Permission.RunbookMember,
    Permission.RunbookViewer,
    Permission.ReadRunbookExecution,
  ],
  delete: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.DeleteRunbookExecution,
    Permission.RunbookAdmin,
  ],
  update: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.EditRunbookExecution,
    Permission.RunbookAdmin,
  ],
})
@CrudApiEndpoint(new Route("/runbook-execution"))
/*
 * The Running executions by when they are stuck, as
 * Runbook:TimeoutStuckExecutions reads them every minute, the one stuck
 * longest first (#12157, #12214). Only Running live rows are indexed: an
 * execution leaves the index when it stops running, so the table's history
 * adds nothing to it.
 */
/*
 * The Scheduled executions by their last write, as
 * Runbook:RequeueLostScheduledRuns reads them every five minutes, the one
 * waiting longest first, to queue again those whose job was lost (#12934).
 * Only Scheduled live rows are indexed: an execution leaves the index when a
 * worker takes it.
 */
@TableMetadata({
  tableName: "RunbookExecution",
  singularName: "Runbook Execution",
  pluralName: "Runbook Executions",
  icon: IconProp.Play,
  tableDescription: "A single run of a Runbook.",
})
export default class RunbookExecution extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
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
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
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
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateRunbookExecution,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "runbookId",
    type: TableColumnType.Entity,
    modelType: Runbook,
    title: "Runbook",
    description: "Runbook that this execution belongs to.",
  })
  public runbook?: Runbook = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateRunbookExecution,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Runbook ID",
    description: "ID of the Runbook this execution belongs to.",
  })
  public runbookId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateRunbookExecution,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    title: "Runbook Name Snapshot",
    description:
      "Name of the runbook at the time this execution was created (preserved even if the runbook is later renamed or deleted).",
    serverOwned: ServerOwned.Always,
  })
  public runbookNameSnapshot?: string = undefined;

  /*
   * Server-managed, like stepExecutions below: no update grant for anyone.
   * The execution's state machine — the Worker running it and the step
   * complete / skip / cancel routes, all writing as root — is the only
   * writer. A direct update through the generic API would step around the
   * rules those routes enforce: parking a run as WaitingForManualStep so it
   * can be "resumed" into a second loop, say.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(RunbookExecutionStatus),
    title: "Status",
    description: "Current status of this runbook execution.",
  })
  public status?: RunbookExecutionStatus = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateRunbookExecution,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    /*
     * No update grant for anyone. Each entry carries the step's status AND
     * its definition — the script, the target Runner — and the Worker runs
     * the step from here, not from the runbook. Writable through the generic
     * API, it let an execution's editor pre-approve a gate the run had not
     * reached (marking it Completed, so the run never stops there) or rewrite
     * the script a later step will run. Steps are completed and skipped
     * through the runbook execution routes, which allow only the step the run
     * is paused on (see Types/Runbook/RunbookStepAction).
     */
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Step Executions",
    description:
      "Per-step execution state. Each entry mirrors a step from the runbook with status, output, and timestamps.",
    serverOwned: ServerOwned.Always,
  })
  public stepExecutions?: JSONArray = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateRunbookExecution,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "incidentId",
    type: TableColumnType.Entity,
    modelType: Incident,
    title: "Incident",
    description:
      "Incident that this runbook execution is associated with (if any). Deleting the incident deletes the execution.",
  })
  public incident?: Incident = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateRunbookExecution,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Incident ID",
    description:
      "ID of the incident that triggered or hosts this runbook execution.",
  })
  public incidentId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateRunbookExecution,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "alertId",
    type: TableColumnType.Entity,
    modelType: Alert,
    title: "Alert",
    description:
      "Alert that this runbook execution is associated with (if any). Deleting the alert deletes the execution.",
  })
  public alert?: Alert = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateRunbookExecution,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Alert ID",
    description:
      "ID of the alert that triggered or hosts this runbook execution.",
  })
  public alertId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateRunbookExecution,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "scheduledMaintenanceId",
    type: TableColumnType.Entity,
    modelType: ScheduledMaintenance,
    title: "Scheduled Maintenance",
    description:
      "Maintenance event that this runbook execution is associated with (if any).",
  })
  public scheduledMaintenance?: ScheduledMaintenance = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateRunbookExecution,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Scheduled Maintenance ID",
    description:
      "ID of the maintenance event that triggered this runbook execution.",
  })
  public scheduledMaintenanceId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateRunbookExecution,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "triggeredByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Triggered by User",
    description: "User who triggered this runbook execution (if any).",
  })
  public triggeredByUser?: User = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.CreateRunbookExecution,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Triggered by User ID",
    description: "ID of the User who triggered this runbook execution.",
  })
  public triggeredByUserId?: ObjectID = undefined;

  /*
   * What started the run, its details, and the values it was started with.
   * Written by the one start path every run goes through
   * (Server/Utils/Runbook/RunbookStarter), as OneUptime: nobody may set them
   * through the API, so a run cannot claim a trigger it did not have, nor
   * hand its steps inputs nobody sent.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(RunbookTriggerType),
    title: "Trigger",
    description:
      'What started this run: "Manual" (a person, or the API), "Rule" (a runbook rule), "AutoRemediation", "AI" (OneUptime AI), "Schedule" (the runbook\'s schedule) or "Webhook" (a call to the runbook\'s webhook URL). Empty for runs started before it was recorded.',
    example: "Webhook",
  })
  public triggerType?: RunbookTriggerType = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Trigger Details",
    description:
      "More about what started this run: for a scheduled run, the time it was due (scheduledFor) and whether it made up for times OneUptime missed (isCatchUp) or waited for the run before it (waitedForPreviousRun); for a webhook call, the address it came from (callerIp).",
  })
  public triggerDetails?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Inputs",
    description:
      "The values this run was started with: the JSON body of the webhook call that started it. Steps read them as data - Bash as ONEUPTIME_INPUT_<NAME> environment variables, JavaScript as args.inputs - never as script text.",
  })
  public inputs?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditRunbookExecution,
      Permission.RunbookAdmin,
    ],
  })
  @TableColumn({
    type: TableColumnType.Date,
    title: "Started At",
    description: "Time at which this runbook execution started.",
    serverOwned: ServerOwned.Always,
  })
  public startedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditRunbookExecution,
      Permission.RunbookAdmin,
    ],
  })
  @TableColumn({
    type: TableColumnType.Date,
    title: "Completed At",
    description: "Time at which this runbook execution completed.",
    serverOwned: ServerOwned.Always,
  })
  public completedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditRunbookExecution,
      Permission.RunbookAdmin,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Failure Reason",
    description: "Reason this runbook execution failed (if it did).",
    serverOwned: ServerOwned.Always,
  })
  public failureReason?: string = undefined;

  /*
   * The stuck-execution sweep's own (#12157): when this execution, while
   * Running, has outlived the window of the step it is running and the
   * grace period - written by every write that leaves it Running
   * (RunRunbook), and taken away by one that leaves it waiting on a
   * person. Runbook:TimeoutStuckExecutions reads only the executions past
   * theirs, by the index above, where it read the newest hundred Running
   * ones every minute, their steps' outputs with them, and worked out each
   * one's deadline itself.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    title: "Stuck After",
    description:
      "When this execution, while running, is failed as stuck unless it moves on: the time limit of the step it is running, and a grace period. Worked out by OneUptime as the execution runs; empty while it waits on a person, and no longer used once it has ended.",
    serverOwned: ServerOwned.Always,
    volatile: true,
  })
  public stuckAfter?: Date = undefined;

  /*
   * The lost-job sweep's own (#12934): how many times, and when last,
   * OneUptime queued this execution again because its job in the Runbook
   * queue was lost before a worker took it - Valkey restarted, say.
   * Runbook:RequeueLostScheduledRuns writes them, by the index above, and
   * fails a run whose job is lost once more after it was queued again
   * RUNBOOK_LOST_RUN_MAX_REQUEUES times (RunbookLostRuns). The run's page
   * says so, so the project sees why it started late.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Number,
    title: "Requeue Count",
    description:
      "How many times OneUptime queued this execution again because its job in the queue was lost before a worker took it, for example when Valkey restarted. Written by OneUptime alone.",
    isDefaultValueColumn: true,
    defaultValue: 0,
    serverOwned: ServerOwned.Always,
    volatile: true,
  })
  public requeueCount?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunbookExecution,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    title: "Last Requeued At",
    description:
      "When OneUptime last queued this execution again because its job in the queue was lost before a worker took it. Empty when it never was.",
    serverOwned: ServerOwned.Always,
    volatile: true,
  })
  public lastRequeuedAt?: Date = undefined;
}
