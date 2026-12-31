import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import WorkspaceType from "../../Types/Workspace/WorkspaceType";
import BaseNotificationRule from "../../Types/Workspace/NotificationRules/BaseNotificationRule";
import NotificationRuleEventType from "../../Types/Workspace/NotificationRules/EventType";
import { NotificationRuleConditionCheckOn } from "../../Types/Workspace/NotificationRules/NotificationRuleConditionCheckOn";
import Permission from "../../Types/Permission";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";

@EnableDocumentation()
@TenantColumn("projectId")
@TableAccessControl({
  create: [
    Permission.ProjectAdmin,
    Permission.ProjectOwner,
    Permission.ProjectMember,
    Permission.SettingsAdmin,
    Permission.SettingsMember,
    Permission.CreateWorkspaceNotificationRule,
  ],
  read: [
    Permission.ProjectAdmin,
    Permission.ProjectOwner,
    Permission.ProjectMember,
    Permission.Viewer,
    Permission.SettingsAdmin,
    Permission.SettingsMember,
    Permission.SettingsViewer,
    Permission.ReadWorkspaceNotificationRule,
  ],
  delete: [
    Permission.ProjectAdmin,
    Permission.ProjectOwner,
    Permission.ProjectMember,
    Permission.SettingsAdmin,
    Permission.SettingsMember,
    Permission.DeleteWorkspaceNotificationRule,
  ],
  update: [
    Permission.ProjectAdmin,
    Permission.ProjectOwner,
    Permission.ProjectMember,
    Permission.SettingsAdmin,
    Permission.SettingsMember,
    Permission.EditWorkspaceNotificationRule,
  ],
})
@TableBillingAccessControl({
  create: PlanType.Growth,
  read: PlanType.Growth,
  update: PlanType.Growth,
  delete: PlanType.Growth,
  // Posts after a downgrade: readable on every plan.
  readableBelowPlan: true,
})
@CrudApiEndpoint(new Route("/workspace-notification-rule"))
@TableMetadata({
  tableName: "WorkspaceNotificationRule",
  singularName: "Workspace Notification Rule",
  pluralName: "Workspace Notification Rules",
  icon: IconProp.Filter,
  tableDescription: "Notification Rule for Third Party Workspaces",
})
class WorkspaceNotificationRule extends BaseModel {
  @ColumnAccessControl({
    create: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateWorkspaceNotificationRule,
    ],
    read: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadWorkspaceNotificationRule,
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
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateWorkspaceNotificationRule,
    ],
    read: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadWorkspaceNotificationRule,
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
    create: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateWorkspaceNotificationRule,
    ],
    read: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadWorkspaceNotificationRule,
    ],
    update: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditWorkspaceNotificationRule,
    ],
  })
  @TableColumn({
    title: "Rule Name",
    description: "Name of the Notification Rule",
    required: true,
    unique: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
  })
  public name?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateWorkspaceNotificationRule,
    ],
    read: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadWorkspaceNotificationRule,
    ],
    update: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditWorkspaceNotificationRule,
    ],
  })
  @TableColumn({
    title: "Rule Description",
    description: "Description of the Notification Rule",
    required: false,
    unique: false,
    type: TableColumnType.LongText,
    canReadOnRelationQuery: true,
  })
  public description?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateWorkspaceNotificationRule,
    ],
    read: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadWorkspaceNotificationRule,
    ],
    update: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditWorkspaceNotificationRule,
    ],
  })
  @TableColumn({
    title: "Workspace Notification Rules",
    /*
     * What the API reference, the OpenAPI spec, the Terraform provider and
     * MCP's tools say about the rule's JSON. The values updatesToPost takes
     * are NotificationRuleUpdateKind's: the API refuses a rule saved with
     * one its kind of rule cannot choose (NotificationRuleUpdates
     * .getValidationError). An on-call policy rule's
     * shouldMentionWhoIsOnCall is true or false, and true on no other kind
     * of rule (getMentionValidationError, issue #7968). The last sentences are
     * the conditions': what the form offers (NotificationRuleConditionUtil
     * .getCheckOnByEventType, .getConditionTypeByCheckOn), and what the API
     * takes (workspace_conditions.rs, #20598). An on-call policy rule's names
     * for the API hold one that OneUptime retired (RetiredNames), so they
     * are read from their enums. No Dashboard form shows this text: the
     * rule form's steps draw their own words (hideColumnDescription).
     *
     * A new on-call policy rule that leaves updatesToPost out starts on the
     * key updates, as the Dashboard's does, and an edit that leaves it out
     * keeps the rule's (NotificationRuleUpdates.withNewRuleUpdates,
     * withKeptUpdates, issue #7971): null asks for every update.
     *
     * descriptionToPost takes NotificationRuleDescription's values, and the
     * API refuses any other (workspace_rule_updates.rs, #14506).
     *
     * keepChannelTopicUpToDate left out keeps the topic up to date, as the
     * Dashboard's switch starts (WorkspaceChannelTopicSetting, #13788).
     */
    description: `The rule, as JSON: the events it is for (filters, filterCondition), where it posts (shouldCreateNewChannel, shouldPostToExistingChannel with existingChannelNames, or in Microsoft Teams shouldPostToExistingChat with existingChatIds: at least one), and for incident, alert, incident episode, alert episode, scheduled maintenance, on-call policy and security case rules, updatesToPost: the updates it posts after the record's first message, any of ResolvedAndReopened, StateChanges, SeverityChanges, PublicNotes, PrivateNotes, Owners, Paging, EpisodeMembers, Postmortem, AI, Edits, CustomFields, Reminders and Other - for an on-call policy rule, any of OnCallNow, OnCallNext, NobodyOnCall, Overrides, PolicyChanges and Owners; for a security case rule, any of PriorityReached, Assigned, ApprovalRequested and ResponseTargets - as its kind of rule allows. null posts every update, and so does leaving it out, except on an on-call policy rule: a new one that leaves it out posts the key updates, OnCallNow and NobodyOnCall, as one made in the Dashboard does, and an edit that leaves it out keeps the updates the rule posts. The first message, and a video call's Join button, are posted whatever it lists. descriptionToPost is how much of a record's description its messages show, on every kind of rule but security case, security hunt and SLO: Full, all of it, as when it is left out; FirstLines, its first 5 lines, up to 300 characters, with a link to the rest; or None. An on-call policy rule that posts OnCallNow can set shouldMentionWhoIsOnCall to true: its hand-off line then mentions the person who comes on call, where they connected their chat account. A rule that creates a channel for an incident, alert, episode or scheduled maintenance event in Slack, Mattermost or Matrix keeps the channel's topic (a Mattermost channel's header) up to date with the record's severity, state, Incident Commander and title, unless keepChannelTopicUpToDate is false. A condition in filters has checkOn, the field it checks, conditionType, how it compares, and value, what with. A rule with conditions sets filterCondition to All or Any, for whether all of them have to match or any one; a rule without conditions is for every record. The fields by kind of rule: Incident (Incident Title, Incident Description, Incident Severity, Incident State, Incident Labels, Incident Owner, Monitor Labels, Monitors), Monitor (Monitor Name, Monitor Status, Monitor Type, Monitors, Monitor Labels, Monitor Owner), Alert (Alert Title, Alert Description, Alert Severity, Alert State, Alert Labels, Alert Owner, Monitor Labels, Monitors), Alert Episode (Alert Episode Title, Alert Episode Description, Alert Episode Severity, Alert Episode State, Alert Episode Labels, Alert Episode Owner), Incident Episode (Incident Episode Title, Incident Episode Description, Incident Episode Severity, Incident Episode State, Incident Episode Labels, Incident Episode Owner), Scheduled Maintenance (Scheduled Maintenance Title, Scheduled Maintenance Description, Scheduled Maintenance State, Scheduled Maintenance Labels, Scheduled Maintenance Owner, Monitor Labels, Monitors), ${NotificationRuleEventType.OnCallDutyPolicy} (${NotificationRuleConditionCheckOn.OnCallDutyPolicies}, ${NotificationRuleConditionCheckOn.OnCallDutyPolicyName}, ${NotificationRuleConditionCheckOn.OnCallDutyPolicyDescription}, ${NotificationRuleConditionCheckOn.OnCallDutyPolicyLabels}, ${NotificationRuleConditionCheckOn.OnCallDutyPolicyOwners}), Security Case (Security Case Priority, Security Case Title, Security Case Description, Security Case Status, Security Case Source, Security Case Labels), Security Hunt (Security Hunt Name) and Service Level Objective (SLOs, SLO Labels, SLO Name, Error Budget Policy Change, SLO Status Change, SLO Owner). Titles, descriptions and names compare with a text, by Equal To, Not Equal To, Contains, Not Contains, Starts With or Ends With. Every other field compares with a list, by Contains Any or Not Contains, and labels and monitors also by Contains All. The list holds IDs of this project's records, of people and teams for an owner; for Monitor Type it holds types of monitors, for Security Case Source sources of cases, for Error Budget Policy Change any of Entered a more severe tier, Recovered to a less severe tier, Left every tier, Deployments frozen and Deployments allowed again, and for SLO Status Change any of Became At Risk, Budget exhausted and Healthy again.`,
    required: true,
    unique: false,
    type: TableColumnType.JSON,
    canReadOnRelationQuery: true,
    /*
     * An incident rule that posts to an existing channel and, there, only
     * the key updates. updatesToPost is for incident, alert, episode,
     * scheduled maintenance, on-call policy and security case rules: left
     * out, the rule posts every update - an on-call policy rule's key
     * updates, when it is new (NotificationRuleUpdates).
     */
    example: {
      _type: "IncidentNotificationRule",
      filterCondition: "All",
      filters: [],
      shouldPostToExistingChannel: true,
      existingChannelNames: "executive-alerts",
      shouldCreateNewChannel: false,
      inviteTeamsToNewChannel: [],
      inviteUsersToNewChannel: [],
      shouldInviteOwnersToNewChannel: false,
      shouldAutomaticallyInviteOnCallUsersToNewChannel: false,
      archiveChannelAutomatically: false,
      updatesToPost: [
        "ResolvedAndReopened",
        "SeverityChanges",
        "PublicNotes",
        "Postmortem",
      ],
    },
  })
  public notificationRule?: BaseNotificationRule = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateWorkspaceNotificationRule,
    ],
    read: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadWorkspaceNotificationRule,
    ],
    update: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditWorkspaceNotificationRule,
    ],
  })
  @TableColumn({
    title: "Workspace Event Type",
    description:
      "Event Type for the Workspace like Incident Created, Monitor Status Updated, etc.",
    required: true,
    unique: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(NotificationRuleEventType),
    canReadOnRelationQuery: true,
  })
  public eventType?: NotificationRuleEventType = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateWorkspaceNotificationRule,
    ],
    read: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadWorkspaceNotificationRule,
    ],
    update: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditWorkspaceNotificationRule,
    ],
  })
  @TableColumn({
    title: "Workspace Type",
    description: "Type of Workspace - slack, microsoft teams etc.",
    required: true,
    unique: false,
    type: TableColumnType.LongText,
    allowedValues: Object.values(WorkspaceType),
    canReadOnRelationQuery: true,
  })
  public workspaceType?: WorkspaceType = undefined;

  /*
   * Since when a channel the rule posts in has refused its posts (#12939):
   * archived (is_archived), deleted (channel_not_found), or with the bot
   * taken out of it (not_in_channel). The connection still works - its own
   * state is on WorkspaceProjectAuthToken. Written by OneUptime as it
   * posts; the rule's next post that goes out clears it.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadWorkspaceNotificationRule,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.Date,
    title: "Broken Since",
    description:
      "Since when a channel this rule posts in has refused its posts, for example because it was archived or deleted. Empty while the rule's posts go out. Written by OneUptime; the rule's next post that goes out clears it.",
  })
  public brokenSince?: Date = undefined;

  // Which channel, and what the workspace said: "#incidents: is_archived".
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadWorkspaceNotificationRule,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.LongText,
    title: "Broken Reason",
    description:
      "The channel that refused this rule's posts and what the workspace answered, in its own words, for example #incidents: is_archived. Empty while the rule's posts go out.",
  })
  public brokenReason?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateWorkspaceNotificationRule,
    ],
    read: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadWorkspaceNotificationRule,
    ],
    update: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditWorkspaceNotificationRule,
    ],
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
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateWorkspaceNotificationRule,
    ],
    read: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadWorkspaceNotificationRule,
    ],
    update: [
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditWorkspaceNotificationRule,
    ],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
  })
  public createdByUserId?: ObjectID = undefined;
}

export default WorkspaceNotificationRule;
