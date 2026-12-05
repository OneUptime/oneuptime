import Incident from "./Incident";
import Alert from "./Alert";
import AlertEpisode from "./AlertEpisode";
import IncidentEpisode from "./IncidentEpisode";
import OnCallDutyPolicy from "./OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRule from "./OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyExecutionLog from "./OnCallDutyPolicyExecutionLog";
import OnCallDutyPolicyExecutionLogTimeline from "./OnCallDutyPolicyExecutionLogTimeline";
import Project from "./Project";
import Team from "./Team";
import User from "./User";
import UserCall from "./UserCall";
import UserEmail from "./UserEmail";
import UserNotificationRule from "./UserNotificationRule";
import UserPush from "./UserPush";
import UserOnCallLog from "./UserOnCallLog";
import UserSMS from "./UserSMS";
import UserTelegram from "./UserTelegram";
import UserSlack from "./UserSlack";
import UserMicrosoftTeams from "./UserMicrosoftTeams";
import UserMattermost from "./UserMattermost";
import UserWebhook from "./UserWebhook";
import CustomNotificationChannel from "./CustomNotificationChannel";
import UserWhatsApp from "./UserWhatsApp";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import OwnedThrough from "../../Types/Database/AccessControl/OwnedThrough";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import CanAccessIfCanReadOn from "../../Types/Database/CanAccessIfCanReadOn";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import CurrentUserCanAccessRecordBy from "../../Types/Database/CurrentUserCanAccessRecordBy";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TimeOrderedIds from "../../Types/Database/TimeOrderedIds";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import UserNotificationEventType from "../../Types/UserNotification/UserNotificationEventType";
import UserNotificationStatus from "../../Types/UserNotification/UserNotificationStatus";
import { Column, Entity, Index, JoinColumn, ManyToOne } from "typeorm";

@TableBillingAccessControl({
  create: PlanType.Growth,
  read: PlanType.Growth,
  update: PlanType.Growth,
  delete: PlanType.Growth,
})
/*
 * A person's own timeline of the notifications sent to them: read by that
 * person (CurrentUser) whether or not they may read the on-call policy that
 * paged them, so reading the policy is optional (isParentReadOptional). A
 * caller who may read policies reaches the timelines of the policies they
 * may read.
 */
@EnableDocumentation()
@CanAccessIfCanReadOn("onCallDutyPolicy", { isParentReadOptional: true })
@CurrentUserCanAccessRecordBy("userId")
@TenantColumn("projectId")
@TableAccessControl({
  create: [],
  read: [Permission.CurrentUser],
  delete: [],
  update: [],
})
@CrudApiEndpoint(new Route("/user-notification-log-timeline"))
@OwnedThrough("onCallDutyPolicyId", OnCallDutyPolicy)
@TimeOrderedIds()
@Entity({
  name: "UserOnCallLogTimeline",
})
@Index(["userId", "createdAt"])
@Index(["onCallDutyPolicyExecutionLogId", "status"])
@Index(["projectId", "status"])
/*
 * The notifications still going out, oldest first: what the stuck check
 * reads every five minutes (OnCallStuckNotifications). Only those that say
 * Sending are in it - a handful at any moment, where the table keeps every
 * notification ever sent - and the check's read implies its predicate.
 */
@Index(["createdAt"], {
  where: `"status" = 'Sending' AND "deletedAt" IS NULL`,
})
/*
 * The history of the pages sent to a person: who was paged, when, through
 * which of their notification rules and methods, and how it went. The rule
 * and the method are the person's own settings, which go when they remove
 * them or leave the project (ProjectLeaveNotificationCleanup); their columns
 * here are cleared by the database when that happens (ON DELETE SET NULL),
 * so the history itself stays.
 */
@TableMetadata({
  tableName: "UserOnCallLogTimeline",
  singularName: "User On-Call Log Timeline",
  pluralName: "User  On-Call  Log Timelines",
  icon: IconProp.Logs,
  tableDescription: "Timeline events for user on-call log.",
})
/*
 * Deleting a team clears it from these rows (ON DELETE SET NULL). Without an
 * index the database reads the whole table to find them, inside the delete
 * (#12206). Partial, so a row that names none costs no entry.
 */
