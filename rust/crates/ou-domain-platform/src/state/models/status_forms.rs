//! Topology inventory, status-page subscriber, maintenance, and public-form state models.

use super::*;

/// One `InventoryItem` row for Topology queries and in-memory / twin testing.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopologyInventoryItemRecord {
    /// Item UUID (`_id`).
    pub id: String,
    /// Project UUID (`projectId`).
    pub project_id: String,
    /// Unique entity key (`entityKey`).
    pub entity_key: String,
    /// Entity type (`entityType`, e.g. `"service"`, `"k8s.pod"`, `"network.device"`).
    pub entity_type: String,
    /// Human-readable display name (`displayName`).
    pub display_name: Option<String>,
    /// Lifecycle source (`"discovered"`, `"inventory"`, `"manual"`).
    pub source: String,
    /// First time observed (`firstSeenAt`).
    pub first_seen_at: Option<DateTime<Utc>>,
    /// Most recent heartbeat (`lastSeenAt`).
    pub last_seen_at: Option<DateTime<Utc>>,
    /// Linked typed table name (`resourceType`).
    pub resource_type: Option<String>,
    /// Linked typed table UUID (`resourceId`).
    pub resource_id: Option<String>,
    /// Identifying resource attributes (`identifyingAttributes`).
    pub identifying_attributes: Option<Map<String, Value>>,
    /// Descriptive resource attributes (`descriptiveAttributes`).
    pub descriptive_attributes: Option<Map<String, Value>>,
    /// Whether archived (`isArchived`).
    pub is_archived: bool,
    /// Row creation instant (`createdAt`, used for duplicate-key tie-breaking).
    pub created_at: DateTime<Utc>,
}

/// One `InventoryItemRelationship` row for Topology queries and in-memory / twin testing.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopologyInventoryRelationshipRecord {
    /// Relationship UUID (`_id`).
    pub id: String,
    /// Project UUID (`projectId`).
    pub project_id: String,
    /// Source entity key (`fromEntityKey`).
    pub from_entity_key: String,
    /// Target entity key (`toEntityKey`).
    pub to_entity_key: String,
    /// Relationship type (`"depends-on"`, `"runs-on"`, `"hosted-on"`, `"part-of"`, `"member-of"`, ...).
    pub relationship_type: String,
    /// Observed call count (`callCount`).
    pub call_count: Option<i64>,
    /// Observed error count (`errorCount`).
    pub error_count: Option<i64>,
    /// Observed average latency in ms (`avgDurationMs`).
    pub avg_duration_ms: Option<i64>,
    /// Most recent observation (`lastSeenAt`).
    pub last_seen_at: Option<DateTime<Utc>>,
    /// Row creation instant (`createdAt`).
    pub created_at: DateTime<Utc>,
}

/// What a status page shows, as the overview routes here give it. Node
/// builds this from its monitors, incidents, episodes, events and
/// announcements; no store reads it from Node's tables yet, so only the
/// in-memory store holds it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageContent {
    /// Overall status label (e.g. `"Operational"`, `"Degraded"`).
    pub overall_status: String,
    /// Overall uptime percentage.
    pub uptime_percentage: f64,
    /// Listed resource IDs/names.
    pub resources: Vec<Value>,
    /// Public incidents shown on the status page.
    pub incidents: Vec<Value>,
    /// Public episodes shown on the status page.
    pub episodes: Vec<Value>,
    /// Public scheduled maintenance events shown on the status page.
    pub scheduled_maintenances: Vec<Value>,
    /// Public announcements shown on the status page.
    pub announcements: Vec<Value>,
}

/// What the in-memory store answers for a status page's contents, which
/// are read from Node's tables (#14031).
#[cfg(any(test, feature = "testkit"))]
pub const CONTENTS_IN_POSTGRES_ONLY: &str =
    "A status page's contents are read from PostgreSQL, and this server keeps its records in memory.";

/// What files are attached to: the records the attachment routes serve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AttachmentOwner {
    /// A `StatusPageAnnouncement` (its `StatusPageAnnouncementFile`s).
    StatusPageAnnouncement,
    /// A `ScheduledMaintenancePublicNote` (its `ScheduledMaintenancePublicNoteFile`s).
    ScheduledMaintenancePublicNote,
    /// A `ScheduledMaintenanceInternalNote` (its `ScheduledMaintenanceInternalNoteFile`s).
    ScheduledMaintenanceInternalNote,
}

