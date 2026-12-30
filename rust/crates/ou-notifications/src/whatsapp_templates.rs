//! Canonical Meta-approved WhatsApp message templates (parity with Node's
//! `packages/Common/Types/WhatsApp/WhatsAppTemplates.ts` and `WhatsAppTemplateUtil.ts`,
//! `#14454` Finding 4).
//!
//! Meta Cloud API rejects business-initiated template sends whose `parameter_name`
//! values do not match the approved template's named placeholders. Both the on-call
//! pager and owner notification workers share this single source of truth so template
//! IDs, parameter names, ordering, and preview text never drift.

use std::collections::HashMap;

/// Every Meta-approved WhatsApp template identifier (`WhatsAppTemplateIds`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WhatsAppTemplateId {
    AlertCreated,
    AlertEpisodeCreated,
    IncidentCreated,
    IncidentEpisodeCreated,
    VerificationCode,
    TestNotification,
    IncidentCreatedOwnerNotification,
    IncidentNotePostedOwnerNotification,
    IncidentStateChangedOwnerNotification,
    IncidentOwnerAddedNotification,
    IncidentMemberAddedNotification,
    IncidentReminderOwnerNotification,
    AlertReminderOwnerNotification,
    AlertCreatedOwnerNotification,
    AlertNotePostedOwnerNotification,
    AlertStateChangedOwnerNotification,
    AlertOwnerAddedNotification,
    AlertEpisodeCreatedOwnerNotification,
    AlertEpisodeNotePostedOwnerNotification,
    AlertEpisodeStateChangedOwnerNotification,
    AlertEpisodeOwnerAddedNotification,
    AlertAddedToEpisodeOwnerNotification,
    IncidentEpisodeCreatedOwnerNotification,
    IncidentEpisodeNotePostedOwnerNotification,
    IncidentEpisodeStateChangedOwnerNotification,
    IncidentEpisodeOwnerAddedNotification,
    IncidentAddedToEpisodeOwnerNotification,
    MonitorOwnerAddedNotification,
    MonitorCreatedOwnerNotification,
    MonitorStatusChangedOwnerNotification,
    MonitorProbeStatusChangedNotification,
    MonitorNoProbesMonitoringNotification,
    ScheduledMaintenanceCreatedOwnerNotification,
    ScheduledMaintenanceNotePostedOwnerNotification,
    ScheduledMaintenanceOwnerAddedNotification,
    ScheduledMaintenanceStateChangedOwnerNotification,
    ScheduledMaintenanceReminderOwnerNotification,
    StatusPageAnnouncementCreatedOwnerNotification,
    StatusPageCreatedOwnerNotification,
    StatusPageOwnerAddedNotification,
    ProbeStatusChangedOwnerNotification,
    ProbeOwnerAddedNotification,
    ProbeMajorReleaseBehindOwnerNotification,
    OnCallUserIsOnRosterNotification,
    OnCallUserIsNextNotification,
    OnCallUserAddedToPolicyNotification,
    OnCallUserRemovedFromPolicyNotification,
    OnCallUserNoLongerActiveNotification,
    AIAgentStatusChangedOwnerNotification,
    AIAgentOwnerAddedNotification,
}

/// Static specification for one approved Meta WhatsApp template.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WhatsAppTemplateSpec {
    pub id: WhatsAppTemplateId,
    /// Exact Meta template name (e.g. `"oneuptime_created_incident"`).
    pub name: &'static str,
    /// Approved body template containing `{{param_name}}` placeholders.
    pub body: &'static str,
    /// Ordered Meta `parameter_name` values matching the placeholders in `body`.
    pub param_names: &'static [&'static str],
    /// Meta language code (`"en"`).
    pub language: &'static str,
}

/// Complete rendered payload ready to pass to `WhatsAppClient::send_template_message`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltWhatsAppTemplateMessage {
    pub template_id: WhatsAppTemplateId,
    pub template_key: String,
    pub language_code: String,
    pub body_template: String,
    pub ordered_param_names: Vec<String>,
    pub variables: HashMap<String, String>,
    pub preview_text: String,
}

