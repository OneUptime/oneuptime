//! Whether an owner email's promise of future status-change (or status-page announcement)
//! notifications actually holds for its reader (#20898).
//!
//! Each owner template listed in [`PROMISED_NOTICES`] ends with `OwnerStatusUpdatesNotice`:
//! - when the reader has at least one channel enabled for the promised event, the template prints
//!   its original `"You will be notified when ..."` line;
//! - when every channel for that event is off (including when the reader has no row yet, as is the
//!   default for monitors, maintenance events, AI agents, and status-page announcements),
//!   [`apply_future_updates_notice`] populates the switch's settings name, reason, and tab link so
//!   the email tells the reader the switch is off and leads directly to it.

use super::settings_tab::tab_query;
use super::ChannelDispatcher;
use ou_notifications::email_templates::EmailEnvelope;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The future-updates switch that an owner email promises.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PromisedNotice {
    /// Exact `UserNotificationSetting.eventType` string for the promised future notice.
    pub(super) event_type: &'static str,
    /// Exact label shown in User Settings > Notification Settings (`NotificationSettings.tsx`).
    pub(super) switch_name: &'static str,
    /// Tail of `"Turn it on in your notification settings <reason>."`.
    pub(super) reason: &'static str,
}

const MONITOR_STATUS_CHANGED: PromisedNotice = PromisedNotice {
    event_type: "Send monitor status changed notification when I am the owner of the monitor",
    switch_name: "Monitor status changed",
    reason: "to hear when this monitor goes down or comes back",
};

const MAINTENANCE_STATE_CHANGED: PromisedNotice = PromisedNotice {
    event_type: "Send event state changed notification when I am the owner of the event",
    switch_name: "Maintenance state changed",
    reason: "to hear when the status of this maintenance event changes",
};

const AI_AGENT_STATUS_CHANGED: PromisedNotice = PromisedNotice {
    event_type: "Send AI agent status changed notification when I am the owner of the AI agent",
    switch_name: "AI agent status changed",
    reason: "to hear when the status of this AI agent changes",
};

const STATUS_PAGE_ANNOUNCEMENT_POSTED: PromisedNotice = PromisedNotice {
    event_type:
        "Send status page announcement created notification when I am the owner of the status page",
    switch_name: "Status page announcement posted",
    reason: "to hear when new announcements are posted on this status page",
};

const INCIDENT_STATE_CHANGED: PromisedNotice = PromisedNotice {
    event_type: "Send incident state changed notification when I am the owner of the incident",
    switch_name: "Incident state changed",
    reason: "to hear when the status of this incident changes",
};

const ALERT_STATE_CHANGED: PromisedNotice = PromisedNotice {
    event_type: "Send alert state changed notification when I am the owner of the alert",
    switch_name: "Alert state changed",
    reason: "to hear when the status of this alert changes",
};

const INCIDENT_EPISODE_STATE_CHANGED: PromisedNotice = PromisedNotice {
    event_type:
        "Send incident episode state changed notification when I am the owner of the incident episode",
    switch_name: "Incident episode state changed",
    reason: "to hear when the status of this incident episode changes",
};

const ALERT_EPISODE_STATE_CHANGED: PromisedNotice = PromisedNotice {
    event_type:
        "Send alert episode state changed notification when I am the owner of the alert episode",
    switch_name: "Alert episode state changed",
    reason: "to hear when the status of this alert episode changes",
};

const PROBE_STATUS_CHANGED: PromisedNotice = PromisedNotice {
    event_type: "Send probe status changed notification when I am the owner of the probe",
    switch_name: "Probe status changed",
    reason: "to hear when the status of this probe changes",
};

