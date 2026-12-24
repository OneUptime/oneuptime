//! "In your logs and traces" search (Node's
//! `Server/Utils/SecurityEvent/Connections/SecurityTelemetryMentions.ts`).

use super::connections::read_case_window;
use super::match_rules::{
    build_security_telemetry_mentions_statement, get_event_connection_window, get_telemetry_places,
    get_telemetry_search_values, read_security_telemetry_mention_row, SecurityTelemetryMentionRow,
    SecurityTelemetryPlaceJson, SecurityTelemetrySearchValue, SecurityTelemetryTable,
    SECURITY_TELEMETRY_MAX_LISTED, SECURITY_TELEMETRY_READ_TIMEOUT_SECS,
};
use super::records::{get_log_resource_kind, read_names_of_log_resources};
use super::{
    is_refused_analytics_error, SecurityConnectionKind, SecurityConnectionWindow,
    SecurityLogResource, SecurityTelemetrySignal,
};
use crate::security_arrivals::iso;
use crate::security_signals::entities::SecurityEntity;
use crate::telemetry_reads::service_filter_of;
use chrono::{DateTime, Utc};
use ou_db_ch::{ClickHouseClient, QuerySettings, TimeoutOverflowMode};
use ou_db_pg::{DbError, InteractionProps, PgService};
use ou_telemetry::otlp_codec::{TABLE_LOG_V3, TABLE_SPAN_V3};
use serde::Serialize;
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

/// One record whose log lines or spans named a searched value (`SecurityTelemetrySourceJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct SecurityTelemetrySourceJson {
    /// Record kind.
    pub kind: SecurityConnectionKind,
    /// Record UUID.
    pub id: String,
    /// Record display name.
    pub name: String,
    /// Number of matching rows from this record.
    pub count: u64,
}

/// Summary of hits in one signal (`SecurityTelemetryHitsJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct SecurityTelemetryHitsJson {
    /// Total matching rows.
    pub count: u64,
    /// Top named sources (capped at `SECURITY_TELEMETRY_MAX_LISTED`).
    pub sources: Vec<SecurityTelemetrySourceJson>,
    /// Total distinct sources sending matching rows.
    pub source_count: u64,
    /// Top places (message body and/or attribute keys).
    pub places: Vec<SecurityTelemetryPlaceJson>,
    /// Latest timestamp seen, or `null`.
    pub last_seen: Option<String>,
}

/// Search hits for one entity value across Logs and Traces (`SecurityTelemetryValueJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct SecurityTelemetryValueJson {
    /// Entity type.
    pub entity_type: String,
    /// Entity value as written.
    pub entity_value: String,
    /// Hits in logs (`null` when Logs could not be read or caller lacked permission).
    pub logs: Option<SecurityTelemetryHitsJson>,
    /// Hits in traces (`null` when Traces could not be read or caller lacked permission).
    pub traces: Option<SecurityTelemetryHitsJson>,
}

/// Response payload for `POST /api/security-case/connections/telemetry`
/// (`SecurityTelemetryMentionsJson`).
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct SecurityTelemetryMentionsJson {
    /// Window start (ISO 8601).
    pub window_start: String,
    /// Window end (ISO 8601).
    pub window_end: String,
    /// Every searched value in order, found or not.
    pub values: Vec<SecurityTelemetryValueJson>,
    /// True if more searchable values existed than the cap.
    pub has_more_values: bool,
    /// Signals the caller's role cannot read.
    pub unreadable_signals: Vec<SecurityTelemetrySignal>,
    /// Signals whose ClickHouse search failed or timed out.
    pub failed_signals: Vec<SecurityTelemetrySignal>,
}

struct SignalRead {
    rows: Option<Vec<SecurityTelemetryMentionRow>>,
    unreadable: bool,
    failed: bool,
}

