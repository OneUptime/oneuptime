import Project from "./Project";
import SecurityAutomaticResponsePolicy from "./SecurityAutomaticResponsePolicy";
import SecurityCase from "./SecurityCase";
import SecurityPlaybookRun from "./SecurityPlaybookRun";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableAuditLog from "../../Types/Database/EnableAuditLog";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import {
  SecurityBlockAction,
  SecurityBlockIndicatorType,
  SecurityBlockReach,
  SecurityBlockSource,
  SecurityBlockState,
} from "../../Types/SecurityBlocklist/SecurityBlock";
import { Column, Entity, Index, JoinColumn, ManyToOne } from "typeorm";

/*
 * ONE THING THE PROJECT BLOCKS (#10338): an address or a range, blocked or
 * challenged at the edge - or everywhere, on every machine too - or a
 * domain, a URL or a file blocked on every machine (#10346), until it
 * expires or someone lifts it - and why, and who or what blocked it. The
 * Blocklist page lists them; a playbook, an automatic response, OneUptime
 * AI and the API add them through the same service (SecurityBlockService),
 * which refuses a protected or own address, domain or file, a range wider
 * than the largest one, and a value an active block already covers.
 *
 * A block is the desired state: the reconciler applies it at every
 * destination that enforces the blocklist and keeps it there, one
 * SecurityBlockEnforcement row per destination, and takes it away once the
 * block ends. A block nothing holds is not enforced, and reads so.
 *
 * Blocking is the Member tier's, as running a playbook is: Project Owner,
 * Project Admin, Security Admin and Security Member block and lift, and
 * Security Viewer reads. A block that stays until someone lifts it, and a
 * range wider than the largest one, are a Security Admin's to make (the
 * service checks the person). A block is never deleted: lifting it is how it
 * ends, and the record of it is how a case - and the next block of the same
 * address - says it was blocked before.
 *
 * Every block, lift, extension and expiry is in the project's audit log, by
 * the value it blocks, and on the case's timeline when there is a case.
 */
const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.SecurityViewer,
  Permission.ReadSecurityBlock,
];

const createPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.CreateSecurityBlock,
];

const updatePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.EditSecurityBlock,
];

// Columns a block is made with, and never changes.
const createOnlyColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: createPermissions,
  read: readPermissions,
  update: [],
};

// Columns made with the block and changed while it is active: its end, its reason.
const editableColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: createPermissions,
  read: readPermissions,
  update: updatePermissions,
};

// Columns OneUptime writes; people read them.
const serverColumnAccess: {
  create: Array<Permission>;
  read: Array<Permission>;
  update: Array<Permission>;
} = {
  create: [],
  read: readPermissions,
  update: [],
};

@EnableDocumentation()
@EnableAuditLog({
  // An entry is named by the address it blocks: 35.205.11.131.
  resourceNameColumns: ["value"],
})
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
  delete: [],
  update: updatePermissions,
})
@CrudApiEndpoint(new Route("/security-block"))
@Entity({
  name: "SecurityBlock",
})
@TableMetadata({
  tableName: "SecurityBlock",
  singularName: "Block",
  pluralName: "Blocks",
  icon: IconProp.NoSymbol,
  tableDescription:
    "The IP addresses, ranges, domains, URLs and files the project blocks: why, until when, and where each block is enforced.",
  displayNameColumn: "value",
})
/*
 * One active block per value and reach: a second block of the same value,
 * enforced in the same places, is refused while the first is active,
 * however two requests race (the second insert fails on this index, and is
 * answered "already blocked"). An address can be blocked at the edge and,
 * on its own, everywhere.
 */
@Index(["projectId", "value", "reach"], {
  unique: true,
  where: `"state" = 'Active' AND "deletedAt" IS NULL`,
})
// The Blocklist page: a project's blocks in a state, newest first.
@Index(["projectId", "state", "createdAt"])
// The expiry worker: the active blocks whose time is up, the oldest first.
@Index(["expiresAt"], {
  where: `"state" = 'Active' AND "deletedAt" IS NULL`,
})
/*
 * Deleting a playbook run clears it from the blocks it made (ON DELETE SET
 * NULL). Without an index the database reads the whole table to find them,
 * inside the delete (#12206). Partial, so a row that names none costs no
 * entry.
 */
