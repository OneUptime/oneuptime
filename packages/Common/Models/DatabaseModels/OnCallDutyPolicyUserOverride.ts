import OnCallDutyPolicy from "./OnCallDutyPolicy";
import OnCallDutyPolicySchedule from "./OnCallDutyPolicySchedule";
import Project from "./Project";
import User from "./User";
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
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";

@EnableDocumentation()
@CanAccessIfCanReadOn("onCallDutyPolicy")
@TableBillingAccessControl({
  create: PlanType.Growth,
  read: PlanType.Growth,
  update: PlanType.Growth,
  delete: PlanType.Growth,
})
@TenantColumn("projectId")
/*
 * Manage On-Call Policy User Overrides for Own Team adds, edits and deletes
 * overrides like the permissions beside it, and only for the people of the
 * team that gives it: the service refuses an override that names anyone
 * else, away or covering (OnCallDutyPolicyUserOverrideService,
 * Types/OnCallDutyPolicy/UserOverrideTeamAccess, issue #9733).
 */
@TableAccessControl({
  create: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.OnCallAdmin,
    Permission.OnCallMember,
    Permission.CreateOnCallDutyPolicyUserOverride,
    Permission.ManageTeamOnCallDutyPolicyUserOverride,
  ],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.Viewer,
    Permission.OnCallAdmin,
    Permission.OnCallMember,
    Permission.OnCallViewer,
    Permission.ReadOnCallDutyPolicyUserOverride,
  ],
  delete: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.OnCallAdmin,
    Permission.OnCallMember,
    Permission.DeleteOnCallDutyPolicyUserOverride,
    Permission.ManageTeamOnCallDutyPolicyUserOverride,
  ],
  update: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.OnCallAdmin,
    Permission.OnCallMember,
    Permission.EditOnCallDutyPolicyUserOverride,
    Permission.ManageTeamOnCallDutyPolicyUserOverride,
  ],
})
@CrudApiEndpoint(new Route("/on-call-duty-policy-user-override"))
@OwnedThrough("onCallDutyPolicyId", OnCallDutyPolicy)
@TableMetadata({
  tableName: "OnCallDutyPolicyUserOverride",
  singularName: "User Override",
  pluralName: "User Overrides",
  icon: IconProp.Call,
  tableDescription:
    "While someone is away, a user override sends the alerts that would page them to the person who covers, for a set time. With nobody named to cover, it skips them instead: each of their turns in an on-call schedule goes to the next person in the rotation. An override on an on-call schedule applies to their shifts on that schedule only, whichever on-call policies page it. An override on an on-call policy applies to that policy only. One on neither applies to every on-call policy. Where several apply at once, the one on the schedule is used, then the one on the policy, then the one for every policy. One person's overrides on the same schedule, on the same policy, or for every policy, may not overlap in time.",
})
/*
 * Deleting a user deletes the overrides that send their alerts to them (ON
 * DELETE CASCADE), and the database finds those by this: without an index
 * it read every override, inside the delete (#12212). Partial, so an
 * override that names no one to cover costs no entry.
 */
export default class OnCallDutyPolicyUserOverride extends BaseModel {
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateOnCallDutyPolicyUserOverride,
      Permission.ManageTeamOnCallDutyPolicyUserOverride,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadOnCallDutyPolicyUserOverride,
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
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateOnCallDutyPolicyUserOverride,
      Permission.ManageTeamOnCallDutyPolicyUserOverride,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadOnCallDutyPolicyUserOverride,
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

