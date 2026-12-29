//! What OneUptime posts to Slack, Microsoft Teams, Mattermost and Matrix about its records,
//! as every record's services ask for it in Node: `WorkspaceNotificationRuleService`, and the
//! workspace utilities those services call (`WorkspaceChannelTopic`,
//! `WorkspaceRecordAnnouncementCard`, `ChannelMembersNotAddedNotice`,
//! `OnCallPolicyRunMessage`).
//!
//! A record's hooks call a [`WorkspaceMessaging`] where Node's services call those. The engine
//! behind it is `ou-notifications`'; the app hands the hooks a [`WorkspaceMessagingRelay`] and
//! fills it with the engine once the database service the engine reads is built. If a relay is
//! called before it is filled, it posts nothing and warns once per process for each operation.
//! Tests that do not exercise chat posting use `NoopWorkspaceMessaging` (under `testkit`).

use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::Value;

/// The kind of record a workspace rule is about, and so the kind a message is about
/// (`NotificationRuleEventType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WorkspaceEventType {
    /// `Incident`.
    Incident,
    /// `Monitor`.
    Monitor,
    /// `Alert`.
    Alert,
    /// `Alert Episode`.
    AlertEpisode,
    /// `Incident Episode`.
    IncidentEpisode,
    /// `Scheduled Maintenance`.
    ScheduledMaintenance,
    /// `On-Call Duty Policy`.
    OnCallDutyPolicy,
    /// `Security Case`.
    SecurityCase,
    /// `Security Hunt`.
    SecurityHunt,
    /// `Service Level Objective`.
    ServiceLevelObjective,
}

impl WorkspaceEventType {
    /// Every kind, in Node's order.
    pub const ALL: [Self; 10] = [
        Self::Incident,
        Self::Monitor,
        Self::Alert,
        Self::AlertEpisode,
        Self::IncidentEpisode,
        Self::ScheduledMaintenance,
        Self::OnCallDutyPolicy,
        Self::SecurityCase,
        Self::SecurityHunt,
        Self::ServiceLevelObjective,
    ];

    /// The kind as Node writes it (`WorkspaceNotificationRule.eventType`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Monitor => "Monitor",
            Self::Alert => "Alert",
            Self::AlertEpisode => "Alert Episode",
            Self::IncidentEpisode => "Incident Episode",
            Self::ScheduledMaintenance => "Scheduled Maintenance",
            Self::OnCallDutyPolicy => "On-Call Duty Policy",
            Self::SecurityCase => "Security Case",
            Self::SecurityHunt => "Security Hunt",
            Self::ServiceLevelObjective => "Service Level Objective",
        }
    }

    /// The kind `value` names, as Node writes it.
    pub fn from_value(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    /// The table of the records of this kind a channel can be opened for; none for the others.
    pub const fn table(self) -> Option<&'static str> {
        match self {
            Self::Incident => Some("Incident"),
            Self::Alert => Some("Alert"),
            Self::IncidentEpisode => Some("IncidentEpisode"),
            Self::AlertEpisode => Some("AlertEpisode"),
            Self::ScheduledMaintenance => Some("ScheduledMaintenance"),
            Self::Monitor => Some("Monitor"),
            Self::OnCallDutyPolicy => Some("OnCallDutyPolicy"),
            Self::SecurityCase | Self::SecurityHunt | Self::ServiceLevelObjective => None,
        }
    }

    /// The kind whose records `table` holds, among those a channel can be opened for.
    pub fn from_table(table: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.table() == Some(table))
    }

    /// Whether OneUptime opens channels of its own for a record of this kind
    /// (`WorkspaceRecordChannels.getEventType`). A security case, a hunt and an SLO have
    /// none: their messages go only to the channels and chats their rules name.
    pub fn has_record_channels(self) -> bool {
        !matches!(
            self,
            Self::SecurityCase | Self::SecurityHunt | Self::ServiceLevelObjective
        )
    }

    /// Whether the first message about a record of this kind can hold a thread of its updates
    /// (`THREADED_UPDATES_EVENT_TYPES`).
    pub fn can_post_in_thread(self) -> bool {
        matches!(
            self,
            Self::Incident
                | Self::Alert
                | Self::IncidentEpisode
                | Self::AlertEpisode
                | Self::ScheduledMaintenance
        )
    }
}

/// A workspace OneUptime posts in (`WorkspaceType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WorkspaceType {
    /// `Slack`.
    Slack,
    /// `MicrosoftTeams`.
    MicrosoftTeams,
    /// `Mattermost`.
    Mattermost,
    /// `Matrix`.
    Matrix,
}

impl WorkspaceType {
    /// Every workspace, in Node's order.
    pub const ALL: [Self; 4] = [
        Self::Slack,
        Self::MicrosoftTeams,
        Self::Mattermost,
        Self::Matrix,
    ];

    /// The workspace as Node writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Slack => "Slack",
            Self::MicrosoftTeams => "MicrosoftTeams",
            Self::Mattermost => "Mattermost",
            Self::Matrix => "Matrix",
        }
    }

    /// The workspace `value` names, as Node writes it.
    pub fn from_value(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }
}

/// A kind of update a message is, which a rule's Updates step may want or not
/// (`NotificationRuleUpdateKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WorkspaceUpdateKind {
    /// The record's first message: declared, created or scheduled. Always posted. (`Created`)
    Created,
    /// A video call started for the record, with its Join button. Always posted. (`VideoCallStarted`)
    VideoCallStarted,
    /// Resolved, or reopened after it was resolved. (`ResolvedAndReopened`)
    ResolvedAndReopened,
    /// Any other move between states; a scheduled maintenance event's every state change. (`StateChanges`)
    StateChanges,
    /// Its severity changed. (`SeverityChanges`)
    SeverityChanges,
    /// Notes shown on status pages. (`PublicNotes`)
    PublicNotes,
    /// Notes kept to the team. (`PrivateNotes`)
    PrivateNotes,
    /// Owners added and removed; an incident's roles too. (`Owners`)
    Owners,
    /// An on-call policy's run: who was paged, who acknowledged, who was not reached. (`Paging`)
    Paging,
    /// An episode's incidents (or alerts) added and removed. (`EpisodeMembers`)
    EpisodeMembers,
    /// The postmortem's note, its draft and its status. (`Postmortem`)
    Postmortem,
    /// AI root cause analyses, call summaries and automatic fixes. (`AI`)
    Ai,
    /// The title, description, labels, monitors and other fields. (`Edits`)
    Edits,
    /// Custom field values set, changed or cleared. (`CustomFields`)
    CustomFields,
    /// The reminders that the record is still open. (`Reminders`)
    Reminders,
    /// Everything else: linked records, delivery problems. (`Other`)
    Other,
    /// A handoff: who is on call now in one of an on-call policy's schedules, until when. (`OnCallNow`)
    OnCallNow,
    /// Who takes over at the next handoff. (`OnCallNext`)
    OnCallNext,
    /// A schedule with nobody on call: alerts that reach it page no one. (`NobodyOnCall`)
    NobodyOnCall,
    /// Somebody covering for somebody else, and covers taken back. (`Overrides`)
    Overrides,
    /// Schedules, people and teams added to or removed from a policy's escalation rules. (`PolicyChanges`)
    PolicyChanges,
    /// A security case opens at a priority, or rises to a higher one. (`PriorityReached`)
    PriorityReached,
    /// A security case is assigned to a person or a team. (`Assigned`)
    Assigned,
    /// A playbook step waits for someone to approve it. (`ApprovalRequested`)
    ApprovalRequested,
    /// A security case is about to miss a response target, or misses it. (`ResponseTargets`)
    ResponseTargets,
}

