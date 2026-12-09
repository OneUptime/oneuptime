import ServerOwned from "../../Types/Database/ServerOwned";
import Label from "./Label";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import AccessControlColumn from "../../Types/Database/AccessControlColumn";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import EnableMCP from "../../Types/Database/EnableMCP";
import SlugifyColumn from "../../Types/Database/SlugifyColumn";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import Timezone from "../../Types/Timezone";
import {
  Column,
  Entity,
  Index,
  JoinColumn,
  JoinTable,
  ManyToMany,
  ManyToOne,
} from "typeorm";
import EnableWorkflow from "../../Types/Database/EnableWorkflow";

@EnableDocumentation()
@EnableMCP()
@TableBillingAccessControl({
  create: PlanType.Growth,
  read: PlanType.Growth,
  update: PlanType.Growth,
  delete: PlanType.Growth,
  // Pages people after a downgrade: readable on every plan.
  readableBelowPlan: true,
})
@EnableWorkflow({
  create: true,
  delete: true,
  update: true,
  read: true,
})
@AccessControlColumn("labels")
@TenantColumn("projectId")
@TableAccessControl({
  create: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.OnCallAdmin,
    Permission.OnCallMember,
    Permission.CreateProjectOnCallDutyPolicySchedule,
  ],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.Viewer,
    Permission.OnCallAdmin,
    Permission.OnCallMember,
    Permission.OnCallViewer,
    Permission.ReadProjectOnCallDutyPolicySchedule,
  ],
  delete: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.OnCallAdmin,
    Permission.OnCallMember,
    Permission.DeleteProjectOnCallDutyPolicySchedule,
  ],
  update: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.OnCallAdmin,
    Permission.OnCallMember,
    Permission.EditProjectOnCallDutyPolicySchedule,
  ],
})
@CrudApiEndpoint(new Route("/on-call-duty-policy-schedule"))
@SlugifyColumn("name", "slug")
@Entity({
  name: "OnCallDutyPolicySchedule",
})
/*
 * The schedules whose change made through the API waits to be told
 * (rosterRefreshDueAt): a handful at most, for half a minute each, which
 * the Workers read every minute (OnCallDutySchedule:TellLayerChanges).
 */
@Index(["rosterRefreshDueAt"], {
  where: '"rosterRefreshDueAt" IS NOT NULL',
})
/*
 * Deleting a user clears them from the rosters that name them (ON DELETE
 * SET NULL), and the database finds those by these: without an index it
 * read every schedule, inside the delete (#12212). Partial, so a schedule
 * with no one on its roster costs no entry.
 */
