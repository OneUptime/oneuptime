import Project from "./Project";
import Incident from "./Incident";
import Alert from "./Alert";
import Monitor from "./Monitor";
import ScheduledMaintenance from "./ScheduledMaintenance";
import StatusPage from "./StatusPage";
import ProjectSmtpConfig from "./ProjectSmtpConfig";
import StatusPageAnnouncement from "./StatusPageAnnouncement";
import User from "./User";
import OnCallDutyPolicy from "./OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRule from "./OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicySchedule from "./OnCallDutyPolicySchedule";
import Team from "./Team";
import UserOnCallLogTimeline from "./UserOnCallLogTimeline";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import EnableWorkflow from "../../Types/Database/EnableWorkflow";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TimeOrderedIds from "../../Types/Database/TimeOrderedIds";
import TenantColumn from "../../Types/Database/TenantColumn";
import Email from "../../Types/Email";
import IconProp from "../../Types/Icon/IconProp";
import MailStatus from "../../Types/Mail/MailStatus";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";

@EnableDocumentation()
@TenantColumn("projectId")
@TableAccessControl({
  create: [],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.Viewer,
    Permission.ReadEmailLog,
  ],
  delete: [],
  update: [],
})
@CrudApiEndpoint(new Route("/email-log"))
@TimeOrderedIds()
@EnableWorkflow({
  create: true,
  delete: false,
  update: false,
})
@TableMetadata({
  tableName: "EmailLog",
  singularName: "Email Log",
  pluralName: "Email Logs",
  icon: IconProp.Email,
  tableDescription:
    "Logs of all the Email sent out to all users and subscribers for this project.",
})
/*
 * Notification logs table: time-range filter per project
 * Notification logs table: status filter per project
 */
/*
 * ("createdAt") for the daily purge by age (OlderRowsPurge), which reads
 * every project's rows written before its cutoff. A B-tree, not BRIN: once
 * purged pages are written again, a BRIN range keeps its oldest minimum and
 * the read visits it anyway (#12736).
 */
/*
 * A row names the records it was sent about, and holds NULL in each other
 * key. Every read by one of these keys asks for a value - the database's
 * own when the record a key names is deleted, the logs of one record -
 * never NULL. So each index holds only the rows that set its key (WHERE ...
 * IS NOT NULL), and a row costs an entry in the indexes of the keys it sets
 * alone, where it cost one in each (#12207).
 *
 * No index of their own, either, for:
 *   - "projectId": ("projectId", "createdAt") leads with it;
 *   - "fromEmail": nothing reads the log by its sender.
 */
/*
 * ("userOnCallLogTimelineId"): the on-call page's notification the email
 * was sent for, which a bounce is written back onto (#13086,
 * EmailEventRecorder). Read too when that notification is deleted, to
 * delete the email's row with it.
 */
/*
 * ("providerMessageId"): each event a mail service posts names its email
 * by this id (#12950, EmailEventRecorder). An email that was not sent, or
 * was sent before the ids were kept, has none.
 */
