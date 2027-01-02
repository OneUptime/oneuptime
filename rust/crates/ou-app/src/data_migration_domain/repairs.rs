//! One-time repairs of what an earlier build of this server stored wrongly
//! (`ou_setup::data_migrations::REPAIRS`). The Node release has none of them.

mod device_addresses;
mod first_metrics;
mod invited_members_verified;
mod kubernetes_costs;
mod latest_requests;
mod members_left_without;
mod private_metrics;
mod record_actors;
mod rum_recordings;
mod scrub_rule_keys;
mod unproved_addresses;

use ou_db_ch::ClickHouseClient;
use ou_db_pg::data_check_health::refresh_every_check;
use ou_db_pg::whole_json;
use ou_domain_core::device_management;
use ou_domain_platform::data_observability::watched_tables::stop_judging_tables_nobody_reads;
use ou_domain_platform::security_data_hooks::slo_left_open;
use ou_domain_platform::security_event_rows::project_retention_days;
use ou_model_hooks::rum_application::{put_page_paths_right, SETTINGS_WITH_PAGE_PATHS};
use ou_model_hooks::{link_older_monitors, DashboardUrl};
use ou_monitor::snmp_trap_routing::SnmpTrapHistory;
use ou_monitor::telemetry_monitor::repair_former_telemetry_queries;
use ou_setup::migrations_18x::scope_template_variables_passed_over;
use ou_telemetry::named_logs::NamedLogFiler;
use ou_workers::executors::former_monitor_logs;
use ou_workers::ExecutorDeps;
use serde_json::Value;
use sqlx::types::Json;
use sqlx::{AssertSqlSafe, Row};
use uuid::Uuid;

/// The days an earlier build kept every security event sent to OneUptime, whatever its project
/// kept.
const FORMER_RETENTION_DAYS: i64 = 30;
/// The most days an event is given: ClickHouse's dates end in 2106.
const MOST_RETENTION_DAYS: i64 = 20_000;
/// The most projects one statement names.
const PROJECTS_PER_STATEMENT: usize = 1_000;
/// Those events: filed under their project's own id, which is no service's.
const FILED_UNDER_THEIR_PROJECT: &str =
    "primaryEntityType = 'Service' AND primaryEntityId = projectId";