fn empty_hits() -> SecurityTelemetryHitsJson {
    SecurityTelemetryHitsJson {
        count: 0,
        sources: Vec::new(),
        source_count: 0,
        places: Vec::new(),
        last_seen: None,
    }
}

/// Converts one ClickHouse mention row into wire JSON (`toTelemetryHitsJson`).
pub fn to_telemetry_hits_json(
    row: Option<&SecurityTelemetryMentionRow>,
    names: &HashMap<String, (SecurityConnectionKind, String)>,
) -> SecurityTelemetryHitsJson {
    let Some(row) = row else {
        return empty_hits();
    };
    let mut sources = Vec::new();
    for (res_type, res_id, count) in &row.sources {
        let Some(kind) = get_log_resource_kind(res_type) else {
            continue;
        };
        let key = format!("{}:{}", kind.as_str(), res_id.to_lowercase());
        let Some((_, name)) = names.get(&key) else {
            continue;
        };
        if sources.len() >= SECURITY_TELEMETRY_MAX_LISTED {
            break;
        }
        sources.push(SecurityTelemetrySourceJson {
            kind,
            id: res_id.clone(),
            name: name.clone(),
            count: *count,
        });
    }
    SecurityTelemetryHitsJson {
        count: row.count,
        sources,
        source_count: row.source_count,
        places: get_telemetry_places(row.message_count, &row.attribute_keys),
        last_seen: row.last_seen.map(iso),
    }
}

/// Searches logs and traces for a security case's entities over its window
/// (`SecurityTelemetryMentions.forCase`).
///
/// # Errors
///
/// Propagates `DbError` if reading the case itself fails or is refused.
pub async fn telemetry_mentions_for_case(
    pool: &PgPool,
    service: &PgService,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    security_case_id: Uuid,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<Option<SecurityTelemetryMentionsJson>, DbError> {
    let Some(case_window) =
        read_case_window(service, project_id, security_case_id, props, now).await?
    else {
        return Ok(None);
    };
    Ok(Some(
        search_telemetry_mentions(
            pool,
            service,
            clickhouse,
            project_id,
            &case_window.entities,
            case_window.window,
            props,
        )
        .await,
    ))
}

/// Searches logs and traces for explicit entities around `time` (or `now`)
/// (`SecurityTelemetryMentions.forEntities`).
#[allow(clippy::too_many_arguments)]
pub async fn telemetry_mentions_for_entities(
    pool: &PgPool,
    service: &PgService,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    entities: &[SecurityEntity],
    time: Option<DateTime<Utc>>,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> SecurityTelemetryMentionsJson {
    let anchor = time.filter(|t| *t <= now).unwrap_or(now);
    let window = get_event_connection_window(anchor, now);
    search_telemetry_mentions(
        pool, service, clickhouse, project_id, entities, window, props,
    )
    .await
}

/// Core logs + traces mention search (`SecurityTelemetryMentions.search`).
pub async fn search_telemetry_mentions(
    pool: &PgPool,
    service: &PgService,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    entities: &[SecurityEntity],
    window: SecurityConnectionWindow,
    props: &InteractionProps,
) -> SecurityTelemetryMentionsJson {
    let search = get_telemetry_search_values(entities);
    let mut answer = SecurityTelemetryMentionsJson {
        window_start: iso(window.start),
        window_end: iso(window.end),
        values: Vec::new(),
        has_more_values: search.has_more_values,
        unreadable_signals: Vec::new(),
        failed_signals: Vec::new(),
    };
    if search.values.is_empty() {
        return answer;
    }

    let (logs, traces) = tokio::join!(
        read_signal(
            pool,
            clickhouse,
            project_id,
            SecurityTelemetrySignal::Logs,
            &search.values,
            window,
            props,
        ),
        read_signal(
            pool,
            clickhouse,
            project_id,
            SecurityTelemetrySignal::Traces,
            &search.values,
            window,
            props,
        ),
    );

    for (signal, read) in [
        (SecurityTelemetrySignal::Logs, &logs),
        (SecurityTelemetrySignal::Traces, &traces),
    ] {
        if read.unreadable {
            answer.unreadable_signals.push(signal);
        }
        if read.failed {
            answer.failed_signals.push(signal);
        }
    }

    let resources: Vec<SecurityLogResource> = logs
        .rows
        .iter()
        .flatten()
        .chain(traces.rows.iter().flatten())
        .flat_map(|row| {
            row.sources
                .iter()
                .map(|(res_type, res_id, _)| SecurityLogResource {
                    resource_type: res_type.clone(),
                    id: res_id.clone(),
                })
        })
        .collect();

    let names = if resources.is_empty() {
        HashMap::new()
    } else {
        read_names_of_log_resources(service, project_id, &resources, props).await
    };

    answer.values = search
        .values
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let value_index = index + 1;
            let logs_hits = logs.rows.as_ref().map(|rows| {
                let matched = rows.iter().find(|r| r.value_index == value_index);
                to_telemetry_hits_json(matched, &names)
            });
            let traces_hits = traces.rows.as_ref().map(|rows| {
                let matched = rows.iter().find(|r| r.value_index == value_index);
                to_telemetry_hits_json(matched, &names)
            });
            SecurityTelemetryValueJson {
                entity_type: value.entity.entity_type.clone(),
                entity_value: value.entity.value.clone(),
                logs: logs_hits,
                traces: traces_hits,
            }
        })
        .collect();

    answer
}