@Index(["userBelongsToTeamId"], {
  where: '"userBelongsToTeamId" IS NOT NULL',
})
/*
 * A row names the record that paged and the one channel the page went out
 * on, and holds NULL in each other key. Every read by one of these keys
 * asks for a value - the database's own when the record a key names is
 * deleted, the logs of one record - never NULL. So each index holds only
 * the rows that set its key (WHERE ... IS NOT NULL), and a row costs an
 * entry in the indexes of the keys it sets alone, where it cost one in each
 * (#12207).
 *
 * No index of their own, either, for:
 *   - "projectId": ("projectId", "status") leads with it;
 *   - "onCallDutyPolicyExecutionLogId": ("onCallDutyPolicyExecutionLogId",
 *     "status") leads with it.
 */
@Index(["triggeredByIncidentId"], {
  where: '"triggeredByIncidentId" IS NOT NULL',
})
@Index(["triggeredByAlertId"], {
  where: '"triggeredByAlertId" IS NOT NULL',
})
@Index(["triggeredByAlertEpisodeId"], {
  where: '"triggeredByAlertEpisodeId" IS NOT NULL',
})
@Index(["triggeredByIncidentEpisodeId"], {
  where: '"triggeredByIncidentEpisodeId" IS NOT NULL',
})
@Index(["userCallId"], {
  where: '"userCallId" IS NOT NULL',
})
@Index(["userSmsId"], {
  where: '"userSmsId" IS NOT NULL',
})
@Index(["userWhatsAppId"], {
  where: '"userWhatsAppId" IS NOT NULL',
})
@Index(["userTelegramId"], {
  where: '"userTelegramId" IS NOT NULL',
})
@Index(["userSlackId"], {
  where: '"userSlackId" IS NOT NULL',
})
@Index(["userMicrosoftTeamsId"], {
  where: '"userMicrosoftTeamsId" IS NOT NULL',
})
@Index(["userMattermostId"], {
  where: '"userMattermostId" IS NOT NULL',
})
@Index(["userWebhookId"], {
  where: '"userWebhookId" IS NOT NULL',
})
@Index(["customNotificationChannelId"], {
  where: '"customNotificationChannelId" IS NOT NULL',
})
@Index(["userEmailId"], {
  where: '"userEmailId" IS NOT NULL',
})
@Index(["userPushId"], {
  where: '"userPushId" IS NOT NULL',
})
export default class UserOnCallLogTimeline extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "User",
    description: "Relation to User who this log belongs to",
  })
  @ManyToOne(
    () => {
      return User;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "userId" })
  public user?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "User ID",
    description: "User ID who this log belongs to",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public userId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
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
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of your OneUptime Project in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userNotificationLogId",
    type: TableColumnType.Entity,
    modelType: UserOnCallLog,
    title: "User Notification Log",
    description:
      "Relation to User Notification Log Resource in which this object belongs",
  })
  @ManyToOne(
    () => {
      return UserOnCallLog;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "userNotificationLogId" })
  public userOnCallLog?: UserOnCallLog = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "User Notification Log ID",
    description:
      "ID of your OneUptime User Notification Log in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public userNotificationLogId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userNotificationRuleId",
    type: TableColumnType.Entity,
    modelType: UserNotificationRule,
    title: "User Notification Rule",
    description:
      "Relation to User Notification Rule Resource in which this object belongs",
  })
  @ManyToOne(
    () => {
      return UserNotificationRule;
    },
    {
      eager: false,
      nullable: true,
      // The history stays when the rule or method it went through is removed.
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "userNotificationRuleId" })
  public userNotificationRule?: UserNotificationRule = undefined;

  /*
   * Nullable, unlike every other id on this row.
   *
   * A timeline row records a delivery attempt, and not every delivery attempt
   * is driven by a stored notification rule. When a responder is paged but has
   * no rule matching the event's rule type and severity, the fallback delivers
   * on whatever verified method they do have, driving the normal per-channel
   * delivery path with a UserNotificationRule built in memory and never saved.
   * That rule has no id, so there is nothing to point this column at.
   *
   * The alternative — persisting a synthetic rule row purely so the foreign key
   * has something to reference — would put rules the user never configured into
   * their notification settings, where they would show up in the UI, be matched
   * by future executions, and have to be garbage collected. A NULL here states
   * the truth plainly: this delivery had no rule behind it. Readers must treat
   * the column as absent-by-design rather than as missing data.
   *
   * `required: true` is deliberately absent from the @TableColumn: that flag
   * feeds getRequiredColumns(), which DatabaseService.checkRequiredFields reads
   * to throw BadDataException before the insert is attempted. Leaving it on
   * would reject every fallback row in the application layer even after the
   * database column itself allows NULL.
   */
  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    canReadOnRelationQuery: true,
    title: "User Notification Rule ID",
    description:
      "ID of your OneUptime User Notification Rule in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public userNotificationRuleId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "onCallDutyPolicyId",
    type: TableColumnType.Entity,
    modelType: OnCallDutyPolicy,
    title: "OnCallDutyPolicy",
    description: "Relation to the on-call policy this object belongs to",
  })
  @ManyToOne(
    () => {
      return OnCallDutyPolicy;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "onCallDutyPolicyId" })
  public onCallDutyPolicy?: OnCallDutyPolicy = undefined;

  /*
   * Empty for a delivery of a direct page: a person paged by name, as a
   * member of a team or as whoever is on call in a schedule, with no
   * on-call policy behind the page (Types/OnCallDutyPolicy/
   * OnCallDirectPage). Not `required`, so such a row passes
   * DatabaseService.checkRequiredFields.
   */
  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    canReadOnRelationQuery: true,
    title: "On-Call Policy ID",
    description:
      "ID of your OneUptime on-call policy in which this object belongs. Empty when the person was paged directly, without an on-call policy.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public onCallDutyPolicyId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "triggeredByIncidentId",
    type: TableColumnType.Entity,
    modelType: Incident,
    title: "Incident",
    description: "Relation to Incident Resource in which this object belongs",
  })
  @ManyToOne(
    () => {
      return Incident;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "triggeredByIncidentId" })
  public triggeredByIncident?: Incident = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Incident ID",
    description: "ID of your OneUptime Incident in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public triggeredByIncidentId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "triggeredByAlertId",
    type: TableColumnType.Entity,
    modelType: Alert,
    title: "Alert",
    description: "Relation to Alert Resource in which this object belongs",
  })
  @ManyToOne(
    () => {
      return Alert;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "triggeredByAlertId" })
  public triggeredByAlert?: Alert = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Alert ID",
    description: "ID of your OneUptime Alert in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public triggeredByAlertId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "triggeredByAlertEpisodeId",
    type: TableColumnType.Entity,
    modelType: AlertEpisode,
    title: "Alert Episode",
    description:
      "Relation to Alert Episode Resource in which this object belongs",
  })
  @ManyToOne(
    () => {
      return AlertEpisode;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "triggeredByAlertEpisodeId" })
  public triggeredByAlertEpisode?: AlertEpisode = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Alert Episode ID",
    description:
      "ID of your OneUptime Alert Episode in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public triggeredByAlertEpisodeId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "triggeredByIncidentEpisodeId",
    type: TableColumnType.Entity,
    modelType: IncidentEpisode,
    title: "Incident Episode",
    description:
      "Relation to Incident Episode Resource in which this object belongs",
  })
  @ManyToOne(
    () => {
      return IncidentEpisode;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "triggeredByIncidentEpisodeId" })
  public triggeredByIncidentEpisode?: IncidentEpisode = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Incident Episode ID",
    description:
      "ID of your OneUptime Incident Episode in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public triggeredByIncidentEpisodeId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "onCallDutyPolicyExecutionLogId",
    type: TableColumnType.Entity,
    modelType: OnCallDutyPolicyExecutionLog,
    title: "On-Call Policy Execution Log",
    description:
      "Relation to On-Call Policy Execution Log where this timeline event belongs.",
  })
  @ManyToOne(
    () => {
      return OnCallDutyPolicyExecutionLog;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "onCallDutyPolicyExecutionLogId" })
  public onCallDutyPolicyExecutionLog?: OnCallDutyPolicyExecutionLog =
    undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "On-Call Policy Execution Log Timeline ID",
    description:
      "ID of your On-Call Policy Execution Log Timeline where this timeline event belongs.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public onCallDutyPolicyExecutionLogId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "onCallDutyPolicyExecutionLogTimelineId",
    type: TableColumnType.Entity,
    modelType: OnCallDutyPolicyExecutionLogTimeline,
    title: "On-Call Policy Execution Log Timeline",
    description:
      "Relation to On-Call Policy Execution Log Timeline where this timeline event belongs.",
  })
  @ManyToOne(
    () => {
      return OnCallDutyPolicyExecutionLogTimeline;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "onCallDutyPolicyExecutionLogTimelineId" })
  public onCallDutyPolicyExecutionLogTimeline?: OnCallDutyPolicyExecutionLogTimeline =
    undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "On-Call Policy Execution Log ID",
    description:
      "ID of your On-Call Policy Execution Log where this timeline event belongs.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: false,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public onCallDutyPolicyExecutionLogTimelineId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "onCallDutyPolicyEscalationRuleId",
    type: TableColumnType.Entity,
    modelType: OnCallDutyPolicyEscalationRule,
    title: "On-Call Policy Escalation Rule",
    description:
      "Relation to On-Call Policy Escalation Rule where this timeline event belongs.",
  })
  @ManyToOne(
    () => {
      return OnCallDutyPolicyEscalationRule;
    },
    {
      eager: false,
      nullable: true,
      /*
       * On-call history: deleting the escalation rule keeps this row and
       * clears the reference (issue #9036).
       */
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "onCallDutyPolicyEscalationRuleId" })
  public onCallDutyPolicyEscalationRule?: OnCallDutyPolicyEscalationRule =
    undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(UserNotificationEventType),
    title: "Notification Event Type",
    description: "Notification Event Type of this execution",
    canReadOnRelationQuery: false,
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public userNotificationEventType?: UserNotificationEventType = undefined;

  // Empty for a direct page, which has no escalation rules (see onCallDutyPolicyId).
  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    canReadOnRelationQuery: true,
    title: "On-Call Policy Escalation Rule ID",
    description:
      "ID of your On-Call Policy Escalation Rule where this timeline event belongs. Empty when the person was paged directly, without an on-call policy.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public onCallDutyPolicyEscalationRuleId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userBelongsToTeamId",
    type: TableColumnType.Entity,
    modelType: Team,
    title: "Which team did the user belong to when the alert was sent?",
    description: "Which team did the user belong to when the alert was sent?",
  })
  @ManyToOne(
    () => {
      return Team;
    },
    {
      eager: false,
      nullable: true,
      /*
       * On-call history: deleting the team keeps this row and clears the
       * reference (issue #9036).
       */
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "userBelongsToTeamId" })
  public userBelongsToTeam?: Team = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Which team did the user belong to when the alert was sent?",
    description: "Which team did the user belong to when the alert was sent?",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public userBelongsToTeamId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.LongText,
    title: "Status Message",
    description: "Status message of this execution timeline event",
    canReadOnRelationQuery: false,
  })
  @Column({
    nullable: false,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public statusMessage?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(UserNotificationStatus),
    title: "Status",
    description: "Status of this execution timeline event",
    canReadOnRelationQuery: false,
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public status?: UserNotificationStatus = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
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
    create: [],
    read: [Permission.CurrentUser],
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
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: false,
    required: false,
    type: TableColumnType.Boolean,
    description: "Whether the person acknowledged this notification.",
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
    unique: false,
  })
  public isAcknowledged?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    isDefaultValueColumn: false,
    required: false,
    type: TableColumnType.Date,
    description:
      "When the person acknowledged this notification. Empty until they do.",
  })
  @Column({
    type: ColumnType.Date,
    nullable: true,
    unique: false,
  })
  public acknowledgedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userCallId",
    type: TableColumnType.Entity,
    modelType: UserCall,
    title: "User Call",
    description: "Relation to User Call Resource in which this object belongs",
  })
  @ManyToOne(
    () => {
      return UserCall;
    },
    {
      eager: false,
      nullable: true,
      // The history stays when the rule or method it went through is removed.
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "userCallId" })
  public userCall?: UserCall = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "User Call ID",
    description: "ID of User Call in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public userCallId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userSmsId",
    type: TableColumnType.Entity,
    modelType: UserSMS,
    title: "User SMS",
    description: "Relation to User SMS Resource in which this object belongs",
  })
  @ManyToOne(
    () => {
      return UserSMS;
    },
    {
      eager: false,
      nullable: true,
      // The history stays when the rule or method it went through is removed.
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "userSmsId" })
  public userSms?: UserSMS = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "User SMS ID",
    description: "ID of User SMS in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public userSmsId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userWhatsAppId",
    type: TableColumnType.Entity,
    modelType: UserWhatsApp,
    title: "User WhatsApp",
    description:
      "Relation to User WhatsApp Resource in which this object belongs",
  })
  @ManyToOne(
    () => {
      return UserWhatsApp;
    },
    {
      eager: false,
      nullable: true,
      // The history stays when the rule or method it went through is removed.
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "userWhatsAppId" })
  public userWhatsApp?: UserWhatsApp = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "User WhatsApp ID",
    description: "ID of User WhatsApp in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public userWhatsAppId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userTelegramId",
    type: TableColumnType.Entity,
    modelType: UserTelegram,
    title: "User Telegram",
    description:
      "Relation to User Telegram Resource in which this object belongs",
  })
  @ManyToOne(
    () => {
      return UserTelegram;
    },
    {
      eager: false,
      nullable: true,
      // The history stays when the rule or method it went through is removed.
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "userTelegramId" })
  public userTelegram?: UserTelegram = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "User Telegram ID",
    description: "ID of User Telegram in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public userTelegramId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userSlackId",
    type: TableColumnType.Entity,
    modelType: UserSlack,
    title: "User Slack",
    description: "Relation to User Slack Resource in which this object belongs",
  })
  @ManyToOne(
    () => {
      return UserSlack;
    },
    {
      eager: false,
      nullable: true,
      // The history stays when the rule or method it went through is removed.
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "userSlackId" })
  public userSlack?: UserSlack = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "User Slack ID",
    description: "ID of User Slack in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public userSlackId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userMicrosoftTeamsId",
    type: TableColumnType.Entity,
    modelType: UserMicrosoftTeams,
    title: "User Microsoft Teams",
    description:
      "Relation to User Microsoft Teams Resource in which this object belongs",
  })
  @ManyToOne(
    () => {
      return UserMicrosoftTeams;
    },
    {
      eager: false,
      nullable: true,
      // The history stays when the rule or method it went through is removed.
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "userMicrosoftTeamsId" })
  public userMicrosoftTeams?: UserMicrosoftTeams = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "User Microsoft Teams ID",
    description: "ID of User Microsoft Teams in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public userMicrosoftTeamsId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userMattermostId",
    type: TableColumnType.Entity,
    modelType: UserMattermost,
    title: "User Mattermost",
    description:
      "Relation to User Mattermost Resource in which this object belongs",
  })
  @ManyToOne(
    () => {
      return UserMattermost;
    },
    {
      eager: false,
      nullable: true,
      // The history stays when the rule or method it went through is removed.
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "userMattermostId" })
  public userMattermost?: UserMattermost = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "User Mattermost ID",
    description: "ID of User Mattermost in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public userMattermostId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userWebhookId",
    type: TableColumnType.Entity,
    modelType: UserWebhook,
    title: "User Webhook",
    description:
      "Relation to User Webhook Resource in which this object belongs",
  })
  @ManyToOne(
    () => {
      return UserWebhook;
    },
    {
      eager: false,
      nullable: true,
      // The history stays when the rule or method it went through is removed.
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "userWebhookId" })
  public userWebhook?: UserWebhook = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "User Webhook ID",
    description: "ID of User Webhook in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public userWebhookId?: ObjectID = undefined;

  /*
   * The custom channel a page went out on. Its name is the one column a
   * relation reads (CustomNotificationChannel), which is what the on-call log
   * shows; the history stays when the channel is deleted.
   */
  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "customNotificationChannelId",
    type: TableColumnType.Entity,
    modelType: CustomNotificationChannel,
    title: "Custom Channel",
    description: "Relation to the Custom Channel this notification was sent on",
  })
  @ManyToOne(
    () => {
      return CustomNotificationChannel;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "customNotificationChannelId" })
  public customNotificationChannel?: CustomNotificationChannel = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Custom Channel ID",
    description: "ID of the Custom Channel this notification was sent on",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public customNotificationChannelId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userEmailId",
    type: TableColumnType.Entity,
    modelType: UserEmail,
    title: "User Email",
    description: "Relation to User Email Resource in which this object belongs",
  })
  @ManyToOne(
    () => {
      return UserEmail;
    },
    {
      eager: false,
      nullable: true,
      // The history stays when the rule or method it went through is removed.
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "userEmailId" })
  public userEmail?: UserEmail = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "User Email ID",
    description: "ID of User Email in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public userEmailId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userPushId",
    type: TableColumnType.Entity,
    modelType: UserPush,
    title: "User Push",
    description: "Relation to User Push Resource in which this object belongs",
  })
  @ManyToOne(
    () => {
      return UserPush;
    },
    {
      eager: false,
      nullable: true,
      // The history stays when the rule or method it went through is removed.
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "userPushId" })
  public userPush?: UserPush = undefined;

  @ColumnAccessControl({
    create: [],
    read: [Permission.CurrentUser],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "User Push ID",
    description: "ID of User Push in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public userPushId?: ObjectID = undefined;
}