/// Every owner email template that uses `OwnerStatusUpdatesNotice`, paired with the future-update
/// switch it refers to.
pub(super) const PROMISED_NOTICES: &[(&str, PromisedNotice)] = &[
    ("MonitorOwnerAdded.hbs", MONITOR_STATUS_CHANGED),
    ("MonitorOwnerResourceCreated.hbs", MONITOR_STATUS_CHANGED),
    (
        "ScheduledMaintenanceOwnerAdded.hbs",
        MAINTENANCE_STATE_CHANGED,
    ),
    (
        "ScheduledMaintenanceOwnerResourceCreated.hbs",
        MAINTENANCE_STATE_CHANGED,
    ),
    (
        "ScheduledMaintenanceOwnerNotePosted.hbs",
        MAINTENANCE_STATE_CHANGED,
    ),
    ("AIAgentOwnerAdded.hbs", AI_AGENT_STATUS_CHANGED),
    ("StatusPageOwnerAdded.hbs", STATUS_PAGE_ANNOUNCEMENT_POSTED),
    (
        "StatusPageOwnerResourceCreated.hbs",
        STATUS_PAGE_ANNOUNCEMENT_POSTED,
    ),
    ("IncidentOwnerAdded.hbs", INCIDENT_STATE_CHANGED),
    ("IncidentOwnerResourceCreated.hbs", INCIDENT_STATE_CHANGED),
    ("IncidentOwnerNotePosted.hbs", INCIDENT_STATE_CHANGED),
    ("AlertOwnerAdded.hbs", ALERT_STATE_CHANGED),
    ("AlertOwnerNotePosted.hbs", ALERT_STATE_CHANGED),
    (
        "IncidentEpisodeOwnerAdded.hbs",
        INCIDENT_EPISODE_STATE_CHANGED,
    ),
    (
        "IncidentEpisodeOwnerResourceCreated.hbs",
        INCIDENT_EPISODE_STATE_CHANGED,
    ),
    (
        "IncidentEpisodeOwnerNotePosted.hbs",
        INCIDENT_EPISODE_STATE_CHANGED,
    ),
    ("AlertEpisodeOwnerAdded.hbs", ALERT_EPISODE_STATE_CHANGED),
    (
        "AlertEpisodeOwnerResourceCreated.hbs",
        ALERT_EPISODE_STATE_CHANGED,
    ),
    (
        "AlertEpisodeOwnerNotePosted.hbs",
        ALERT_EPISODE_STATE_CHANGED,
    ),
    ("ProbeOwnerAdded.hbs", PROBE_STATUS_CHANGED),
];

/// Returns the future-updates switch that `template` promises, if any.
pub(super) fn promised_notice_for_template(template: &str) -> Option<PromisedNotice> {
    PROMISED_NOTICES
        .iter()
        .find(|(name, _)| *name == template)
        .map(|(_, notice)| *notice)
}

/// Returns whether `user_id` has at least one active channel enabled for `event_type` in
/// `project_id`.
pub(super) async fn is_promised_notice_on(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    event_type: &str,
    custom_channels_are_active: bool,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "alertByEmail", "alertBySMS", "alertByCall", "alertByPush",
                  "alertByWhatsApp", "alertByTelegram", "alertByWebhook",
                  "alertBySlack", "alertByMicrosoftTeams", "alertByMattermost",
                  "alertByCustomChannel"
           FROM "UserNotificationSetting"
           WHERE "projectId" = $1
             AND "userId" = $2
             AND "eventType" = $3
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(event_type)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(false);
    };
    let is_on = |column: &str| row.try_get::<bool, _>(column).unwrap_or(false);
    let standard_on = [
        "alertByEmail",
        "alertBySMS",
        "alertByCall",
        "alertByPush",
        "alertByWhatsApp",
        "alertByTelegram",
        "alertByWebhook",
        "alertBySlack",
        "alertByMicrosoftTeams",
        "alertByMattermost",
    ]
    .into_iter()
    .any(is_on);
    let custom_on = custom_channels_are_active && is_on("alertByCustomChannel");
    Ok(standard_on || custom_on)
}