async fn read_signal(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    signal: SecurityTelemetrySignal,
    values: &[SecurityTelemetrySearchValue],
    window: SecurityConnectionWindow,
    props: &InteractionProps,
) -> SignalRead {
    let (table_kind, table_name) = match signal {
        SecurityTelemetrySignal::Logs => (SecurityTelemetryTable::Logs, TABLE_LOG_V3),
        SecurityTelemetrySignal::Traces => (SecurityTelemetryTable::Spans, TABLE_SPAN_V3),
    };

    let service_filter = match service_filter_of(Some(pool), props, table_name, None).await {
        Ok(filter) => filter,
        Err(error) => {
            if is_refused_analytics_error(&error) {
                return SignalRead {
                    rows: None,
                    unreadable: true,
                    failed: false,
                };
            }
            tracing::error!(?signal, %error, "Security connections: telemetry scope could not be read");
            return SignalRead {
                rows: None,
                unreadable: false,
                failed: true,
            };
        }
    };

    let Some(ch) = clickhouse else {
        return SignalRead {
            rows: None,
            unreadable: false,
            failed: true,
        };
    };

    let stmt = match build_security_telemetry_mentions_statement(
        table_kind,
        ch.database(),
        table_name,
        project_id,
        window,
        values,
        &service_filter,
    ) {
        Ok(Some(stmt)) => stmt,
        Ok(None) => {
            return SignalRead {
                rows: Some(Vec::new()),
                unreadable: false,
                failed: false,
            };
        }
        Err(error) => {
            tracing::error!(?signal, %error, "Security connections: telemetry statement could not be built");
            return SignalRead {
                rows: None,
                unreadable: false,
                failed: true,
            };
        }
    };

    let settings = QuerySettings {
        max_execution_time_secs: Some(SECURITY_TELEMETRY_READ_TIMEOUT_SECS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        max_memory_usage_bytes: 536_870_912,
        ..QuerySettings::default()
    };

    match ch
        .query_readonly_statement_json_values(&stmt, &settings)
        .await
    {
        Ok(raw_rows) => {
            let parsed = raw_rows
                .iter()
                .filter_map(|row| read_security_telemetry_mention_row(row, values.len()))
                .collect();
            SignalRead {
                rows: Some(parsed),
                unreadable: false,
                failed: false,
            }
        }
        Err(error) => {
            tracing::error!(?signal, %error, "Security connections: telemetry mentions read failed");
            SignalRead {
                rows: None,
                unreadable: false,
                failed: true,
            }
        }
    }
}