impl WorkspaceUpdateKind {
    /// Every kind, in Node's order.
    pub const ALL: [Self; 25] = [
        Self::Created,
        Self::VideoCallStarted,
        Self::ResolvedAndReopened,
        Self::StateChanges,
        Self::SeverityChanges,
        Self::PublicNotes,
        Self::PrivateNotes,
        Self::Owners,
        Self::Paging,
        Self::EpisodeMembers,
        Self::Postmortem,
        Self::Ai,
        Self::Edits,
        Self::CustomFields,
        Self::Reminders,
        Self::Other,
        Self::OnCallNow,
        Self::OnCallNext,
        Self::NobodyOnCall,
        Self::Overrides,
        Self::PolicyChanges,
        Self::PriorityReached,
        Self::Assigned,
        Self::ApprovalRequested,
        Self::ResponseTargets,
    ];

    /// The kind as Node writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "Created",
            Self::VideoCallStarted => "VideoCallStarted",
            Self::ResolvedAndReopened => "ResolvedAndReopened",
            Self::StateChanges => "StateChanges",
            Self::SeverityChanges => "SeverityChanges",
            Self::PublicNotes => "PublicNotes",
            Self::PrivateNotes => "PrivateNotes",
            Self::Owners => "Owners",
            Self::Paging => "Paging",
            Self::EpisodeMembers => "EpisodeMembers",
            Self::Postmortem => "Postmortem",
            Self::Ai => "AI",
            Self::Edits => "Edits",
            Self::CustomFields => "CustomFields",
            Self::Reminders => "Reminders",
            Self::Other => "Other",
            Self::OnCallNow => "OnCallNow",
            Self::OnCallNext => "OnCallNext",
            Self::NobodyOnCall => "NobodyOnCall",
            Self::Overrides => "Overrides",
            Self::PolicyChanges => "PolicyChanges",
            Self::PriorityReached => "PriorityReached",
            Self::Assigned => "Assigned",
            Self::ApprovalRequested => "ApprovalRequested",
            Self::ResponseTargets => "ResponseTargets",
        }
    }

    /// The kind `value` names, as Node writes it.
    pub fn from_value(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }
}

/// How much of a record's description a rule's messages say, from the least to the most
/// (`NotificationRuleDescription`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DescriptionToPost {
    /// Nothing of it. (`None`)
    None,
    /// Its first lines, with a link to all of it. (`FirstLines`)
    FirstLines,
    /// All of it, as every rule did before it could choose. (`Full`)
    #[default]
    Full,
}

impl DescriptionToPost {
    /// Every choice, in the order a rule's form lists them.
    pub const ALL: [Self; 3] = [Self::Full, Self::FirstLines, Self::None];

    /// The choice as a rule's JSON holds it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "Full",
            Self::FirstLines => "FirstLines",
            Self::None => "None",
        }
    }

    /// The choice `value` names in a rule's JSON.
    pub fn from_value(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|choice| choice.as_str() == value)
    }
}

/// The queue of the job that opens a new record's channels and posts its Created message
/// (`QueueName.RecordCreatedFollowUp`).
pub const RECORD_FOLLOW_UP_QUEUE: &str = "RecordCreatedFollowUp";

/// The idempotency key of that job for a record, by its table and id.
pub fn record_follow_up_key(table: &str, record_id: &str) -> String {
    format!(
        "record-created-follow-up:{table}:{}",
        record_id.to_ascii_lowercase()
    )
}

/// The idempotency key of a record's follow-up job. None for a kind that has no channels of its
/// own, whose messages wait for nothing.
pub fn record_created_follow_up_key(record: &WorkspaceRecord) -> Option<String> {
    let table = record.event_type.table()?;
    Some(record_follow_up_key(table, &record.id))
}

/// The job that does in the chats what could not be done when it was asked for, as the project's
/// connections, its rules or the record could not be read. It runs on [`RECORD_FOLLOW_UP_QUEUE`].
pub const OWED_POSTS_JOB: &str = "WorkspacePostsOwed";

/// How often a job tries what cannot be done in the chats for now: for about half an hour, as its
/// later tries are a minute apart.
pub const TRIES_OF_OWED_POSTS: i32 = 40;

/// `SloErrorBudgetPolicyChange.EnteredMoreSevereTier`.
pub const ENTERED_MORE_SEVERE_TIER: &str = "Entered a more severe tier";
/// `SloErrorBudgetPolicyChange.RecoveredToLessSevereTier`.
pub const RECOVERED_TO_LESS_SEVERE_TIER: &str = "Recovered to a less severe tier";
/// `SloErrorBudgetPolicyChange.LeftEveryTier`.
pub const LEFT_EVERY_TIER: &str = "Left every tier";
/// `SloErrorBudgetPolicyChange.DeploymentsFrozen`.
pub const DEPLOYMENTS_FROZEN: &str = "Deployments frozen";
/// `SloErrorBudgetPolicyChange.DeploymentsAllowed`.
pub const DEPLOYMENTS_ALLOWED: &str = "Deployments allowed again";

/// `SloStatusChange.BecameAtRisk`.
pub const BECAME_AT_RISK: &str = "Became At Risk";
/// `SloStatusChange.BudgetExhausted`.
pub const BUDGET_EXHAUSTED_CHANGE: &str = "Budget exhausted";
/// `SloStatusChange.HealthyAgain`.
pub const HEALTHY_AGAIN: &str = "Healthy again";

/// What moved for an SLO a message is about, which its rules' SLO conditions read
/// (`NotificationFor.serviceLevelObjectivePolicyChanges` and
/// `serviceLevelObjectiveStatusChange`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SloChanges {
    /// What its error budget policy change moved, in Node's words
    /// (`SloErrorBudgetPolicyChange`).
    pub policy_changes: Vec<String>,
    /// How its status changed, in Node's words (`SloStatusChange`).
    pub status_change: Option<String>,
}

impl SloChanges {
    /// Everything that can move for an error budget policy.
    pub const OF_POLICY: [&'static str; 5] = [
        ENTERED_MORE_SEVERE_TIER,
        RECOVERED_TO_LESS_SEVERE_TIER,
        LEFT_EVERY_TIER,
        DEPLOYMENTS_FROZEN,
        DEPLOYMENTS_ALLOWED,
    ];

    /// Every way a status can change.
    pub const OF_STATUS: [&'static str; 3] =
        [BECAME_AT_RISK, BUDGET_EXHAUSTED_CHANGE, HEALTHY_AGAIN];
}

/// The record a message is about (`NotificationFor`): its project, its kind and its id.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct WorkspaceRecord {
    /// The project it is in.
    pub project_id: String,
    /// Its kind.
    pub event_type: WorkspaceEventType,
    /// Its id.
    pub id: String,
    /// For an SLO, what moved; empty for every other record.
    pub slo_changes: SloChanges,
}

impl WorkspaceRecord {
    /// The record of kind `event_type` with `id`, in `project_id`.
    pub fn new(
        project_id: impl Into<String>,
        event_type: WorkspaceEventType,
        id: impl Into<String>,
    ) -> Self {
        Self {
            project_id: project_id.into(),
            event_type,
            id: id.into(),
            slo_changes: SloChanges::default(),
        }
    }