/// What shows images of its own to its visitors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageOwner {
    /// A `StatusPage`: its `favicon`, `logo`, `dark-theme-logo` and `cover-image`.
    StatusPage,
    /// A `Dashboard`: its `favicon`, `logo` and `dark-theme-logo`.
    Dashboard,
}

/// A record files are attached to, as the attachment routes read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentHolder {
    /// Record UUID.
    pub id: String,
    /// What it is.
    pub owner: AttachmentOwner,
    /// Its project.
    pub project_id: String,
    /// Its attached files.
    pub file_ids: Vec<String>,
    /// An announcement's status pages (`AnnouncementStatusPage`).
    pub status_page_ids: Vec<String>,
    /// When an announcement starts showing (`showAnnouncementAt`).
    pub show_at: Option<DateTime<Utc>>,
    /// A note's scheduled maintenance event.
    pub scheduled_maintenance_id: Option<String>,
    /// Whether a public note is published (`isPublished`); one waiting for
    /// approval is shown nowhere.
    pub is_published: bool,
}

/// Status page subscriber record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageSubscriberRecord {
    /// Subscriber UUID.
    pub id: String,
    /// Status Page UUID.
    pub status_page_id: String,
    /// Project UUID.
    pub project_id: String,
    /// Subscriber email/phone/webhook destination.
    pub subscriber_email: Option<String>,
    /// Secret unsubscribe/manage token (never exposed by legacy redirect!).
    pub unsubscribe_token: String,
    /// Whether confirmed.
    pub is_confirmed: bool,
    /// Whether unsubscribed.
    pub is_unsubscribed: bool,
    /// Subscribed resource IDs.
    pub subscribed_resource_ids: Vec<String>,
}

/// Full status page subscriber record covering all 5 contact channels,
/// confirmation codes, language, team-added provenance, and resource/event-type flags
/// (`StatusPageSubscriberService`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageSubscriberFull {
    /// Core subscriber fields.
    pub record: StatusPageSubscriberRecord,
    /// SMS phone number (E.164).
    pub subscriber_phone: Option<String>,
    /// Slack incoming webhook URL (stored encrypted in PG).
    pub slack_incoming_webhook_url: Option<String>,
    /// Slack workspace name.
    pub slack_workspace_name: Option<String>,
    /// Microsoft Teams incoming webhook URL (stored encrypted in PG).
    pub microsoft_teams_incoming_webhook_url: Option<String>,
    /// Microsoft Teams workspace name.
    pub microsoft_teams_workspace_name: Option<String>,
    /// Generic webhook URL (stored encrypted in PG).
    pub subscriber_webhook: Option<String>,
    /// 64-hex confirmation code sent in the confirmation link.
    pub subscription_confirmation_token: Option<String>,
    /// Whether the team added this subscriber (dashboard/API/workflow) vs visitor sign-up.
    pub is_added_by_team: bool,
    /// Whether to send the "You have subscribed" welcome message.
    pub send_you_have_subscribed_message: bool,
    /// Normalized subscriber language code (e.g. `"en"`, `"de"`), or `None` for page default.
    pub language: Option<String>,
    /// Creation timestamp (used for 24h confirmation-link expiry & `holdsItsContact`).
    pub created_at: Option<DateTime<Utc>>,
    /// Timestamp when unsubscribed.
    pub unsubscribed_at: Option<DateTime<Utc>>,
    /// Teammate who added this subscriber (for `notifyTeamOfUnsubscribe`).
    pub created_by_user_id: Option<String>,
    /// Whether subscribed to all resources on the status page.
    pub is_subscribed_to_all_resources: bool,
    /// Whether subscribed to all status page event types.
    pub is_subscribed_to_all_event_types: bool,
    /// Specific event types when `is_subscribed_to_all_event_types == false`.
    pub status_page_event_types: Vec<String>,
}

