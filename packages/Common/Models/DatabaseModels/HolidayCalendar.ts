import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import RelationReaders from "../../Types/Database/RelationReaders";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import UniqueColumnBy from "../../Types/Database/UniqueColumnBy";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import { Column, Entity, Index, JoinColumn, ManyToOne } from "typeorm";

/*
 * A project's holidays (#12639): the days its people do not work - "Denmark",
 * "US office" - kept once, for every schedule layer and on-call rule that
 * reads them.
 *
 *   - A schedule layer can be off on a calendar's holidays
 *     (OnCallDutyPolicyScheduleLayer.holidayCalendarId): nobody in it is on
 *     call on them, and the layers below take over. Whoever joins the layer
 *     later is off on them too, with no override per person per holiday.
 *   - An on-call rule that pages only during working hours can leave them out
 *     (workingHoursHolidayCalendarId): a page held on a holiday waits for the
 *     first working hours after it.
 *
 * The holidays themselves are rows of their own (Holiday): typed in by hand,
 * and those of the iCalendar (.ics) link the calendar follows, if it has one
 * - a public holiday calendar keeps itself up to date each year.
 *
 *   - The link can be a secret (a calendar's private address), so it is
 *     ENCRYPTED and WRITE-ONLY, as the maintenance calendar's links are:
 *     set, changed or removed, never read back. Its host is kept readable
 *     beside it.
 *   - OneUptime reads it once a day in the Workers (HolidayCalendarRefresher),
 *     through the same egress guard and sandboxed reader as the maintenance
 *     calendar's links, and keeps its all-day events as the calendar's
 *     holidays. A read that fails keeps the holidays of the last good one.
 *     What the last read found, or why it failed, is written here by the
 *     Workers alone: those columns are computed.
 *
 * Deleting a calendar leaves its layers and rules on every day, as they were
 * before they had one.
 *
 * Its table access lists are the on-call schedule's own: whoever may create,
 * edit, read or delete schedules may do as much with the holidays they are
 * off on. On the plans schedules are on, and readable on every plan, as
 * schedules are: they page people after a downgrade.
 *
 * Through a layer or a rule that names it, its name and description are
 * held to its own read (RelationReaders.ColumnReaders): an Alert or Incident
 * role that reads on-call rules does not read the project's holiday
 * calendars by reading a rule. No page reads them that way: the layers and
 * the rule forms read the calendars themselves.
 */
const createPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.OnCallAdmin,
  Permission.OnCallMember,
  Permission.CreateProjectOnCallDutyPolicySchedule,
];

const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.Viewer,
  Permission.OnCallAdmin,
  Permission.OnCallMember,
  Permission.OnCallViewer,
  Permission.ReadProjectOnCallDutyPolicySchedule,
];

const updatePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.OnCallAdmin,
  Permission.OnCallMember,
  Permission.EditProjectOnCallDutyPolicySchedule,
];

const deletePermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.OnCallAdmin,
  Permission.OnCallMember,
  Permission.DeleteProjectOnCallDutyPolicySchedule,
];

@EnableDocumentation()
@TableBillingAccessControl({
  create: PlanType.Growth,
  read: PlanType.Growth,
  update: PlanType.Growth,
  delete: PlanType.Growth,
  // Pages people after a downgrade, as the schedules that read it: readable on every plan.
  readableBelowPlan: true,
})
@TenantColumn("projectId")
@TableAccessControl({
  create: createPermissions,
  read: readPermissions,
  delete: deletePermissions,
  update: updatePermissions,
})
@CrudApiEndpoint(new Route("/holiday-calendar"))
@Entity({
  name: "HolidayCalendar",
})
@TableMetadata({
  tableName: "HolidayCalendar",
  singularName: "Holiday Calendar",
  pluralName: "Holiday Calendars",
  icon: IconProp.Calendar,
  tableDescription:
    "The days a team does not work, kept once: a schedule layer can be off on them, and an on-call rule can leave them out of its working hours.",
})
@Index(["projectId", "name"])
export default class HolidayCalendar extends BaseModel {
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
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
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
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    relationReaders: RelationReaders.ColumnReaders,
    title: "Name",
    description:
      "What the calendar holds, as a schedule layer or an on-call rule names it: Denmark, US office. Unique in the project.",
    example: "Denmark",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  @UniqueColumnBy("projectId")
  public name?: string = undefined;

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
    title: "Description",
    description: "Whose holidays these are, for whoever reads it later.",
    example: "Public holidays in Denmark, for the Copenhagen office.",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public description?: string = undefined;

  /*
   * Write-only and encrypted: read: [], so neither CRUD nor any page ever
   * returns it. The service checks and normalizes it (webcal:// read as
   * https://) when it is set or changed, keeps its host readable in
   * calendarHost, and an empty one removes the link with the holidays it
   * brought.
   */
  @ColumnAccessControl({
    create: createPermissions,
    read: [],
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    canReadOnRelationQuery: false,
    title: "Calendar Link",
    description:
      "An iCalendar (.ics) link of holidays to follow, starting with https:// or webcal://: its all-day events become the calendar's holidays, read once a day. It can be a secret link: it is encrypted at rest and never returned by the API. Leave it out to type the holidays in.",
    example:
      "https://calendar.google.com/calendar/ical/en.danish%23holiday%40group.v.calendar.google.com/public/basic.ics",
  })
  @Column({
    nullable: true,
    type: ColumnType.VeryLongText,
  })
  public calendarUrl?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    computed: true,
    canReadOnRelationQuery: false,
    title: "Calendar Host",
    description:
      "The host the calendar link points at, such as calendar.google.com - what the page shows in place of the secret link. Empty when the calendar follows no link.",
    example: "calendar.google.com",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public calendarHost?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    computed: true,
    title: "Last Read At",
    description:
      "When OneUptime last read the calendar link without a problem. Empty until the first read.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public lastReadAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    computed: true,
    title: "Last Read Attempt At",
    description: "When OneUptime last tried to read the calendar link.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public lastReadAttemptAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    volatile: true,
    type: TableColumnType.ShortText,
    computed: true,
    title: "Last Read Error",
    description:
      "Why the last read of the link failed - NotFound, AccessDenied, ServerError, Unreachable, NotAllowed, Timeout, TooLarge, TooManyRedirects, NotACalendar or TooComplex. Empty when it worked.",
    example: "NotFound",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public lastReadError?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    volatile: true,
    type: TableColumnType.Number,
    computed: true,
    title: "Last Read HTTP Status",
    description:
      "The HTTP status the calendar's server answered the last failed read with, when it answered.",
    example: 503,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public lastReadHttpStatus?: number = undefined;

  /*
   * When the link is next read: empty for a calendar that follows no link,
   * which is never read. Set by the service when a link is set or changed
   * (at once), by the job, and by Read now.
   */
  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @Index()
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    computed: true,
    title: "Next Read At",
    description:
      "When OneUptime next reads the calendar link. Empty when the calendar follows no link.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
  })
  public nextReadAt?: Date = undefined;

  /*
   * A digest of what the last read worked out from (the link's text and the
   * day the window started): an unchanged calendar is not worked out and
   * stored again on every read. Server bookkeeping, never read by anyone.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    computed: true,
    canReadOnRelationQuery: false,
    title: "Content Digest",
    description: "Digest of the calendar the stored holidays were read from",
    hideColumnInDocumentation: true,
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public contentDigest?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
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
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "createdByUserId" })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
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
}
