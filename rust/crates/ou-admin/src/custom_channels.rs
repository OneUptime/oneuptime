//! How each custom notification channel's pages go (#14998, the Node
//! release's `customChannelFindings`, #12943): the check `custom-channels`.
//!
//! A custom channel is often how a page reaches a phone at all - a company's
//! own app in place of push - and one can page everyone in every project.
//! Each channel keeps, in its `deliveryHealth` column, when a page last got
//! through, since when they have been failing, and why - the HTTP status its
//! service answered, or how it did not answer - written by the sender
//! (`ou_notifications::custom_channel`) under the Node release's keys
//! (`CustomChannelHealth`). OneUptime Health reads those of the channels
//! that are on, and says of each that is failing: to fix when it pages
//! everyone, worth a look otherwise. Only OneUptime's own words are kept in
//! the column, never the service's answer, which can carry the URL.
//!
//! Custom channels are an Enterprise feature: while it is not active, nothing
//! is sent to them, so nothing is read of them either
//! ([`read_custom_channels_that_are_on`]).

use chrono::{DateTime, Utc};
use ou_config::setup::InstallKind;
use ou_db_pg::enterprise_features::{custom_channels_are_active, EnterpriseFeatures};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::health_catalogue::{catalogue, finding, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// The check (`InstallationHealthCheck.CustomChannels`).
pub const CUSTOM_CHANNELS_CHECK: &str = "custom-channels";
/// Its finding, said with `-<channelId>` after it
/// (`InstallationHealthFindingId.CustomChannelFailing`).
pub const CUSTOM_CHANNEL_FAILING: &str = "custom-channel-failing";
/// The most channels read (`LIMIT_MAX`).
const MAX_CHANNELS: i64 = 10_000;
/// A failing channel that says nothing of why (`CustomChannelFailure.NoAnswer`).
const NO_ANSWER: &str = "no answer";

/// How a page did not get through, as the column keeps it, and why in
/// English (`CustomChannelFailure`, `REASONS`).
const FAILURES: [(&str, &str); 9] = [
    ("http-status", "an HTTP error"),
    ("timeout", "no answer in time"),
    ("connection-refused", "connection refused"),
    ("host-not-found", "host name not found"),
    ("certificate", "TLS certificate refused"),
    ("no-answer", NO_ANSWER),
    ("url-refused", "URL not allowed"),
    ("authentication-failed", "authentication refused"),
    ("broker-refused", "broker refused delivery"),
];

/// A channel that is on, where it stands (`CustomChannelHealthFact`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomChannelFact {
    pub id: String,
    pub name: String,
    pub pages_everyone: bool,
    /// Since when its pages fail; none while they do not.
    pub failing_since: Option<DateTime<Utc>>,
    /// When a page last got through.
    pub last_delivered_at: Option<DateTime<Utc>>,
    /// Why, in English: "HTTP 503", "no answer in time"; none while it works.
    pub reason: Option<String>,
}

impl CustomChannelFact {
    /// Whether its pages fail now (`CustomChannelHealthState.Failing`).
    pub fn is_failing(&self) -> bool {
        self.failing_since.is_some()
    }
}

