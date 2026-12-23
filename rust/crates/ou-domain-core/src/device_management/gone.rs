//! What a device management connection leaves behind when it is turned off or deleted (Node's
//! `DeviceManagementConnectionAlerts`, and what `DeviceManagementConnectionService` does with
//! its devices' hosts).
//!
//! Its monitors read only what its reads write, and a window with no reading keeps their
//! alerts as they are: silence is no recovery. So once nothing reads the connection, nothing
//! could ever resolve what they have open about it.
//!
//! Turned off, no read of it is due. It writes one last reading that says so, and what was
//! opened because it was not read is resolved. Its devices, their hosts and their alerts stay
//! as the last read left them: the next one says how they are.
//!
//! Deleted, its devices go with it, their hosts are let go, and a monitor that read it alone
//! has nothing left to read: what it had open is resolved, and it is turned off.
//!
//! What a person set to stay open until they close it stays open. Nothing here fails the
//! change that turned the connection off or deleted it.

use super::check_ins::{
    is_connection_metric, is_device_metric, record_connection_reads, ReadConnection, ReadWent,
    CONNECTION_ID,
};
use super::device::Provider;
use super::hosts::release_connection;
use super::settings::read_interval;
use super::sync::Owner;
use crate::monitors_parity::{
    extract_auto_resolve_templates, resolve_monitor_records_with_causes, steps_of,
    unwrap_step_container,
};
use crate::network_controller::runner::is_telemetry_allowed;
use crate::network_parity::clickhouse_client_from_env;
use chrono::{DateTime, Utc};
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{create_feed_item, user_markdown, FeedItem, GRAY_500};
use ou_model_hooks::monitor_owner_feeds::MONITOR_FEED;
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// What is read of a connection before it goes, for [`connection_of`].
pub(crate) fn columns() -> Map<String, Value> {
    [
        "_id",
        "projectId",
        "name",
        "provider",
        "config",
        "isEnabled",
        "createdAt",
        "lastSuccessfulPullAt",
    ]
    .into_iter()
    .map(|column| (column.to_string(), json!(true)))
    .collect()
}

/// The connection a row read with [`columns`] holds.
pub(crate) fn connection_of(row: &PgRow) -> Option<ReadConnection> {
    let text = |column: &str| row.get(column).and_then(Value::as_str);
    let id = |column: &str| Uuid::parse_str(text(column)?.trim()).ok();
    let time = |column: &str| {
        let at = DateTime::parse_from_rfc3339(text(column)?.trim()).ok()?;
        Some(at.with_timezone(&Utc))
    };
    Some(ReadConnection {
        owner: Owner {
            project_id: id("projectId")?,
            connection_id: id("_id")?,
        },
        name: text("name").unwrap_or_default().to_string(),
        provider: Provider::read(text("provider").unwrap_or_default()),
        interval_minutes: read_interval(row.get("config")),
        created_at: time("createdAt"),
        last_successful_read_at: time("lastSuccessfulPullAt"),
    })
}

/// Before `connections` are deleted, and their devices with them: lets go of the devices'
/// hosts. Once the devices are gone, nothing says which hosts were theirs.
pub(crate) async fn before_deleted(service: &PgService, connections: &[ReadConnection]) {
    let Some(pool) = service.primary_pool() else {
        return;
    };
    for ReadConnection { owner, .. } in connections {
        if let Err(error) = release_connection(pool, *owner).await {
            tracing::error!(
                "Device management connection {} is being deleted, but its devices' hosts in Inventory could not be let go: {error}",
                owner.connection_id
            );
        }
    }
}

/// After `connections` were turned off by `person`, or by OneUptime.
pub(crate) async fn after_turned_off(
    service: &PgService,
    connections: &[ReadConnection],
    person: Option<&str>,
) {
    let Some(pool) = service.primary_pool() else {
        return;
    };
    for connection in connections {
        let Owner {
            project_id,
            connection_id,
        } = connection.owner;
        if let Err(error) = write_last_reading(pool, connection).await {
            tracing::error!(
                "Device management connection {connection_id} was turned off, but its last reading could not be recorded: {error}"
            );
        }
        // Those that say the connection is not read, and nothing else.
        let of_its_reads = |reads: Reads| reads.alone && reads.connection && !reads.devices;
        let monitors = match monitors_of(pool, connection.owner, of_its_reads).await {
            Ok(monitors) => monitors,
            Err(error) => {
                tracing::error!(
                    "Device management connection {connection_id} was turned off, but what its monitors had open about it could not be resolved: {error}"
                );
                continue;
            }
        };
        if monitors.is_empty() {
            continue;
        }
        let person = name_of(service, person, project_id).await;
        let why = why_turned_off(connection.shown_name(), &person);
        for monitor in monitors {
            resolve_what_it_opened(service, pool, project_id, &monitor, &why).await;
        }
    }
}

