import HolidayCalendar from "./HolidayCalendar";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";

/*
 * One holiday of a holiday calendar (HolidayCalendar, #12639): a name and
 * the days it covers, from its first to its last, written YYYY-MM-DD. The
 * days are read midnight to midnight on the clock of whatever reads them - a
 * schedule's time zone, a rule's working hours' - so 25 December is the
 * whole of 25 December for every team (Types/OnCallDutyPolicy/HolidayCalendar).
 *
 * Typed in by hand, or read from the calendar's link
 * (isFromCalendarLink): those are the Workers' alone - each read replaces
 * them in one transaction - so they cannot be changed or deleted here; the
 * calendar the link points at is where they change. Deleting the calendar
 * takes its holidays with it (ON DELETE CASCADE).
 *
 * Its access lists are its calendar's, as the calendar's are the on-call
 * schedule's.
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
@CrudApiEndpoint(new Route("/holiday"))
@TableMetadata({
  tableName: "Holiday",
  singularName: "Holiday",
  pluralName: "Holidays",
  icon: IconProp.Calendar,
  tableDescription:
    "One holiday of a holiday calendar: its name and the days it covers, from its first to its last.",
})
export default class Holiday extends BaseModel {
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
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "holidayCalendarId",
    type: TableColumnType.Entity,
    modelType: HolidayCalendar,
    title: "Holiday Calendar",
    description: "The holiday calendar this holiday is one of.",
  })
  public holidayCalendar?: HolidayCalendar = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Holiday Calendar ID",
    description: "ID of the holiday calendar this holiday is one of.",
    example: "5f8b9c0d-e1a2-4b3c-8d5e-6f7a8b9c0d1f",
  })
  public holidayCalendarId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Name",
    description: "What the holiday is called: Christmas Day.",
    example: "Christmas Day",
  })
  public name?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Start Date",
    description:
      "The first day of the holiday, YYYY-MM-DD. It starts at midnight on the clock of the schedule or working hours that read it.",
    example: "2026-12-25",
  })
  public startsOn?: string = undefined;

  @ColumnAccessControl({
    create: createPermissions,
    read: readPermissions,
    update: updatePermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "End Date",
    description:
      "The last day of the holiday, YYYY-MM-DD: the same as its first for a holiday of one day, which it is when left out. It ends at the midnight after it.",
    example: "2026-12-26",
  })
  public endsOn?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    computed: true,
    canReadOnRelationQuery: true,
    defaultValue: false,
    title: "From Calendar Link",
    description:
      "True for a holiday read from the calendar's link: it changes in the calendar the link points at, and cannot be changed or deleted here.",
    example: false,
  })
  public isFromCalendarLink?: boolean = undefined;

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
  public createdByUserId?: ObjectID = undefined;
}