    /// The record, an SLO, with what moved for it.
    pub fn with_slo_changes(mut self, slo_changes: SloChanges) -> Self {
        self.slo_changes = slo_changes;
        self
    }
}

/// What a new record's channels are named from (`WorkspaceChannelName.forNumberedRecord` and
/// `forNamedRecord`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceChannelNameSource {
    /// A numbered record: an incident, an alert, an episode, a maintenance event.
    Numbered {
        /// Its number.
        number: i64,
        /// Its number with its project's prefix, when it has one (`numberWithPrefix`).
        number_with_prefix: Option<String>,
    },
    /// A named record: a monitor, an on-call policy.
    Named {
        /// Its name.
        name: String,
    },
}

/// A channel OneUptime opened for a record, as the record keeps it
/// (`postUpdatesToWorkspaceChannels`, `NotificationRuleWorkspaceChannel`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct WorkspaceRecordChannel {
    /// The workspace it is in.
    pub workspace_type: WorkspaceType,
    /// Its id there.
    pub id: String,
    /// Its name.
    pub name: String,
    /// A Microsoft Teams channel's team.
    pub team_id: Option<String>,
    /// The rules that asked for it, the first first.
    pub notification_rule_ids: Vec<String>,
}

impl WorkspaceRecordChannel {
    /// The channel `id`, named `name`, in `workspace_type`, asked for by no rule yet.
    pub fn new(
        workspace_type: WorkspaceType,
        id: impl Into<String>,
        name: impl Into<String>,
    ) -> Self {
        Self {
            workspace_type,
            id: id.into(),
            name: name.into(),
            team_id: None,
            notification_rule_ids: Vec::new(),
        }
    }
}

/// Somebody on call whom a channel's rule would add, where the workspace adds nobody to a
/// channel: in Microsoft Teams they are mentioned in it instead (`ScheduleOnCallPerson`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnCallInChannel {
    /// Their OneUptime user id.
    pub user_id: String,
    /// The schedules they are on call in, by name.
    pub schedules: Vec<String>,
}

/// The people a record's new channels in one workspace could not be given
/// (`ChannelMembersNotAdded`): the engine says so in them once their first message is out.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChannelMembersNotAdded {
    /// The workspace.
    pub workspace_type: WorkspaceType,
    /// The channels they were not added to.
    pub channels: Vec<WorkspaceRecordChannel>,
    /// Who, as OneUptime user ids.
    pub user_ids: Vec<String>,
    /// Who is on call, to be mentioned in the channels.
    pub on_call: Vec<OnCallInChannel>,
}

impl ChannelMembersNotAdded {
    /// `user_ids`, not added to `channels` in `workspace_type`.
    pub fn new(
        workspace_type: WorkspaceType,
        channels: Vec<WorkspaceRecordChannel>,
        user_ids: Vec<String>,
    ) -> Self {
        Self {
            workspace_type,
            channels,
            user_ids,
            on_call: Vec::new(),
        }
    }
}

/// What opening a new record's channels did (`WorkspaceChannelsCreated`). The channels are on
/// the record already: the engine keeps them there before it invites anybody.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct WorkspaceChannelsCreated {
    /// The channels opened.
    pub channels: Vec<WorkspaceRecordChannel>,
    /// The people they could not be given, for [`WorkspaceMessaging::note_members_not_added`].
    pub members_not_added: Vec<ChannelMembersNotAdded>,
}

impl WorkspaceChannelsCreated {
    /// `channels` opened, and `members_not_added` not given them.
    pub fn new(
        channels: Vec<WorkspaceRecordChannel>,
        members_not_added: Vec<ChannelMembersNotAdded>,
    ) -> Self {
        Self {
            channels,
            members_not_added,
        }
    }
}

/// What a new record's follow-up job does in the chats first
/// ([`WorkspaceMessaging::announce_record`]).
#[derive(Debug, Clone, Copy)]
pub struct NewRecordPost<'a> {
    /// The record.
    pub record: &'a WorkspaceRecord,
    /// What its own channels are named from; none when it opens none.
    pub channels_named_from: Option<&'a WorkspaceChannelNameSource>,
    /// Whether those channels are private.
    pub is_private: bool,
    /// Its Created message; none when it has none.
    pub created: Option<&'a WorkspaceMessage>,
    /// Whether the job is not run again.
    pub is_last_try: bool,
}

/// What waits to be done in the chats, in its order ([`WorkspaceMessaging::post_waiting`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitingPosts<'a> {
    /// What was said of a new record while its Created message was not out.
    OfNewRecord(&'a WorkspaceRecord),
    /// What could not be done when it was asked for, by the key of the job it waits in
    /// ([`OWED_POSTS_JOB`]).
    Owed(&'a str),
}

/// Why people are invited to a record's channels, which says the rules that invite them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkspaceInviteReason {
    /// They were made its owners (`getNotificationRulesWhereInviteOwnersIsTrue`).
    Owners,
    /// They were given a role on it (`getNotificationRulesWhereInviteRolesIsTrue`).
    Roles,
    /// They were paged for it (`getNotificationRulesWhereOnCallIsTrue`).
    OnCall,
}

/// What a message carries under its Markdown, which the engine draws for each workspace
/// (`appendMessageBlocks`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WorkspaceMessageBlocks {
    /// The record's created card - what it is, its state, its actions - as each record's
    /// `*WorkspaceMessages.get*CreateMessageBlocks` draws it.
    CreatedCard,
    /// A Markdown section under the message (`WorkspacePayloadMarkdown`), drawn in the
    /// workspaces it names.
    Markdown {
        /// What it says, in Markdown.
        text: String,
        /// The workspaces it is drawn in.
        workspaces: Vec<WorkspaceType>,
    },
    /// A quiet context line under the message (`WorkspacePayloadContext`), drawn in the
    /// workspaces it names.
    Context {
        /// What it says, in Markdown.
        text: String,
        /// The workspaces it is drawn in.
        workspaces: Vec<WorkspaceType>,
    },
    /// A row of buttons under the message (`WorkspacePayloadButtons`), each drawn in the
    /// workspaces it names.
    Buttons(Vec<WorkspaceButton>),
}

/// A button under a message (`WorkspaceMessagePayloadButton`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceButton {
    /// What it says.
    pub title: String,
    /// The page it opens. A button with none is answered by OneUptime when it is pressed.
    pub url: Option<String>,
    /// What a press asks of OneUptime (`actionId`).
    pub action_id: String,
    /// What the press is about: a record's id (`value`).
    pub value: String,
    /// Whether it is drawn as the message's main action.
    pub is_primary: bool,
    /// The workspaces it is drawn in: those that answer its press, or every one that draws
    /// buttons for a button that opens a page.
    pub workspaces: Vec<WorkspaceType>,
}

/// Someone a message mentions on purpose, as one workspace writes them
/// (`WorkspacePayloadMention`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceMention {
    /// How the message's text writes the mention: `<@U0123ABC>` in Slack.
    pub text: String,
    /// Their account in the workspace.
    pub workspace_user_id: String,
    /// Their name.
    pub name: String,
}