impl StatusPageSubscriberFull {
    /// Wraps a minimal [`StatusPageSubscriberRecord`] with Node's default extra fields.
    pub fn from_record(record: StatusPageSubscriberRecord) -> Self {
        let all_resources = record.subscribed_resource_ids.is_empty();
        Self {
            record,
            subscriber_phone: None,
            slack_incoming_webhook_url: None,
            slack_workspace_name: None,
            microsoft_teams_incoming_webhook_url: None,
            microsoft_teams_workspace_name: None,
            subscriber_webhook: None,
            subscription_confirmation_token: None,
            is_added_by_team: false,
            send_you_have_subscribed_message: true,
            language: None,
            created_at: None,
            unsubscribed_at: None,
            created_by_user_id: None,
            is_subscribed_to_all_resources: all_resources,
            is_subscribed_to_all_event_types: true,
            status_page_event_types: Vec::new(),
        }
    }
}

/// Page- and project-level subscriber settings read by `StatusPageSubscriberService`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusPageSubscriberPolicy {
    /// Status Page UUID.
    pub status_page_id: String,
    /// Owning Project UUID.
    pub project_id: String,
    /// Page display title (falls back to name).
    pub page_title: String,
    /// Its custom domains, the newest first. What its subscribers are sent links to one that is
    /// live, as `status_page_url` picks it.
    pub domains: Vec<StatusPageDomainRecord>,
    /// Whether the status page is archived.
    pub is_archived: bool,
    /// Whether the owning project is blocked by a master admin.
    pub is_project_blocked: bool,
    /// Whether subscriptions are shown/enabled on the status page (`showSubscriberPageOnStatusPage`).
    pub show_subscriber_page_on_status_page: bool,
    /// Whether the status page is public (`isPublicStatusPage`).
    pub is_public_status_page: bool,
    /// Optional status page logo URL (`{statusPageUrl}/logo` or API logo URL).
    pub logo_url: Option<String>,
    /// Optional custom `ProjectSmtpConfig` ID configured on the status page (`smtpConfigId`).
    pub smtp_config_id: Option<String>,
    /// The page's own Call & SMS config (`callSmsConfigId`): its subscribers are texted through
    /// it, or through the server's settings without one.
    pub call_sms_config_id: Option<String>,
    /// Optional custom email footer text when `enableCustomSubscriberEmailNotificationFooterText` is enabled.
    pub custom_footer_text: Option<String>,
    /// The page's Default Language (`defaultLanguage`): a subscriber without a language of its
    /// own is written to in it (`SubscriberLanguage.getStatusPageLanguage`).
    pub default_language: Option<String>,
    /// Channel enablement flags.
    pub enable_email_subscribers: bool,
    pub enable_sms_subscribers: bool,
    /// Project-level SMS notifications switch (`Project.enableSmsNotifications`, `A4-T3-09`).
    pub enable_project_sms_notifications: bool,
    pub enable_slack_subscribers: bool,
    pub enable_microsoft_teams_subscribers: bool,
    pub enable_webhook_subscribers: bool,
    /// Restricts subscribers to private users of the status page (email only).
    pub limit_subscribers_to_private_users: bool,
    /// Optional allowlist of email domains (lowercased, stripped of leading `@`).
    pub allowed_subscriber_email_domains: Vec<String>,
    /// Whether the project is on the Free billing plan.
    pub is_free_plan: bool,
    /// Whether the project's billing subscription is unpaid.
    pub is_subscription_unpaid: bool,
    /// Count of existing active subscribers in the project (for Free plan limit).
    pub project_subscriber_count: u64,
}

impl Default for StatusPageSubscriberPolicy {
    fn default() -> Self {
        Self {
            status_page_id: String::new(),
            project_id: String::new(),
            page_title: String::new(),
            domains: Vec::new(),
            is_archived: false,
            is_project_blocked: false,
            show_subscriber_page_on_status_page: true,
            is_public_status_page: true,
            logo_url: None,
            smtp_config_id: None,
            call_sms_config_id: None,
            custom_footer_text: None,
            default_language: None,
            enable_email_subscribers: true,
            enable_sms_subscribers: true,
            enable_project_sms_notifications: true,
            enable_slack_subscribers: true,
            enable_microsoft_teams_subscribers: true,
            enable_webhook_subscribers: true,
            limit_subscribers_to_private_users: false,
            allowed_subscriber_email_domains: Vec::new(),
            is_free_plan: false,
            is_subscription_unpaid: false,
            project_subscriber_count: 0,
        }
    }
}

