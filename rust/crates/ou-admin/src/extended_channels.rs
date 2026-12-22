//! The server's own WhatsApp and Telegram (#14998, the Node release's
//! `extendedSendingChannelFindings`): the check `extended-sending-channels`.
//!
//! Each of the server's channels keeps where it stands in
//! `GlobalConfig."serverSendingHealth"`: when it last sent, since when its
//! sends fail, and what the last check of its credentials found. Where
//! WhatsApp and Telegram stand is read by an [`ExtendedChannelSource`] - the
//! Workers' reader of the server's sending states
//! (`ou_workers::executors::server_sending_states`), by the same rules as
//! the outage notifications read the server's email, SMS and calls - and
//! OneUptime Health says of each that is failing what its last failure said:
//! since when, or when its credentials were refused when last checked.

use std::fmt::Debug;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_config::setup::InstallKind;

use crate::health_catalogue::{catalogue, finding, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// The check (`InstallationHealthCheck.ExtendedSendingChannels`).
pub const EXTENDED_SENDING_CHANNELS_CHECK: &str = "extended-sending-channels";
/// Its finding, said with `-<channel>` after it
/// (`InstallationHealthFindingId.ExtendedSendingChannelFailing`).
pub const EXTENDED_SENDING_CHANNEL_FAILING: &str = "extended-sending-channel-failing";
/// What a failure that said nothing is said as.
const UNKNOWN_ERROR: &str = "Unknown error.";

/// Where one of the server's extended channels stands, as OneUptime Health
/// reads it (`InstallationHealthExtendedSendingChannel`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtendedChannelFacts {
    /// `whatsapp` or `telegram`.
    pub channel: String,
    /// Whether its sends fail, what it sent was not delivered, or its
    /// credentials were refused when last checked.
    pub is_failing: bool,
    /// What its last failure said.
    pub last_failure: Option<String>,
    /// Since when it fails.
    pub failing_since: Option<DateTime<Utc>>,
    /// When its credentials were last checked, while they were refused then.
    pub credentials_refused_at: Option<DateTime<Utc>>,
}

/// Where the server's WhatsApp and Telegram stand.
#[async_trait]
pub trait ExtendedChannelSource: Debug + Send + Sync {
    /// Each of them, set up or not (`ServerSendingStatus.getExtendedChannelStatuses`).
    async fn channels(&self) -> Result<Vec<ExtendedChannelFacts>, String>;
}

/// What the channels say is wrong (`extendedSendingChannelFindings`): each
/// that is failing, worth a look, with when its credentials were refused
/// or since when it fails, when known.
pub fn extended_sending_channel_findings(
    channels: &[ExtendedChannelFacts],
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let catalogue = catalogue();
    channels
        .iter()
        .filter(|channel| channel.is_failing)
        .filter_map(|channel| {
            let key = channel.channel.trim().to_lowercase();
            if key.is_empty() {
                return None;
            }
            let (name, admin_path) = match key.as_str() {
                "whatsapp" => ("WhatsApp".to_string(), catalogue.admin_path("whatsapp")),
                "telegram" => ("Telegram".to_string(), catalogue.admin_path("telegram")),
                _ => (
                    channel.channel.trim().to_string(),
                    catalogue.admin_path("setup"),
                ),
            };
            let mut built = finding(
                EXTENDED_SENDING_CHANNEL_FAILING,
                InstallationHealthLevel::Warn,
                install_kind,
            )
            .value("channel", name)
            .value(
                "error",
                channel
                    .last_failure
                    .as_deref()
                    .map(str::trim)
                    .filter(|error| !error.is_empty())
                    .unwrap_or(UNKNOWN_ERROR),
            )
            .admin_path(admin_path);
            if let Some(checked_at) = channel.credentials_refused_at {
                built = built
                    .words(catalogue.sentence("messagingChannelCredentialsRefused"))
                    .time("checkedAt", checked_at);
            } else if let Some(since) = channel.failing_since {
                built = built
                    .words(catalogue.sentence("messagingChannelFailingSince"))
                    .time("since", since);
            }
            let mut found = built.build();
            found.id = format!("{EXTENDED_SENDING_CHANNEL_FAILING}-{key}");
            Some(found)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(hour: u32) -> Option<DateTime<Utc>> {
        DateTime::parse_from_rfc3339(&format!("2026-12-17T{hour:02}:00:00Z"))
            .ok()
            .map(|at| at.with_timezone(&Utc))
    }

    fn facts(channel: &str, is_failing: bool) -> ExtendedChannelFacts {
        ExtendedChannelFacts {
            channel: channel.to_string(),
            is_failing,
            last_failure: Some("Meta answered 401: invalid token.".to_string()),
            failing_since: at(9),
            credentials_refused_at: None,
        }
    }

    #[test]
    fn a_failing_channel_is_worth_a_look_since_when_it_fails() {
        let found = extended_sending_channel_findings(
            &[facts("whatsapp", true), facts("telegram", false)],
            InstallKind::DockerCompose,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "extended-sending-channel-failing-whatsapp");
        assert_eq!(found[0].level, InstallationHealthLevel::Warn);
        assert_eq!(
            found[0].admin_path.as_deref(),
            Some("/admin/settings/whatsapp")
        );
        assert_eq!(
            found[0]
                .times
                .as_ref()
                .map(|times| times.contains_key("since")),
            Some(true)
        );
        assert!(
            found[0].sentence.contains("WhatsApp"),
            "{}",
            found[0].sentence
        );
        assert!(
            found[0]
                .sentence
                .contains("Meta answered 401: invalid token."),
            "{}",
            found[0].sentence
        );
        assert_eq!(
            found[0].fix_sentence.as_deref(),
            Some("Verify the WhatsApp credentials and configuration in the Admin Dashboard under Settings.")
        );
    }

    #[test]
    fn credentials_refused_are_said_with_when_they_were_checked() {
        let refused = ExtendedChannelFacts {
            credentials_refused_at: at(11),
            last_failure: None,
            failing_since: None,
            ..facts("telegram", true)
        };
        let found = extended_sending_channel_findings(&[refused], InstallKind::Kubernetes);
        assert_eq!(found[0].id, "extended-sending-channel-failing-telegram");
        assert_eq!(
            found[0].admin_path.as_deref(),
            Some("/admin/settings/telegram")
        );
        assert_eq!(
            found[0].values.get("error").map(String::as_str),
            Some("Unknown error.")
        );
        assert_eq!(
            found[0]
                .times
                .as_ref()
                .map(|times| times.contains_key("checkedAt")),
            Some(true)
        );
        // Neither when: the catalogue's own words.
        let plain = ExtendedChannelFacts {
            failing_since: None,
            ..facts("telegram", true)
        };
        let found = extended_sending_channel_findings(&[plain], InstallKind::Kubernetes);
        assert_eq!(
            found[0].sentence,
            "Telegram notifications are failing: Meta answered 401: invalid token."
        );
        assert!(
            extended_sending_channel_findings(&[facts(" ", true)], InstallKind::Kubernetes)
                .is_empty()
        );
    }
}
