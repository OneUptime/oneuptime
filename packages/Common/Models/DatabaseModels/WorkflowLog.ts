import Project from "./Project";
import User from "./User";
import Workflow from "./Workflow";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import OwnedThrough from "../../Types/Database/AccessControl/OwnedThrough";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import CanAccessIfCanReadOn from "../../Types/Database/CanAccessIfCanReadOn";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TimeOrderedIds from "../../Types/Database/TimeOrderedIds";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import WorkflowStatus from "../../Types/Workflow/WorkflowStatus";
import { WorkflowRunAs } from "../../Types/Workflow/WorkflowRunAs";

@EnableDocumentation()
@CanAccessIfCanReadOn("workflow")
@TenantColumn("projectId")
@TableAccessControl({
  create: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.CreateWorkflowLog,
  ],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.Viewer,
    Permission.WorkflowAdmin,
    Permission.WorkflowMember,
    Permission.WorkflowViewer,
    Permission.ReadWorkflowLog,
  ],
  delete: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.DeleteWorkflowLog,
  ],
  update: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.EditWorkflowLog,
  ],
})
@CrudApiEndpoint(new Route("/workflow-log"))
@OwnedThrough("workflowId", Workflow)
@TimeOrderedIds()
@TableMetadata({
  tableName: "WorkflowLog",
  singularName: "Workflow Log",
  pluralName: "Workflow Logs",
  icon: IconProp.Logs,
  tableDescription: "Logs of the workflows executed",
})
/*
 * Worker sweep for scheduled/timed-out runs
 * Per-project workflow logs list, newest first (#11747)
 */
/*
 * ("createdAt") for the daily purge by age (OlderRowsPurge), which reads
 * every project's rows written before its cutoff. A B-tree, not BRIN: once
 * purged pages are written again, a BRIN range keeps its oldest minimum and
 * the read visits it anyway (#12736).
 */