/// Outcome returned when `atomic_unsubscribe_subscriber` actually transitions a
/// row from `isUnsubscribed = false` to `true`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsubscribedSubscriberOutcome {
    /// Unsubscribed subscriber UUID.
    pub subscriber_id: String,
    /// Owning Project UUID.
    pub project_id: String,
    /// Status Page UUID.
    pub status_page_id: String,
}

/// Kind of subscriber notification message sent by `StatusPageSubscriberService`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SubscriberNotificationKind {
    /// Confirmation link (`confirm-subscription/{id}?verification-token={code}`).
    Confirmation,
    /// Welcome ("You have subscribed") notification.
    Subscribed,
    /// Manage-subscription link (`update-subscription/{id}-{token}`).
    ManageSubscriptionLink,
}

/// Outbound subscriber message dispatched by [`SubscriberNotifier`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriberNotificationMessage {
    /// Message kind.
    pub kind: SubscriberNotificationKind,
    /// Project UUID.
    pub project_id: String,
    /// Status Page UUID.
    pub status_page_id: String,
    /// Subscriber UUID.
    pub subscriber_id: String,
    /// Status Page title.
    pub page_title: String,
    /// Channel (`email`, `sms`, `slack`, `microsoft-teams`, `webhook`).
    pub channel: String,
    /// Destination address/phone/webhook URL.
    pub destination: String,
    /// Action link (confirmation link, manage link, or unsubscribe link).
    pub action_url: String,
    /// Unsubscribe link (`{statusPageUrl}/unsubscribe/{id}-{token}`).
    pub unsubscribe_url: String,
    /// Language code if set.
    pub language: Option<String>,
    /// Public status page base URL (`https://...`).
    #[serde(default)]
    pub status_page_url: String,
    /// Optional status page logo URL for branded email templates.
    #[serde(default)]
    pub logo_url: Option<String>,
    /// Whether the status page is public (`isPublicStatusPage`).
    #[serde(default)]
    pub is_public_status_page: bool,
    /// Optional custom `ProjectSmtpConfig` ID (`smtpConfigId`).
    #[serde(default)]
    pub smtp_config_id: Option<String>,
    /// The page's own `ProjectCallSMSConfig` ID (`callSmsConfigId`), which a text goes out
    /// through; the server's settings send it without one.
    #[serde(default)]
    pub call_sms_config_id: Option<String>,
    /// Optional custom email footer text (`subscriberEmailNotificationFooterText`).
    #[serde(default)]
    pub footer_text: Option<String>,
    /// The page's own template of this message on its channel, when it has one that Node
    /// used (`StatusPageSubscriberNotificationTemplate`): an email's with the page's own SMTP
    /// config, a text's with its own Call & SMS config, and for the manage link Slack's and
    /// Microsoft Teams' too.
    #[serde(default)]
    pub template: Option<SubscriberMessageTemplate>,
    /// Whether the team added the subscriber (`isAddedByTeam`): its webhook is held to the
    /// rule for the team's own URLs, as Node's `StatusPageSubscriberWebhookUtil` held it.
    #[serde(default)]
    pub is_added_by_team: bool,
}

/// A status page's own template of a subscriber message
/// (`StatusPageSubscriberNotificationTemplate`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriberMessageTemplate {
    /// Its email subject (`emailSubject`), a template too; the default subject without one.
    #[serde(default)]
    pub email_subject: Option<String>,
    /// Its body (`templateBody`).
    pub template_body: String,
}

/// Team notification emitted when a team-added subscriber unsubscribes itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamUnsubscribeNotice {
    /// Project UUID.
    pub project_id: String,
    /// Status Page UUID.
    pub status_page_id: String,
    /// Subscriber UUID.
    pub subscriber_id: String,
    /// The status page's name, else its title, else `Status Page` (Node's
    /// `statusPage.name || statusPage.pageTitle || "Status Page"`).
    pub status_page_name: String,
    /// The subscriber's channel, as Node's `StatusPageSubscriberUnsubscribeChannel` names it
    /// (`Email`, `SMS`, `Slack`, `MicrosoftTeams`, `Webhook`).
    pub channel: String,
    /// Its contact on it: the email address, the phone number (not masked), the workspace's
    /// name, or the webhook's host.
    pub contact: String,
    /// Source of unsubscribe (`unsubscribe-link`, `manage-subscription`, etc.).
    pub source: String,
    /// Who is told: the page's owners and the subscriber's creator who are members of the
    /// project, each once.
    pub recipients: Vec<NoticeRecipient>,
    /// When the unsubscribe occurred.
    pub unsubscribed_at: DateTime<Utc>,
    /// Who added the subscriber: the teammate's name, else their email address.
    pub added_by_name: Option<String>,
    /// When the subscriber was added.
    pub added_at: Option<DateTime<Utc>>,
    /// The status page's list of subscribers on the subscriber's channel, in the Dashboard.
    pub subscriber_list_url: String,
}