/// The account somebody connected in a project's workspace (`WorkspaceUserAuthToken`), which a
/// line there names them by.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceAccount {
    /// Its id in the workspace.
    pub id: String,
    /// What the workspace calls them, when it could be read
    /// (`WorkspaceUtil.getUserStringForWorkspace`).
    pub name: Option<String>,
    /// The name the account had when it was connected: a display name, or Mattermost's
    /// username.
    pub connected_as: Option<String>,
}

/// A channel a message is not posted in (`WorkspaceChannelToSkip`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceChannelToSkip {
    /// Its workspace.
    pub workspace_type: WorkspaceType,
    /// Its id there.
    pub channel_id: String,
}

/// What a message that says its record's description says where rules ask for less of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LessDescription {
    /// With the first lines of the description, and a link to all of it.
    pub first_lines: String,
    /// Without the description.
    pub none: String,
}

/// A message about a record (`WorkspaceMarkdownNotification`). Node's
/// `sendWorkspaceNotification: false` is a message a caller does not post.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct WorkspaceMessage {
    /// What it is about.
    pub record: WorkspaceRecord,
    /// What it says, in Markdown (`feedInfoInMarkdown`).
    pub markdown: String,
    /// What it says with less of its record's description, if it says the description.
    pub less_description: Option<LessDescription>,
    /// What its notification shows, as plain text (`notificationText`).
    pub notification_text: Option<String>,
    /// What a workspace is sent in place of `markdown` (`markdownByWorkspaceType`).
    pub markdown_by_workspace_type: Vec<(WorkspaceType, String)>,
    /// Who each workspace's text mentions on purpose (`mentionsByWorkspaceType`).
    pub mentions_by_workspace_type: Vec<(WorkspaceType, Vec<WorkspaceMention>)>,
    /// Who did what it says, as a OneUptime user id (`authorUserId`).
    pub author_user_id: Option<String>,
    /// The project API key that did it, when no person did (`authorApiKeyName`).
    pub author_api_key_name: Option<String>,
    /// What it carries under its Markdown (`appendMessageBlocks`).
    pub blocks: Vec<WorkspaceMessageBlocks>,
    /// The key its posts are kept under, to be edited in place later (`keepPostsAs`).
    pub keep_posts_as: Option<String>,
    /// A channel it is not posted in: the one a note was saved from (`exceptChannel`).
    pub except_channel: Option<WorkspaceChannelToSkip>,
    /// Posted only in the channels OneUptime opened for the record (`onlyRecordChannels`).
    pub only_record_channels: bool,
    /// Which updates it is: posted only where a rule wants one of them (`updateKinds`).
    pub update_kinds: Option<Vec<WorkspaceUpdateKind>>,
    /// Posted only where a rule also wants one of these (`alsoWantedUpdateKinds`).
    pub also_wanted_update_kinds: Option<Vec<WorkspaceUpdateKind>>,
    /// Posted only where no rule wants any of these (`notWantedUpdateKinds`).
    pub not_wanted_update_kinds: Option<Vec<WorkspaceUpdateKind>>,
    /// Posted only where a rule mentions who is on call (`true`), or only where none does
    /// (`false`) (`mentioning`).
    pub mentioning: Option<bool>,
    /// It announces the record, and is posted at once, ahead of the messages its create holds
    /// back (`announcesRecord`).
    pub announces_record: bool,
    /// Mirrored from a thread to its channel where a rule broadcasts key updates
    /// (`broadcastInThread`).
    pub broadcast_in_thread: bool,
    /// What of the record's created card it is about (`createdCardFacts`).
    pub created_card_facts: Option<Vec<String>>,
}

impl WorkspaceMessage {
    /// A message about `record` that says `markdown`, posted wherever its messages go.
    pub fn new(record: WorkspaceRecord, markdown: impl Into<String>) -> Self {
        Self {
            record,
            markdown: markdown.into(),
            less_description: None,
            notification_text: None,
            markdown_by_workspace_type: Vec::new(),
            mentions_by_workspace_type: Vec::new(),
            author_user_id: None,
            author_api_key_name: None,
            blocks: Vec::new(),
            keep_posts_as: None,
            except_channel: None,
            only_record_channels: false,
            update_kinds: None,
            also_wanted_update_kinds: None,
            not_wanted_update_kinds: None,
            mentioning: None,
            announces_record: false,
            broadcast_in_thread: false,
            created_card_facts: None,
        }
    }

    /// What it says, with as much of its record's description as `description`.
    pub fn markdown_with(&self, description: DescriptionToPost) -> &str {
        match (&self.less_description, description) {
            (Some(less), DescriptionToPost::FirstLines) => &less.first_lines,
            (Some(less), DescriptionToPost::None) => &less.none,
            _ => &self.markdown,
        }
    }
}

/// One of the messages about the many records one change moved
/// (`WorkspaceMarkdownNotificationOfMany`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceMessageOfMany {
    /// The record's own message, for a channel that hears of it alone.
    pub message: WorkspaceMessage,
    /// What kind of thing it says: a channel hears of the records whose messages say the same,
    /// by one author, in one message (`sayTogetherAs`).
    pub say_together_as: String,
    /// What a message about several of them opens with, `{count}` where it counts them.
    pub heading: String,
    /// The record's line in that message: a link to it.
    pub line: String,
}

/// How many of the records one message about many names: the rest it counts
/// (`MonitorStatusChangeMessage.MONITORS_NAMED`, `AlertStatesChange.ALERTS_NAMED`). Twenty links
/// fit Slack's 3,000 characters a section, Microsoft Teams' card and a phone's screen.
pub const RECORDS_NAMED_OF_MANY: usize = 20;

impl WorkspaceMessageOfMany {
    /// The Markdown of several records said in one message, in their order (Node's
    /// `getMarkdownOfMany`): the first one's heading with how many there are, a bullet for each
    /// of the first [`RECORDS_NAMED_OF_MANY`], and how many more there are. Empty for none.
    /// Only the heading's first `{count}` is counted: a name it says after it stays as it is.
    pub fn markdown_of(said: &[&Self]) -> String {
        let Some(first) = said.first() else {
            return String::new();
        };
        let lines: Vec<String> = said
            .iter()
            .take(RECORDS_NAMED_OF_MANY)
            .map(|said| format!("- {}", said.line))
            .collect();
        let mut markdown = format!(
            "{}\n{}",
            first
                .heading
                .replacen("{count}", &said.len().to_string(), 1),
            lines.join("\n")
        );
        let not_named = said.len() - lines.len();
        if not_named > 0 {
            markdown.push_str(&format!("\n\n_And {not_named} more._"));
        }
        markdown
    }
}

/// The messages about the many records one change moved, and where they go
/// (`sendWorkspaceMarkdownNotificationsTogether`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceMessagesOfMany {
    /// One for each record, in the order they were moved.
    pub messages: Vec<WorkspaceMessageOfMany>,
    /// Only the channels and chats the rules name, not those OneUptime opened for the records.
    pub shared_channels_only: bool,
    /// Not where a message about this record, an update of these kinds, goes: it says it already.
    pub except_where_heard: Option<(WorkspaceRecord, Vec<WorkspaceUpdateKind>)>,
    /// Leaves out the records whose Created message is not out yet, which says the state they are
    /// in by then. Otherwise their messages wait for it.
    pub skips_records_not_announced: bool,
}