export default class EmailLog extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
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
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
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
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Email,
    title: "To Email",
    description: "Email address where the mail was sent",
    canReadOnRelationQuery: false,
    example: "user@example.com",
  })
  public toEmail?: Email = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Email,
    title: "From Email",
    description: "Email address where the mail was sent from",
    canReadOnRelationQuery: false,
    example: "notification@example.com",
  })
  public fromEmail?: Email = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.LongText,
    title: "Email Subject",
    description: "Subject of the email sent",
    canReadOnRelationQuery: false,
    example: "Alert: High CPU Usage Detected on Server",
  })
  public subject?: string = undefined;

  /*
   * Which of OneUptime's emails it was, as the server's email log names it
   * (ServerEmailLog.templateType): "InviteMember.hbs" for an invitation.
   * The Users list finds a person's invitation emails by it, to say when
   * the latest one was not sent (#9511). Empty on rows written before it
   * was kept, and on an email written without a template.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Template",
    description: "Which of OneUptime's emails it was.",
    canReadOnRelationQuery: false,
    example: "InviteMember.hbs",
  })
  public templateType?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Status Message",
    description: "Status Message (if any)",
    canReadOnRelationQuery: false,
    example: "Email delivered successfully",
  })
  public statusMessage?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(MailStatus),
    title: "Status of the Email",
    description: "Status of the email sent",
    canReadOnRelationQuery: false,
    example: "Success",
  })
  public status?: MailStatus = undefined;

  /*
   * The id the mail service gave the email when it took it (#12950,
   * MailProviderMessageId): Amazon SES's MessageId, SendGrid's
   * X-Message-Id, Postmark's MessageID, Resend's id, else the Message-ID it
   * was sent with. What the mail service's events name the email by.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Provider Message ID",
    description: "The ID the mail service gave the email when it took it.",
    canReadOnRelationQuery: false,
  })
  public providerMessageId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectSmtpConfigId",
    type: TableColumnType.Entity,
    modelType: ProjectSmtpConfig,
    title: "Project Smtp Config Id",
    description:
      "Relation to ProjectSmtpConfig resource in which this object belongs",
    example: "a1b2c3d4-5678-90ab-cdef-1234567890ab",
  })
  public projectSmtpConfig?: ProjectSmtpConfig = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Project Smtp Config ID",
    description: "ID of your Project Smtp Config in which this object belongs",
    example: "a1b2c3d4-5678-90ab-cdef-1234567890ab",
  })
  public projectSmtpConfigId?: ObjectID = undefined;

  // Relations to resources that triggered this email (nullable)

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "incidentId",
    type: TableColumnType.Entity,
    modelType: Incident,
    title: "Incident",
    description: "Incident associated with this email (if any)",
    example: "b2c3d4e5-6789-01bc-def2-234567890abc",
  })
  public incident?: Incident = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Incident ID",
    description: "ID of Incident associated with this email (if any)",
    example: "b2c3d4e5-6789-01bc-def2-234567890abc",
  })
  public incidentId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "User",
    description: "User who initiated this email (if any)",
    example: "c3d4e5f6-789a-12cd-ef34-3456789abcde",
  })
  public user?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "User ID",
    description: "ID of User who initiated this email (if any)",
    example: "c3d4e5f6-789a-12cd-ef34-3456789abcde",
  })
  public userId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "alertId",
    type: TableColumnType.Entity,
    modelType: Alert,
    title: "Alert",
    description: "Alert associated with this email (if any)",
    example: "d4e5f6a7-89ab-23de-f456-456789abcdef",
  })
  public alert?: Alert = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Alert ID",
    description: "ID of Alert associated with this email (if any)",
    example: "d4e5f6a7-89ab-23de-f456-456789abcdef",
  })
  public alertId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "monitorId",
    type: TableColumnType.Entity,
    modelType: Monitor,
    title: "Monitor",
    description: "Monitor associated with this email (if any)",
    example: "d4e5f6a7-89ab-23de-f456-456789abcdef",
  })
  public monitor?: Monitor = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Monitor ID",
    description: "ID of Monitor associated with this email (if any)",
    example: "d4e5f6a7-89ab-23de-f456-456789abcdef",
  })
  public monitorId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "scheduledMaintenanceId",
    type: TableColumnType.Entity,
    modelType: ScheduledMaintenance,
    title: "Scheduled Maintenance",
    description: "Scheduled Maintenance associated with this email (if any)",
    example: "e5f6a7b8-9abc-34ef-5678-56789abcdef0",
  })
  public scheduledMaintenance?: ScheduledMaintenance = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Scheduled Maintenance ID",
    description:
      "ID of Scheduled Maintenance associated with this email (if any)",
    example: "e5f6a7b8-9abc-34ef-5678-56789abcdef0",
  })
  public scheduledMaintenanceId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "statusPageId",
    type: TableColumnType.Entity,
    modelType: StatusPage,
    title: "Status Page",
    description: "Status Page associated with this email (if any)",
    example: "f6a7b8c9-abcd-45ef-6789-6789abcdef01",
  })
  public statusPage?: StatusPage = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Status Page ID",
    description: "ID of Status Page associated with this email (if any)",
    example: "f6a7b8c9-abcd-45ef-6789-6789abcdef01",
  })
  public statusPageId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "statusPageAnnouncementId",
    type: TableColumnType.Entity,
    modelType: StatusPageAnnouncement,
    title: "Status Page Announcement",
    description: "Status Page Announcement associated with this email (if any)",
    example: "a7b8c9d0-bcde-56f0-789a-789abcdef012",
  })
  public statusPageAnnouncement?: StatusPageAnnouncement = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Status Page Announcement ID",
    description:
      "ID of Status Page Announcement associated with this email (if any)",
    example: "a7b8c9d0-bcde-56f0-789a-789abcdef012",
  })
  public statusPageAnnouncementId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "onCallDutyPolicyId",
    type: TableColumnType.Entity,
    modelType: OnCallDutyPolicy,
    title: "On-Call Policy",
    description: "On-Call Policy associated with this email (if any)",
    example: "b8c9d0e1-cdef-67f1-89ab-89abcdef0123",
  })
  public onCallDutyPolicy?: OnCallDutyPolicy = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "On-Call Policy ID",
    description: "ID of On-Call Policy associated with this email (if any)",
    example: "b8c9d0e1-cdef-67f1-89ab-89abcdef0123",
  })
  public onCallDutyPolicyId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "onCallDutyPolicyEscalationRuleId",
    type: TableColumnType.Entity,
    modelType: OnCallDutyPolicyEscalationRule,
    title: "On-Call Policy Escalation Rule",
    description:
      "On-Call Policy Escalation Rule associated with this email (if any)",
    example: "c9d0e1f2-def0-78f2-9abc-9abcdef01234",
  })
  public onCallDutyPolicyEscalationRule?: OnCallDutyPolicyEscalationRule =
    undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "On-Call Policy Escalation Rule ID",
    description:
      "ID of On-Call Policy Escalation Rule associated with this email (if any)",
    example: "c9d0e1f2-def0-78f2-9abc-9abcdef01234",
  })
  public onCallDutyPolicyEscalationRuleId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "onCallDutyPolicyScheduleId",
    type: TableColumnType.Entity,
    modelType: OnCallDutyPolicySchedule,
    title: "On-Call Schedule",
    description: "On-Call Schedule associated with this email (if any)",
    example: "d0e1f2a3-ef01-89f3-abcd-abcdef012345",
  })
  public onCallDutyPolicySchedule?: OnCallDutyPolicySchedule = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "On-Call Schedule ID",
    description: "ID of On-Call Schedule associated with this email (if any)",
    example: "d0e1f2a3-ef01-89f3-abcd-abcdef012345",
  })
  public onCallDutyPolicyScheduleId?: ObjectID = undefined;

  /*
   * The notification of a person's on-call page this email was sent for
   * (#13086), as an SMS's log keeps it: what the server's mail service
   * later says of the email - a bounce - is written back onto the page
   * (EmailEventRecorder), where On-Call Readiness and the escalation read
   * it. Empty for every other email, and for one sent before it was kept.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "userOnCallLogTimelineId",
    type: TableColumnType.Entity,
    modelType: UserOnCallLogTimeline,
    title: "User On-Call Log Timeline",
    description:
      "On-call notification timeline entry this email was sent for (if any). Lets a bounce be reflected back onto the on-call log.",
    example: "f1a2b3c4-d5e6-47f8-9a0b-1c2d3e4f5a6b",
  })
  public userOnCallLogTimeline?: UserOnCallLogTimeline = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "User On-Call Log Timeline ID",
    description:
      "ID of the on-call notification timeline entry this email was sent for (if any).",
    example: "f1a2b3c4-d5e6-47f8-9a0b-1c2d3e4f5a6b",
  })
  public userOnCallLogTimelineId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "teamId",
    type: TableColumnType.Entity,
    modelType: Team,
    title: "Team",
    description: "Team associated with this email (if any)",
    example: "e1f2a3b4-f012-9af4-bcde-bcdef0123456",
  })
  public team?: Team = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadEmailLog,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Team ID",
    description: "ID of Team associated with this email (if any)",
    example: "e1f2a3b4-f012-9af4-bcde-bcdef0123456",
  })
  public teamId?: ObjectID = undefined;
}