/// Checks whether the future status-change (or announcement) notice promised by `envelope`'s
/// template is on for `user_id`; when every channel for it is off, sets the template variables so
/// `OwnerStatusUpdatesNotice` tells the reader which switch is off and links to its settings tab.
pub(super) async fn apply_future_updates_notice(
    dispatcher: &ChannelDispatcher,
    project_id: Uuid,
    user_id: Uuid,
    envelope: &mut EmailEnvelope,
) {
    let Some(promised) = envelope
        .template_type
        .as_deref()
        .and_then(promised_notice_for_template)
    else {
        return;
    };
    match is_promised_notice_on(
        dispatcher.pool(),
        project_id,
        user_id,
        promised.event_type,
        dispatcher.custom_channels_are_active(),
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => {
            envelope
                .vars
                .insert("futureUpdatesSwitchOff".to_string(), Value::Bool(true));
            envelope.vars.insert(
                "futureUpdatesSwitchName".to_string(),
                Value::String(promised.switch_name.to_string()),
            );
            envelope.vars.insert(
                "futureUpdatesReason".to_string(),
                Value::String(promised.reason.to_string()),
            );
            envelope.vars.insert(
                "futureUpdatesSettingsUrl".to_string(),
                Value::String(format!(
                    "{}/dashboard/{}/user-settings/notification-settings{}",
                    dispatcher.public_base_url(),
                    project_id,
                    tab_query(promised.event_type)
                )),
            );
        }
        Err(error) => {
            tracing::debug!(
                "could not check whether promised notice {:?} is on for user {user_id}: {error}",
                promised.event_type
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_notifications::email_templates::TEMPLATE_SOURCES;
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn every_template_using_owner_status_updates_notice_is_mapped_and_matches_dashboard_labels(
    ) -> TestResult {
        let templates_using_partial: BTreeSet<&str> = TEMPLATE_SOURCES
            .iter()
            .filter(|(_, src)| src.contains("OwnerStatusUpdatesNotice"))
            .map(|(name, _)| *name)
            .collect();
        let mapped: BTreeSet<&str> = PROMISED_NOTICES.iter().map(|(name, _)| *name).collect();
        assert_eq!(templates_using_partial, mapped);

        // Every promised switch name matches the label shown on User Settings > Notification
        // Settings, and every event type opens its own settings tab.
        let dashboard = std::fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(
                "../../../packages/App/FeatureSet/Dashboard/src/Pages/UserSettings/NotificationSettings.tsx",
            ),
        )?;
        for (template, promised) in PROMISED_NOTICES {
            let label_needle = format!("label: \"{}\"", promised.switch_name);
            assert!(
                dashboard.contains(&label_needle),
                "{template}: switch label {:?} not found in NotificationSettings.tsx",
                promised.switch_name
            );
            let tab = tab_query(promised.event_type);
            let expected_tab = match *template {
                "MonitorOwnerAdded.hbs"
                | "MonitorOwnerResourceCreated.hbs"
                | "AIAgentOwnerAdded.hbs"
                | "ProbeOwnerAdded.hbs" => "?tab=monitoring",
                "ScheduledMaintenanceOwnerAdded.hbs"
                | "ScheduledMaintenanceOwnerResourceCreated.hbs"
                | "ScheduledMaintenanceOwnerNotePosted.hbs" => "?tab=scheduled-maintenance",
                "StatusPageOwnerAdded.hbs" | "StatusPageOwnerResourceCreated.hbs" => {
                    "?tab=status-pages"
                }
                "AlertOwnerAdded.hbs"
                | "AlertOwnerNotePosted.hbs"
                | "AlertEpisodeOwnerAdded.hbs"
                | "AlertEpisodeOwnerResourceCreated.hbs"
                | "AlertEpisodeOwnerNotePosted.hbs" => "?tab=alerts",
                "IncidentOwnerAdded.hbs"
                | "IncidentOwnerResourceCreated.hbs"
                | "IncidentOwnerNotePosted.hbs"
                | "IncidentEpisodeOwnerAdded.hbs"
                | "IncidentEpisodeOwnerResourceCreated.hbs"
                | "IncidentEpisodeOwnerNotePosted.hbs" => "",
                other => return Err(format!("unexpected template {other}").into()),
            };
            assert_eq!(tab, expected_tab, "{template}");
        }
        Ok(())
    }
}