/// A teammate told that a subscriber the team added unsubscribed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeRecipient {
    /// The teammate's user id.
    pub user_id: String,
    /// Their email address.
    pub email: String,
}

/// OneUptime AI's conversion of one query of a dashboard being imported to
/// PromQL (Node's `ImportQueryConversion`), for `DashboardAPI`'s
/// `/import/convert-query-with-ai`.
#[async_trait]
pub trait ImportQueryConverter: Send + Sync + fmt::Debug {
    /// Converts the query the import's preview sent in `body` (its `language`,
    /// `query` and `variableNames`) for a chart of `project_id`, asked by
    /// `user_id`. Answers `{ promQL, explanation }`.
    async fn convert_query(
        &self,
        project_id: &str,
        user_id: Option<&str>,
        body: &Value,
    ) -> Result<Value, DbError>;
}

/// Asynchronous dispatcher for subscriber confirmation, welcome, manage-link,
/// and team unsubscribe notifications (#14032).
#[async_trait]
pub trait SubscriberNotifier: Send + Sync + fmt::Debug {
    /// Sends a confirmation, welcome, or manage-subscription notification.
    async fn send_subscriber_message(&self, message: SubscriberNotificationMessage);
    /// Sends `message` and waits until it went out. An error says why it did not, and whether
    /// another try may help.
    async fn deliver_subscriber_message(
        &self,
        message: SubscriberNotificationMessage,
    ) -> Result<(), NotSent> {
        self.send_subscriber_message(message).await;
        Ok(())
    }
    /// Whether the first message of a new subscriber waits in a queue until it went out, as a
    /// server's does. Where it does not, as in a unit test, it is sent once.
    fn has_queue(&self) -> bool {
        false
    }
    /// Notifies status page owners and the creator when a team-added subscriber unsubscribes.
    async fn send_team_unsubscribe_notice(&self, notice: TeamUnsubscribeNotice);
}

/// In-memory recording [`SubscriberNotifier`] used in unit and integration tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct RecordingSubscriberNotifier {
    pub(in super::super) messages: RwLock<Vec<SubscriberNotificationMessage>>,
    pub(in super::super) team_notices: RwLock<Vec<TeamUnsubscribeNotice>>,
}

#[cfg(any(test, feature = "testkit"))]
impl RecordingSubscriberNotifier {
    /// Snapshot of all dispatched subscriber messages.
    pub fn messages(&self) -> Vec<SubscriberNotificationMessage> {
        self.messages.read().clone()
    }