/// Every Meta-approved WhatsApp template from `WhatsAppTemplates.ts` (all 50 entries).
pub const WHATSAPP_TEMPLATES: &[WhatsAppTemplateSpec] = &[
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::AlertCreated,
        name: "oneuptime_created_alert",
        body: "A new alert #{{alert_number}} ({{alert_title}}) has been created for project {{project_name}}. To acknowledge this alert, open {{acknowledge_url}} to respond. For more information, please check out this alert {{alert_link}} on the OneUptime dashboard.",
        param_names: &[
            "alert_number",
            "alert_title",
            "project_name",
            "acknowledge_url",
            "alert_link",
        ],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::AlertEpisodeCreated,
        name: "oneuptime_created_alert_episode",
        body: "A new alert episode #{{episode_number}} ({{episode_title}}) has been created for project {{project_name}}. To acknowledge this alert episode, open {{acknowledge_url}} to respond. For more information, please check out this alert episode {{episode_link}} on the OneUptime dashboard.",
        param_names: &[
            "episode_number",
            "episode_title",
            "project_name",
            "acknowledge_url",
            "episode_link",
        ],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::IncidentCreated,
        name: "oneuptime_created_incident",
        body: "A new incident #{{incident_number}} ({{incident_title}}) has been created for project {{project_name}}. To acknowledge this incident, open {{acknowledge_url}} to respond. For more information, please check out this incident {{incident_link}} on the OneUptime dashboard.",
        param_names: &[
            "incident_number",
            "incident_title",
            "project_name",
            "acknowledge_url",
            "incident_link",
        ],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::IncidentEpisodeCreated,
        name: "oneuptime_created_incident_episode",
        body: "A new incident episode #{{episode_number}} ({{episode_title}}) has been created for project {{project_name}}. To acknowledge this incident episode, open {{acknowledge_url}} to respond. For more information, please check out this incident episode {{episode_link}} on the OneUptime dashboard.",
        param_names: &[
            "episode_number",
            "episode_title",
            "project_name",
            "acknowledge_url",
            "episode_link",
        ],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::VerificationCode,
        name: "oneuptime_verification_code",
        body: "{{1}} is your verification code. For your security, do not share this code.",
        param_names: &["1"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::TestNotification,
        name: "oneuptime_test_notification",
        body: "This is a WhatsApp test message from OneUptime to verify your integration. No action is required.",
        param_names: &[],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::IncidentCreatedOwnerNotification,
        name: "oneuptime_incident_created_owner_notification",
        body: "Incident #{{incident_number}} ({{incident_title}}) has been created for project {{project_name}}. View incident details using {{incident_link}} on the OneUptime dashboard for complete context.",
        param_names: &[
            "incident_number",
            "incident_title",
            "project_name",
            "incident_link",
        ],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::IncidentNotePostedOwnerNotification,
        name: "oneuptime_incident_note_posted_owner_notification",
        body: "A new note was posted on incident #{{incident_number}} ({{incident_title}}). Review the incident using {{incident_link}} on the OneUptime dashboard for more context.",
        param_names: &["incident_number", "incident_title", "incident_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::IncidentStateChangedOwnerNotification,
        name: "oneuptime_incident_state_change_owner_notification",
        body: "Incident #{{incident_number}} ({{incident_title}}) state changed to {{incident_state}}. Track the incident status using {{incident_link}} on the OneUptime dashboard for more context.",
        param_names: &[
            "incident_number",
            "incident_title",
            "incident_state",
            "incident_link",
        ],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::IncidentOwnerAddedNotification,
        name: "oneuptime_incident_owner_added_notification",
        body: "You have been added as an owner of incident #{{incident_number}} ({{incident_title}}). Manage the incident using {{incident_link}} on the OneUptime dashboard.",
        param_names: &["incident_number", "incident_title", "incident_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::IncidentMemberAddedNotification,
        name: "oneuptime_incident_member_added_notification",
        body: "You have been assigned as {{incident_role}} to incident #{{incident_number}} ({{incident_title}}). Manage the incident using {{incident_link}} on the OneUptime dashboard.",
        param_names: &[
            "incident_role",
            "incident_number",
            "incident_title",
            "incident_link",
        ],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::IncidentReminderOwnerNotification,
        name: "oneuptime_incident_reminder_owner_notification",
        body: "Reminder: Incident #{{incident_number}} ({{incident_title}}) is still {{incident_state}} and has been open for {{elapsed_time}}. Review the incident using {{incident_link}} on the OneUptime dashboard.",
        param_names: &[
            "incident_number",
            "incident_title",
            "incident_state",
            "elapsed_time",
            "incident_link",
        ],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::AlertReminderOwnerNotification,
        name: "oneuptime_alert_reminder_owner_notification",
        body: "Reminder: Alert #{{alert_number}} ({{alert_title}}) is still {{alert_state}} and has been open for {{elapsed_time}}. Review the alert using {{alert_link}} on the OneUptime dashboard.",
        param_names: &[
            "alert_number",
            "alert_title",
            "alert_state",
            "elapsed_time",
            "alert_link",
        ],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::AlertCreatedOwnerNotification,
        name: "oneuptime_alert_created_owner_notification",
        body: "Alert #{{alert_number}} ({{alert_title}}) has been created for project {{project_name}}. View alert details using {{alert_link}} on the OneUptime dashboard ",
        param_names: &["alert_number", "alert_title", "project_name", "alert_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::AlertNotePostedOwnerNotification,
        name: "oneuptime_alert_note_posted_owner_notification",
        body: "A new note was posted on alert #{{alert_number}} ({{alert_title}}). Review the alert using {{alert_link}} on the OneUptime dashboard for updates.",
        param_names: &["alert_number", "alert_title", "alert_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::AlertStateChangedOwnerNotification,
        name: "oneuptime_alert_state_changed_owner_notification",
        body: "Alert #{{alert_number}} ({{alert_title}}) state changed to {{alert_state}}. Track the alert status using {{alert_link}} on the OneUptime dashboard to stay informed.",
        param_names: &["alert_number", "alert_title", "alert_state", "alert_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::AlertOwnerAddedNotification,
        name: "oneuptime_alert_owner_added_notification",
        body: "You have been added as an owner of alert #{{alert_number}} ({{alert_title}}). Manage the alert using {{alert_link}} on the OneUptime dashboard to take action.",
        param_names: &["alert_number", "alert_title", "alert_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::AlertEpisodeCreatedOwnerNotification,
        name: "oneuptime_alert_episode_created_owner_notification",
        body: "Alert Episode #{{episode_number}} ({{episode_title}}) has been created for project {{project_name}}. View alert episode details using {{episode_link}} on the OneUptime dashboard.",
        param_names: &[
            "episode_number",
            "episode_title",
            "project_name",
            "episode_link",
        ],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::AlertEpisodeNotePostedOwnerNotification,
        name: "oneuptime_alert_episode_note_posted_owner_notification",
        body: "A new note was posted on alert episode #{{episode_number}} ({{episode_title}}). Review the alert episode using {{episode_link}} on the OneUptime dashboard for updates.",
        param_names: &["episode_number", "episode_title", "episode_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::AlertEpisodeStateChangedOwnerNotification,
        name: "oneuptime_alert_episode_state_changed_owner_notification",
        body: "Alert Episode #{{episode_number}} ({{episode_title}}) state changed to {{episode_state}}. Track the alert episode status using {{episode_link}} on the OneUptime dashboard.",
        param_names: &[
            "episode_number",
            "episode_title",
            "episode_state",
            "episode_link",
        ],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::AlertEpisodeOwnerAddedNotification,
        name: "oneuptime_alert_episode_owner_added_notification",
        body: "You have been added as an owner of alert episode #{{episode_number}} ({{episode_title}}). Manage the alert episode using {{episode_link}} on the OneUptime dashboard.",
        param_names: &["episode_number", "episode_title", "episode_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::AlertAddedToEpisodeOwnerNotification,
        name: "oneuptime_alert_added_to_episode_owner_notification",
        body: "{{alert_count}} new alert(s) were added to alert episode #{{episode_number}} ({{episode_title}}). Review the alert episode using {{episode_link}} on the OneUptime dashboard.",
        param_names: &[
            "alert_count",
            "episode_number",
            "episode_title",
            "episode_link",
        ],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::IncidentEpisodeCreatedOwnerNotification,
        name: "oneuptime_incident_episode_created_owner_notification",
        body: "Incident Episode #{{episode_number}} ({{episode_title}}) has been created for project {{project_name}}. View incident episode details using {{episode_link}} on the OneUptime dashboard.",
        param_names: &[
            "episode_number",
            "episode_title",
            "project_name",
            "episode_link",
        ],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::IncidentEpisodeNotePostedOwnerNotification,
        name: "oneuptime_incident_episode_note_posted_owner_notification",
        body: "A new note was posted on incident episode #{{episode_number}} ({{episode_title}}). Review the incident episode using {{episode_link}} on the OneUptime dashboard for updates.",
        param_names: &["episode_number", "episode_title", "episode_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::IncidentEpisodeStateChangedOwnerNotification,
        name: "oneuptime_incident_episode_state_changed_owner_notification",
        body: "Incident Episode #{{episode_number}} ({{episode_title}}) state changed to {{episode_state}}. Track the incident episode status using {{episode_link}} on the OneUptime dashboard.",
        param_names: &[
            "episode_number",
            "episode_title",
            "episode_state",
            "episode_link",
        ],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::IncidentEpisodeOwnerAddedNotification,
        name: "oneuptime_incident_episode_owner_added_notification",
        body: "You have been added as an owner of incident episode #{{episode_number}} ({{episode_title}}). Manage the incident episode using {{episode_link}} on the OneUptime dashboard.",
        param_names: &["episode_number", "episode_title", "episode_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::IncidentAddedToEpisodeOwnerNotification,
        name: "oneuptime_incident_added_to_episode_owner_notification",
        body: "{{incident_count}} new incident(s) were added to incident episode #{{episode_number}} ({{episode_title}}). Review the incident episode using {{episode_link}} on the OneUptime dashboard.",
        param_names: &[
            "incident_count",
            "episode_number",
            "episode_title",
            "episode_link",
        ],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::MonitorOwnerAddedNotification,
        name: "oneuptime_monitor_owner_added_notification",
        body: "You have been added as an owner of monitor {{monitor_name}}. Manage the monitor using {{monitor_link}} on the OneUptime dashboard to keep things running.",
        param_names: &["monitor_name", "monitor_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::MonitorCreatedOwnerNotification,
        name: "oneuptime_monitor_created_owner_notification",
        body: "Monitor {{monitor_name}} has been created. Check monitor {{monitor_link}} on the OneUptime dashboard ",
        param_names: &["monitor_name", "monitor_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::MonitorStatusChangedOwnerNotification,
        name: "oneuptime_monitor_status_changed_owner_notification",
        body: "Monitor {{monitor_name}} status changed to {{monitor_status}}. Check the monitor status using {{monitor_link}} on the OneUptime dashboard to stay informed.",
        param_names: &["monitor_name", "monitor_status", "monitor_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::MonitorProbeStatusChangedNotification,
        name: "oneuptime_monitor_probe_status_changed_notification",
        body: "Probes for monitor {{monitor_name}} are {{probe_status}}. Review probe details using {{monitor_link}} on the OneUptime dashboard for more insight.",
        param_names: &["monitor_name", "probe_status", "monitor_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::MonitorNoProbesMonitoringNotification,
        name: "oneuptime_monitor_no_probes_monitoring_notification",
        body: "No probes are monitoring monitor {{monitor_name}}. Please check the monitor using {{monitor_link}} on the OneUptime dashboard to restore coverage.",
        param_names: &["monitor_name", "monitor_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::ScheduledMaintenanceCreatedOwnerNotification,
        name: "oneuptime_scheduled_maintenance_created_owner_notification",
        body: "Scheduled maintenance #{{event_number}} ({{event_title}}) has been created. View event details using {{maintenance_link}} on the OneUptime dashboard to prepare.",
        param_names: &["event_number", "event_title", "maintenance_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::ScheduledMaintenanceNotePostedOwnerNotification,
        name: "oneuptime_scheduled_maintenance_note_posted_owner_notification",
        body: "A new note was posted on scheduled maintenance #{{event_number}} ({{event_title}}). Review the event using {{maintenance_link}} on the OneUptime dashboard for the latest updates.",
        param_names: &["event_number", "event_title", "maintenance_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::ScheduledMaintenanceOwnerAddedNotification,
        name: "oneuptime_scheduled_maintenance_owner_added_notification",
        body: "You have been added as an owner of scheduled maintenance #{{event_number}} ({{event_title}}). Please check the event using {{maintenance_link}} on the OneUptime dashboard.",
        param_names: &["event_number", "event_title", "maintenance_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::ScheduledMaintenanceStateChangedOwnerNotification,
        name: "oneuptime_scheduled_maintenance_state_changed_owner_notification",
        body: "Scheduled maintenance #{{event_number}} ({{event_title}}) state changed to {{event_state}}. Track event status using {{maintenance_link}} on the OneUptime dashboard to stay aligned.",
        param_names: &[
            "event_number",
            "event_title",
            "event_state",
            "maintenance_link",
        ],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::ScheduledMaintenanceReminderOwnerNotification,
        name: "oneuptime_scheduled_maintenance_reminder_owner_notification",
        body: "Reminder: Scheduled maintenance #{{event_number}} ({{event_title}}) is still {{event_state}} and has been open for {{elapsed_time}}. Review the event using {{event_link}} on the OneUptime dashboard.",
        param_names: &[
            "event_number",
            "event_title",
            "event_state",
            "elapsed_time",
            "event_link",
        ],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::StatusPageAnnouncementCreatedOwnerNotification,
        name: "oneuptime_status_page_announcement_created_owner_notification",
        body: "Announcement {{announcement_title}} was published on status page {{status_page_name}}. View the announcement using {{status_page_link}} on the OneUptime dashboard ",
        param_names: &["announcement_title", "status_page_name", "status_page_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::StatusPageCreatedOwnerNotification,
        name: "oneuptime_status_page_created_owner_notification",
        body: "Status page {{status_page_name}} has been created. View status page details using {{status_page_link}} on the OneUptime dashboard for full context.",
        param_names: &["status_page_name", "status_page_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::StatusPageOwnerAddedNotification,
        name: "oneuptime_status_page_owner_added_notification",
        body: "You have been added as an owner of status page {{status_page_name}}. Manage the status page using {{status_page_link}} on the OneUptime dashboard to stay engaged.",
        param_names: &["status_page_name", "status_page_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::ProbeStatusChangedOwnerNotification,
        name: "oneuptime_probe_status_changed_owner_notification",
        body: "Probe {{probe_name}} status is {{probe_status}}. Review the probe using {{probe_link}} on the OneUptime dashboard for specifics.",
        param_names: &["probe_name", "probe_status", "probe_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::ProbeOwnerAddedNotification,
        name: "oneuptime_probe_owner_added_notification",
        body: "You have been added as an owner of probe {{probe_name}}. Manage the probe using {{probe_link}} on the OneUptime dashboard to take action.",
        param_names: &["probe_name", "probe_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::ProbeMajorReleaseBehindOwnerNotification,
        name: "oneuptime_probe_major_release_behind_owner_notification",
        body: "Probe {{probe_name}} runs {{probe_version}}, {{major_releases_behind}} behind OneUptime {{server_version}}, which it reports to. See what it misses and how to update it using {{probe_link}} on the OneUptime dashboard.",
        param_names: &[
            "probe_name",
            "probe_version",
            "major_releases_behind",
            "server_version",
            "probe_link",
        ],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::OnCallUserIsOnRosterNotification,
        name: "oneuptime_oncall_user_is_on_roster_notification",
        body: "You are now on-call for policy {{on_call_policy_name}} on schedule {{schedule_name}}. View the on-call schedule using {{schedule_link}} on the OneUptime dashboard to plan ahead.",
        param_names: &["on_call_policy_name", "schedule_name", "schedule_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::OnCallUserIsNextNotification,
        name: "oneuptime_oncall_user_is_next_notification",
        body: "You are next on-call for policy {{on_call_policy_name}} on schedule {{schedule_name}}. Prepare for your shift using {{schedule_link}} on the OneUptime dashboard for the latest details.",
        param_names: &["on_call_policy_name", "schedule_name", "schedule_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::OnCallUserAddedToPolicyNotification,
        name: "oneuptime_oncall_user_added_to_policy_notification",
        body: "You have been added to on-call policy {{on_call_policy_name}} for {{on_call_context}}. Review the on-call policy using {{policy_link}} on the OneUptime dashboard for full guidelines.",
        param_names: &["on_call_policy_name", "on_call_context", "policy_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::OnCallUserRemovedFromPolicyNotification,
        name: "oneuptime_oncall_user_removed_from_policy_notification",
        body: "You have been removed from on-call policy {{on_call_policy_name}} for {{on_call_context}}. View on-call policies using {{policy_link}} on the OneUptime dashboard for updates.",
        param_names: &["on_call_policy_name", "on_call_context", "policy_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::OnCallUserNoLongerActiveNotification,
        name: "oneuptime_oncall_user_no_longer_active_notification",
        body: "You are no longer on-call for policy {{on_call_policy_name}} on schedule {{schedule_name}}. Review your schedule using {{schedule_link}} on the OneUptime dashboard to stay informed.",
        param_names: &["on_call_policy_name", "schedule_name", "schedule_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::AIAgentStatusChangedOwnerNotification,
        name: "oneuptime_ai_agent_status_changed_owner_notification",
        body: "AI Agent {{ai_agent_name}} status is {{ai_agent_status}}. Review the AI agent using {{ai_agent_link}} on the OneUptime dashboard for specifics.",
        param_names: &["ai_agent_name", "ai_agent_status", "ai_agent_link"],
        language: "en",
    },
    WhatsAppTemplateSpec {
        id: WhatsAppTemplateId::AIAgentOwnerAddedNotification,
        name: "oneuptime_ai_agent_owner_added_notification",
        body: "You have been added as an owner of AI Agent {{ai_agent_name}}. Manage the AI agent using {{ai_agent_link}} on the OneUptime dashboard to take action.",
        param_names: &["ai_agent_name", "ai_agent_link"],
        language: "en",
    },
];

/// Looks up the static [`WhatsAppTemplateSpec`] for a [`WhatsAppTemplateId`].
pub fn whatsapp_template_spec(id: WhatsAppTemplateId) -> &'static WhatsAppTemplateSpec {
    for spec in WHATSAPP_TEMPLATES {
        if spec.id == id {
            return spec;
        }
    }
    // Every enum variant is represented in `WHATSAPP_TEMPLATES` (verified by unit tests).
    &WHATSAPP_TEMPLATES[0]
}

/// Renders a Meta-approved template's preview text by replacing every `{{name}}`
/// placeholder with the corresponding value from `variables`.
pub fn render_whatsapp_template_preview(
    id: WhatsAppTemplateId,
    variables: &HashMap<String, String>,
) -> String {
    let spec = whatsapp_template_spec(id);
    let mut out = spec.body.to_owned();
    for &param in spec.param_names {
        let value = variables.get(param).map(String::as_str).unwrap_or("");
        out = out.replace(&format!("{{{{{param}}}}}"), value);
    }
    out
}

/// Builds a Meta-compliant [`BuiltWhatsAppTemplateMessage`] with exact ordered
/// `parameter_name` entries and rendered preview text.
///
/// Missing required parameters are defaulted to `"-"` (Meta rejects empty text parameters
/// on template sends) except `"1"` on verification codes which is preserved as provided.
pub fn build_whatsapp_template_message<const N: usize>(
    id: WhatsAppTemplateId,
    pairs: [(&str, String); N],
) -> BuiltWhatsAppTemplateMessage {
    let mut provided = HashMap::with_capacity(N);
    for (k, v) in pairs {
        provided.insert(k.to_owned(), v);
    }
    build_whatsapp_template_from_map(id, provided)
}

/// Puts a WhatsApp template text value on one line with single spaces between words.
/// Meta Cloud API refuses template text parameters containing newlines, tabs, or more than
/// four consecutive spaces (`#100 Invalid parameter`).
pub fn collapse_whatsapp_whitespace(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for word in raw.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// Puts a WhatsApp template parameter value on one line with single spaces between words,
/// returning `"-"` when empty (Meta refuses empty non-auth body parameters).
pub fn sanitize_whatsapp_template_param(raw: &str) -> String {
    let collapsed = collapse_whatsapp_whitespace(raw);
    if collapsed.is_empty() {
        "-".to_owned()
    } else {
        collapsed
    }
}

/// Builds a Meta-compliant [`BuiltWhatsAppTemplateMessage`] from a map of named variables.
pub fn build_whatsapp_template_from_map(
    id: WhatsAppTemplateId,
    provided: HashMap<String, String>,
) -> BuiltWhatsAppTemplateMessage {
    let spec = whatsapp_template_spec(id);
    let mut variables = HashMap::with_capacity(spec.param_names.len());
    let mut ordered_param_names = Vec::with_capacity(spec.param_names.len());
    for &param in spec.param_names {
        ordered_param_names.push(param.to_owned());
        let value = provided
            .get(param)
            .map(|s| sanitize_whatsapp_template_param(s))
            .unwrap_or_else(|| "-".to_owned());
        variables.insert(param.to_owned(), value);
    }
    let preview_text = render_whatsapp_template_preview(id, &variables);
    BuiltWhatsAppTemplateMessage {
        template_id: id,
        template_key: spec.name.to_owned(),
        language_code: spec.language.to_owned(),
        body_template: spec.body.to_owned(),
        ordered_param_names,
        variables,
        preview_text,
    }
}

/// Strips a leading `#` from record numbers because the Meta WhatsApp templates
/// already write `#{{incident_number}}` / `#{{alert_number}}` / `#{{episode_number}}`
/// / `#{{event_number}}`.
pub fn clean_whatsapp_record_number(number: &str) -> String {
    let trimmed = number.trim().trim_start_matches('#').trim();
    if trimmed.is_empty() {
        "0".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Builds the on-call paging WhatsApp payload for an Incident, Alert, IncidentEpisode,
/// or AlertEpisode (`UserNotificationRuleService.ts:7202-7365`, `#14454` Finding 4).
pub fn build_on_call_whatsapp_page(
    template_id: WhatsAppTemplateId,
    record_number: &str,
    title: &str,
    project_name: &str,
    acknowledge_url: &str,
    record_link: &str,
) -> BuiltWhatsAppTemplateMessage {
    let clean_num = clean_whatsapp_record_number(record_number);
    match template_id {
        WhatsAppTemplateId::IncidentCreated => build_whatsapp_template_message(
            WhatsAppTemplateId::IncidentCreated,
            [
                ("incident_number", clean_num),
                ("incident_title", title.to_owned()),
                ("project_name", project_name.to_owned()),
                ("acknowledge_url", acknowledge_url.to_owned()),
                ("incident_link", record_link.to_owned()),
            ],
        ),
        WhatsAppTemplateId::AlertCreated => build_whatsapp_template_message(
            WhatsAppTemplateId::AlertCreated,
            [
                ("alert_number", clean_num),
                ("alert_title", title.to_owned()),
                ("project_name", project_name.to_owned()),
                ("acknowledge_url", acknowledge_url.to_owned()),
                ("alert_link", record_link.to_owned()),
            ],
        ),
        WhatsAppTemplateId::IncidentEpisodeCreated => build_whatsapp_template_message(
            WhatsAppTemplateId::IncidentEpisodeCreated,
            [
                ("episode_number", clean_num),
                ("episode_title", title.to_owned()),
                ("project_name", project_name.to_owned()),
                ("acknowledge_url", acknowledge_url.to_owned()),
                ("episode_link", record_link.to_owned()),
            ],
        ),
        WhatsAppTemplateId::AlertEpisodeCreated => build_whatsapp_template_message(
            WhatsAppTemplateId::AlertEpisodeCreated,
            [
                ("episode_number", clean_num),
                ("episode_title", title.to_owned()),
                ("project_name", project_name.to_owned()),
                ("acknowledge_url", acknowledge_url.to_owned()),
                ("episode_link", record_link.to_owned()),
            ],
        ),
        other => build_whatsapp_template_from_map(other, HashMap::new()),
    }
}

/// Builds the Meta-approved `oneuptime_verification_code` OTP message (`#14451` Finding 1).
pub fn build_whatsapp_verification_code(code: &str) -> BuiltWhatsAppTemplateMessage {
    build_whatsapp_template_message(
        WhatsAppTemplateId::VerificationCode,
        [("1", code.trim().to_owned())],
    )
}

/// Builds the Meta-approved `oneuptime_test_notification` message.
pub fn build_whatsapp_test_notification() -> BuiltWhatsAppTemplateMessage {
    build_whatsapp_template_from_map(WhatsAppTemplateId::TestNotification, HashMap::new())
}

/// Looks up a Meta-approved template specification by its Meta template name.
pub fn find_whatsapp_template_by_name(name: &str) -> Option<&'static WhatsAppTemplateSpec> {
    let trimmed = name.trim();
    WHATSAPP_TEMPLATES.iter().find(|spec| spec.name == trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messaging_push::WHATSAPP_AUTHENTICATION_TEMPLATES;
    use std::collections::HashSet;

    /// Whether `template_name` is an approved Meta authentication template.
    fn is_whatsapp_authentication_template(template_name: &str) -> bool {
        WHATSAPP_AUTHENTICATION_TEMPLATES.contains(&template_name.trim())
    }

    /// Extracts `{{placeholder}}` names in left-to-right appearance order from a template body.
    fn extract_whatsapp_placeholders(body: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = body;
        while let Some(start) = rest.find("{{") {
            let after_open = &rest[start + 2..];
            let Some(end) = after_open.find("}}") else {
                break;
            };
            let key = after_open[..end].trim();
            if !key.is_empty() && !out.iter().any(|existing| existing == key) {
                out.push(key.to_owned());
            }
            rest = &after_open[end + 2..];
        }
        out
    }

    #[test]
    fn every_template_param_list_matches_body_placeholders_exactly() {
        let mut seen_names = HashSet::new();
        for spec in WHATSAPP_TEMPLATES {
            assert!(
                seen_names.insert(spec.name),
                "duplicate template name: {}",
                spec.name
            );
            let extracted = extract_whatsapp_placeholders(spec.body);
            let expected: Vec<String> = spec.param_names.iter().map(|s| (*s).to_owned()).collect();
            assert_eq!(
                extracted, expected,
                "parameter_name mismatch for template {}",
                spec.name
            );
            assert_eq!(whatsapp_template_spec(spec.id).name, spec.name);
            assert_eq!(
                find_whatsapp_template_by_name(spec.name).map(|s| s.id),
                Some(spec.id)
            );
        }
        assert_eq!(WHATSAPP_TEMPLATES.len(), 50);
    }

    #[test]
    fn on_call_incident_page_uses_meta_approved_named_parameters() {
        let msg = build_on_call_whatsapp_page(
            WhatsAppTemplateId::IncidentCreated,
            "#INC-42",
            "Checkout API down",
            "Acme",
            "https://app.example.com/ack/1",
            "https://app.example.com/dashboard/p/incidents/i",
        );
        assert_eq!(msg.template_key, "oneuptime_created_incident");
        assert_eq!(
            msg.ordered_param_names,
            vec![
                "incident_number",
                "incident_title",
                "project_name",
                "acknowledge_url",
                "incident_link",
            ]
        );
        assert_eq!(
            msg.variables.get("incident_number").map(String::as_str),
            Some("INC-42")
        );
        assert!(msg.preview_text.contains("#INC-42 (Checkout API down)"));
        assert!(msg.preview_text.contains("https://app.example.com/ack/1"));
    }

    #[test]
    fn verification_code_template_is_authentication_template() {
        let msg = build_whatsapp_verification_code("482913");
        assert_eq!(msg.template_key, "oneuptime_verification_code");
        assert!(is_whatsapp_authentication_template(&msg.template_key));
        assert_eq!(msg.ordered_param_names, vec!["1"]);
        assert_eq!(msg.variables.get("1").map(String::as_str), Some("482913"));
        assert!(msg
            .preview_text
            .contains("482913 is your verification code"));
    }

    #[test]
    fn all_on_call_page_templates_and_empty_fallbacks_render_cleanly() {
        assert_eq!(clean_whatsapp_record_number("  ###  "), "0");
        assert_eq!(clean_whatsapp_record_number("#42"), "42");

        let alert = build_on_call_whatsapp_page(
            WhatsAppTemplateId::AlertCreated,
            "#ALT-9",
            "CPU high",
            "Acme",
            "https://ack.test/a",
            "https://app.test/a",
        );
        assert_eq!(alert.template_key, "oneuptime_created_alert");
        assert!(alert.preview_text.contains("ALT-9"));

        let inc_ep = build_on_call_whatsapp_page(
            WhatsAppTemplateId::IncidentEpisodeCreated,
            "#IE-3",
            "Multi-region blip",
            "Acme",
            "https://ack.test/ie",
            "https://app.test/ie",
        );
        assert_eq!(inc_ep.template_key, "oneuptime_created_incident_episode");
        assert!(inc_ep.preview_text.contains("IE-3"));

        let alt_ep = build_on_call_whatsapp_page(
            WhatsAppTemplateId::AlertEpisodeCreated,
            "#AE-7",
            "Disk storm",
            "Acme",
            "https://ack.test/ae",
            "https://app.test/ae",
        );
        assert_eq!(alt_ep.template_key, "oneuptime_created_alert_episode");
        assert!(alt_ep.preview_text.contains("AE-7"));

        let fallback =
            build_on_call_whatsapp_page(WhatsAppTemplateId::TestNotification, "", "", "", "", "");
        assert_eq!(fallback.template_key, "oneuptime_test_notification");

        // Empty/missing variable falls back to "-" and unclosed placeholder stops cleanly
        let blank_vars =
            build_whatsapp_template_from_map(WhatsAppTemplateId::IncidentCreated, HashMap::new());
        assert_eq!(
            blank_vars
                .variables
                .get("incident_title")
                .map(String::as_str),
            Some("-")
        );
        let unclosed = extract_whatsapp_placeholders("Hello {{unclosed");
        assert!(unclosed.is_empty());
        let empty_name = extract_whatsapp_placeholders("Hello {{   }} world {{ok}}");
        assert_eq!(empty_name, vec!["ok"]);
    }

    #[test]
    fn whatsapp_template_parameters_collapse_newlines_tabs_and_multiple_spaces() {
        let msg = build_on_call_whatsapp_page(
            WhatsAppTemplateId::IncidentCreated,
            "#INC-99",
            "Alarm: disk full on db-1\n/var\t98%\r\n/tmp     97%",
            "Acme\t\tProd   Ops",
            "https://ack.example.com/inc/99",
            "https://app.example.com/dashboard/p/incidents/99",
        );
        assert_eq!(
            msg.variables.get("incident_title").map(String::as_str),
            Some("Alarm: disk full on db-1 /var 98% /tmp 97%")
        );
        assert_eq!(
            msg.variables.get("project_name").map(String::as_str),
            Some("Acme Prod Ops")
        );
        assert_eq!(
            msg.variables.get("acknowledge_url").map(String::as_str),
            Some("https://ack.example.com/inc/99")
        );
        for (name, val) in &msg.variables {
            assert!(!val.contains('\n'), "{name} contained newline: {val:?}");
            assert!(!val.contains('\r'), "{name} contained CR: {val:?}");
            assert!(!val.contains('\t'), "{name} contained tab: {val:?}");
            assert!(
                !val.contains("     "),
                "{name} contained 5+ spaces: {val:?}"
            );
        }
        assert_eq!(sanitize_whatsapp_template_param("  \n\t  "), "-");
    }
}