export default class WorkflowLog extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.WorkflowAdmin,
      Permission.WorkflowMember,
      Permission.WorkflowViewer,
      Permission.ReadWorkflowLog,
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
      Permission.WorkflowAdmin,
      Permission.WorkflowMember,
      Permission.WorkflowViewer,
      Permission.ReadWorkflowLog,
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
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.WorkflowAdmin,
      Permission.WorkflowMember,
      Permission.WorkflowViewer,
      Permission.ReadWorkflowLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "workflowId",
    type: TableColumnType.Entity,
    modelType: Workflow,
    title: "Workflow",
    description: "Workflow this logs belong to",
  })
  public workflow?: Workflow = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.WorkflowAdmin,
      Permission.WorkflowMember,
      Permission.WorkflowViewer,
      Permission.ReadWorkflowLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Workflow ID",
    description: "ID of Workflow this logs belong to",
  })
  public workflowId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.WorkflowAdmin,
      Permission.WorkflowMember,
      Permission.WorkflowViewer,
      Permission.ReadWorkflowLog,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    title: "Logs",
    description: "Logs",
  })
  public logs?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.WorkflowAdmin,
      Permission.WorkflowMember,
      Permission.WorkflowViewer,
      Permission.ReadWorkflowLog,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.WorkflowStatus,
    title: "Workflow Status",
    description: "Status of this workflow",
  })
  public workflowStatus?: WorkflowStatus = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.WorkflowAdmin,
      Permission.WorkflowMember,
      Permission.WorkflowViewer,
      Permission.ReadWorkflowLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    title: "Started At",
    description: "When did this workflow start",
  })
  public startedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.WorkflowAdmin,
      Permission.WorkflowMember,
      Permission.WorkflowViewer,
      Permission.ReadWorkflowLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    title: "Completed At",
    description: "When did this workflow complete",
  })
  public completedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.WorkflowAdmin,
      Permission.WorkflowMember,
      Permission.WorkflowViewer,
      Permission.ReadWorkflowLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    title: "Resume At",
    description:
      "When this workflow run is scheduled to resume after a Sleep step (only set while the run is Waiting).",
  })
  public resumeAt?: Date = undefined;

  /*
   * Internal. Serialized execution state (pending steps, executed steps and
   * accumulated component return values) used to resume a workflow run after a
   * Sleep step. Never exposed via the API.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    isDefaultValueColumn: false,
    type: TableColumnType.JSON,
    title: "Resume Data",
    description:
      "Internal serialized execution state used to resume a workflow run after a Sleep step.",
  })
  public resumeData?: JSONObject = undefined;

  /*
   * What each step of the run did, as data rather than as lines in `logs`:
   * the component, its resolved arguments, what it returned, which out port it
   * took and how long it took. Readable by anyone who can read the log itself,
   * because it is the same information in a shape that can be rendered as a
   * list of steps instead of a wall of text.
   *
   * Sensitive arguments and return values are redacted before they get here,
   * by the same rules that redact them in `logs`.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.WorkflowAdmin,
      Permission.WorkflowMember,
      Permission.WorkflowViewer,
      Permission.ReadWorkflowLog,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    isDefaultValueColumn: false,
    type: TableColumnType.JSON,
    title: "Step Trace",
    description:
      "Structured per-step record of this run: arguments, return values, the port taken and timing.",
  })
  public stepTrace?: JSONObject = undefined;

  /*
   * A run a person started by hand from the Builder - Run Workflow or Run
   * just this step - while the workflow was turned off. Off pauses the
   * workflow's trigger, not a person testing it, so such a run goes ahead:
   * its steps run for real, as in any run, and it is marked so that it is
   * never mistaken for one its trigger started (Types/Workflow/
   * WorkflowEnabled). OneUptime sets it when it queues the run; no request
   * writes it. False for every run before this column existed: a workflow
   * that was off did not run at all then.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.WorkflowAdmin,
      Permission.WorkflowMember,
      Permission.WorkflowViewer,
      Permission.ReadWorkflowLog,
    ],
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Test Run",
    description:
      "True for a run a person started by hand from the Builder while the workflow was turned off. Its steps ran for real; the workflow's trigger stayed paused.",
    defaultValue: false,
  })
  public isTestRun?: boolean = undefined;

  /*
   * Internal. What this run's trigger started with, as JSON text, so a person
   * can run it again with the same values (Types/Workflow/WorkflowRunAgain).
   * The step trace is no substitute: it is cut short and has secrets taken out.
   * Text rather than jsonb, so the payload comes back as it was sent, its keys
   * in their order. A payload can hold anything, so it is encrypted at rest and
   * read by nobody but the route that starts the new run, and the runner of a
   * run whose queue job was too large to carry it (App:
   * Workflow/Utils/WorkflowRunArguments).
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Trigger Values",
    description:
      "Internal copy of what the run's trigger started with, used to run it again. Encrypted at rest and never returned by the API.",
  })
  public triggerValues?: string = undefined;

  /*
   * Whether this run can be run again: triggerValues holds what it started
   * with. False for a test of one step, for a run that started with too much to
   * keep, and for every run from before this column existed.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.WorkflowAdmin,
      Permission.WorkflowMember,
      Permission.WorkflowViewer,
      Permission.ReadWorkflowLog,
    ],
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Can Run Again",
    description:
      "True when OneUptime kept what this run started with, so a person can run the workflow again with the same values.",
    defaultValue: false,
  })
  public canRunAgain?: boolean = undefined;

  /*
   * The person who started this run by hand from the Builder, with Run
   * Workflow or Run just this step, whether the workflow was on or off. Empty
   * for a run its trigger or another workflow started. OneUptime records it
   * when it queues the run (UserAttribution: no request writes it).
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.WorkflowAdmin,
      Permission.WorkflowMember,
      Permission.WorkflowViewer,
      Permission.ReadWorkflowLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "startedByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Started by User",
    description:
      "The person who started this run by hand from the Builder, with Run Workflow or Run just this step. Empty for a run its trigger or another workflow started.",
  })
  public startedByUser?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.WorkflowAdmin,
      Permission.WorkflowMember,
      Permission.WorkflowViewer,
      Permission.ReadWorkflowLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Started by User ID",
    description:
      "ID of the person who started this run by hand from the Builder. Empty for a run its trigger or another workflow started.",
  })
  public startedByUserId?: ObjectID = undefined;

  /*
   * What this run's steps acted as (Types/Workflow/WorkflowRunAs, #9695):
   * the workflow's Run As when the run started, or when it carried on after
   * a Sleep step. OneUptime records it as the run starts; no request writes
   * it. Empty for a run that never got that far, and for every run from
   * before Run As existed, which all ran as Default.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.WorkflowAdmin,
      Permission.WorkflowMember,
      Permission.WorkflowViewer,
      Permission.ReadWorkflowLog,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(WorkflowRunAs),
    computed: true,
    title: "Ran As",
    description:
      "What the run's steps could do in the project: Default, ProjectOwner or CustomRole (runAsCustomRoleName names the role). Set by OneUptime as the run starts.",
    example: WorkflowRunAs.Default,
  })
  public runAs?: WorkflowRunAs = undefined;

  /*
   * The custom role the run acted as, by the name it had then, so the run
   * still says what it ran as once the role is renamed or deleted.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.WorkflowAdmin,
      Permission.WorkflowMember,
      Permission.WorkflowViewer,
      Permission.ReadWorkflowLog,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    computed: true,
    title: "Ran As Custom Role",
    description:
      "The name of the custom role the run's steps acted as, as it was when the run started. Empty unless the run ran as a custom role.",
    example: "Team Provisioner",
  })
  public runAsCustomRoleName?: string = undefined;

  /*
   * The person whose permissions a run that acted as more than Default ran
   * with (Workflow.runAsGivenByUserId when it started). Empty for a run
   * that acted as Default.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.WorkflowAdmin,
      Permission.WorkflowMember,
      Permission.WorkflowViewer,
      Permission.ReadWorkflowLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "runAsGivenByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Ran As Given by User",
    description:
      "The person whose permissions the run ran with, when it ran as more than Default.",
  })
  public runAsGivenByUser?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.WorkflowAdmin,
      Permission.WorkflowMember,
      Permission.WorkflowViewer,
      Permission.ReadWorkflowLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Ran As Given by User ID",
    description:
      "ID of the person whose permissions the run ran with, when it ran as more than Default.",
  })
  public runAsGivenByUserId?: ObjectID = undefined;

  /*
   * The project API key whose permissions a run that acted as more than
   * Default ran with, when a key gave them (#9765: Workflow
   * .runAsGivenByApiKeyId when it started), with the key's name then, so the
   * run still says which key it was once the key is renamed or deleted.
   * Kept as the run read it, with no key to ApiKey: a run's record is
   * history, and deleting a key leaves its runs as they were.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.WorkflowAdmin,
      Permission.WorkflowMember,
      Permission.WorkflowViewer,
      Permission.ReadWorkflowLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    computed: true,
    title: "Ran As Given by API Key ID",
    description:
      "ID of the project API key whose permissions the run ran with, when it ran as more than Default and a key gave them.",
  })
  public runAsGivenByApiKeyId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.WorkflowAdmin,
      Permission.WorkflowMember,
      Permission.WorkflowViewer,
      Permission.ReadWorkflowLog,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    computed: true,
    title: "Ran As Given by API Key Name",
    description:
      "The name of the project API key whose permissions the run ran with, as it was when the run started. Empty unless a key gave them.",
    example: "Terraform",
  })
  public runAsGivenByApiKeyName?: string = undefined;
}