    /// Snapshot of all dispatched team unsubscribe notices.
    pub fn team_notices(&self) -> Vec<TeamUnsubscribeNotice> {
        self.team_notices.read().clone()
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl SubscriberNotifier for RecordingSubscriberNotifier {
    async fn send_subscriber_message(&self, message: SubscriberNotificationMessage) {
        self.messages.write().push(message);
    }

    async fn send_team_unsubscribe_notice(&self, notice: TeamUnsubscribeNotice) {
        self.team_notices.write().push(notice);
    }
}

/// Stored Scheduled Maintenance event (a `ScheduledMaintenance` row).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledMaintenanceRecord {
    /// Maintenance UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Title.
    pub title: String,
    /// Description.
    pub description: String,
    /// Start instant.
    pub starts_at: DateTime<Utc>,
    /// End instant.
    pub ends_at: DateTime<Utc>,
    /// Its current state's name (`currentScheduledMaintenanceState.name`).
    pub current_state_name: String,
    /// The status pages it is on (`ScheduledMaintenanceStatusPage`).
    pub status_page_ids: Vec<String>,
    /// Whether status pages show it (`isVisibleOnStatusPage`).
    pub is_visible_on_status_page: bool,
    /// When status pages start showing it, if not at once (`publishOnStatusPageAt`).
    pub publish_on_status_page_at: Option<DateTime<Utc>>,
    /// Last modified timestamp (used for `.ics` DTSTAMP).
    pub updated_at: DateTime<Utc>,
}

/// Stored Form record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormRecord {
    /// Form UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Public share key UUID.
    pub share_key: String,
    /// The custom domains it has, live or not, the newest first (`FormDomain`).
    #[serde(default)]
    pub domains: Vec<StatusPageDomainRecord>,
    /// Form title (`Form.name`).
    pub title: String,
    /// Form description.
    pub description: String,
    /// Questions schema (`Form.fields`).
    pub fields: Vec<Value>,
    /// Whether form is enabled.
    pub is_enabled: bool,
    /// Whether visitors must sign in.
    pub require_sign_in: bool,
    /// Allowed client IP CIDRs/addresses (empty = allow all).
    pub ip_allowlist: Vec<String>,
    /// Record kind created on submit (`Incident`, `ScheduledMaintenance`, `Alert`).
    #[serde(default = "default_form_target_type")]
    pub target_type: String,
    /// Target creation settings (`Form.targetSettings`).
    #[serde(default)]
    pub target_settings: Option<Value>,
    /// Prefill / field-setting templates (`Form.templates`).
    #[serde(default)]
    pub templates: Option<Value>,
    /// Markdown thank-you message shown after submit (`Form.successMessage`).
    #[serde(default)]
    pub success_message: Option<String>,
    /// Whether submitter follow-up links are enabled (`Form.enableFollowUps`).
    #[serde(default = "default_true")]
    pub enable_follow_ups: bool,
    /// Optional logo `File._id` (`Form.logoFileId`).
    #[serde(default)]
    pub logo_file_id: Option<String>,
    /// Optional logo alt text (`Form.logoAltText`).
    #[serde(default)]
    pub logo_alt_text: Option<String>,
    /// Optional favicon `File._id` (`Form.faviconFileId`).
    #[serde(default)]
    pub favicon_file_id: Option<String>,
    /// Owned branding logo `(fileType, bytes)` loaded only when `File.projectId == form.projectId`,
    /// and only one that is small enough to be shown.
    #[serde(default)]
    pub branding_logo: Option<(String, Vec<u8>)>,
    /// Owned branding favicon `(fileType, bytes)`, loaded as the logo is.
    #[serde(default)]
    pub branding_favicon: Option<(String, Vec<u8>)>,
    /// Whether the owning project's billing plan includes Forms (`PlanType::Growth`) and is paid.
    #[serde(default = "default_true")]
    pub project_on_forms_plan: bool,
}

pub(in super::super) fn default_form_target_type() -> String {
    "Incident".to_string()
}

pub(in super::super) fn default_true() -> bool {
    true
}

impl Default for FormRecord {
    fn default() -> Self {
        Self {
            id: String::new(),
            project_id: String::new(),
            share_key: String::new(),
            domains: Vec::new(),
            title: String::new(),
            description: String::new(),
            fields: Vec::new(),
            is_enabled: true,
            require_sign_in: false,
            ip_allowlist: Vec::new(),
            target_type: default_form_target_type(),
            target_settings: None,
            templates: None,
            success_message: None,
            enable_follow_ups: true,
            logo_file_id: None,
            logo_alt_text: None,
            favicon_file_id: None,
            branding_logo: None,
            branding_favicon: None,
            project_on_forms_plan: true,
        }
    }
}

/// Stored Form follow-up record (submitted request + replies + followers).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormFollowUpRecord {
    /// Record ID (created incident/alert/request ID).
    pub record_id: String,
    /// Record type (`incident`, `alert`, `request`).
    pub record_type: String,
    /// Form ID.
    pub form_id: String,
    /// Project ID.
    pub project_id: String,
    /// Submitter email.
    pub submitter_email: String,
    /// Submitted answers.
    pub answers: Value,
    /// Replies timeline.
    pub replies: Vec<Value>,
    /// Follower list (`id` -> email).
    pub followers: BTreeMap<String, String>,
}