/// After `connections` were deleted by `person`, or by OneUptime.
pub(crate) async fn after_deleted(
    service: &PgService,
    connections: &[ReadConnection],
    person: Option<&str>,
) {
    let Some(pool) = service.primary_pool() else {
        return;
    };
    for connection in connections {
        let Owner {
            project_id,
            connection_id,
        } = connection.owner;
        let monitors = match monitors_of(pool, connection.owner, |reads| reads.alone).await {
            Ok(monitors) => monitors,
            Err(error) => {
                tracing::error!(
                    "Device management connection {connection_id} was deleted, but its monitors could not be read: {error}"
                );
                continue;
            }
        };
        if monitors.is_empty() {
            continue;
        }
        let person = name_of(service, person, project_id).await;
        let why = why_deleted(connection.shown_name(), &person);
        for monitor in monitors {
            resolve_what_it_opened(service, pool, project_id, &monitor, &why).await;
            if monitor.is_off {
                continue;
            }
            if let Err(error) = turn_off(service, project_id, monitor.id).await {
                tracing::error!(
                    "Device management connection {connection_id} was deleted, but monitor {} that read it could not be turned off: {error}",
                    monitor.id
                );
                continue;
            }
            let item = FeedItem {
                record_id: monitor.id.to_string(),
                project_id: project_id.to_string(),
                event_type: "MonitorUpdated".to_string(),
                feed_info_in_markdown: why_monitor_is_off(connection.shown_name(), &person),
                display_color: Some(GRAY_500.to_string()),
                ..FeedItem::default()
            };
            create_feed_item(service, MONITOR_FEED, item).await;
        }
    }
}

/// The connection's last reading: nothing is due of it while it is off. Its monitor reads it as
/// the newest, and opens nothing again while the ones before it are in its window.
async fn write_last_reading(pool: &PgPool, connection: &ReadConnection) -> Result<(), String> {
    let env = EnvSource::from_process_env().unwrap_or_default();
    let is_allowed = is_telemetry_allowed(pool, &env, connection.owner.project_id)
        .await
        .map_err(|error| error.to_string())?;
    if !is_allowed {
        return Ok(());
    }
    let clickhouse =
        clickhouse_client_from_env(&env).ok_or("this server has no telemetry store.")?;
    let reading = [(connection.clone(), ReadWent::Off)];
    record_connection_reads(pool, &clickhouse, &reading, Utc::now()).await
}

/// What a monitor's steps read of one connection (`MonitorConnectionReads`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Reads {
    /// Nothing but readings of this connection.
    alone: bool,
    /// How long since it was read.
    connection: bool,
    /// How its devices are.
    devices: bool,
}

/// `getMonitorConnectionReads`. A step without a metric query, as one that asks for a page has
/// none, reads something else than the connection.
fn reads_of(monitor_steps: Option<&Value>, connection_id: &str) -> Reads {
    let steps = steps_of(monitor_steps);
    let mut reads = Reads {
        alone: !steps.is_empty(),
        ..Reads::default()
    };
    for step in steps {
        let queries = metric_queries(step);
        reads.alone &= !queries.is_empty();
        for query in queries {
            let filter = query.pointer("/metricQueryData/filterData");
            let metric = filter
                .and_then(|filter| filter.get("metricName")?.as_str())
                .unwrap_or_default();
            let of_connection = is_connection_metric(metric);
            let of_devices = is_device_metric(metric);
            let connections = filter.map(connections_in).unwrap_or_default();
            let is_named = connections.contains(&connection_id);
            reads.connection |= is_named && of_connection;
            reads.devices |= is_named && of_devices;
            reads.alone &= (of_connection || of_devices) && is_named && connections.len() == 1;
        }
    }
    reads
}