/// Where a message was posted (`WorkspacePostedMessage`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct WorkspacePostedMessage {
    /// The workspace.
    pub workspace_type: WorkspaceType,
    /// The channel, or the Microsoft Teams chat, it was posted in.
    pub channel_id: String,
    /// What the channel is called.
    pub channel_name: Option<String>,
    /// A Microsoft Teams channel's team.
    pub team_id: Option<String>,
    /// Whether it went to a Microsoft Teams chat rather than a channel.
    pub is_chat: bool,
    /// The id the workspace gave the post; empty when it did not say.
    pub message_id: String,
}

impl WorkspacePostedMessage {
    /// The post `message_id`, in `channel_id` of `workspace_type`.
    pub fn new(
        workspace_type: WorkspaceType,
        channel_id: impl Into<String>,
        message_id: impl Into<String>,
    ) -> Self {
        Self {
            workspace_type,
            channel_id: channel_id.into(),
            channel_name: None,
            team_id: None,
            is_chat: false,
            message_id: message_id.into(),
        }
    }
}

/// How an on-call run ended, as its message first told it: it is told so from then on, whatever
/// becomes of its record later (`WorkspaceLiveMessageRunEnding`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnCallRunEnding {
    /// The ending, as Node writes it: "Acknowledged".
    pub outcome: String,
    /// The state its record was in, or what went wrong.
    pub detail: Option<String>,
}

/// What an on-call run's channels are told in a new message, once: that somebody has to act.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnCallRunAlarm {
    /// Tells it from the run's other alarms.
    pub key: String,
    /// The message.
    pub markdown: String,
    /// The line its notification shows.
    pub text: String,
}

/// What the message that follows an on-call run says now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnCallRunMessage {
    /// The record the run pages about; none once it is deleted. The messages that are there are
    /// edited then, and nothing is posted any more.
    pub record: Option<WorkspaceRecord>,
    /// The message.
    pub markdown: String,
    /// The line its notification shows.
    pub text: String,
    /// The message where somebody paged from a chat: it says what the page is about too.
    pub markdown_where_paged: String,
    /// The line its notification shows there.
    pub text_where_paged: String,
    /// The alarms the run calls for now.
    pub alarms: Vec<OnCallRunAlarm>,
    /// How it ended; none while it goes on.
    pub ending: Option<OnCallRunEnding>,
}

/// Reads an on-call run for the message that follows it: the chat engine asks while it holds the
/// message, so that an older reading never replaces a newer one.
#[async_trait]
pub trait OnCallRunReader: Send + Sync {
    /// What the run's message says now; none while there is nothing to say yet. A run that is
    /// over is told as `told_as` says, where a message of it told that already.
    async fn read_run(
        &self,
        told_as: Option<&OnCallRunEnding>,
    ) -> Result<Option<OnCallRunMessage>, String>;
}

/// A security playbook step that waits for someone to approve it
/// (`SecurityPlaybookApprovalRound`): the engine reads the run, its case and what the step
/// proposes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybookApproval {
    /// The project the run is in.
    pub project_id: String,
    /// The run (`SecurityPlaybookRun`).
    pub run_id: String,
    /// The step's place in the run.
    pub step_index: u32,
}

/// Plain-text evidence rows of a playbook step approval email (`SecurityPlaybookApprovalEmailEvidence`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybookApprovalEmailEvidence {
    /// What the step will do and through which connection.
    pub action: String,
    /// Proposed targets, each with why it is one.
    pub targets: Vec<String>,
    /// Protected targets left alone.
    pub left_alone: Vec<String>,
    /// Evidence lines (request outcomes, threat intel, not protected, not own address).
    pub evidence: Vec<String>,
    /// Undo instructions.
    pub undo: String,
    /// Approval page URL on the case.
    pub approval_url: String,
}

/// Interactive Slack / Microsoft Teams direct-message copy of a playbook approval
/// (`WorkspaceSecurityPlaybookApproval.getMessage` + `keepDirectMessage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybookApprovalDirectMessage {
    /// The language it is written in, for a person who reads that one.
    pub language: String,
    /// Slack Block Kit JSON blocks (including signed Approve / Approve Some… / Reject / Open Case buttons).
    pub slack_blocks: Vec<Value>,
    /// Microsoft Teams Adaptive Card JSON (including signed Action.Submit / Action.OpenUrl buttons).
    pub teams_card: Value,
    /// Plain-text fallback / notification preview.
    pub notification_text: String,
    /// Live message key (`SecurityPlaybookApproval:{runId}:{stepIndex}`) for keeping/updating copies.
    pub message_key: String,
    /// Content hash stored in `WorkspaceLiveMessage.contentHash`.
    pub content_hash: String,
}

/// Both the email evidence and the interactive Slack/Teams direct messages of a waiting playbook
/// step approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybookApprovalRendered {
    /// Plain-text rows for the approval email.
    pub email: PlaybookApprovalEmailEvidence,
    /// The direct message, once in each language it was asked for in.
    pub direct_messages: Vec<PlaybookApprovalDirectMessage>,
}

/// What a record's hooks ask of the workspaces, where Node's services ask
/// `WorkspaceNotificationRuleService` and the workspace utilities around it. No call fails the
/// write that makes it: what a chat refuses is written in Notification Logs, and what cannot be
/// done as the project's connections, its rules or the record cannot be read is left to a job
/// ([`OWED_POSTS_JOB`]).
#[async_trait]
pub trait WorkspaceMessaging: Send + Sync + fmt::Debug {
    /// Opens the channels a new record's rules ask for, keeps them on the record, and invites
    /// the people the rules name (`createChannelsAndInviteUsersToChannelsBasedOnRules`, by way
    /// of each record's `*WorkspaceMessages.createChannelsAndInviteUsersToChannels`).
    async fn open_record_channels(
        &self,
        record: &WorkspaceRecord,
        name: &WorkspaceChannelNameSource,
        is_private: bool,
    ) -> WorkspaceChannelsCreated;

    /// Opens a new record's channels, posts its Created message in them and wherever its rules
    /// say, and says in the channels who could not be added to them: what its follow-up job does
    /// first. When the project's connections, its rules or the record cannot be read, no channel
    /// is opened and nothing is posted: it fails with the reason, for the job to be run again, and
    /// on the job's last run Notification Logs say that the message was not sent. Where an earlier
    /// run posted the Created message, it is not posted again.
    async fn announce_record(&self, new: &NewRecordPost<'_>) -> Result<(), String> {
        let members_not_added = match new.channels_named_from {
            Some(name) => {
                self.open_record_channels(new.record, name, new.is_private)
                    .await
                    .members_not_added
            }
            None => Vec::new(),
        };
        if let Some(created) = new.created {
            self.post_message(created).await;
        }
        self.note_members_not_added(new.record, &members_not_added)
            .await;
        Ok(())
    }