  /*
   * WHERE AN OVERRIDE APPLIES, the narrowest first, which is the order they
   * are used in where several cover the same turn (UserOverrideUtil):
   *   - on an on-call schedule: the shifts of the person who is away on that
   *     schedule, whichever policies page it, now or later (#16273);
   *   - on an on-call policy: every page from that policy;
   *   - on neither, a global override: every page.
   * Never on a schedule and a policy both: the server refuses it, and so
   * does the database (CHK_user_override_has_one_scope).
   */

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateOnCallDutyPolicyUserOverride,
      Permission.ManageTeamOnCallDutyPolicyUserOverride,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadOnCallDutyPolicyUserOverride,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "onCallDutyPolicyId",
    type: TableColumnType.Entity,
    modelType: OnCallDutyPolicy,
    title: "On-Call Policy",
    description:
      "The on-call policy this override applies to. Empty for an override on an on-call schedule, and for a global override, which applies to every on-call policy.",
  })
  public onCallDutyPolicy?: OnCallDutyPolicy = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateOnCallDutyPolicyUserOverride,
      Permission.ManageTeamOnCallDutyPolicyUserOverride,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadOnCallDutyPolicyUserOverride,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "On-Call Policy ID",
    description:
      "ID of the on-call policy this override applies to. Leave it empty for an override on an on-call schedule, or for a global override, which applies to every on-call policy.",
  })
  public onCallDutyPolicyId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateOnCallDutyPolicyUserOverride,
      Permission.ManageTeamOnCallDutyPolicyUserOverride,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadOnCallDutyPolicyUserOverride,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "onCallDutyPolicyScheduleId",
    type: TableColumnType.Entity,
    modelType: OnCallDutyPolicySchedule,
    title: "On-Call Schedule",
    description:
      "The on-call schedule this override applies to: the shifts of the user who is away on this schedule, and nothing else, whichever on-call policies page it. Empty for an override on an on-call policy, and for a global override.",
  })
  public onCallDutyPolicySchedule?: OnCallDutyPolicySchedule = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateOnCallDutyPolicyUserOverride,
      Permission.ManageTeamOnCallDutyPolicyUserOverride,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadOnCallDutyPolicyUserOverride,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "On-Call Schedule ID",
    description:
      "ID of the on-call schedule this override applies to: the shifts of the user who is away on this schedule, and nothing else, whichever on-call policies page it, now or later. An override is on a schedule, on an on-call policy, or on neither for a global override, never on both.",
  })
  public onCallDutyPolicyScheduleId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateOnCallDutyPolicyUserOverride,
      Permission.ManageTeamOnCallDutyPolicyUserOverride,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadOnCallDutyPolicyUserOverride,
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
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateOnCallDutyPolicyUserOverride,
      Permission.ManageTeamOnCallDutyPolicyUserOverride,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadOnCallDutyPolicyUserOverride,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
  })
  public createdByUserId?: ObjectID = undefined;

  /*
   * The person who is AWAY: alerts that would page them go to the
   * routeAlertsToUser instead while the override is in force - or, with no
   * routeAlertsToUser, they are skipped: each of their turns in a schedule
   * goes to the next person in the rotation. Paging looks overrides up by
   * this column (OnCallDutyPolicyEscalationRuleService.getAwayOverride), and
   * schedules swap this person out (ScheduleResolution). The dashboard asks
   * for it as "Who is away?".
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateOnCallDutyPolicyUserOverride,
      Permission.ManageTeamOnCallDutyPolicyUserOverride,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadOnCallDutyPolicyUserOverride,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "overrideUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Override User",
    description:
      "The user who is away. While the override is in force, alerts that would page this user go to the Route Alerts To User instead. With no Route Alerts To User, they are skipped: each of their turns in an on-call schedule goes to the next person in the rotation who is not away, and teams and escalation rules that name them do not page them until the override ends.",
  })
  public overrideUser?: User = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateOnCallDutyPolicyUserOverride,
      Permission.ManageTeamOnCallDutyPolicyUserOverride,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadOnCallDutyPolicyUserOverride,
    ],
    update: [],
  })
  /*
   * Deleting a user deletes the overrides of their time away (ON DELETE
   * CASCADE), and the database finds them by this: without an index it read
   * every override, inside the delete (#12212).
   */
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    title: "Override User ID",
    description:
      "ID of the user who is away. While the override is in force, alerts that would page this user go to the user in Route Alerts To User ID instead. With no Route Alerts To User ID, they are skipped: each of their turns in an on-call schedule goes to the next person in the rotation who is not away.",
  })
  public overrideUserId?: ObjectID = undefined;

  /*
   * The person who COVERS: they get the overrideUser's alerts while the
   * override is in force. The dashboard asks for it as "Who covers?".
   * Optional: an override without one skips the overrideUser instead
   * (UserOverrideUtil.isSkip) - the next person in each of their rotations
   * takes each of their turns.
   */
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateOnCallDutyPolicyUserOverride,
      Permission.ManageTeamOnCallDutyPolicyUserOverride,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadOnCallDutyPolicyUserOverride,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.EditOnCallDutyPolicyUserOverride,
      Permission.ManageTeamOnCallDutyPolicyUserOverride,
    ],
  })
  @TableColumn({
    manyToOneRelationColumn: "routeAlertsToUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Route Alerts To User",
    description:
      "The user who covers. While the override is in force, this user gets the alerts that would page the Override User. Leave it empty to skip the Override User instead: each of their turns in an on-call schedule goes to the next person in the rotation who is not away.",
  })
  public routeAlertsToUser?: User = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateOnCallDutyPolicyUserOverride,
      Permission.ManageTeamOnCallDutyPolicyUserOverride,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadOnCallDutyPolicyUserOverride,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.EditOnCallDutyPolicyUserOverride,
      Permission.ManageTeamOnCallDutyPolicyUserOverride,
    ],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    title: "Route Alerts To User ID",
    description:
      "ID of the user who covers. While the override is in force, this user gets the alerts that would page the user in Override User ID. Leave it empty to skip that user instead: each of their turns in an on-call schedule goes to the next person in the rotation who is not away, and teams and escalation rules that name them do not page them until the override ends.",
  })
  public routeAlertsToUserId?: ObjectID = undefined;

  @TableColumn({
    title: "Start At",
    type: TableColumnType.Date,
    required: true,
    description:
      "When the override starts sending the Override User's alerts to the Route Alerts To User - or, with none, skipping their turns. It can be changed until the override starts, to a time from now on.",
  })
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateOnCallDutyPolicyUserOverride,
      Permission.ManageTeamOnCallDutyPolicyUserOverride,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadOnCallDutyPolicyUserOverride,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.EditOnCallDutyPolicyUserOverride,
      Permission.ManageTeamOnCallDutyPolicyUserOverride,
    ],
  })
  public startsAt?: Date = undefined;

  @TableColumn({
    title: "Ends At",
    type: TableColumnType.Date,
    required: true,
    description:
      "When the override ends, which has to be after it starts. From then on, alerts page the Override User again, and their turns in each rotation are theirs again. It can be changed until the override ends, to a time from now on: an end of now ends it now.",
  })
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.CreateOnCallDutyPolicyUserOverride,
      Permission.ManageTeamOnCallDutyPolicyUserOverride,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.OnCallViewer,
      Permission.ReadOnCallDutyPolicyUserOverride,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.OnCallAdmin,
      Permission.OnCallMember,
      Permission.EditOnCallDutyPolicyUserOverride,
      Permission.ManageTeamOnCallDutyPolicyUserOverride,
    ],
  })
  public endsAt?: Date = undefined;
}
