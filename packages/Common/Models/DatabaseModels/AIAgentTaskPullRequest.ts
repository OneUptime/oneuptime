import AIAgent from "./AIAgent";
import CodeRepository from "./CodeRepository";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import URL from "../../Types/API/URL";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import { getBigIntDatabaseTransformer } from "../../Types/Database/BigIntColumnTransformer";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import ServerOwned from "../../Types/Database/ServerOwned";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import PullRequestState from "../../Types/CodeRepository/PullRequestState";
import FixPullRequestCiStatus from "../../Types/AI/FixPullRequestCiStatus";
import FixVerificationStatus from "../../Types/AI/FixVerificationStatus";
import FixProductionStatus from "../../Types/AI/FixProductionStatus";
import FixProductionCheck from "../../Types/AI/FixProductionCheck";
import FixProductionBaseline from "../../Types/AI/FixProductionBaseline";
import { Column, Entity, Index, JoinColumn, ManyToOne } from "typeorm";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";

@EnableDocumentation()
@TableBillingAccessControl({
  create: PlanType.Growth,
  read: PlanType.Growth,
  update: PlanType.Growth,
  delete: PlanType.Growth,
})
@TenantColumn("projectId")
@CrudApiEndpoint(new Route("/ai-agent-task-pull-request"))
@Entity({
  name: "AIAgentTaskPullRequest",
})
@TableMetadata({
  tableName: "AIAgentTaskPullRequest",
  singularName: "AI Agent Task Pull Request",
  pluralName: "AI Agent Task Pull Requests",
  icon: IconProp.Code,
  tableDescription: "Pull requests created by AI agents during task execution.",
})
@TableAccessControl({
  create: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.CreateProjectAIAgentTask,
  ],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.Viewer,
    Permission.ReadProjectAIAgentTask,
  ],
  delete: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.DeleteProjectAIAgentTask,
  ],
  update: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.EditProjectAIAgentTask,
  ],
})
export default class AIAgentTaskPullRequest extends BaseModel {
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.CreateProjectAIAgentTask,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Entity,
    required: true,
    modelType: Project,
    manyToOneRelationColumn: "projectId",
    title: "Project",
    description: "Project this pull request belongs to.",
  })
  @ManyToOne(
    () => {
      return Project;
    },
    {
      cascade: false,
      eager: false,
      nullable: false,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "projectId" })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.CreateProjectAIAgentTask,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the project this pull request belongs to.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.CreateProjectAIAgentTask,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "AI Run ID",
    description:
      "ID of the AIRun (runType CodeFix) this pull request was opened by.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public aiRunId?: ObjectID = undefined;

  /*
   * The incidents and alerts a pull request OneUptime AI opened from a chat
   * carries (#9186): the chat's subject - the incident or alert whose AI
   * conversation it is, or the one Ask AI was asked about. Its title and
   * description are the model's, written in that chat. Read by
   * AIRunOutputReadFilter beside the run it names (a CodeFix run's pull
   * request is read through its run, which carries what its task carries):
   * one carrying a private incident or alert is read only by those who may
   * read it, one carrying a record that is gone only by Project Owners and
   * Project Admins. Written by OneUptime only.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Carried Incident IDs",
    description:
      "IDs of the incidents this pull request carries: the subject of the AI chat it was opened from.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public carriedIncidentIds?: Array<string> = undefined;

  // The alert counterpart of carriedIncidentIds.
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Carried Alert IDs",
    description:
      "IDs of the alerts this pull request carries: the subject of the AI chat it was opened from.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public carriedAlertIds?: Array<string> = undefined;

  /*
   * The security case this pull request fixes (#10347): Fix With AI opened
   * it from the case's playbook, and its run carries the case
   * (AIRun.triggeredBySecurityCaseId), so the case finds its fixes and its
   * Fix step's check reads whether one shipped and the attack is turned
   * away since. Only the case's id: what the case says is for the people
   * who may read the case. Written by OneUptime only.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Security Case ID",
    description:
      "ID of the security case this pull request fixes, when Fix With AI opened it from the case.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public securityCaseId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.CreateProjectAIAgentTask,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  /*
   * Nullable since 2026-07-15: a pull request can now originate from an AI
   * chat turn, which has no AIAgent behind it (the agent record belongs to the
   * autonomous fix worker). A null aiAgent therefore means "authored from
   * chat", and every consumer must tolerate it — SyncPullRequestStates already
   * guards on aiRunId for the same reason.
   */
  @TableColumn({
    type: TableColumnType.Entity,
    required: false,
    modelType: AIAgent,
    manyToOneRelationColumn: "aiAgentId",
    title: "AI Agent",
    description:
      "AI Agent that created this pull request. Null when it was proposed from an AI chat conversation.",
  })
  @ManyToOne(
    () => {
      return AIAgent;
    },
    {
      cascade: false,
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "aiAgentId" })
  public aiAgent?: AIAgent = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.CreateProjectAIAgentTask,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "AI Agent ID",
    description:
      "ID of the AI Agent that created this pull request. Null when it was proposed from an AI chat conversation.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public aiAgentId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.CreateProjectAIAgentTask,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Entity,
    required: false,
    modelType: CodeRepository,
    manyToOneRelationColumn: "codeRepositoryId",
    title: "Code Repository",
    description: "Code Repository this pull request was created in.",
  })
  @ManyToOne(
    () => {
      return CodeRepository;
    },
    {
      cascade: false,
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "codeRepositoryId" })
  public codeRepository?: CodeRepository = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.CreateProjectAIAgentTask,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Code Repository ID",
    description: "ID of the Code Repository this pull request was created in.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public codeRepositoryId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.CreateProjectAIAgentTask,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.EditProjectAIAgentTask,
    ],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Title",
    description: "Title of the pull request.",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public title?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.CreateProjectAIAgentTask,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.EditProjectAIAgentTask,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Description",
    description: "Description/body of the pull request.",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
  })
  public description?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.CreateProjectAIAgentTask,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.EditProjectAIAgentTask,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongURL,
    canReadOnRelationQuery: true,
    title: "Pull Request URL",
    description: "URL to the pull request on the hosting platform.",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongURL,
    transformer: URL.getDatabaseTransformer(),
  })
  public pullRequestUrl?: URL = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.CreateProjectAIAgentTask,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @Index()
  @TableColumn({
    required: false,
    type: TableColumnType.BigPositiveNumber,
    canReadOnRelationQuery: true,
    title: "Pull Request ID",
    description: "The unique ID of the pull request from the hosting platform.",
  })
  @Column({
    nullable: true,
    /*
     * bigint: GitHub's pull request IDs passed 2^31 long ago (4885508095 is
     * a real one), so an integer column refused every pull request the agent
     * opened and the run reported "Failed to record pull request" for work
     * it had done.
     */
    type: ColumnType.BigPositiveNumber,
    transformer: getBigIntDatabaseTransformer(),
  })
  public pullRequestId?: number = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.CreateProjectAIAgentTask,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @Index()
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    canReadOnRelationQuery: true,
    title: "Pull Request Number",
    description: "The pull request number (e.g., #123).",
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public pullRequestNumber?: number = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.CreateProjectAIAgentTask,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.EditProjectAIAgentTask,
    ],
  })
  @Index()
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(PullRequestState),
    canReadOnRelationQuery: true,
    title: "State",
    description: "Current state of the pull request (open, closed, merged).",
    serverOwned: ServerOwned.AfterCreate,
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    default: PullRequestState.Open,
  })
  public pullRequestState?: PullRequestState = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(FixPullRequestCiStatus),
    canReadOnRelationQuery: true,
    title: "CI Status",
    description:
      "Rolled-up conclusion of the repository's own CI check runs on this pull request (Pending, Green, Red, ExpectedFailureObserved for should-fail regression-test PRs, NoCiConfigured). Null until the sync job first polls check runs. Written by AIAgent:SyncPullRequestStates — never by users.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public ciStatus?: FixPullRequestCiStatus = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.Date,
    title: "CI Status At",
    description: "When the CI status last changed.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public ciStatusAt?: Date = undefined;

  /*
   * When AIAgent:SyncPullRequestStates next reads this open pull request
   * from its host (#12368). Empty - never read, or from before - is due
   * now. On GitHub, whose pull request webhook says when one merges,
   * closes or gets new commits (GitHubFixPullRequestEvents), a day after a
   * read, or the next run while its CI runs; on other hosts, the next run.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.Date,
    title: "Next Sync At",
    description:
      "When OneUptime next reads this open pull request's state and CI from its host. Empty: on the next sync. Written by OneUptime, never by users.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public nextSyncAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(FixVerificationStatus),
    canReadOnRelationQuery: true,
    title: "Runner Verification Status",
    description:
      "Outcome of the Runner-side build/test verification that ran against the fix BEFORE this pull request opened (Passed, Failed, Skipped when the repository has no verification commands configured). Distinct from CI Status, which mirrors the repository's own CI checks after the PR exists. Written by the Runner at record time — never by users.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public runnerVerificationStatus?: FixVerificationStatus = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.LongText,
    title: "Runner Verification Summary",
    description:
      "Human-readable summary of the Runner-side verification (which commands ran, what failed, how many repair attempts were used). Written by the Runner at record time.",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public runnerVerificationSummary?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Merge Commit SHA",
    description:
      "The commit GitHub merged the pull request as. The fix is in production once a recorded deploy contains this commit. Written by the server when the pull request merges.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public mergeCommitSha?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Merged At",
    description: "When GitHub merged the pull request. Written by the server.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public mergedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(FixProductionStatus),
    title: "Production Status",
    description:
      "Whether the merged fix worked in production: AwaitingDeploy, Watching, Verified, Regressed or Unverifiable. Written by the server, which watches what the fix was for (Production Check) once a recorded deploy contains the fix.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public productionStatus?: FixProductionStatus = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.Date,
    title: "Production Status At",
    description:
      "When the production status last changed. Written by the server.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public productionStatusAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Deployed At",
    description:
      "When the first recorded deploy that contains the fix ran. Written by the server.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public deployedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Deployed Version",
    description:
      "The version that deploy reported, when it reported one. Written by the server.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public deployedVersion?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Deployed Commit SHA",
    description:
      "The commit that deploy ran: the fix's merge commit or a later one. Written by the server.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public deployedCommitSha?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.LongText,
    title: "Production Summary",
    description:
      "What the production check found, in a sentence: the deploy that shipped the fix and what it measured before and since. Written by the server.",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public productionSummary?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(FixProductionCheck),
    title: "Production Check",
    description:
      "What production is watched for once the fix merges: Exception (the exception stops), Performance (the operation it names gets faster), Recurrence (the monitor stops raising incidents or alerts) or Telemetry (the spans and log fields it adds arrive). Empty on a watched fix of an exception from before the column existed. Written by the server when the pull request merges.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public productionCheck?: FixProductionCheck = undefined;

  /*
   * What the production check measured before the merge
   * (Types/AI/FixProductionBaseline). Server-only like AIRun.taskContext:
   * it holds span names, attribute keys and log bodies, whose telemetry
   * read permissions are narrower than this table's.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Production Baseline",
    description:
      "Internal: what the production check measured in the time before the merge - the p99 of the operation a performance fix names, how often the monitor raised incidents or alerts, or what a telemetry improvement adds that was not there yet. Written by the server on the fix's first check.",
  })
  @Column({
    nullable: true,
    type: ColumnType.JSON,
  })
  public productionBaseline?: FixProductionBaseline = undefined;

  /*
   * The pull request's two branches, as its host names them. A branch name
   * is an identifier, so it is stored whole: a name cut to fit is another
   * branch. Both are LongText, 500 characters, which holds any branch
   * GitHub takes (255 bytes for the whole ref, and a name never has more
   * characters than bytes) and any branch a code task starts from
   * (CODE_TASK_LIMITS.maxBranchNameLength). At ShortText's 100 a longer
   * branch failed the record, so the open-PR cap never counted the pull
   * request and the PR state sync never tracked it.
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.CreateProjectAIAgentTask,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    title: "Head Branch",
    description: "The branch name of the pull request (source branch).",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public headRefName?: string = undefined;

  // Stored whole, in a column as wide as headRefName's (see there).
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.CreateProjectAIAgentTask,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    title: "Base Branch",
    description: "The target branch for the pull request.",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public baseRefName?: string = undefined;

  /*
   * The repository's owner, copied whole from
   * CodeRepository.organizationName, in a column as wide as that one (see
   * there): a GitLab group's full path runs to 5,375 characters.
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.CreateProjectAIAgentTask,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: true,
    title: "Repository Organization",
    description: "Organization or username that owns the repository.",
  })
  @Column({
    nullable: true,
    type: ColumnType.VeryLongText,
  })
  public repoOrganizationName?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.CreateProjectAIAgentTask,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProjectAIAgentTask,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Repository Name",
    description: "Name of the repository.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public repoName?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.ProjectOwner, Permission.ProjectAdmin],
    update: [],
  })
  @TableColumn({ type: TableColumnType.Entity, modelType: User })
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
    read: [Permission.ProjectOwner, Permission.ProjectAdmin],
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