fn time_of(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str()?.trim();
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

/// `CustomChannelHealthUtil.getFact`: a channel that is on, from its stored
/// `deliveryHealth`, read strictly.
pub fn fact_of(
    id: &str,
    name: Option<&str>,
    pages_everyone: bool,
    delivery_health: Option<&Value>,
) -> CustomChannelFact {
    let entry = delivery_health.and_then(Value::as_object);
    let field = |key: &str| entry.and_then(|entry| entry.get(key));
    let failing_since = time_of(field("failingSince"));
    let reason = failing_since.map(|_| {
        let failure = field("failure")
            .and_then(Value::as_str)
            .filter(|failure| FAILURES.iter().any(|(known, _)| known == failure))
            .unwrap_or("no-answer");
        let status_code = field("statusCode")
            .and_then(Value::as_u64)
            .filter(|code| (100..=599).contains(code));
        match (failure, status_code) {
            ("http-status", Some(code)) => format!("HTTP {code}"),
            _ => FAILURES
                .iter()
                .find(|(known, _)| *known == failure)
                .map_or(NO_ANSWER, |(_, said)| *said)
                .to_string(),
        }
    });
    CustomChannelFact {
        id: id.to_string(),
        name: name
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("Custom channel")
            .to_string(),
        pages_everyone,
        failing_since,
        last_delivered_at: time_of(field("lastSucceededAt")),
        reason,
    }
}

/// A channel as read: its id, name, whether it pages everyone, and its health.
type ChannelRow = (Uuid, Option<String>, Option<bool>, Option<Value>);

/// The channels that are on, and how their pages go, while custom channels are active
/// (`CustomChannelHealthReader.readChannelsThatAreOn`): `None` while they are not - nothing is
/// sent to them then, so how their pages last went is not news.
pub async fn read_custom_channels_that_are_on(
    pool: &PgPool,
    features: &dyn EnterpriseFeatures,
) -> Result<Option<Vec<CustomChannelFact>>, String> {
    if !custom_channels_are_active(features) {
        return Ok(None);
    }
    read_custom_channels(pool).await.map(Some)
}

/// The channels that are on, whether custom channels are active or not.
pub async fn read_custom_channels(pool: &PgPool) -> Result<Vec<CustomChannelFact>, String> {
    let rows: Vec<ChannelRow> = sqlx::query_as(
        r#"SELECT "_id", "name", "pageEveryoneByDefault", "deliveryHealth"
           FROM "CustomNotificationChannel"
           WHERE "deletedAt" IS NULL AND "isEnabled" = TRUE
           ORDER BY "createdAt" ASC
           LIMIT $1"#,
    )
    .bind(MAX_CHANNELS)
    .fetch_all(pool)
    .await
    .map_err(|err| err.to_string())?;
    Ok(rows
        .iter()
        .map(|(id, name, pages_everyone, health)| {
            // Paging everyone unless it says it does not, as Node read it.
            fact_of(
                &id.to_string(),
                name.as_deref(),
                *pages_everyone != Some(false),
                health.as_ref(),
            )
        })
        .collect())
}

/// What the channels say is wrong (`customChannelFindings`): each that is
/// failing, those that page everyone first - to fix - then the others,
/// worth a look.
pub fn custom_channel_findings(
    channels: &[CustomChannelFact],
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let catalogue = catalogue();
    let failing = channels.iter().filter(|channel| channel.is_failing());
    let (everyone, others): (Vec<&CustomChannelFact>, Vec<&CustomChannelFact>) =
        failing.partition(|channel| channel.pages_everyone);
    everyone
        .into_iter()
        .chain(others)
        .map(|channel| {
            let mut built = finding(
                CUSTOM_CHANNEL_FAILING,
                if channel.pages_everyone {
                    InstallationHealthLevel::Fix
                } else {
                    InstallationHealthLevel::Warn
                },
                install_kind,
            )
            .value("name", channel.name.clone())
            .value(
                "reason",
                channel
                    .reason
                    .clone()
                    .unwrap_or_else(|| NO_ANSWER.to_string()),
            )
            .admin_path(catalogue.admin_path("customChannels"));
            if channel.pages_everyone {
                built = built.words(catalogue.sentence("customChannelPagesEveryone"));
            }
            if let Some(since) = channel.failing_since {
                built = built.time("since", since);
            }
            let mut found = built.build();
            found.id = format!("{CUSTOM_CHANNEL_FAILING}-{}", channel.id);
            found
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn failing(failure: &str, status_code: Option<u64>) -> Value {
        let mut health = json!({
            "lastSucceededAt": "2026-12-17T09:00:00.000Z",
            "failingSince": "2026-12-17T10:00:00.000Z",
            "lastFailure": "an HTTP error",
            "failure": failure,
        });
        if let (Some(code), Some(map)) = (status_code, health.as_object_mut()) {
            map.insert("statusCode".to_string(), json!(code));
        }
        health
    }

    #[test]
    fn a_channel_s_health_is_read_with_why_its_pages_fail() {
        let fact = fact_of(
            "c1",
            Some(" Ops app "),
            true,
            Some(&failing("http-status", Some(503))),
        );
        assert!(fact.is_failing());
        assert_eq!(fact.name, "Ops app");
        assert_eq!(fact.reason.as_deref(), Some("HTTP 503"));
        assert!(fact.last_delivered_at.is_some());
        let timeout = fact_of("c2", None, false, Some(&failing("timeout", None)));
        assert_eq!(timeout.name, "Custom channel");
        assert_eq!(timeout.reason.as_deref(), Some("no answer in time"));
        // An HTTP error without its status, a failure it does not know, a status out of range.
        assert_eq!(
            fact_of("c3", None, true, Some(&failing("http-status", None)))
                .reason
                .as_deref(),
            Some("an HTTP error")
        );
        assert_eq!(
            fact_of("c4", None, true, Some(&failing("exploded", Some(503))))
                .reason
                .as_deref(),
            Some("no answer")
        );
        assert_eq!(
            fact_of("c5", None, true, Some(&failing("http-status", Some(700))))
                .reason
                .as_deref(),
            Some("an HTTP error")
        );
        // Working, untested, and nothing stored: not failing.
        let working = json!({"lastSucceededAt": "2026-12-17T09:00:00.000Z"});
        assert!(!fact_of("c6", None, true, Some(&working)).is_failing());
        assert!(!fact_of("c7", None, true, Some(&json!({}))).is_failing());
        assert!(!fact_of("c8", None, true, None).is_failing());
    }

    #[test]
    fn a_failing_channel_that_pages_everyone_is_to_fix_and_said_first() {
        let channels = [
            fact_of(
                "one",
                Some("Team app"),
                false,
                Some(&failing("connection-refused", None)),
            ),
            fact_of(
                "two",
                Some("Everyone's app"),
                true,
                Some(&failing("http-status", Some(503))),
            ),
            fact_of(
                "three",
                Some("Fine"),
                true,
                Some(&json!({"lastSucceededAt": "2026-12-17T09:00:00.000Z"})),
            ),
        ];
        let found = custom_channel_findings(&channels, InstallKind::DockerCompose);
        assert_eq!(
            found
                .iter()
                .map(|found| found.id.as_str())
                .collect::<Vec<_>>(),
            ["custom-channel-failing-two", "custom-channel-failing-one"]
        );
        assert_eq!(found[0].level, InstallationHealthLevel::Fix);
        assert_eq!(
            found[0].sentence,
            "Custom channel Everyone's app pages everyone, and its pages have failed since 2026-12-17 10:00 UTC (HTTP 503), so on-call pages may reach nobody."
        );
        assert_eq!(found[1].level, InstallationHealthLevel::Warn);
        assert_eq!(
            found[1].sentence,
            "Pages through custom channel Team app have failed since 2026-12-17 10:00 UTC (connection refused), so they don't arrive."
        );
        assert_eq!(
            found[1].admin_path.as_deref(),
            Some("/admin/settings/custom-channels")
        );
        assert!(custom_channel_findings(&[], InstallKind::Kubernetes).is_empty());
    }
}