/// Additional form sign-in & follow-up flags stored on `"Form"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormSecuritySettings {
    /// Whether only SSO/OIDC sessions count for sign-in (`Form.requireSsoForLogin`).
    pub require_sso_for_login: bool,
    /// Whether follow-ups are enabled on the form (`Form.enableFollowUps`).
    pub enable_follow_ups: bool,
    /// Whether signed-in visitors can view all requests of this form
    /// (`Form.allowSignedInVisitorsToSeeAllRequests`).
    pub allow_signed_in_visitors_to_see_all_requests: bool,
}

impl Default for FormSecuritySettings {
    fn default() -> Self {
        Self {
            require_sso_for_login: false,
            enable_follow_ups: true,
            allow_signed_in_visitors_to_see_all_requests: false,
        }
    }
}

/// Verified live form private-user session (`FormPrivateUserSession` + `FormPrivateUser`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveFormPrivateUserSession {
    /// `FormPrivateUserSession._id`.
    pub session_id: String,
    /// `FormPrivateUser._id`.
    pub private_user_id: String,
    /// Verified private user email (lowercase trimmed).
    pub email: String,
}

/// In-memory seed record for a form private-user session.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormPrivateUserSessionRecord {
    /// `FormPrivateUserSession._id`.
    pub session_id: String,
    /// `Form._id`.
    pub form_id: String,
    /// `FormPrivateUser._id`.
    pub private_user_id: String,
    /// `FormPrivateUser.email`.
    pub email: String,
    /// Whether the session is revoked.
    pub is_revoked: bool,
    /// When the session's refresh token expires.
    pub refresh_token_expires_at: DateTime<Utc>,
    /// Whether this row is an unexchanged SSO login-code placeholder.
    pub is_login_code: bool,
    /// Whether the session was created via an active SSO/OIDC provider.
    pub is_sso_session: bool,
}

/// One active follower of a form submission, including its server-side access token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFollowerRecord {
    /// `FormSubmissionFollower._id`.
    pub id: String,
    /// Follower email address.
    pub email: String,
    /// Optional follower display name.
    pub name: Option<String>,
    /// Whether this follower is the original submitter.
    pub is_submitter: bool,
    /// Decrypted 64-char hex access token (`FormSubmissionFollower.accessToken`).
    pub access_token: Option<String>,
    /// When the follower was added.
    pub created_at: DateTime<Utc>,
}

/// Detailed form follow-up view for public/custom-domain follow-up routes.
#[derive(Debug, Clone, PartialEq)]
pub struct FormFollowUpDetail {
    /// `FormSubmission._id`.
    pub submission_id: String,
    /// Underlying follow-up record.
    pub record: FormFollowUpRecord,
    /// Active followers with decrypted server-side access tokens (never sent raw in views).
    pub followers: Vec<FormFollowerRecord>,
    /// When the submission was created.
    pub created_at: DateTime<Utc>,
    /// Stored submission title (`FormSubmission.title`), when present.
    pub title: Option<String>,
    /// Optional status page ID through which this submission was made (`FormSubmission.statusPageId`).
    pub status_page_id: Option<String>,
}

/// One entry of the list of a form's requests that a signed-in visitor sees.
#[derive(Debug, Clone, PartialEq)]
pub struct VisitorRequest {
    /// `FormSubmission._id`.
    pub submission_id: String,
    /// What it created, as [`FormFollowUpRecord::record_type`] names it.
    pub record_type: String,
    /// The record it created.
    pub record_id: String,
    /// The title it was given, if any.
    pub title: Option<String>,
    /// What the visitor answered.
    pub answers: Value,
    /// When it was sent.
    pub created_at: DateTime<Utc>,
    /// When the last message was written to it; when it was sent, if there is none.
    pub last_activity_at: DateTime<Utc>,
    /// Whether the visitor follows it.
    pub is_following: bool,
}

impl VisitorRequest {
    /// How many of them the list shows (`MY_REQUESTS_LIMIT`).
    pub(crate) const LISTED: u8 = 100;
}

/// The requests of a form that a signed-in visitor is shown.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VisitorRequests {
    /// The newest that the visitor follows and, where the form shows everybody's, then the newest
    /// of those: 100 at most.
    pub shown: Vec<VisitorRequest>,
    /// Whether there are more than these, which are older.
    pub has_older: bool,
}
