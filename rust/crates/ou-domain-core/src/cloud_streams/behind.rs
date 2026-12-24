//! How far behind the reads of an Azure connection's event hubs are, and what the event hubs let
//! go of before it was read. An event hub keeps its events for a limited time, an hour unless it
//! is told otherwise, so events that wait too long are gone.
//!
//! The connection says both (`streamSummary.behind` and `.lost`), and the project's owners are
//! emailed: once half of the time is over that an event hub keeps what still waits in it, and
//! when events were lost - about each once a day at most ([`email_owners`]).

use super::event_hubs::{EventHubNamespace, EventHubsRead};
use super::stream_summary::iso;
use crate::cloud_savings::notify::{day_of, email_owners, OwnersEmail};
use chrono::{DateTime, TimeDelta, Utc};
use ou_markdown::safe_html_escape;
use ou_notifications::email_service::MailService;
use ou_telemetry::cloud_stream_summary::{CloudStreamBehind, CloudStreamLoss, CloudStreamSummary};
use ou_workers::executors::owner_notifications::resolve_project_owner_user_ids;
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

/// `OwnerNotificationDelivery.kind` of the email about events that will be lost.
const LOST_SOON_KIND: &str = "CloudStreamBehind";
/// The one about events that were.
const LOST_KIND: &str = "CloudStreamEventsLost";
/// What both emails say can be done.
const WHAT_TO_DO: &str = "To keep more time, have the event hubs keep their events longer, up to seven days, or send less to them: the logs of a busy storage account are every request it answers. The guide \"Stream Azure Monitor Metrics and Logs\" says how, under \"The connection says Stream behind or Events lost\".";

/// Which event hubs are behind, and what each let go of unread in the last week.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Standing {
    pub(super) behind: Vec<CloudStreamBehind>,
    pub(super) lost: Vec<CloudStreamLoss>,
}

impl Standing {
    /// What the connection says after `read`, which lost `lost` events of each region. An event
    /// hub that this read did not come to, or could not read, stays as it was.
    pub(super) fn after(
        before: &CloudStreamSummary,
        namespaces: &[EventHubNamespace],
        read: &EventHubsRead,
        lost: &BTreeMap<String, i64>,
        now: DateTime<Utc>,
    ) -> Self {
        let mut behind = Vec::new();
        for namespace in namespaces {
            let mut said = before.behind.iter().flatten();
            let said = said
                .find(|hub| hub.region == namespace.region)
                .map(|hub| hub.since.clone());
            let turn = read.namespaces.iter().find(|turn| {
                turn.namespace.name == namespace.name && turn.problem.is_none() && !turn.is_waiting
            });
            let since = match turn {
                Some(turn) => turn.left.map(|left| {
                    let came_at = left.since_ms.and_then(DateTime::from_timestamp_millis);
                    came_at.map(iso).or(said).unwrap_or_else(|| iso(now))
                }),
                None => said,
            };
            if let Some(since) = since {
                behind.push(CloudStreamBehind {
                    region: namespace.region.clone(),
                    since,
                });
            }
        }
        let mut losses: Vec<CloudStreamLoss> = before.lost.clone().unwrap_or_default();
        for (region, events) in lost {
            match losses.iter_mut().find(|loss| loss.region == *region) {
                Some(loss) => {
                    loss.events = loss.events.saturating_add(*events);
                    loss.last_at = iso(now);
                }
                None => losses.push(CloudStreamLoss {
                    region: region.clone(),
                    events: *events,
                    last_at: iso(now),
                }),
            }
        }
        Self {
            behind,
            lost: losses,
        }
    }

    /// Whether the connection does not say so yet.
    pub(super) fn is_news(&self, before: &CloudStreamSummary) -> bool {
        before.behind.as_deref().unwrap_or_default() != self.behind
            || before.lost.as_deref().unwrap_or_default() != self.lost
    }
}

/// The connection an email is about.
pub(super) struct AboutConnection<'a> {
    pub(super) id: Uuid,
    pub(super) project_id: Uuid,
    pub(super) name: &'a str,
}

/// An event hub that lets go of events soon which were not read yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LostSoon {
    pub(super) region: String,
    /// When the oldest of them came.
    pub(super) since: DateTime<Utc>,
    /// How long the event hub keeps its events.
    pub(super) kept_for: TimeDelta,
}

/// Whether half of the time is over that an event hub keeps what came at `since`.
pub(super) fn is_lost_soon(since: DateTime<Utc>, kept_for: TimeDelta, now: DateTime<Utc>) -> bool {
    now - since >= kept_for / 2
}

