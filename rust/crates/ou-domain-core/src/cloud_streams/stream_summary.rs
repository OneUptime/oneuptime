//! The notes a read of an Azure connection's event hubs leaves on the connection's
//! `streamSummary` (Node's `CloudStreamActivity.noteDelivery`, `noteRead` and `noteRefusal`):
//! what came from where, that it read, how far behind it is, or why it could not. A note that
//! cannot be written is logged; the read goes on.

use super::behind::Standing;
use super::diagnostic_records::StreamSighting;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_telemetry::cloud_stream_summary::{
    clamp_stream_name, merge_unique_names, write_merged, CloudStreamLogSource,
    CloudStreamMetricSource, CloudStreamRefusalNote, CloudStreamSummary,
    CLOUD_STREAM_MAX_LOG_GROUPS_PER_SOURCE, CLOUD_STREAM_MAX_NAMESPACES_PER_SOURCE,
    CLOUD_STREAM_MAX_SOURCES,
};
use sqlx::PgPool;
use uuid::Uuid;

pub(super) fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

async fn write(pool: &PgPool, connection_id: Uuid, seen: CloudStreamSummary, now: DateTime<Utc>) {
    if let Err(error) = write_merged(pool, &connection_id.to_string(), &seen, now).await {
        tracing::warn!(
            %connection_id,
            "Cloud stream: what it delivered could not be recorded: {error}"
        );
    }
}

/// Events were ingested: what they carried, from where (`noteDelivery`).
pub async fn note_delivery(
    pool: &PgPool,
    connection_id: Uuid,
    sightings: &[StreamSighting],
    now: DateTime<Utc>,
) {
    let at = iso(now);
    let mut metric_sources = Vec::new();
    let mut log_sources = Vec::new();
    for sighting in sightings {
        let account_id = clamp_stream_name(&sighting.account_id);
        if account_id.is_empty() {
            continue;
        }
        let region = clamp_stream_name(&sighting.region);
        if let Some(namespaces) = sighting
            .namespaces
            .as_ref()
            .filter(|names| !names.is_empty())
        {
            metric_sources.push(CloudStreamMetricSource {
                account_id: account_id.clone(),
                region: region.clone(),
                namespaces: merge_unique_names(
                    namespaces,
                    &[],
                    CLOUD_STREAM_MAX_NAMESPACES_PER_SOURCE,
                ),
                last_at: at.clone(),
                template_version: None,
                every_metric: None,
            });
        }
        if let Some(log_groups) = sighting
            .log_groups
            .as_ref()
            .filter(|names| !names.is_empty())
        {
            log_sources.push(CloudStreamLogSource {
                account_id,
                region,
                log_groups: merge_unique_names(
                    log_groups,
                    &[],
                    CLOUD_STREAM_MAX_LOG_GROUPS_PER_SOURCE,
                ),
                last_at: at.clone(),
            });
        }
    }
    metric_sources.truncate(CLOUD_STREAM_MAX_SOURCES);
    log_sources.truncate(CLOUD_STREAM_MAX_SOURCES);
    let seen = CloudStreamSummary {
        last_delivery_at: Some(at),
        metric_sources,
        log_sources,
        ..CloudStreamSummary::default()
    };
    write(pool, connection_id, seen, now).await;
}

/// A read of the connection's event hubs went well, events or none: after one that failed, the
/// stream is no longer refused (`noteRead`).
pub async fn note_read(pool: &PgPool, connection_id: Uuid, now: DateTime<Utc>) {
    let seen = CloudStreamSummary {
        last_read_at: Some(iso(now)),
        ..CloudStreamSummary::default()
    };
    write(pool, connection_id, seen, now).await;
}

/// Which event hubs are behind after a read, what they let go of unread, and when the
/// connection's own reads write their metrics.
pub(super) async fn note_standing(
    pool: &PgPool,
    connection_id: Uuid,
    standing: &Standing,
    now: DateTime<Utc>,
) {
    let seen = CloudStreamSummary {
        behind: Some(standing.behind.clone()),
        lost: Some(standing.lost.clone()),
        own_reads: Some(standing.own_reads.clone()),
        ..CloudStreamSummary::default()
    };
    write(pool, connection_id, seen, now).await;
}

/// The connection's events could not be read, and why (`noteRefusal`): `not-allowed`,
/// `no-access`, `unreachable`.
pub async fn note_refusal(pool: &PgPool, connection_id: Uuid, reason: &str, now: DateTime<Utc>) {
    let seen = CloudStreamSummary {
        last_refusal: Some(CloudStreamRefusalNote {
            at: iso(now),
            reason: reason.to_string(),
        }),
        ..CloudStreamSummary::default()
    };
    write(pool, connection_id, seen, now).await;
}