    /// Opens the channels of the rules that match a record only now - a team made its owner
    /// (`createChannelsForRulesThatNowMatch`).
    async fn open_channels_for_rules_that_now_match(
        &self,
        record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel>;

    /// Says in a new record's channels who could not be added to them
    /// (`ChannelMembersNotAddedNotice.noteAll`).
    async fn note_members_not_added(
        &self,
        record: &WorkspaceRecord,
        members: &[ChannelMembersNotAdded],
    );

    /// Posts a message about a record to its channels and to the channels and chats its rules
    /// name (`sendWorkspaceMarkdownNotification`), and says where it went.
    async fn post_message(&self, message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage>;

    /// Like [`Self::post_message`], without keeping the caller waiting on workspace HTTP calls:
    /// records any pending follow-up ordering synchronously, then delivers in the background
    /// (falling back to `WorkspacePostsOwed` on transient failure, #21679).
    async fn post_message_soon(&self, message: &WorkspaceMessage) {
        let _ = self.post_message(message).await;
    }

    /// Posts the messages that waited for a new record's Created message, in the order they were
    /// made (`WorkspaceCreatedMessageFirst`): a message about a record whose follow-up job
    /// ([`record_created_follow_up_key`]) is not done waits in that job. Once nothing waits, every
    /// message about the record is posted at once. Fails when what waits cannot be read, for the
    /// job to be run again.
    async fn post_held_messages(&self, _record: &WorkspaceRecord) -> Result<(), String> {
        Ok(())
    }

    /// Does what waits in a job, in its order. It fails, for the job to be run again, at the first
    /// that cannot be done yet: that one goes on waiting, with all behind it. On the job's last run
    /// (`is_last_try`) Notification Logs say of such a message that it was not sent, and the rest
    /// is done.
    async fn post_waiting(
        &self,
        waiting: WaitingPosts<'_>,
        _is_last_try: bool,
    ) -> Result<(), String> {
        match waiting {
            WaitingPosts::OfNewRecord(record) => self.post_held_messages(record).await,
            WaitingPosts::Owed(_) => Ok(()),
        }
    }

    /// Posts the messages about the many records one change moved, together where they say
    /// the same (`sendWorkspaceMarkdownNotificationsTogether`).
    async fn post_messages_together(&self, messages: &WorkspaceMessagesOfMany);

    /// The workspaces a project is connected to (`WorkspaceProjectAuthTokenService
    /// .getProjectAuths`): those its messages are written for. None for an engine that posts
    /// nowhere.
    async fn connected_workspaces(&self, _project_id: &str) -> Vec<WorkspaceType> {
        Vec::new()
    }

    /// The account a person connected in a project's workspace, or `None` when they connected
    /// none there.
    async fn account_in_workspace(
        &self,
        _project_id: &str,
        _user_id: &str,
        _workspace_type: WorkspaceType,
    ) -> Option<WorkspaceAccount> {
        None
    }

    /// Invites people to a record's channels, for `reason`
    /// (`inviteUsersBasedOnRulesAndWorkspaceChannels`).
    async fn invite_users(
        &self,
        record: &WorkspaceRecord,
        user_ids: &[String],
        reason: WorkspaceInviteReason,
    );

    /// Invites the members of teams made a record's owners to its channels
    /// (`inviteTeamsBasedOnRulesAndWorkspaceChannels`).
    async fn invite_teams(&self, record: &WorkspaceRecord, team_ids: &[String]);

    /// Posts `markdown` in a record's channels, then archives them
    /// (`archiveWorkspaceChannels`).
    async fn archive_record_channels(&self, record: &WorkspaceRecord, markdown: &str);

    /// Sets a record's channels' topic again from the record as it is now
    /// (`WorkspaceChannelTopic.refreshAfterUpdate`, `refreshInBackground`).
    async fn refresh_channel_topic(&self, record: &WorkspaceRecord);

    /// Draws a record's created card again where it was posted
    /// (`WorkspaceRecordAnnouncementCard.refreshInBackground`, `redrawInBackground`).
    async fn refresh_announcement_card(&self, record: &WorkspaceRecord);

    /// Brings the message that follows the on-call run `run_id` up to date wherever it is
    /// (`OnCallPolicyRunMessage.syncRun`): posts it where the updates of its record go and where
    /// somebody paged from a chat, edits it as the run goes, and posts each alarm once. Fails
    /// when the run or its messages cannot be read, or another change of them takes too long.
    async fn draw_on_call_run(
        &self,
        _project_id: &str,
        _run_id: &str,
        _reader: &dyn OnCallRunReader,
    ) -> Result<(), String> {
        Ok(())
    }

    /// Has a job draw the message of the on-call run `run_id`, which could not be drawn now
    /// ([`Self::draw_on_call_run`]).
    async fn draw_on_call_run_later(&self, _run_id: &str) {}

    /// Posts a playbook step's approval request, with its buttons, in the channels and chats
    /// of the project's Security Case rules that want approval requests, in each workspace the
    /// project is connected to, and keeps each post
    /// (`WorkspaceSecurityPlaybookApprovalMessages.postToChannels`): how many were kept.
    async fn post_playbook_approval(&self, approval: &PlaybookApproval) -> usize;

    /// Like [`Self::post_playbook_approval`], but distinguishes a failed database read or post
    /// (`Err`) from an approval that was read cleanly with zero matching channels (`Ok(0)`), so
    /// callers only mark the step as posted in channels once the read succeeded (`#21808`).
    async fn try_post_playbook_approval(
        &self,
        approval: &PlaybookApproval,
    ) -> Result<usize, String> {
        Ok(self.post_playbook_approval(approval).await)
    }

    /// Renders a playbook step's approval evidence (for email) and interactive Slack/Teams DM
    /// cards (with signed Approve / Approve Some… / Reject buttons) so person notifications carry
    /// the same evidence and interactive buttons as channel posts: the email in English, and a
    /// direct message in each of `languages`.
    async fn render_playbook_approval(
        &self,
        _approval: &PlaybookApproval,
        _languages: &[&str],
    ) -> Option<PlaybookApprovalRendered> {
        None
    }

    /// Draws every kept copy of a playbook run's approval requests again, as each stands now
    /// (`WorkspaceSecurityPlaybookApprovalMessages.refreshRun`, `refreshInBackground`).
    async fn refresh_playbook_approvals(&self, project_id: &str, run_id: &str);

    /// Starts the video calls that matching Slack and Microsoft Teams notification rules ask for
    /// (`VideoCallRuleExecutor.startCallsForIncident` / `startCallsForAlert`), those that a record
    /// has already left out. A call that could not be started is in Notification Logs and in the
    /// record's feed. When what the calls go by cannot be read, none is started, and it fails with
    /// the reason, for the job that asks to be run again.
    async fn start_video_calls_for_record(&self, _record: &WorkspaceRecord) -> Result<(), String> {
        Ok(())
    }

    /// Edits every kept post stored under `message_key` (`WorkspaceLiveMessage`) in place,
    /// keeping each post's `leadBlocks` and replacing what follows them with the matching
    /// workspace's blocks from `blocks` (`RemediationChatMessage.refreshKeptMessages`).
    async fn refresh_kept_message_blocks(
        &self,
        _project_id: &str,
        _message_key: &str,
        _blocks: &[WorkspaceMessageBlocks],
    ) {
    }
}

/// The operations this process has warned about calling on an unfilled relay.
fn said_unfilled() -> &'static Mutex<BTreeSet<&'static str>> {
    static SAID: OnceLock<Mutex<BTreeSet<&'static str>>> = OnceLock::new();
    SAID.get_or_init(Mutex::default)
}

/// Logs once per process when a [`WorkspaceMessagingRelay`] is called before [`WorkspaceMessagingRelay::fill`].
fn warn_unfilled(operation: &'static str) {
    if said_unfilled().lock().insert(operation) {
        tracing::warn!("workspace messaging relay called before fill: {operation}");
    }
}

/// Silent no-op [`WorkspaceMessaging`] double for tests (excluded from production binaries).
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopWorkspaceMessaging;

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl WorkspaceMessaging for NoopWorkspaceMessaging {
    async fn open_record_channels(
        &self,
        _record: &WorkspaceRecord,
        _name: &WorkspaceChannelNameSource,
        _is_private: bool,
    ) -> WorkspaceChannelsCreated {
        WorkspaceChannelsCreated::default()
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        _record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        Vec::new()
    }

    async fn note_members_not_added(
        &self,
        _record: &WorkspaceRecord,
        _members: &[ChannelMembersNotAdded],
    ) {
    }

    async fn post_message(&self, _message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        Vec::new()
    }

    async fn post_messages_together(&self, _messages: &WorkspaceMessagesOfMany) {}

    async fn invite_users(
        &self,
        _record: &WorkspaceRecord,
        _user_ids: &[String],
        _reason: WorkspaceInviteReason,
    ) {
    }

    async fn invite_teams(&self, _record: &WorkspaceRecord, _team_ids: &[String]) {}

    async fn archive_record_channels(&self, _record: &WorkspaceRecord, _markdown: &str) {}

    async fn refresh_channel_topic(&self, _record: &WorkspaceRecord) {}

    async fn refresh_announcement_card(&self, _record: &WorkspaceRecord) {}

    async fn post_playbook_approval(&self, _approval: &PlaybookApproval) -> usize {
        0
    }

    async fn refresh_playbook_approvals(&self, _project_id: &str, _run_id: &str) {}
}

/// Answers calls on a [`WorkspaceMessagingRelay`] before [`WorkspaceMessagingRelay::fill`] is
/// invoked, logging once per operation across every trait method so a wiring bug is visible.
#[derive(Debug, Clone, Copy, Default)]
struct UnfilledWorkspaceMessagingRelay;

#[async_trait]
impl WorkspaceMessaging for UnfilledWorkspaceMessagingRelay {
    async fn open_record_channels(
        &self,
        _record: &WorkspaceRecord,
        _name: &WorkspaceChannelNameSource,
        _is_private: bool,
    ) -> WorkspaceChannelsCreated {
        warn_unfilled("open_record_channels");
        WorkspaceChannelsCreated::default()
    }

    async fn announce_record(&self, _new: &NewRecordPost<'_>) -> Result<(), String> {
        warn_unfilled("announce_record");
        Ok(())
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        _record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        warn_unfilled("open_channels_for_rules_that_now_match");
        Vec::new()
    }

    async fn note_members_not_added(
        &self,
        _record: &WorkspaceRecord,
        _members: &[ChannelMembersNotAdded],
    ) {
        warn_unfilled("note_members_not_added");
    }

    async fn post_message(&self, _message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        warn_unfilled("post_message");
        Vec::new()
    }

    async fn post_message_soon(&self, _message: &WorkspaceMessage) {
        warn_unfilled("post_message_soon");
    }

    async fn post_held_messages(&self, _record: &WorkspaceRecord) -> Result<(), String> {
        warn_unfilled("post_held_messages");
        Ok(())
    }

    async fn post_waiting(
        &self,
        _waiting: WaitingPosts<'_>,
        _is_last_try: bool,
    ) -> Result<(), String> {
        warn_unfilled("post_waiting");
        Ok(())
    }

    async fn post_messages_together(&self, _messages: &WorkspaceMessagesOfMany) {
        warn_unfilled("post_messages_together");
    }

    async fn connected_workspaces(&self, _project_id: &str) -> Vec<WorkspaceType> {
        warn_unfilled("connected_workspaces");
        Vec::new()
    }

    async fn account_in_workspace(
        &self,
        _project_id: &str,
        _user_id: &str,
        _workspace_type: WorkspaceType,
    ) -> Option<WorkspaceAccount> {
        warn_unfilled("account_in_workspace");
        None
    }

    async fn invite_users(
        &self,
        _record: &WorkspaceRecord,
        _user_ids: &[String],
        _reason: WorkspaceInviteReason,
    ) {
        warn_unfilled("invite_users");
    }

    async fn invite_teams(&self, _record: &WorkspaceRecord, _team_ids: &[String]) {
        warn_unfilled("invite_teams");
    }

    async fn archive_record_channels(&self, _record: &WorkspaceRecord, _markdown: &str) {
        warn_unfilled("archive_record_channels");
    }

    async fn refresh_channel_topic(&self, _record: &WorkspaceRecord) {
        warn_unfilled("refresh_channel_topic");
    }

    async fn refresh_announcement_card(&self, _record: &WorkspaceRecord) {
        warn_unfilled("refresh_announcement_card");
    }

    async fn draw_on_call_run(
        &self,
        _project_id: &str,
        _run_id: &str,
        _reader: &dyn OnCallRunReader,
    ) -> Result<(), String> {
        warn_unfilled("draw_on_call_run");
        Ok(())
    }

    async fn draw_on_call_run_later(&self, _run_id: &str) {
        warn_unfilled("draw_on_call_run_later");
    }

    async fn post_playbook_approval(&self, _approval: &PlaybookApproval) -> usize {
        warn_unfilled("post_playbook_approval");
        0
    }

    async fn try_post_playbook_approval(
        &self,
        _approval: &PlaybookApproval,
    ) -> Result<usize, String> {
        warn_unfilled("try_post_playbook_approval");
        Ok(0)
    }

    async fn render_playbook_approval(
        &self,
        _approval: &PlaybookApproval,
        _languages: &[&str],
    ) -> Option<PlaybookApprovalRendered> {
        warn_unfilled("render_playbook_approval");
        None
    }

    async fn refresh_playbook_approvals(&self, _project_id: &str, _run_id: &str) {
        warn_unfilled("refresh_playbook_approvals");
    }

    async fn start_video_calls_for_record(&self, _record: &WorkspaceRecord) -> Result<(), String> {
        warn_unfilled("start_video_calls_for_record");
        Ok(())
    }

    async fn refresh_kept_message_blocks(
        &self,
        _project_id: &str,
        _message_key: &str,
        _blocks: &[WorkspaceMessageBlocks],
    ) {
        warn_unfilled("refresh_kept_message_blocks");
    }
}

/// What answers a relay's calls before it is filled.
static UNFILLED: UnfilledWorkspaceMessagingRelay = UnfilledWorkspaceMessagingRelay;

/// The workspace messaging the hooks are handed before the engine exists: the app fills it
/// once it has built the database service the engine reads. Until then, every call warns once
/// per operation and posts nothing; a clone shares what fills it.
#[derive(Debug, Clone, Default)]
pub struct WorkspaceMessagingRelay {
    engine: Arc<OnceLock<Arc<dyn WorkspaceMessaging>>>,
}

impl WorkspaceMessagingRelay {
    /// A relay not filled yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fills the relay with `engine`, for every clone of it: `false`, and nothing changes, when
    /// it was filled already.
    pub fn fill(&self, engine: Arc<dyn WorkspaceMessaging>) -> bool {
        self.engine.set(engine).is_ok()
    }

    /// Whether it was filled.
    pub fn is_filled(&self) -> bool {
        self.engine.get().is_some()
    }

    /// What answers its calls now.
    fn target(&self) -> &dyn WorkspaceMessaging {
        match self.engine.get() {
            Some(engine) => engine.as_ref(),
            None => &UNFILLED,
        }
    }
}

#[async_trait]
impl WorkspaceMessaging for WorkspaceMessagingRelay {
    async fn open_record_channels(
        &self,
        record: &WorkspaceRecord,
        name: &WorkspaceChannelNameSource,
        is_private: bool,
    ) -> WorkspaceChannelsCreated {
        self.target()
            .open_record_channels(record, name, is_private)
            .await
    }

    async fn announce_record(&self, new: &NewRecordPost<'_>) -> Result<(), String> {
        self.target().announce_record(new).await
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        self.target()
            .open_channels_for_rules_that_now_match(record)
            .await
    }

    async fn note_members_not_added(
        &self,
        record: &WorkspaceRecord,
        members: &[ChannelMembersNotAdded],
    ) {
        self.target().note_members_not_added(record, members).await;
    }

    async fn post_message(&self, message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        self.target().post_message(message).await
    }

    async fn post_message_soon(&self, message: &WorkspaceMessage) {
        self.target().post_message_soon(message).await;
    }

    async fn post_held_messages(&self, record: &WorkspaceRecord) -> Result<(), String> {
        self.target().post_held_messages(record).await
    }

    async fn post_waiting(
        &self,
        waiting: WaitingPosts<'_>,
        is_last_try: bool,
    ) -> Result<(), String> {
        self.target().post_waiting(waiting, is_last_try).await
    }

    async fn post_messages_together(&self, messages: &WorkspaceMessagesOfMany) {
        self.target().post_messages_together(messages).await;
    }

    async fn connected_workspaces(&self, project_id: &str) -> Vec<WorkspaceType> {
        self.target().connected_workspaces(project_id).await
    }

    async fn account_in_workspace(
        &self,
        project_id: &str,
        user_id: &str,
        workspace_type: WorkspaceType,
    ) -> Option<WorkspaceAccount> {
        self.target()
            .account_in_workspace(project_id, user_id, workspace_type)
            .await
    }

    async fn invite_users(
        &self,
        record: &WorkspaceRecord,
        user_ids: &[String],
        reason: WorkspaceInviteReason,
    ) {
        self.target().invite_users(record, user_ids, reason).await;
    }

    async fn invite_teams(&self, record: &WorkspaceRecord, team_ids: &[String]) {
        self.target().invite_teams(record, team_ids).await;
    }

    async fn archive_record_channels(&self, record: &WorkspaceRecord, markdown: &str) {
        self.target()
            .archive_record_channels(record, markdown)
            .await;
    }

    async fn refresh_channel_topic(&self, record: &WorkspaceRecord) {
        self.target().refresh_channel_topic(record).await;
    }

    async fn refresh_announcement_card(&self, record: &WorkspaceRecord) {
        self.target().refresh_announcement_card(record).await;
    }

    async fn draw_on_call_run(
        &self,
        project_id: &str,
        run_id: &str,
        reader: &dyn OnCallRunReader,
    ) -> Result<(), String> {
        self.target()
            .draw_on_call_run(project_id, run_id, reader)
            .await
    }

    async fn draw_on_call_run_later(&self, run_id: &str) {
        self.target().draw_on_call_run_later(run_id).await;
    }

    async fn post_playbook_approval(&self, approval: &PlaybookApproval) -> usize {
        self.target().post_playbook_approval(approval).await
    }

    async fn try_post_playbook_approval(
        &self,
        approval: &PlaybookApproval,
    ) -> Result<usize, String> {
        self.target().try_post_playbook_approval(approval).await
    }

    async fn render_playbook_approval(
        &self,
        approval: &PlaybookApproval,
        languages: &[&str],
    ) -> Option<PlaybookApprovalRendered> {
        self.target()
            .render_playbook_approval(approval, languages)
            .await
    }

    async fn refresh_playbook_approvals(&self, project_id: &str, run_id: &str) {
        self.target()
            .refresh_playbook_approvals(project_id, run_id)
            .await;
    }

    async fn start_video_calls_for_record(&self, record: &WorkspaceRecord) -> Result<(), String> {
        self.target().start_video_calls_for_record(record).await
    }

    async fn refresh_kept_message_blocks(
        &self,
        project_id: &str,
        message_key: &str,
        blocks: &[WorkspaceMessageBlocks],
    ) {
        self.target()
            .refresh_kept_message_blocks(project_id, message_key, blocks)
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn workspace_event_types_follow_up_keys_and_default_trait_methods() {
        for kind in WorkspaceEventType::ALL {
            assert_eq!(WorkspaceEventType::from_value(kind.as_str()), Some(kind));
            if let Some(table) = kind.table() {
                assert_eq!(WorkspaceEventType::from_table(table), Some(kind));
                assert!(kind.has_record_channels());
            } else {
                assert!(!kind.has_record_channels());
            }
        }
        assert_eq!(WorkspaceEventType::from_table("UnknownTable"), None);
        assert!(WorkspaceEventType::AlertEpisode.can_post_in_thread());
        assert!(!WorkspaceEventType::Monitor.can_post_in_thread());

        let inc = WorkspaceRecord::new("p1", WorkspaceEventType::Incident, "REC-1");
        assert_eq!(
            record_created_follow_up_key(&inc),
            Some("record-created-follow-up:Incident:rec-1".to_string())
        );
        let case = WorkspaceRecord::new("p1", WorkspaceEventType::SecurityCase, "c1");
        assert_eq!(record_created_follow_up_key(&case), None);

        // Exercise NoopWorkspaceMessaging default trait methods.
        let noop = NoopWorkspaceMessaging;
        assert!(noop.post_held_messages(&inc).await.is_ok());
        assert!(noop.connected_workspaces("p1").await.is_empty());
        assert!(noop
            .account_in_workspace("p1", "u1", WorkspaceType::Slack)
            .await
            .is_none());
        assert_eq!(noop.start_video_calls_for_record(&inc).await, Ok(()));
        noop.refresh_kept_message_blocks("p1", "k1", &[]).await;
        let approval = PlaybookApproval {
            project_id: "p1".into(),
            run_id: "r1".into(),
            step_index: 0,
        };
        assert!(noop
            .render_playbook_approval(&approval, &["en"])
            .await
            .is_none());
    }

    #[test]
    fn a_message_says_as_much_of_a_description_as_it_is_asked_for() {
        for choice in DescriptionToPost::ALL {
            assert_eq!(DescriptionToPost::from_value(choice.as_str()), Some(choice));
        }
        assert_eq!(DescriptionToPost::from_value("full"), None);
        // Of two rules that post in one channel, the one that asks for more is heard.
        assert!(DescriptionToPost::Full > DescriptionToPost::FirstLines);
        assert!(DescriptionToPost::FirstLines > DescriptionToPost::None);

        let record = WorkspaceRecord::new("p1", WorkspaceEventType::Incident, "i1");
        let mut message = WorkspaceMessage::new(record, "all of it");
        let said = |message: &WorkspaceMessage| {
            DescriptionToPost::ALL.map(|choice| message.markdown_with(choice).to_string())
        };
        assert_eq!(said(&message), ["all of it"; 3]);
        message.less_description = Some(LessDescription {
            first_lines: "its first lines".to_string(),
            none: "none of it".to_string(),
        });
        assert_eq!(
            said(&message),
            ["all of it", "its first lines", "none of it"]
        );
    }
}