/// Runs one repair by name, `None` for what is none of them.
pub(super) async fn run_repair(name: &str, deps: &ExecutorDeps) -> Option<Result<(), String>> {
    match name {
        "Repair:SecurityEventsKeptAsLongAsTheirProject" => {
            Some(keep_security_events_as_long_as_their_project(deps).await)
        }
        "Repair:OwnMeasurementsAreNobodysFirstMetrics" => {
            Some(first_metrics::take_back_marks(deps).await)
        }
        "Repair:KubernetesCostsCountedOnce" => Some(kubernetes_costs::count_once(deps).await),
        // When this ran starts a day's wait, in which an older server may still write a run's email
        // as it came. Then `CredentialsAtRest:EncryptInPlace` encrypts them.
        "Repair:EmailsOfWorkflowRunsAreEncrypted" => Some(Ok(())),
        // Same settle-period marker before `CredentialsAtRest:EncryptInPlace` encrypts existing
        // plaintext `UserTotpAuth.twoFactorSecret` / `twoFactorOtpUrl` rows in place.
        "Repair:UserTotpSecretsAreEncrypted" => Some(Ok(())),
        "Repair:SnmpTrapsFiledUnderTheirServices" => {
            Some(file_snmp_traps_under_their_services(deps).await)
        }
        "Repair:RumApplicationsKnowTheirNewestRecording" => {
            Some(rum_recordings::say_when_applications_last_recorded(deps).await)
        }
        "Repair:RecordsSayWhichKeyOrAssistantMadeThem" => {
            Some(record_actors::say_who_made_records(deps).await)
        }
        "Repair:ScrubRulesListTheAttributesTheyName" => {
            Some(scrub_rule_keys::list_attributes(deps).await)
        }
        "Repair:ReplayPagePathsThatMatchNoPage" => Some(put_replay_page_paths_right(deps).await),
        "Repair:TelemetryOfIncidentsAndAlerts" => {
            let repaired = repair_former_telemetry_queries(&deps.pool).await;
            Some(repaired.map_err(|error| error.to_string()).map(|records| {
                tracing::info!(
                    records,
                    "Incidents and alerts show the telemetry of their check."
                );
            }))
        }
        "Repair:LogsWithoutTheAddressesOfDevices" => Some(device_addresses::mask(deps).await),
        "Repair:MembersWhomNoPageCouldReach" => Some(members_left_without::set_up(deps).await),
        "Repair:InvitedMembersVerifiedWithoutBilling" => {
            Some(invited_members_verified::verify_and_set_up(deps).await)
        }
        "Repair:FormerMonitorLogsAreMoved" => {
            let queued = former_monitor_logs::queue_move(&deps.pool).await;
            Some(queued.map_err(|error| error.to_string()))
        }
        "Repair:LatestRequestsFollowTheirSwitch" => {
            Some(latest_requests::follow_their_switch(deps).await)
        }
        "Repair:OpenStackMonitorsWaitForTheCause" => {
            let linked = link_older_monitors(&deps.pool, &deps.service).await;
            Some(linked.map_err(|error| error.to_string()).map(|monitors| {
                tracing::info!(
                    monitors,
                    "Monitors on an OpenStack cloud's APIs and workers wait for its RabbitMQ, database and HAProxy."
                );
            }))
        }
        "Repair:MetricsOfPrivateRecordsSayNoneOfTheirFields" => {
            Some(private_metrics::leave_what_they_tell(deps).await)
        }
        "Repair:InfrastructureDashboardsHaveTheirResourceType" => {
            Some(scope_template_variables_passed_over(&deps.pool).await)
        }
        "Repair:NothingUnwatchedStaysOpen" => Some(close_what_is_unwatched(deps).await),
        "Repair:DataChecksStandAsTheirAlertsDo" => {
            let refreshed = refresh_every_check(&deps.pool).await;
            Some(refreshed.map_err(|error| error.to_string()).map(|checks| {
                tracing::info!(checks, "Data checks stand as their alerts do.");
            }))
        }
        "Repair:AddressesNobodyProvedAreKnown" => Some(unproved_addresses::note(deps).await),
        "Repair:TablesNobodyReadsAreNotJudged" => Some(
            stop_judging_tables_nobody_reads(&deps.pool)
                .await
                .map(|tables| {
                    tracing::info!(
                        tables,
                        "Tables whose database is not watched are not called late any more."
                    );
                })
                .map_err(|error| error.to_string()),
        ),
        _ => None,
    }
}

/// What SLOs that are not evaluated any more, and device management connections that are off or
/// deleted, still have open is closed by the workers: servers before did it once, right after the
/// change, and left it open when the database did not answer then (#18859).
async fn close_what_is_unwatched(deps: &ExecutorDeps) -> Result<(), String> {
    let projects = slo_left_open::queue_what_was_left_open(&deps.pool)
        .await
        .map_err(|error| format!("what SLOs have open: {error}"))?;
    let connections = device_management::queue_what_was_left_open(&deps.pool)
        .await
        .map_err(|error| format!("the device management connections: {error}"))?;
    tracing::info!(
        projects,
        connections,
        "What SLOs and device management connections had left open when nothing watched it any more is closed by the workers."
    );
    Ok(())
}

/// The ClickHouse the rows are in.
fn clickhouse_of(deps: &ExecutorDeps) -> Result<&ClickHouseClient, String> {
    deps.clickhouse.as_ref().ok_or_else(|| {
        "this repair requires a ClickHouse connection, which was not provided".to_string()
    })
}

/// The cluster its statements run on.
fn cluster_of(deps: &ExecutorDeps) -> String {
    deps.env
        .get_non_empty("CLICKHOUSE_CLUSTER_NAME")
        .unwrap_or_else(|| "oneuptime".to_string())
}

/// The logs of SNMP traps an earlier build kept under no service, with a severity of their own and
/// for 15 days, become logs of the services named as the devices that sent them, kept as long as
/// their projects keep such logs.
async fn file_snmp_traps_under_their_services(deps: &ExecutorDeps) -> Result<(), String> {
    let clickhouse = clickhouse_of(deps)?;
    let filer = NamedLogFiler::new(
        deps.pool.clone(),
        deps.valkey.clone(),
        clickhouse.clone(),
        deps.env.encryption_secret_or_default(),
        DashboardUrl::from_env(&deps.env),
    );
    let traps = SnmpTrapHistory::new(clickhouse.clone(), filer)
        .file_again(&deps.pool, &cluster_of(deps))
        .await?;
    tracing::info!(
        traps,
        "SNMP traps stored as logs of no service are logs of their devices' services now."
    );
    Ok(())
}