@Index(["currentUserIdOnRoster"], {
  where: '"currentUserIdOnRoster" IS NOT NULL',
})
@Index(["nextUserIdOnRoster"], {
  where: '"nextUserIdOnRoster" IS NOT NULL',
})
@TableMetadata({
  tableName: "OnCallDutyPolicySchedule",
  singularName: "On-Call Schedule",
  pluralName: "On-Call Schedules",
  // Was "On-Call Policy Schedule" (#6817): oneuptime_on_call_policy_schedule stays.
  apiSingularName: "On-Call Policy Schedule",
  apiPluralName: "On-Call Duty Policy Schedules",
  icon: IconProp.Calendar,
  tableDescription:
    "Who is on call at any moment: people take turns in layers, and each one hands over to the next.",
})
export default class OnCallDutyPolicySchedule extends BaseModel {
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicySchedule,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicySchedule,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to Project Resource in which this object belongs",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e",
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
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicySchedule,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicySchedule,
    ],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of your OneUptime Project in which this object belongs",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1e",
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
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicySchedule,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicySchedule,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.EditProjectOnCallDutyPolicySchedule,
    ],
  })
  @Index()
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    title: "Name",
    description: "Any friendly name of this object",
    canReadOnRelationQuery: true,
    example: "Weekend On-Call Rotation",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public name?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicySchedule,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicySchedule,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.EditProjectOnCallDutyPolicySchedule,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.EntityArray,
    modelType: Label,
    title: "Labels",
    description: "Labels to group and filter by.",
    example: [{ name: "production" }, { name: "critical" }],
    serverOwned: ServerOwned.Shared,
  })
  @ManyToMany(
    () => {
      return Label;
    },
    { eager: false },
  )
  @JoinTable({
    name: "OnCallDutyPolicyScheduleLabel",
    inverseJoinColumn: {
      name: "labelId",
      referencedColumnName: "_id",
    },
    joinColumn: {
      name: "onCallDutyPolicyScheduleId",
      referencedColumnName: "_id",
    },
  })
  public labels?: Array<Label> = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicySchedule,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicySchedule,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.EditProjectOnCallDutyPolicySchedule,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Description",
    description: "Friendly description that will help you remember",
    example:
      "This schedule handles on-call duties during weekend hours for production incidents",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public description?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicySchedule,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicySchedule,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.EditProjectOnCallDutyPolicySchedule,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Timezone",
    description:
      "IANA timezone this schedule's restriction and hand-off wall-clock times are interpreted in. When empty, times are interpreted in the server's local timezone (legacy behavior).",
    example: "America/New_York",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public timezone?: Timezone = undefined;

  /*
   * WHETHER THE SCHEDULE IS MEANT TO HAVE SOMEBODY ON CALL ONLY IN ITS
   * LAYERS' ACTIVE HOURS (#12654).
   *
   * Off by default: a schedule covers around the clock, and any moment
   * nobody is on call in it is a coverage gap. On, its on-call hours are its
   * layers' active hours - their restriction times, from when each starts,
   * off its holidays (ScheduleOnCallHours) - and outside them are its off
   * hours: nobody is meant to be on call, so they are no gap on its Final
   * schedule, the Schedule Timeline or Setup health, and a page that finds
   * nobody on call in them waits until the hours begin
   * (OnCallEscalationAdvance), rather than ending having notified nobody.
   * A moment inside the hours with nobody on call is a gap as before.
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicySchedule,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicySchedule,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.EditProjectOnCallDutyPolicySchedule,
    ],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    required: true,
    type: TableColumnType.Boolean,
    title: "Covers Only Active Hours",
    description:
      "Whether somebody is meant to be on call only during the active hours of the schedule's layers. Outside them are off hours: not coverage gaps, and a page that finds nobody on call then waits until on-call hours begin. Off by default: the schedule covers around the clock.",
    defaultValue: false,
    example: true,
    // Read with a schedule joined to an escalation rule, as its roster is.
    canReadOnRelationQuery: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public coversOnlyActiveHours?: boolean = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicySchedule,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicySchedule,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    unique: true,
    type: TableColumnType.Slug,
    title: "Slug",
    description: "Friendly globally unique name for your object",
    computed: true,
    example: "weekend-on-call-rotation",
  })
  @Column({
    nullable: false,
    type: ColumnType.Slug,
    length: ColumnLength.Slug,
    unique: true,
  })
  public slug?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicySchedule,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicySchedule,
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
    example: "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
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
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateProjectOnCallDutyPolicySchedule,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicySchedule,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
    example: "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public createdByUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicySchedule,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "currentUserIdOnRoster",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Current User On Roster",
    description: "Relation to User who is currently on roster",
    example: "c3d4e5f6-a7b8-9012-cdef-123456789012",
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
  @JoinColumn({ name: "currentUserIdOnRoster" })
  public currentUserOnRoster?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicySchedule,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    /*
     * Read through a relation, alongside `name`, so a joined schedule row can
     * say whether it would page anybody right now. An escalation rule lists
     * schedules by name and has to mark the ones that are currently uncovered;
     * that is one join away from the rule, and without this flag
     * QueryPermission rejects the whole select rather than dropping the column
     * - the escalation rule page fails to load at all.
     *
     * The disclosure is a user id belonging to the same project as the
     * schedule, to a caller who is already reading the schedule's name off the
     * same joined row. It is not an @OwnerOnlyColumn: who is on call is
     * operational state the team is meant to see, not a personal credential.
     */
    canReadOnRelationQuery: true,
    title: "Current User ID On Roster",
    description: "User ID who is currently on roster",
    example: "c3d4e5f6-a7b8-9012-cdef-123456789012",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public currentUserIdOnRoster?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicySchedule,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "nextUserIdOnRoster",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Next User On Roster",
    description: "Relation to User who is next on roster",
    example: "d4e5f6a7-b8c9-0123-def0-234567890123",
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
  @JoinColumn({ name: "nextUserIdOnRoster" })
  public nextUserOnRoster?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicySchedule,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    type: TableColumnType.ObjectID,
    title: "Next User ID On Roster",
    description: "Next ID who is currently on roster",
    example: "d4e5f6a7-b8c9-0123-def0-234567890123",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public nextUserIdOnRoster?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicySchedule,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    title: "Roster Handoff At",
    description:
      "When does the roster handoff occur for this schedule for the current user?",
    example: "2024-01-15T18:00:00.000Z",
  })
  @Index()
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public rosterHandoffAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicySchedule,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    title: "Roster Next Handoff At",
    description:
      "When does the next roster handoff occur for this schedule for the next user?",
    example: "2024-01-22T18:00:00.000Z",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public rosterNextHandoffAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicySchedule,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    title: "Roster Next Event Start At",
    description:
      "When does the next event start for this schedule for the next user?",
    example: "2024-01-22T09:00:00.000Z",
  })
  @Index()
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public rosterNextStartAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicySchedule,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    title: "Roster Event Start At",
    description:
      "When does the current event start for this schedule for the current user?",
    example: "2024-01-15T09:00:00.000Z",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public rosterStartAt?: Date = undefined;

  /*
   * WHEN THE SCHEDULE'S OFF HOURS END, WHILE NOBODY IS ON CALL IN THEM
   * (#12654): the moment its on-call hours begin, for a schedule that
   * covers only its layers' active hours (coversOnlyActiveHours) with
   * nobody on call because it is outside them. Null when somebody is on
   * call, when the schedule covers around the clock, and when nobody is on
   * call inside its on-call hours - a coverage gap. Written with the roster
   * by its refresh, so whatever reads the roster - the schedules list, a
   * policy's levels - tells off hours from a gap; once the moment has
   * passed it says nothing, so a refresh that has not run yet never makes a
   * gap look like off hours.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicySchedule,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    title: "Roster Off Hours Until",
    description:
      "While nobody is on call because the schedule is outside its on-call hours: when those hours begin. Empty when somebody is on call, when the schedule covers around the clock, and when nobody is on call inside its on-call hours.",
    example: "2026-12-07T07:00:00.000Z",
    // Read with a schedule joined to an escalation rule, as its roster is.
    canReadOnRelationQuery: true,
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public rosterOffHoursUntil?: Date = undefined;

  /*
   * Monotone counter of the schedule's shift-producing configuration: bumped
   * (atomically, in the service) whenever a layer, layer user, override or
   * escalation-rule attachment of this schedule changes, or the schedule's
   * name/timezone does. NEVER bumped by the roster refresh cron - a hand-off
   * is the rotation doing its job, not a configuration change.
   *
   * It is the SEQUENCE of every VEVENT in the calendar feeds (so a calendar
   * client knows an event really changed) and part of every feed cache key.
   * Read-only through the API: create/update are root-only.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadProjectOnCallDutyPolicySchedule,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    defaultValue: 0,
    type: TableColumnType.Number,
    canReadOnRelationQuery: true,
    title: "Shift Config Version",
    description:
      "Incremented whenever the schedule's layers, members, overrides or policy attachments change. Used as the calendar feed SEQUENCE.",
    example: 0,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 0,
  })
  public shiftConfigVersion?: number = undefined;

  /*
   * When a change made to the schedule's layers through the API is told
   * (#7813): QUIET_PERIOD after its last write - an API key's (Terraform,
   * the CLI, a script), an AI client's, a workflow's - for as long as the
   * change goes on writing. Then who is on call is worked out once, and the
   * people it reaches, the schedule's Slack and Microsoft Teams channels,
   * its calendar feeds and reminders hear about the whole change once
   * (ScheduleLayerChanges), where each row written used to send its own.
   * Empty when nothing waits; a change made in the Dashboard is told at
   * once, as before.
   *
   * The server's alone: nobody reads or writes it through the API.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    computed: true,
    hideColumnInDocumentation: true,
    type: TableColumnType.Date,
    title: "Roster Refresh Due At",
    description:
      "Internal: while a change made to this schedule's layers through the API waits to be told, when it is told - once its writes have been quiet for half a minute.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public rosterRefreshDueAt?: Date = undefined;

  /*
   * The rotation turn the roster is in (ScheduleRoster.getRosterTurnKey,
   * #11270): the person, layer and rotation period - or override - of the
   * shift on call, kept through the hours between two windows of a layer's
   * active hours while the next shift is of the same turn. So the person
   * whose turn it is hears "You are now on-call" when it starts and "You
   * are no longer on-call" when it ends, not at every window of it. Written
   * with the roster by its refresh, and empty when nobody's turn is under
   * way.
   *
   * The server's alone: nobody reads or writes it through the API.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    computed: true,
    hideColumnInDocumentation: true,
    type: TableColumnType.LongText,
    title: "Roster Turn Key",
    description:
      "Internal: the rotation turn the roster is in - the person, layer and rotation period, or override, of the shift on call - kept between the windows of a layer's active hours so a turn is announced once.",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public rosterTurnKey?: string = undefined;
}