/// The metric queries a step is judged by: none for one written in PromQL, whose expression is
/// what counts, whatever queries it keeps from before.
fn metric_queries(step: &Value) -> &[Value] {
    unwrap_step_container(step)
        .and_then(|step| step.get("metricMonitor"))
        .filter(|monitor| monitor.get("queryLanguage") != Some(&json!("PromQL")))
        .and_then(|monitor| monitor.pointer("/metricViewConfig/queryConfigs"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// The connections a query's filter names: one, or a list to include.
fn connections_in(filter: &Value) -> Vec<&str> {
    let named = filter
        .get("attributes")
        .and_then(|attributes| attributes.get(CONNECTION_ID));
    match named {
        Some(Value::String(one)) if !one.is_empty() => vec![one],
        Some(Value::Object(list)) => list
            .get("value")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect(),
        _ => Vec::new(),
    }
}

/// A monitor of a connection.
struct MonitorOfConnection {
    id: Uuid,
    steps: Option<Value>,
    is_off: bool,
}

/// `findMonitorsOfConnection`: the project's monitors that read of the connection what
/// `is_wanted` says.
async fn monitors_of(
    pool: &PgPool,
    owner: Owner,
    is_wanted: impl Fn(Reads) -> bool,
) -> Result<Vec<MonitorOfConnection>, sqlx::Error> {
    let connection_id = owner.connection_id.to_string();
    let rows = sqlx::query(
        r#"SELECT "_id", "monitorSteps", COALESCE("disableActiveMonitoring", false) AS "isOff"
           FROM "Monitor"
           WHERE "projectId" = $1 AND "monitorType" = 'Metrics' AND "deletedAt" IS NULL
             AND strpos("monitorSteps"::text, $2) > 0
           LIMIT $3"#,
    )
    .bind(owner.project_id)
    .bind(&connection_id)
    .bind(i64::from(ou_wire::LIMIT_PER_PROJECT))
    .fetch_all(pool)
    .await?;
    let mut monitors = Vec::new();
    for row in rows {
        let steps: Option<Value> = row.try_get("monitorSteps")?;
        if is_wanted(reads_of(steps.as_ref(), &connection_id)) {
            monitors.push(MonitorOfConnection {
                id: row.try_get("_id")?,
                steps,
                is_off: row.try_get("isOff")?,
            });
        }
    }
    Ok(monitors)
}

/// Resolves the open incidents and alerts the monitor opened and would resolve itself once the
/// connection was read again.
async fn resolve_what_it_opened(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    monitor: &MonitorOfConnection,
    why: &str,
) {
    let templates = extract_auto_resolve_templates(monitor.steps.as_ref());
    resolve_monitor_records_with_causes(
        pool, service, project_id, monitor.id, &templates, why, why,
    )
    .await;
}

/// Turns the monitor off, as OneUptime: the person deleted the connection, not this. The
/// monitor's own hooks resolve what a check that was on its way opened meanwhile.
async fn turn_off(service: &PgService, project_id: Uuid, monitor: Uuid) -> Result<(), DbError> {
    let table = find_table("Monitor")
        .ok_or_else(|| DbError::Database("there is no table of monitors".to_string()))?;
    let props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        ..InteractionProps::root()
    };
    let off = Map::from_iter([("disableActiveMonitoring".to_string(), json!(true))]);
    service
        .update_one_by_id(table, monitor, off, None, &props)
        .await?;
    Ok(())
}

/// `person` as the notes name them, and nobody when OneUptime did it. One who cannot be read is
/// not named: what was opened is resolved all the same.
async fn name_of(service: &PgService, person: Option<&str>, project_id: Uuid) -> MarkdownText {
    let env = EnvSource::from_process_env().unwrap_or_default();
    let named = user_markdown(
        service,
        &DashboardUrl::from_env(&env),
        person.unwrap_or_default(),
        Some(&project_id.to_string()),
    )
    .await;
    named.unwrap_or_else(|error| {
        tracing::error!(
            "Who turned off or deleted a device management connection could not be read: {error}"
        );
        MarkdownText::default()
    })
}

/// Why what a connection's monitor opened is resolved once it is off
/// (`getTurnedOffRootCause`).
fn why_turned_off(connection: &str, person: &MarkdownText) -> String {
    let turned_off = if person.is_empty() {
        FeedMarkdown::template(
            &["The device management connection **", "** was turned off."],
            &[MarkdownArg::Text(connection)],
        )
    } else {
        FeedMarkdown::template(
            &["", " turned off the device management connection **", "**."],
            &[MarkdownArg::Markdown(person), MarkdownArg::Text(connection)],
        )
    };
    format!("{turned_off} Nothing reads a connection while it is off, so none of its reads is overdue, and this was resolved. If the connection is turned back on and its reads still fail, its monitor opens a new one.")
}

/// Why what a monitor opened is resolved once the connection it read is deleted
/// (`getDeletedRootCause`).
fn why_deleted(connection: &str, person: &MarkdownText) -> String {
    let deleted = deletion(connection, "", person);
    format!("{deleted} Nothing is read for the monitor that opened this any more, so its monitoring was turned off, and this was resolved.")
}

/// What the feed of a monitor says that is off since its connection was deleted
/// (`getDeletedMonitorFeedMarkdown`).
fn why_monitor_is_off(connection: &str, person: &MarkdownText) -> String {
    let deleted = deletion(connection, " this monitor reads", person);
    format!("🔌 **Monitoring was turned off: nothing is read for this monitor any more.**\n\n{deleted} Its open incidents and alerts that were set to resolve on their own were resolved. To watch the devices again, connect their device manager on Inventory, Managed Devices, and set up its alerts.")
}

/// That a connection was deleted, and by whom; `which` says which one it is, where that helps.
fn deletion(connection: &str, which: &str, person: &MarkdownText) -> MarkdownText {
    if person.is_empty() {
        FeedMarkdown::template(
            &[
                "The device management connection **",
                &format!("**{which} was deleted, and its devices with it."),
            ],
            &[MarkdownArg::Text(connection)],
        )
    } else {
        FeedMarkdown::template(
            &[
                "",
                " deleted the device management connection **",
                &format!("**{which}, and its devices with it."),
            ],
            &[MarkdownArg::Markdown(person), MarkdownArg::Text(connection)],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONNECTION: &str = "6f1c2b3a-4d5e-4f60-8a7b-9c0d1e2f3a4b";
    const OTHER: &str = "2a3b4c5d-6e7f-4a8b-9c0d-1e2f3a4b5c6d";
    const READ_AGE: &str = "oneuptime.managed_device.connection.read.age";
    const BATTERY: &str = "oneuptime.managed_device.battery.level";

    fn query(metric: &str, connection: Value) -> Value {
        json!({ "metricQueryData": { "filterData": {
            "metricName": metric,
            "attributes": { "oneuptime.managed_device.connection.id": connection }
        } } })
    }

    fn metric_step(queries: Value) -> Value {
        json!({ "metricMonitor": { "metricViewConfig": { "queryConfigs": queries } } })
    }

    fn reads(steps: Value) -> Reads {
        let steps: Vec<Value> = steps
            .as_array()
            .into_iter()
            .flatten()
            .map(|step| json!({ "_type": "MonitorStep", "value": step }))
            .collect();
        let steps = json!({
            "_type": "MonitorSteps",
            "value": { "monitorStepsInstanceArray": steps }
        });
        reads_of(Some(&steps), CONNECTION)
    }

    #[test]
    fn a_monitor_reads_a_connection_alone_when_every_query_does() {
        let own = Reads {
            alone: true,
            connection: true,
            devices: false,
        };
        let not_alone = Reads {
            alone: false,
            ..own
        };
        let own_step = || metric_step(json!([query(READ_AGE, json!(CONNECTION))]));
        assert_eq!(reads(json!([own_step()])), own);
        let listed = json!({ "_type": "Includes", "value": [CONNECTION] });
        assert_eq!(
            reads(json!([metric_step(json!([query(READ_AGE, listed)]))])),
            own
        );
        assert_eq!(
            reads(json!([metric_step(json!([
                query(BATTERY, json!(CONNECTION)),
                query(READ_AGE, json!(CONNECTION)),
            ]))])),
            Reads {
                devices: true,
                ..own
            }
        );

        // Something else besides: another connection, another metric, a page.
        let both = json!({ "_type": "Includes", "value": [CONNECTION, OTHER] });
        for step in [
            metric_step(json!([query(READ_AGE, both)])),
            metric_step(json!([
                query(READ_AGE, json!(CONNECTION)),
                query(READ_AGE, json!(OTHER)),
            ])),
            metric_step(json!([
                query(READ_AGE, json!(CONNECTION)),
                query("system.cpu.utilization", json!(CONNECTION)),
            ])),
        ] {
            assert_eq!(reads(json!([step])), not_alone, "{step}");
        }
        for step in [
            json!({ "monitorDestination": "https://example.com" }),
            metric_step(json!([])),
        ] {
            assert_eq!(reads(json!([own_step(), step])), not_alone, "{step}");
        }
    }

    #[test]
    fn a_monitor_that_does_not_read_the_connection_is_none_of_its_own() {
        let mut in_promql = metric_step(json!([query(READ_AGE, json!(CONNECTION))]));
        in_promql["metricMonitor"]["queryLanguage"] = json!("PromQL");
        in_promql["metricMonitor"]["promQLQuery"] = json!("up == 0");
        for steps in [
            json!([]),
            json!([metric_step(json!([query(READ_AGE, json!(OTHER))]))]),
            json!([metric_step(json!([query(READ_AGE, json!(""))]))]),
            json!([in_promql]),
        ] {
            assert_eq!(reads(steps.clone()), Reads::default(), "{steps}");
        }
        assert_eq!(reads_of(None, CONNECTION), Reads::default());
    }

    #[test]
    fn the_notes_name_the_connection_and_who_did_it() {
        let nobody = MarkdownText::default();
        let olive = FeedMarkdown::template(
            &["[", "](", ")"],
            &[
                MarkdownArg::Text("Olive"),
                MarkdownArg::Text("https://oneuptime.example.com/olive"),
            ],
        );
        let begins = |text: String, with: &str| {
            assert!(text.starts_with(with), "{text}");
        };
        begins(
            why_turned_off("The *new* stores", &nobody),
            r"The device management connection **The \*new\* stores** was turned off. Nothing reads ",
        );
        begins(
            why_turned_off("Stores", &olive),
            "[Olive](https://oneuptime.example.com/olive) turned off the device management connection **Stores**. Nothing reads ",
        );
        begins(
            why_deleted("Stores", &nobody),
            "The device management connection **Stores** was deleted, and its devices with it. Nothing is read ",
        );
        begins(
            why_deleted("Stores", &olive),
            "[Olive](https://oneuptime.example.com/olive) deleted the device management connection **Stores**, and its devices with it. Nothing is read ",
        );
        begins(
            why_monitor_is_off("Stores", &nobody),
            "🔌 **Monitoring was turned off: nothing is read for this monitor any more.**\n\nThe device management connection **Stores** this monitor reads was deleted, and its devices with it. Its open ",
        );
        begins(
            why_monitor_is_off("Stores", &olive),
            "🔌 **Monitoring was turned off: nothing is read for this monitor any more.**\n\n[Olive](https://oneuptime.example.com/olive) deleted the device management connection **Stores** this monitor reads, and its devices with it. Its open ",
        );
    }

    #[test]
    fn a_row_is_read_as_the_connection_it_holds() {
        let row = json!({
            "_id": CONNECTION, "projectId": OTHER, "name": "Stores", "provider": "soti",
            "config": { "readIntervalInMinutes": 30 }, "isEnabled": true,
            "createdAt": "2026-12-01T08:00:00.000Z", "lastSuccessfulPullAt": null
        });
        let row = row.as_object().cloned().unwrap_or_default();
        let read = connection_of(&row).map(|connection| {
            (
                connection.owner.connection_id.to_string(),
                connection.owner.project_id.to_string(),
                connection.provider,
                connection.interval_minutes,
                connection.created_at.map(|at| at.timestamp()),
                connection.last_successful_read_at,
            )
        });
        assert_eq!(
            read,
            Some((
                CONNECTION.to_string(),
                OTHER.to_string(),
                Provider::Soti,
                30,
                Some(1_796_112_000),
                None
            ))
        );
        assert!(connection_of(&PgRow::new()).is_none());
    }
}