/// Changes or deletes rows of `table` on every server that holds some, in the background.
async fn change_rows(deps: &ExecutorDeps, table: &str, change: &str) -> Result<(), String> {
    let clickhouse = clickhouse_of(deps)?;
    let (database, cluster) = (clickhouse.database(), cluster_of(deps));
    clickhouse
        .execute_on_server_with_settings(
            &format!("ALTER TABLE {database}.{table}Local ON CLUSTER '{cluster}' {change}"),
            &[
                ("mutations_sync", "0"),
                // What a change reads of the table are rows nothing writes any more.
                ("allow_nondeterministic_mutations", "1"),
            ],
        )
        .await
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// Security events an earlier build gave 30 days stay as long as their project keeps them, where
/// that is longer.
async fn keep_security_events_as_long_as_their_project(deps: &ExecutorDeps) -> Result<(), String> {
    let clickhouse = clickhouse_of(deps)?.reading_from_primary();
    let database = clickhouse.database();
    let projects = clickhouse
        .execute(&format!(
            "SELECT DISTINCT projectId FROM {database}.SecurityEventItemV1 WHERE {FILED_UNDER_THEIR_PROJECT} FORMAT TSV"
        ))
        .await
        .map_err(|error| error.to_string())?;

    let mut kept_longer = Vec::new();
    for project in projects.lines().filter_map(|id| Uuid::parse_str(id).ok()) {
        let days = project_retention_days(&deps.pool, project).await?;
        if days > FORMER_RETENTION_DAYS {
            kept_longer.push((project, days.min(MOST_RETENTION_DAYS)));
        }
    }

    for projects in kept_longer.chunks(PROJECTS_PER_STATEMENT) {
        let ids: Vec<String> = projects.iter().map(|(id, _)| format!("'{id}'")).collect();
        let days: Vec<String> = projects.iter().map(|(_, days)| days.to_string()).collect();
        let (ids, days) = (ids.join(", "), days.join(", "));
        let change = format!(
            "UPDATE retentionDate = createdAt + toIntervalDay(transform(projectId, [{ids}], [{days}], {FORMER_RETENTION_DAYS})) \
             WHERE projectId IN ({ids}) AND {FILED_UNDER_THEIR_PROJECT}"
        );
        change_rows(deps, "SecurityEventItemV1", &change).await?;
    }
    tracing::info!(
        projects = kept_longer.len(),
        "Security events stored with 30 days are kept as long as their projects keep them."
    );
    Ok(())
}

/// An earlier build stored the page paths of session replay's settings without a check, and one
/// without its "/" matches no page: "Never record these pages" did not keep it out. They are put
/// right once ("checkout" is "/checkout"). Where a path does not say which page was meant, the log
/// names its application.
async fn put_replay_page_paths_right(deps: &ExecutorDeps) -> Result<(), String> {
    let settings = SETTINGS_WITH_PAGE_PATHS.map(|column| format!(r#"'{column}', "{column}""#));
    let applications = sqlx::query(AssertSqlSafe(format!(
        r#"SELECT "_id", jsonb_build_object({}) AS "settings" FROM "RumApplication"
           WHERE "deletedAt" IS NULL"#,
        settings.join(", ")
    )))
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| error.to_string())?;
    let mut put_right = 0;
    for row in applications {
        let application: Uuid = row.try_get("_id").map_err(|error| error.to_string())?;
        let stored = whole_json(&row, "settings", "RUM application", application);
        let Some(Value::Object(stored)) = stored else {
            continue;
        };
        let right = put_page_paths_right(&stored);
        if !right.unclear.is_empty() {
            tracing::warn!(
                rum_application = %application,
                paths = ?right.unclear,
                "Session replay settings of a RUM application name a page by a path that matches none. Correct it under Settings > Session Replay."
            );
        }
        for (column, value) in right.settings {
            // Not over what somebody saved meanwhile.
            put_right += sqlx::query(AssertSqlSafe(format!(
                r#"UPDATE "RumApplication"
                   SET "{column}" = $2, "updatedAt" = now(), "version" = "version" + 1
                   WHERE "_id" = $1 AND "{column}" = $3"#
            )))
            .bind(application)
            .bind(Json(value))
            .bind(Json(stored.get(&column)))
            .execute(&deps.pool)
            .await
            .map_err(|error| error.to_string())?
            .rows_affected();
        }
    }
    tracing::info!(
        settings = put_right,
        "Page paths of session replay that matched no page are put right."
    );
    Ok(())
}