@Index(["securityPlaybookRunId"], {
  where: '"securityPlaybookRunId" IS NOT NULL',
})
export default class SecurityBlock extends BaseModel {
  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to the project this block belongs to.",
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

  @ColumnAccessControl(createOnlyColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the project this block belongs to.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl(serverColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    computed: true,
    allowedValues: Object.values(SecurityBlockIndicatorType),
    canReadOnRelationQuery: true,
    title: "Indicator Type",
    description:
      "What the block holds: IpAddress, IpRange, Domain, Url, or a file's FileSha256, FileSha1 or FileMd5 hash. Worked out from the value.",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public indicatorType?: SecurityBlockIndicatorType = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    required: true,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
    title: "Value",
    description:
      "What is blocked: an IPv4 or IPv6 address, a range such as 203.0.113.0/24, a domain, an http or https URL, or a file's MD5, SHA-1 or SHA-256 hash. Kept one way: a range as its first address and its length, an IPv6 address compressed in lowercase, a domain lower case without a trailing dot, a URL as a browser sends it, a hash in lower-case hex.",
    example: "35.205.11.131",
  })
  @Column({
    nullable: false,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public value?: string = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SecurityBlockAction),
    isDefaultValueColumn: true,
    defaultValue: SecurityBlockAction.Block,
    canReadOnRelationQuery: true,
    title: "Action",
    description:
      "Block turns it away. Challenge, for an address at the edge, asks for a challenge a person passes and a script or an API client does not. BlockAndQuarantine, for a file, also quarantines the copies an endpoint product finds.",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    default: SecurityBlockAction.Block,
  })
  public action?: SecurityBlockAction = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SecurityBlockReach),
    isDefaultValueColumn: true,
    defaultValue: SecurityBlockReach.Edge,
    canReadOnRelationQuery: true,
    title: "Reach",
    description:
      "Where it is enforced. Edge, for an address: at the edge in front of the app. Everywhere: on every machine too, through Microsoft Defender or CrowdStrike, which a domain, a URL and a file always are.",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    default: SecurityBlockReach.Edge,
  })
  public reach?: SecurityBlockReach = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SecurityBlockState),
    isDefaultValueColumn: true,
    defaultValue: SecurityBlockState.Active,
    canReadOnRelationQuery: true,
    title: "State",
    description:
      "Active until it expires or someone lifts it. Set it to Lifted to lift the block; Expired is set by OneUptime when its time is up.",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    default: SecurityBlockState.Active,
  })
  public state?: SecurityBlockState = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    canReadOnRelationQuery: true,
    title: "Expires At",
    description:
      "When the block ends by itself: 24 hours after it is made unless the request says otherwise. Null keeps it until someone lifts it, which takes a Security Admin.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public expiresAt?: Date = undefined;

  @ColumnAccessControl(editableColumnAccess)
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Reason",
    description:
      "Why the address is blocked, for whoever reads the list later.",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public reason?: string = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "securityCaseId",
    type: TableColumnType.Entity,
    modelType: SecurityCase,
    title: "Security Case",
    description: "The case the block was made for, if any.",
  })
  @ManyToOne(
    () => {
      return SecurityCase;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "securityCaseId" })
  public securityCase?: SecurityCase = undefined;

  @ColumnAccessControl(createOnlyColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Security Case ID",
    description:
      "ID of the case the block was made for. The block and its lifting go on that case's timeline.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public securityCaseId?: ObjectID = undefined;

  @ColumnAccessControl(serverColumnAccess)
  @TableColumn({
    type: TableColumnType.ShortText,
    computed: true,
    allowedValues: Object.values(SecurityBlockSource),
    canReadOnRelationQuery: true,
    title: "Source",
    description:
      "Who or what made the block: a Person, a Playbook, an AutomaticResponse policy, OneUptimeAi or an Api key.",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    default: SecurityBlockSource.Person,
  })
  public source?: SecurityBlockSource = undefined;

  @ColumnAccessControl(serverColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    computed: true,
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created By User",
    description: "The person who blocked it, for a block a person made.",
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

  @ColumnAccessControl(serverColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    computed: true,
    title: "Created By User ID",
    description: "ID of the person who blocked it.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public createdByUserId?: ObjectID = undefined;

  /*
   * Which run made the block, for every reader of the block. The run itself
   * is read by its own readers: what a relation reads of a run follows the
   * run's read (SecurityPlaybookRun's relationReaders), so a block's reader
   * is told only which run it was.
   */
  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "securityPlaybookRunId",
    computed: true,
    type: TableColumnType.Entity,
    modelType: SecurityPlaybookRun,
    title: "Security Playbook Run",
    description:
      "The playbook run whose step made the block, if a playbook did.",
  })
  @ManyToOne(
    () => {
      return SecurityPlaybookRun;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "securityPlaybookRunId" })
  public securityPlaybookRun?: SecurityPlaybookRun = undefined;

  @ColumnAccessControl(serverColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    computed: true,
    title: "Security Playbook Run ID",
    description: "ID of the playbook run whose step made the block.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public securityPlaybookRunId?: ObjectID = undefined;

  /*
   * Which automatic response policy made the block (#10350), for every
   * reader of the block: its name says who blocked it, as a person's name
   * does for theirs.
   */
  @ColumnAccessControl(serverColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "securityAutomaticResponsePolicyId",
    computed: true,
    type: TableColumnType.Entity,
    modelType: SecurityAutomaticResponsePolicy,
    title: "Automatic Response Policy",
    description:
      "The automatic response policy that made the block, if one did.",
  })
  @ManyToOne(
    () => {
      return SecurityAutomaticResponsePolicy;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "securityAutomaticResponsePolicyId" })
  public securityAutomaticResponsePolicy?: SecurityAutomaticResponsePolicy =
    undefined;

  @ColumnAccessControl(serverColumnAccess)
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Automatic Response Policy ID",
    description: "ID of the automatic response policy that made the block.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public securityAutomaticResponsePolicyId?: ObjectID = undefined;

  /*
   * A challenge that is held as a block, for the same time, where an edge
   * cannot challenge (#10350): a firewall feed, Azure WAF, Google Cloud
   * Armor. An automatic response policy's challenges do; a person's never
   * do, since they chose a challenge so that nobody is turned away
   * (Types/SecurityBlocklist/SecurityBlockChallenge).
   */
  @ColumnAccessControl(serverColumnAccess)
  @TableColumn({
    type: TableColumnType.Boolean,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Blocks Where It Cannot Challenge",
    description:
      "For a challenge: whether an edge that cannot challenge holds it as a block for the same time. Set for an automatic response policy's challenges.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public challengeFallsBackToBlock?: boolean = undefined;

  @ColumnAccessControl(serverColumnAccess)
  @TableColumn({
    type: TableColumnType.Date,
    computed: true,
    canReadOnRelationQuery: true,
    title: "Lifted At",
    description: "When someone lifted the block.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public liftedAt?: Date = undefined;

  @ColumnAccessControl(serverColumnAccess)
  @TableColumn({
    manyToOneRelationColumn: "liftedByUserId",
    computed: true,
    type: TableColumnType.Entity,
    modelType: User,
    title: "Lifted By User",
    description: "The person who lifted the block.",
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
  @JoinColumn({ name: "liftedByUserId" })
  public liftedByUser?: User = undefined;

  @ColumnAccessControl(serverColumnAccess)
  @TableColumn({
    type: TableColumnType.ObjectID,
    computed: true,
    title: "Lifted By User ID",
    description: "ID of the person who lifted the block.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public liftedByUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Lift Reason",
    description: "Why the block was lifted, given with the lift.",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public liftReason?: string = undefined;
}