fn time_words(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M UTC").to_string()
}

fn duration_words(duration: TimeDelta) -> String {
    let (count, unit) = match duration.num_hours() {
        hours if hours >= 48 && hours % 24 == 0 => (hours / 24, "day"),
        hours => (hours, "hour"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

/// The email about events that are lost soon: its subject, and its body as HTML.
fn lost_soon_email(connection: &str, hubs: &[LostSoon]) -> (String, String) {
    let regions: Vec<String> = hubs
        .iter()
        .map(|hub| {
            format!(
                "<li><strong>{}</strong>: events from {} on are still to be read. The event hub keeps its events for {}, so the first of them are lost at {}.</li>",
                safe_html_escape(&hub.region),
                time_words(hub.since),
                duration_words(hub.kept_for),
                time_words(hub.since + hub.kept_for),
            )
        })
        .collect();
    (
        format!("{connection}: events of its Azure stream will be lost soon"),
        format!(
            "<p>OneUptime reads the Azure Monitor metrics and logs of the cloud connection <strong>{}</strong> from event hubs in your subscription, and is behind:</p><ul>{}</ul><p>OneUptime goes on reading without a pause. {WHAT_TO_DO}</p>",
            safe_html_escape(connection),
            regions.join(""),
        ),
    )
}

/// The email about events that were lost: its subject, and its body as HTML.
fn lost_email(connection: &str, lost: &BTreeMap<String, i64>) -> (String, String) {
    let regions: Vec<String> = lost
        .iter()
        .map(|(region, events)| {
            let plural = if *events == 1 { "" } else { "s" };
            format!(
                "<li><strong>{}</strong>: {events} event{plural}</li>",
                safe_html_escape(region)
            )
        })
        .collect();
    (
        format!("{connection}: events of its Azure stream were lost"),
        format!(
            "<p>Event hubs of the cloud connection <strong>{}</strong> let go of events before OneUptime had read them. The metrics and logs in them did not reach OneUptime:</p><ul>{}</ul><p>{WHAT_TO_DO}</p>",
            safe_html_escape(connection),
            regions.join(""),
        ),
    )
}

/// Emails the project's owners about what was lost in a read, and about what will be lost soon.
/// Nobody is emailed about the same twice: about a loss once a day, and about events that wait
/// once for each day the oldest of them came on.
pub(super) async fn tell_owners(
    pool: &PgPool,
    mail: &MailService,
    connection: &AboutConnection<'_>,
    lost: &BTreeMap<String, i64>,
    lost_soon: &[LostSoon],
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let mut emails = Vec::new();
    if !lost.is_empty() {
        emails.push((LOST_KIND, day_of(now), lost_email(connection.name, lost)));
    }
    if let Some(oldest) = lost_soon.iter().map(|hub| hub.since).min() {
        let email = lost_soon_email(connection.name, lost_soon);
        emails.push((LOST_SOON_KIND, day_of(oldest), email));
    }
    if emails.is_empty() {
        return Ok(0);
    }
    let owners = resolve_project_owner_user_ids(pool, connection.project_id).await?;
    let mut told = 0;
    for (kind, occurrence, (subject, body)) in emails {
        let email = OwnersEmail {
            project_id: connection.project_id,
            kind,
            resource_id: connection.id,
            event_id: connection.id,
            occurrence,
            is_project_owner: true,
            subject,
            body,
        };
        told += email_owners(pool, mail, &email, &owners, now).await?.sent;
    }
    Ok(told)
}

#[cfg(test)]
mod tests {
    use super::super::event_hubs::{EventsLeft, NamespaceRead};
    use super::*;
    use std::time::Duration;

    const NOW: &str = "2026-12-25T12:00:00Z";
    const EARLIER: &str = "2026-12-25T09:30:00.000Z";

    fn at(iso: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
        DateTime::parse_from_rfc3339(iso).map(|at| at.to_utc())
    }

    fn event_hub(region: &str) -> EventHubNamespace {
        EventHubNamespace {
            name: format!("oneuptime-8f3c2a1b-{region}"),
            region: region.to_string(),
            host: format!("oneuptime-8f3c2a1b-{region}.servicebus.windows.net"),
        }
    }

    fn turn(region: &str, left: Option<EventsLeft>) -> NamespaceRead {
        NamespaceRead {
            namespace: event_hub(region),
            events: 3,
            bytes: 300,
            problem: None,
            message: None,
            is_waiting: false,
            left,
            read_on_after: left.map(|_| Duration::ZERO),
            skipped_batches: 0,
            first_skipped: None,
        }
    }

    fn behind(region: &str, since: &str) -> CloudStreamBehind {
        CloudStreamBehind {
            region: region.to_string(),
            since: since.to_string(),
        }
    }

    #[test]
    fn each_region_says_since_when_its_events_wait() -> Result<(), chrono::ParseError> {
        let now = at(NOW)?;
        let regions = ["eastus", "northeurope", "uksouth", "westeurope", "westus"];
        let hubs: Vec<EventHubNamespace> = regions.into_iter().map(event_hub).collect();
        let before = CloudStreamSummary {
            behind: Some(vec![
                behind("eastus", EARLIER),
                behind("northeurope", EARLIER),
                behind("westus", EARLIER),
                behind("francecentral", EARLIER),
            ]),
            ..CloudStreamSummary::default()
        };
        let came_at = at("2026-12-25T11:15:00Z")?.timestamp_millis();
        let read = EventHubsRead {
            namespaces: vec![
                turn("eastus", None),
                turn("northeurope", Some(EventsLeft { since_ms: None })),
                turn("uksouth", Some(EventsLeft { since_ms: None })),
                turn(
                    "westeurope",
                    Some(EventsLeft {
                        since_ms: Some(came_at),
                    }),
                ),
            ],
            ..EventHubsRead::default()
        };
        let standing = Standing::after(&before, &hubs, &read, &BTreeMap::new(), now);
        // East US was read to its end, West US had no turn, and France Central's event hub is gone.
        assert_eq!(
            standing.behind,
            vec![
                behind("northeurope", EARLIER),
                behind("uksouth", "2026-12-25T12:00:00.000Z"),
                behind("westeurope", "2026-12-25T11:15:00.000Z"),
                behind("westus", EARLIER),
            ]
        );
        assert!(standing.is_news(&before));
        assert!(standing.lost.is_empty());
        Ok(())
    }

    #[test]
    fn what_is_lost_adds_up_in_its_region() -> Result<(), chrono::ParseError> {
        let now = at(NOW)?;
        let loss = |region: &str, events: i64, last_at: &str| CloudStreamLoss {
            region: region.to_string(),
            events,
            last_at: last_at.to_string(),
        };
        let before = CloudStreamSummary {
            lost: Some(vec![loss("eastus", 5, EARLIER), loss("westus", 9, EARLIER)]),
            ..CloudStreamSummary::default()
        };
        let nothing_read = EventHubsRead::default();
        let same = Standing::after(&before, &[], &nothing_read, &BTreeMap::new(), now);
        assert!(!same.is_news(&before));

        let lost = BTreeMap::from([("eastus".to_string(), 7), ("uksouth".to_string(), 1)]);
        let standing = Standing::after(&before, &[], &nothing_read, &lost, now);
        assert_eq!(
            standing.lost,
            vec![
                loss("eastus", 12, "2026-12-25T12:00:00.000Z"),
                loss("westus", 9, EARLIER),
                loss("uksouth", 1, "2026-12-25T12:00:00.000Z"),
            ]
        );
        Ok(())
    }

    #[test]
    fn owners_are_told_when_half_of_the_time_is_over() -> Result<(), chrono::ParseError> {
        let since = at("2026-12-25T00:00:00Z")?;
        let a_day = TimeDelta::hours(24);
        assert!(!is_lost_soon(since, a_day, at("2026-12-25T11:59:00Z")?));
        assert!(is_lost_soon(since, a_day, at(NOW)?));

        let hub = LostSoon {
            region: "westeurope".to_string(),
            since,
            kept_for: a_day,
        };
        let (subject, body) = lost_soon_email("Production & Test", &[hub]);
        assert_eq!(
            subject,
            "Production & Test: events of its Azure stream will be lost soon"
        );
        for said in [
            "Production &amp; Test",
            "<strong>westeurope</strong>: events from 2026-12-25 00:00 UTC on are still to be read",
            "keeps its events for 24 hours, so the first of them are lost at 2026-12-26 00:00 UTC",
        ] {
            assert!(body.contains(said), "{said} in {body}");
        }
        assert_eq!(duration_words(TimeDelta::hours(1)), "1 hour");
        assert_eq!(duration_words(TimeDelta::days(7)), "7 days");

        let lost = BTreeMap::from([("eastus".to_string(), 1), ("westus".to_string(), 1200)]);
        let (subject, body) = lost_email("Production", &lost);
        assert_eq!(subject, "Production: events of its Azure stream were lost");
        assert!(body.contains(
            "<li><strong>eastus</strong>: 1 event</li><li><strong>westus</strong>: 1200 events</li>"
        ));
        Ok(())
    }
}
