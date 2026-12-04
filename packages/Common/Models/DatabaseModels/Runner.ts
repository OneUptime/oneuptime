import Label from "./Label";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import AccessControlColumn from "../../Types/Database/AccessControlColumn";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import SlugifyColumn from "../../Types/Database/SlugifyColumn";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import ServerOwned from "../../Types/Database/ServerOwned";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import UniqueColumnBy from "../../Types/Database/UniqueColumnBy";
import IconProp from "../../Types/Icon/IconProp";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import Version from "../../Types/Version";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import {
  Column,
  Entity,
  Index,
  JoinColumn,
  JoinTable,
  ManyToMany,
  ManyToOne,
} from "typeorm";

export enum RunnerConnectionStatus {
  Connected = "connected",
  Disconnected = "disconnected",
}

@EnableDocumentation()
@TenantColumn("projectId")
@CrudApiEndpoint(new Route("/runner"))
@AccessControlColumn("labels")
@SlugifyColumn("name", "slug")
@Entity({
  name: "Runner",
})
/*
 * The table name stays Runner (renaming it would churn every FK and
 * index for a cosmetic gain); the product name is OneUptime Runner.
 */
@TableMetadata({
  tableName: "Runner",
  singularName: "Runner",
  pluralName: "Runners",
  icon: IconProp.Terminal,
  tableDescription:
    "A self-hosted OneUptime Runner: it executes runbook steps in your own infrastructure, and AI works on it in the code repositories that pick it. Runbook steps and code repositories each pick the Runner that runs them.",
})
@TableAccessControl({
  create: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.RunbookAdmin,
    Permission.CreateRunner,
  ],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.Viewer,
    Permission.RunbookAdmin,
    Permission.RunbookMember,
    Permission.RunbookViewer,
    Permission.ReadRunner,
  ],
  delete: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.RunbookAdmin,
    Permission.DeleteRunner,
  ],
  update: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.RunbookAdmin,
    Permission.EditRunner,
  ],
})
export default class Runner extends BaseModel {
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.CreateRunner,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunner,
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
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.CreateRunner,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunner,
    ],
    update: [],
  })
  /*
   * Empty for a global Runner (isGlobalRunner): one the OneUptime server
   * runs for every project, which no project owns. Every Runner a project
   * creates gets its project here from the tenant it is created in, and
   * RunnerService refuses a Runner that is neither (GlobalRunnerRow).
   */
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of your OneUptime Project in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.CreateRunner,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunner,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.RunbookAdmin,
      Permission.EditRunner,
    ],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Name",
    description:
      'Friendly name for this agent. Names starting with "kubernetes-agent/" are reserved for the in-cluster Runners the Kubernetes agent chart registers, and such a Runner cannot be renamed.',
    example: "prod-eu-west-1-agent",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  @UniqueColumnBy("projectId")
  public name?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.CreateRunner,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunner,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.RunbookAdmin,
      Permission.EditRunner,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Description",
    description: "Optional description for this agent",
    example: "Runs in the production EU cluster; can reach internal services.",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public description?: string = undefined;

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
      Permission.ReadRunner,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    unique: true,
    type: TableColumnType.Slug,
    computed: true,
    title: "Slug",
    description: "Friendly globally unique name for your object",
  })
  @Column({
    nullable: false,
    type: ColumnType.Slug,
    length: ColumnLength.Slug,
  })
  public slug?: string = undefined;

  /*
   * This key IS the Runner's whole identity: presenting it to
   * /runner-ingest/claim-next-job returns claimed work with every runbook
   * secret and credential already substituted in. So reading it is
   * equivalent to reading every secret assigned to that Runner, and it is
   * held to the same bar as administering the Runner itself — Member and
   * Viewer used to be able to read it, which made "Viewer" a path to the
   * project's SSH keys and kubeconfigs.
   *
   * Choosing a key is knowing it, so only those who may read a key may give
   * a Runner one. A Project Member and Create Runner used to be able to
   * create a Runner with a key of their own choosing, and Edit Runner to
   * change a Runner's key to one - and then run a Runner of their own as it,
   * on a host of their choosing, with every job and secret sent to it, the
   * key they may not read notwithstanding.
   *
   * So the update list is the read list. The create list is the table's,
   * because a create that chooses no key is given one OneUptime generates
   * (RunnerService.onBeforeCreate), which the column check after the hooks
   * weighs as the caller's; a create that chooses one is refused for anyone
   * not on the read list (RunnerService.assertMayChooseKey).
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.CreateRunner,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.RunbookAdmin,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.RunbookAdmin,
    ],
  })
  @TableColumn({
    secret: true,
    encrypted: true,
    presentedKey: true,
    required: false,
    unique: true,
    type: TableColumnType.ShortText,
    title: "Agent Key",
    description:
      "Secret key the agent presents on every request. Anyone who can read this key can claim work as this Runner and receive its secrets in plaintext. Never share it; reset it to revoke the agent. Leave it out and OneUptime generates one.",
  })
  @Column({
    type: ColumnType.ShortText,
    nullable: false,
    unique: true,
  })
  public key?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.CreateRunner,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunner,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Version,
    title: "Runner Version",
    description:
      "Self-reported version of the Runner binary. Updated on each heartbeat.",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.Version,
    length: ColumnLength.Version,
    transformer: Version.getDatabaseTransformer(),
  })
  /*
   * The label reads "Runner Version", but the property — and therefore the
   * column, the /api/runner field and the POST /heartbeat body key — stays
   * agentVersion. Runners are customer-pulled containers on their own upgrade
   * cadence, so an un-redeployed Runner keeps posting agentVersion long after
   * the server ships. Renaming the key would fail silently: RunnerIngress only
   * writes the column when the body carries a non-empty string, so the
   * heartbeat would still return 200 and the Runner would still show as
   * connected, with a version frozen at whatever it last reported.
   */
  public agentVersion?: Version = undefined;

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
      Permission.ReadRunner,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.Date,
    title: "Last Alive",
    description: "Most recent heartbeat from this agent.",
    canReadOnRelationQuery: true,
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public lastAlive?: Date = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.CreateRunner,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunner,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(RunnerConnectionStatus),
    title: "Connection Status",
    description: "Connected if the agent has heartbeated recently.",
    canReadOnRelationQuery: true,
    serverOwned: ServerOwned.Always,
  })
  @Column({
    type: ColumnType.ShortText,
    nullable: true,
    unique: false,
  })
  public connectionStatus?: RunnerConnectionStatus = undefined;

  /*
   * While the Runner is offline - silent for the alive window of the time
   * OneUptime was receiving - when Workers Runner:UpdateLiveStatus last found
   * it so (#12963, Types/Runner/RunnerOfflineEpisode): set when it goes
   * offline (and its owners are told), moved on when it is silent again
   * after a heartbeat, and cleared once it is back (and they are told so).
   * Null while it is online. Only OneUptime writes it.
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
      Permission.ReadRunner,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.Date,
    title: "Marked Offline At",
    description:
      "While the Runner is offline, when OneUptime last found it silent. Empty while it is online.",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public markedOfflineAt?: Date = undefined;

  /*
   * Capabilities this Runner is allowed to serve. They mirror the
   * ONEUPTIME_RUNNER_ENABLE_* toggles the container runs with: the
   * container decides what it polls for, and these columns tell the
   * dashboard what to expect (and let an operator revoke a capability
   * centrally without touching the host).
   *
   * AI code fixes are not a switch here: a code repository picks the Runner
   * AI works in it on (CodeRepository.runnerId), and a Runner takes code
   * work exactly while a repository of its project picks it
   * (Types/Runner/CodeRepositoryRunner).
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.CreateRunner,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunner,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.RunbookAdmin,
      Permission.EditRunner,
    ],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    title: "Runs Runbooks",
    description:
      "Whether this Runner executes runbook steps. On by default — this is why most Runners are installed. It cannot be turned on for an in-cluster Runner the Kubernetes agent chart registered, which runs kubectl only.",
    defaultValue: true,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: true,
  })
  public canRunRunbooks?: boolean = undefined;

  /*
   * Consent for OneUptime AI's commands: with this off, the server never
   * serves this Runner an AiRemediation-origin job. It is no longer a switch
   * anyone turns: picking the Runner for OneUptime AI's commands is the
   * consent, and OneUptime turns this on when that happens
   * (Server/Utils/Runner/RunnerAiCommandsPick) - an auto remediation rule
   * picks it as its Runner. (A Kubernetes cluster's AI settings binding one
   * did too, while a Runner outside a cluster reached it with a Kubernetes
   * runbook credential; runbook credentials were removed.) The in-cluster
   * Runner the Kubernetes agent chart registers has it on for its own
   * cluster, and a global Runner never has it. Which Runners a
   * rule's commands target is read from the rule (its Runner), never from
   * this column, so a Runner it is on for runs commands only for what picked
   * it.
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
      Permission.ReadRunner,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    title: "Runs AI Remediation Commands",
    description:
      "Whether OneUptime AI may run commands through this Runner: read-only kubectl while investigating a cluster it is bound to, and policy-checked remediation commands (Bash, kubectl) that either match an allowlist or wait for one-click human approval. Set by OneUptime: on once an auto remediation rule picks this Runner, and on for the in-cluster Runner the Kubernetes agent chart installs.",
    defaultValue: false,
    isDefaultValueColumn: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public canRunAiCommands?: boolean = undefined;

  /*
   * Whether the Runner takes OneUptime AI's code fixes, as it said on its
   * last heartbeat: false while its host turns them off
   * (ONEUPTIME_RUNNER_ENABLE_CODE_FIXES=false), and for the in-cluster
   * Runner the Kubernetes agent chart installed, which never runs them.
   * Empty for a Runner of a release that does not say: OneUptime then goes
   * by its release (Types/Runner/RunnerCodeFixes, the one reader of this
   * column), so a repository is never told a Runner is there to take its
   * fixes when it is not. Written by the heartbeat alone (RunnerIngress), never
   * by anyone in a project: the server's grant (the heartbeat's capability)
   * is the switch; this is what the Runner's own side does with it.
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
      Permission.ReadRunner,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Boolean,
    title: "Takes AI Code Fixes",
    description:
      "Whether this Runner takes OneUptime AI's code fixes, as it said on its last heartbeat. Empty for a Runner of a release that does not say.",
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
  })
  public takesCodeFixes?: boolean = undefined;

  /*
   * Whether a global Runner takes OneUptime AI's code fixes - the server's
   * switch, set by a master admin on the Admin Dashboard's Global Runners
   * page. On by default, as every global Runner has taken them since
   * 14.0.94. Off, the server never grants it code fixes (its heartbeat's
   * capability), its key proves no code-fix identity (CodeFixAgentAuth), so
   * it is handed no run and no repository token, and it is not counted for
   * a repository's work (Types/Runner/RunnerCodeFixes): it runs JavaScript
   * steps only. Its host's ONEUPTIME_RUNNER_ENABLE_CODE_FIXES=false only
   * stops that host from asking; this is what a multi-tenant install keeps
   * repository tokens off the hosts that run every project's JavaScript
   * with.
   *
   * Read for a global Runner alone: a project's Runner takes code work
   * while a code repository picks it (Types/Runner/CodeRepositoryRunner).
   * Written by no one in a project (create and update are OneUptime's and a
   * master admin's), so no project can turn a global Runner's code fixes on
   * or off.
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
      Permission.ReadRunner,
    ],
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    title: "Runs AI Code Fixes",
    description:
      "For a global Runner: whether it takes OneUptime AI's code fixes, with a token for each repository. On by default; a master admin turns it off.",
    defaultValue: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: true,
  })
  public canRunCodeFixes?: boolean = undefined;

  /*
   * A global Runner: one the OneUptime server runs for every project, with
   * no project of its own (projectId is empty). A master admin creates it
   * under Admin Dashboard -> Settings -> Global Runners and starts the
   * Runner image with its id and key, as any Runner is started; on
   * OneUptime Cloud, OneUptime runs them.
   *
   * It runs only what can be kept apart project by project on a shared
   * host (GlobalRunnerWork): a JavaScript step, in a sandbox of its own
   * that reaches the internet and nothing else. A step that picked no
   * Runner runs on one (GlobalRunnerChoice), unless its project turned
   * global Runners off. Never written by anyone but OneUptime and a master
   * admin, so no project can turn its own Runner into one.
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
      Permission.ReadRunner,
    ],
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "Global Runner",
    description:
      "Whether OneUptime runs this Runner for every project. Global Runners run JavaScript steps in a sandbox that can reach the internet but not your network. Only a master admin creates them.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    unique: false,
    default: false,
  })
  public isGlobalRunner?: boolean = undefined;

  /*
   * The project's default Runner: a runbook step that picks no Runner of
   * its own runs on it, in place of the Global Runner (Types/Runner/
   * RunnerChoice, the default order). One per project at most: making a
   * Runner the default takes it from the project's other Runners, once the
   * write succeeded (RunnerService, ProjectDefaultRow). Only a Runner that
   * runs runbook steps may be it - never a global Runner, nor the
   * in-cluster Runner the Kubernetes agent chart installed
   * (Types/Runner/ProjectDefaultRunner). Off for every Runner until someone
   * makes one the default, so no step moves by itself; written by those who
   * edit Runners, from Runbooks -> Runners and the Runner's own page.
   *
   * Every creator of a Runner may give it a value on create - the table's
   * create list: a client that sends what the API publishes sends false
   * with every create, as the Terraform provider does. A Runner is created
   * AS the default only by someone who may make one the default, the
   * update list below (RunnerService.assertMayCreateAsProjectDefault):
   * Create Runner alone, like a Project Member, never makes the Runner it
   * creates the one every step that picks no Runner runs on.
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.CreateRunner,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunner,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.RunbookAdmin,
      Permission.EditRunner,
    ],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    title: "Project Default",
    description:
      "Whether this is the project's default Runner: runbook steps that pick no Runner run on it instead of the Global Runner.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    unique: false,
    default: false,
  })
  public isProjectDefault?: boolean = undefined;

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
      Permission.ReadRunner,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Host Info",
    description:
      "Self-reported host info (hostname, OS, arch). Updated on each heartbeat.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public hostInfo?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.CreateRunner,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunner,
    ],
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
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.CreateRunner,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunner,
    ],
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

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.CreateRunner,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.RunbookAdmin,
      Permission.RunbookMember,
      Permission.RunbookViewer,
      Permission.ReadRunner,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.RunbookAdmin,
      Permission.EditRunner,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: Label,
    title: "Labels",
    description: "Labels to group and filter by.",
  })
  @ManyToMany(
    () => {
      return Label;
    },
    { eager: false },
  )
  @JoinTable({
    name: "RunnerLabel",
    inverseJoinColumn: {
      name: "labelId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "runnerId",
      referencedColumnName: "_id",
    },
  })
  public labels?: Array<Label> = undefined;
}
