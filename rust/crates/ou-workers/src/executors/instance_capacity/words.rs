//! Localized email and health-log words for `InstanceHealth:EvaluateInstanceCapacity`
//! (`#12803`, `#12913`, matching Node's `Common/Types/InstanceCapacity/InstanceCapacity.ts`,
//! `Common/Types/InstanceCapacity/QueueWait.ts`,
//! `App/FeatureSet/Workers/Jobs/InstanceHealth/InstanceCapacityNotification.ts`,
//! `App/FeatureSet/Workers/Jobs/InstanceHealth/InstanceHealthResolvedEmail.ts`,
//! and `Common/Types/InstallationHealth/InstanceHealthLogWords.ts`).

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_admin::instance_capacity::{
    clickhouse_disk_critical_percent, clickhouse_disk_healthy_below_percent, is_critical,
    queue_wait_limit, CapacityCheck, CapacityForecast, CapacityResult, CapacitySetting,
    CapacityState, CapacityValkey, ForecastBasis, Growth, PgBouncerReading, QueueJobsRunBy,
    CLICKHOUSE_DISK_FORECAST_CRITICAL_DAYS, CLICKHOUSE_DISK_FORECAST_NEAR_LIMIT_DAYS,
    CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT, PGBOUNCER_WAIT_CRITICAL_MS, PGBOUNCER_WAIT_NEAR_LIMIT_MS,
    POSTGRES_CONNECTIONS_CRITICAL_PERCENT, POSTGRES_CONNECTIONS_HEALTHY_BELOW_PERCENT,
    POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT, POSTGRES_DISK_CRITICAL_PERCENT,
    POSTGRES_DISK_HEALTHY_BELOW_PERCENT, POSTGRES_DISK_NEAR_LIMIT_PERCENT,
    PROBE_BACKLOG_HEALTHY_BELOW_PERCENT, PROBE_BACKLOG_NEAR_LIMIT_MIN_LATE_MONITORS,
    PROBE_BACKLOG_NEAR_LIMIT_PERCENT, PROBE_MONITOR_LATE_AFTER_MS, QUEUE_BACKLOG_CRITICAL_MS,
    VALKEY_MEMORY_FIX_PERCENT, VALKEY_MEMORY_HEALTHY_BELOW_PERCENT,
    VALKEY_MEMORY_NEAR_LIMIT_PERCENT,
};
use ou_config::setup::InstallKind;
use ou_i18n::dates::{write_date, DateShape};
use ou_i18n::figures::{
    format_bytes_in_language, format_number, format_percent_floored, write_unit,
};
use ou_i18n::ServerTranslator;
use ou_markdown::escape::safe_html_escape;
use serde_json::{json, Map, Value};

const QUEUE_WAIT_WORTH_SAYING_MS: f64 = 60.0 * 1000.0;
const VALKEY_MAXMEMORY_SHARE_OF_LIMIT_PERCENT: f64 = 75.0;
const VALKEY_MAXMEMORY_SHARE_WITH_PERSISTENCE_PERCENT: f64 = 60.0;

/// English key for each check's title (`INSTANCE_CAPACITY_TITLES`).
pub const fn capacity_title_key(check: CapacityCheck) -> &'static str {
    match check {
        CapacityCheck::ValkeyMemory => "Valkey memory",
        CapacityCheck::QueueBacklog => "Background jobs",
        CapacityCheck::PostgresConnections => "PostgreSQL connections",
        CapacityCheck::PostgresDisk => "PostgreSQL disk",
        CapacityCheck::ClickhouseDisk => "ClickHouse disk",
        CapacityCheck::ProbeBacklog => "Global probes",
    }
}

/// English key for each Valkey instance (`INSTANCE_CAPACITY_VALKEY_NAMES`).
pub const fn valkey_name_key(instance: CapacityValkey) -> &'static str {
    match instance {
        CapacityValkey::Valkey => "Valkey",
        CapacityValkey::QueueValkey => "Queue Valkey",
    }
}

/// `InstanceHealthLogWords` template constants (`INSTANCE_HEALTH_NOTIFICATION_WORDS`).
pub mod log_templates {
    pub const DISABLED: &str =
        "This instance-health notification state was resolved because the notification was disabled.";
    pub const TOLD_ELSEWHERE: &str =
        "{{breach}} Not emailed: another notification already told the master admins of it.";
    pub const PENDING: &str = "{{breach}} Notification delivery is pending.";
    pub const PENDING_CRITICAL: &str =
        "{{breach}} It is critical now, so the master admins are told again. Notification delivery is pending.";
    pub const NONE_DELIVERED: &str =
        "{{breach}} No notification email was delivered; retrying after a cooldown.";
    pub const DELIVERED: &str =
        "{{breach}} Notification email delivery: {{succeeded}} succeeded, {{failed}} failed.";
    pub const NEAR_LIMIT: &str = "{{title}}: near the limit. {{measure}}";
    pub const NEAR_LIMIT_WITH_FORECAST: &str =
        "{{title}}: near the limit. {{measure}} {{forecast}}";
    pub const HEALTHY_AGAIN: &str = "{{title}}: healthy again. {{measure}}";
    pub const NO_LONGER_APPLIES: &str =
        "The {{title}} capacity notification was resolved: {{measure}}";
}

/// Rendered words for one capacity result in a specific reader language.
#[derive(Debug, Clone)]
pub struct CapacityWords {
    pub title: String,
    pub measure: String,
    pub limits: Vec<String>,
    pub setting: String,
    pub forecast: Option<String>,
}

/// Rendered warning email fields for one reader language (`InstanceHealthEmailWords`).
#[derive(Debug, Clone)]
pub struct CapacityWarningEmail {
    pub subject: String,
    pub vars: Map<String, Value>,
}

/// Rendered resolved email fields for one reader language.
#[derive(Debug, Clone)]
pub struct CapacityResolvedEmail {
    pub subject: String,
    pub html: String,
}

fn plain_if_record(text: String, for_person: bool) -> String {
    if for_person {
        text
    } else {
        text.replace('\u{a0}', " ")
    }
}

/// Formats a duration in milliseconds matching `InstanceCapacityUtil.formatDuration`.
pub fn format_capacity_duration(
    ms: f64,
    translator: &ServerTranslator,
    for_person: bool,
) -> String {
    let lang = translator.language();
    if ms > 0.0 && ms < 60_000.0 {
        let secs = (ms / 1000.0).round().max(1.0) as i64;
        let count_str = format_number(secs as f64, lang);
        return translator.translate_plural(
            "{{count}} second",
            "{{count}} seconds",
            secs,
            &[("count", &count_str)],
        );
    }
    let minutes = (ms.max(0.0) / 60_000.0).floor() as i64;
    if minutes < 60 {
        let count = minutes.max(1);
        let count_str = format_number(count as f64, lang);
        return translator.translate_plural(
            "{{count}} minute",
            "{{count}} minutes",
            count,
            &[("count", &count_str)],
        );
    }
    if minutes < 2 * 24 * 60 {
        let hours = minutes / 60;
        let count_str = format_number(hours as f64, lang);
        return translator.translate_plural(
            "{{count}} hour",
            "{{count}} hours",
            hours,
            &[("count", &count_str)],
        );
    }
    let days = (minutes / (24 * 60)).max(1) as u64;
    plain_if_record(write_unit("day", days, lang), for_person)
}

/// Formats forecast days matching `InstanceCapacityUtil.formatForecastDays`.
pub fn format_forecast_days(days: f64, translator: &ServerTranslator, for_person: bool) -> String {
    if !days.is_finite() || days < 1.0 {
        return translator.translate_text("less than a day");
    }
    let whole = days.floor().max(1.0) as u64;
    plain_if_record(write_unit("day", whole, translator.language()), for_person)
}

fn format_pct(percent: f64, decimals: usize, language: &str, for_person: bool) -> String {
    plain_if_record(
        format_percent_floored(percent, decimals, language),
        for_person,
    )
}

fn format_bytes(bytes: f64, language: &str, for_person: bool) -> String {
    plain_if_record(format_bytes_in_language(bytes, language), for_person)
}

fn with_host(subject: String, host: &str, translator: &ServerTranslator) -> String {
    if host.is_empty() {
        subject
    } else {
        translator.translate_template(
            "{{subject}} on {{host}}",
            &[("subject", &subject), ("host", host)],
        )
    }
}

/// Renders the warning email subject (`getCapacitySubject`, with `" on {{host}}"`).
pub fn capacity_subject(
    result: &CapacityResult,
    host: &str,
    translator: &ServerTranslator,
    for_person: bool,
) -> String {
    let lang = translator.language();
    let base = if let Some(valkey) = &result.valkey {
        let name = translator.translate_text(valkey_name_key(valkey.instance));
        match valkey.percent {
            None => translator.translate_template(
                "ACTION REQUIRED: {{name}} has no memory limit",
                &[("name", &name)],
            ),
            Some(pct) => {
                let pct_s = format_pct(pct, 1, lang, for_person);
                translator.translate_template(
                    "ACTION REQUIRED: {{name}} is near its memory limit ({{percent}} used)",
                    &[("name", &name), ("percent", &pct_s)],
                )
            }
        }
    } else if let Some(queue) = &result.queue {
        let dur = format_capacity_duration(queue.oldest_waiting_ms, translator, for_person);
        translator.translate_template(
            "ACTION REQUIRED: Background jobs are falling behind (the {{queue}} queue's oldest job has waited {{duration}})",
            &[("queue", &queue.queue), ("duration", &dur)],
        )
    } else if let Some(postgres) = &result.postgres {
        let pct_s = format_pct(postgres.percent, 1, lang, for_person);
        translator.translate_template(
            "ACTION REQUIRED: PostgreSQL is near its connection limit ({{percent}} in use)",
            &[("percent", &pct_s)],
        )
    } else if let Some(pgbouncer) = &result.pgbouncer {
        if pgbouncer.max_wait_ms >= PGBOUNCER_WAIT_NEAR_LIMIT_MS {
            let dur = format_capacity_duration(pgbouncer.max_wait_ms, translator, for_person);
            translator.translate_template(
                "ACTION REQUIRED: Statements wait in PgBouncer for a PostgreSQL connection (the longest for {{duration}})",
                &[("duration", &dur)],
            )
        } else {
            translator.translate_text(
                "ACTION REQUIRED: Statements wait in PgBouncer for a PostgreSQL connection",
            )
        }
    } else if let Some(disk) = &result.postgres_disk {
        let pct_s = format_pct(disk.percent, 1, lang, for_person);
        let key = if is_critical(result) {
            "ACTION REQUIRED: PostgreSQL's disk is almost full ({{percent}} used)"
        } else {
            "ACTION REQUIRED: PostgreSQL's disk is near its limit ({{percent}} used)"
        };
        translator.translate_template(key, &[("percent", &pct_s)])
    } else if let Some(disk) = &result.clickhouse_disk {
        let used = format_pct(disk.percent, 1, lang, for_person);
        let near = result
            .near_limit_percent
            .unwrap_or(CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT);
        let crit_pct = clickhouse_disk_critical_percent(near);
        if let Some(Growth::Days(days)) = disk.forecast.as_ref().map(|f| f.growth) {
            if days < CLICKHOUSE_DISK_FORECAST_NEAR_LIMIT_DAYS && disk.percent < crit_pct {
                let days_s = format_forecast_days(days, translator, for_person);
                return with_host(
                    translator.translate_template(
                        "ACTION REQUIRED: ClickHouse's disk fills in about {{days}} ({{percent}} used)",
                        &[("days", &days_s), ("percent", &used)],
                    ),
                    host,
                    translator,
                );
            }
        }
        let key = if is_critical(result) {
            "ACTION REQUIRED: ClickHouse's disk is almost full ({{percent}} used)"
        } else {
            "ACTION REQUIRED: ClickHouse's disk is near its limit ({{percent}} used)"
        };
        translator.translate_template(key, &[("percent", &used)])
    } else if let Some(probe) = &result.probe {
        let name = if probe.probe_name.is_empty() {
            probe.probe_id.as_str()
        } else {
            probe.probe_name.as_str()
        };
        let pct_s = format_pct(probe.percent, 1, lang, for_person);
        translator.translate_template(
            "ACTION REQUIRED: Global probe {{probe}} is falling behind its monitors ({{percent}} late)",
            &[("probe", name), ("percent", &pct_s)],
        )
    } else {
        translator.translate_text("ACTION REQUIRED: This server is near one of its limits")
    };
    with_host(base, host, translator)
}

fn pgbouncer_measure(
    pgbouncer: &PgBouncerReading,
    translator: &ServerTranslator,
    for_person: bool,
) -> String {
    let lang = translator.language();
    let is_waiting = pgbouncer.clients_waiting.iter().any(|&c| c > 0.0);
    let waiting = if pgbouncer.max_wait_ms >= PGBOUNCER_WAIT_NEAR_LIMIT_MS {
        let waited = format_capacity_duration(pgbouncer.max_wait_ms, translator, for_person);
        translator.translate_template(
            "Clients wait in PgBouncer for a connection to PostgreSQL, the longest for {{waited}}.",
            &[("waited", &waited)],
        )
    } else if is_waiting {
        translator.translate_text(
            "Clients wait in PgBouncer for a connection to PostgreSQL, none of them yet for a second.",
        )
    } else {
        translator.translate_text("No client waits in PgBouncer for a connection to PostgreSQL.")
    };

    match (pgbouncer.server_connections, pgbouncer.pool_size) {
        (Some(in_use), Some(pool_size)) if pool_size > 0.0 => {
            let in_use_s = format_number(in_use, lang);
            let pool_size_s = format_number(pool_size, lang);
            let pool = translator.translate_template(
                "Its pool holds {{inUse}} of the {{poolSize}} connections it may open.",
                &[("inUse", &in_use_s), ("poolSize", &pool_size_s)],
            );
            format!("{waiting} {pool}")
        }
        _ => waiting,
    }
}

fn capacity_measure(
    result: &CapacityResult,
    translator: &ServerTranslator,
    for_person: bool,
) -> String {
    let lang = translator.language();
    if let Some(valkey) = &result.valkey {
        let instance = translator.translate_text(valkey_name_key(valkey.instance));
        return match valkey.percent {
            None => {
                let used = format_bytes(valkey.used_bytes, lang, for_person);
                translator.translate_template(
                    "{{instance}} has no memory limit: it uses {{used}}, and can grow until the server it runs on runs out of memory.",
                    &[("instance", &instance), ("used", &used)],
                )
            }
            Some(pct) => {
                let pct_s = format_pct(pct, 1, lang, for_person);
                let max = format_bytes(valkey.max_bytes, lang, for_person);
                translator.translate_template(
                    "{{instance}} uses {{percent}} of its {{max}} memory limit.",
                    &[("instance", &instance), ("percent", &pct_s), ("max", &max)],
                )
            }
        };
    }
    if let Some(queue) = &result.queue {
        if queue.oldest_waiting_ms < QUEUE_WAIT_WORTH_SAYING_MS
            && result.state != CapacityState::NearLimit
        {
            return translator.translate_text("No job has been waiting for a minute or more.");
        }
        let waited = format_capacity_duration(queue.oldest_waiting_ms, translator, for_person);
        return translator.translate_template(
            "The oldest job in the {{queue}} queue has waited {{waited}}.",
            &[("queue", &queue.queue), ("waited", &waited)],
        );
    }
    if let Some(pgbouncer) = &result.pgbouncer {
        return pgbouncer_measure(pgbouncer, translator, for_person);
    }
    if let Some(postgres) = &result.postgres {
        let pct_s = format_pct(postgres.percent, 1, lang, for_person);
        let in_use = format_number(postgres.in_use, lang);
        let max = format_number(postgres.max, lang);
        return translator.translate_template(
            "PostgreSQL has {{percent}} of its connections in use: {{inUse}} of {{max}}.",
            &[("percent", &pct_s), ("inUse", &in_use), ("max", &max)],
        );
    }
    if let Some(disk) = &result.postgres_disk {
        let pct_s = format_pct(disk.percent, 1, lang, for_person);
        let used = format_bytes(disk.used_bytes, lang, for_person);
        let total = format_bytes(disk.total_bytes, lang, for_person);
        return translator.translate_template(
            "PostgreSQL's volume is {{percent}} full: {{used}} of {{total}} used, by its databases and WAL.",
            &[("percent", &pct_s), ("used", &used), ("total", &total)],
        );
    }
    if let Some(disk) = &result.clickhouse_disk {
        let pct_s = format_pct(disk.percent, 1, lang, for_person);
        let used = format_bytes(disk.used_bytes, lang, for_person);
        let total = format_bytes(disk.total_bytes, lang, for_person);
        return translator.translate_template(
            "ClickHouse's disk {{disk}} on {{host}} is {{percent}} full: {{used}} of {{total}} used.",
            &[
                ("disk", &disk.disk_name),
                ("host", &disk.host),
                ("percent", &pct_s),
                ("used", &used),
                ("total", &total),
            ],
        );
    }
    if let Some(probe) = &result.probe {
        let name = if probe.probe_name.is_empty() {
            probe.probe_id.as_str()
        } else {
            probe.probe_name.as_str()
        };
        let late_window =
            format_capacity_duration(PROBE_MONITOR_LATE_AFTER_MS as f64, translator, for_person);
        let pct_s = format_pct(probe.percent, 1, lang, for_person);
        let late_monitors = format_number(probe.late, lang);
        let monitors = format_number(probe.monitors, lang);
        return translator.translate_template(
            "{{probe}} is more than {{late}} late on {{percent}} of its monitors: {{lateMonitors}} of {{monitors}}.",
            &[
                ("probe", name),
                ("late", &late_window),
                ("percent", &pct_s),
                ("lateMonitors", &late_monitors),
                ("monitors", &monitors),
            ],
        );
    }
    if result.connected_probes == Some(0) {
        return translator.translate_text("No global probe is connected.");
    }
    if result.check == CapacityCheck::ProbeBacklog && result.state == CapacityState::Healthy {
        return translator.translate_text("No global probe has a monitor to check yet.");
    }
    if result.check == CapacityCheck::ValkeyMemory && result.is_not_applicable {
        return translator.translate_text("This OneUptime runs without Valkey.");
    }
    if result.check == CapacityCheck::PostgresDisk && result.is_not_applicable {
        return translator
            .translate_text("This install does not tell the size of PostgreSQL's volume.");
    }
    translator.translate_text("This could not be measured just now.")
}

fn capacity_forecast_sentence(
    result: &CapacityResult,
    now: DateTime<Utc>,
    translator: &ServerTranslator,
    for_person: bool,
) -> Option<String> {
    let forecast: &CapacityForecast = result
        .clickhouse_disk
        .as_ref()
        .and_then(|disk| disk.forecast.as_ref())
        .or(result.forecast.as_ref())?;
    let is_disk = matches!(
        result.check,
        CapacityCheck::ClickhouseDisk | CapacityCheck::PostgresDisk
    );
    let total_bytes = result
        .clickhouse_disk
        .as_ref()
        .map(|d| d.total_bytes)
        .or_else(|| result.postgres_disk.as_ref().map(|d| d.total_bytes));
    let lang = translator.language();

    match forecast.growth {
        Growth::Full => Some(translator.translate_text(if is_disk {
            "It is full."
        } else {
            "It is at its limit."
        })),
        // What ClickHouse's partitions tell is telemetry's growth, not the disk's (#13066).
        Growth::NotGrowing if forecast.basis == Some(ForecastBasis::Partitions) => {
            if let (Some(Some(settles)), Some(total)) = (forecast.settles_at, total_bytes) {
                if settles > 0.0 && settles < total {
                    let settles_s = format_bytes(settles, lang, for_person);
                    let total_s = format_bytes(total, lang, for_person);
                    return Some(translator.translate_template(
                        "Telemetry stops growing at its retention. The disk then holds about {{settles}} of {{total}}, if nothing else on it grows.",
                        &[("settles", &settles_s), ("total", &total_s)],
                    ));
                }
            }
            Some(translator.translate_text("Telemetry on this disk is not growing."))
        }
        Growth::NotGrowing => Some(translator.translate_text("It is not growing.")),
        Growth::NotEnoughHistory => {
            Some(translator.translate_text(
                "There is not enough history yet to say when it reaches its limit.",
            ))
        }
        Growth::Days(days) => {
            let days_s = format_forecast_days(days, translator, for_person);
            let full_at = forecast
                .full_at
                .as_deref()
                .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
                .map(|dt| dt.with_timezone(&Utc))
                .unwrap_or_else(|| {
                    now + ChronoDuration::milliseconds((days * 86_400_000.0).round() as i64)
                });
            let date_s = write_date(full_at.naive_utc(), DateShape::DAY, lang);
            if is_disk {
                if let Some(per_day) = forecast.per_day.filter(|rate| *rate > 0.0) {
                    let rate_s = format_bytes(per_day, lang, for_person);
                    return Some(translator.translate_template(
                        "At {{rate}} a day, it fills in about {{days}}, around {{date}}.",
                        &[("rate", &rate_s), ("days", &days_s), ("date", &date_s)],
                    ));
                }
            }
            Some(translator.translate_template(
                "At its growth of the last two weeks, it reaches its limit in about {{days}}, around {{date}}.",
                &[("days", &days_s), ("date", &date_s)],
            ))
        }
    }
}

fn capacity_limits(
    result: &CapacityResult,
    translator: &ServerTranslator,
    for_person: bool,
) -> Vec<String> {
    let lang = translator.language();
    let pct = |value: f64| format_pct(value, 0, lang, for_person);

    match result.check {
        CapacityCheck::ValkeyMemory => {
            let near = pct(VALKEY_MEMORY_NEAR_LIMIT_PERCENT);
            let healthy = pct(VALKEY_MEMORY_HEALTHY_BELOW_PERCENT);
            let mut limits = vec![translator.translate_template(
                "Near the limit from {{nearLimit}}, healthy again below {{healthyBelow}}.",
                &[("nearLimit", &near), ("healthyBelow", &healthy)],
            )];
            let refuse = result.refuse_percent.unwrap_or(0.0);
            if refuse > 0.0 {
                let refuse_s = pct(refuse);
                limits.push(translator.translate_template(
                    "Bulk telemetry is refused from {{refusePercent}}.",
                    &[("refusePercent", &refuse_s)],
                ));
            }
            let crit_val = if refuse > 0.0 {
                VALKEY_MEMORY_FIX_PERCENT.min(refuse)
            } else {
                VALKEY_MEMORY_FIX_PERCENT
            };
            let crit_s = pct(crit_val);
            limits.push(translator.translate_template(
                "Critical from {{critical}}: master admins are emailed again, and sent an outage notification by push and SMS.",
                &[("critical", &crit_s)],
            ));
            limits
        }
        CapacityCheck::QueueBacklog => {
            let limit = result
                .queue
                .as_ref()
                .map(|q| queue_wait_limit(&q.queue))
                .unwrap_or_else(|| queue_wait_limit("Worker"));
            let near = format_capacity_duration(limit.near_limit_ms, translator, for_person);
            let healthy = format_capacity_duration(limit.healthy_below_ms, translator, for_person);
            let crit = format_capacity_duration(QUEUE_BACKLOG_CRITICAL_MS, translator, for_person);
            vec![
                translator.translate_template(
                    "Near the limit from {{nearLimit}}, healthy again below {{healthyBelow}}.",
                    &[("nearLimit", &near), ("healthyBelow", &healthy)],
                ),
                translator.translate_template(
                    "Critical once its oldest job has waited {{critical}}: master admins are emailed again.",
                    &[("critical", &crit)],
                ),
            ]
        }
        CapacityCheck::PostgresConnections => {
            if result.setting == CapacitySetting::PgBouncerPools {
                let near =
                    format_capacity_duration(PGBOUNCER_WAIT_NEAR_LIMIT_MS, translator, for_person);
                let crit =
                    format_capacity_duration(PGBOUNCER_WAIT_CRITICAL_MS, translator, for_person);
                return vec![
                    translator.translate_template(
                        "Near the limit once a client has waited {{nearLimit}} in PgBouncer, or clients wait at two reads a second apart; healthy again once none waits.",
                        &[("nearLimit", &near)],
                    ),
                    translator.translate_template(
                        "Critical once one has waited {{critical}}: master admins are emailed again.",
                        &[("critical", &crit)],
                    ),
                ];
            }
            let near = pct(POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT);
            let healthy = pct(POSTGRES_CONNECTIONS_HEALTHY_BELOW_PERCENT);
            let crit = pct(POSTGRES_CONNECTIONS_CRITICAL_PERCENT);
            vec![
                translator.translate_template(
                    "Near the limit from {{nearLimit}}, healthy again below {{healthyBelow}}.",
                    &[("nearLimit", &near), ("healthyBelow", &healthy)],
                ),
                translator.translate_template(
                    "Critical from {{critical}}: master admins are emailed again, and sent an outage notification by push and SMS.",
                    &[("critical", &crit)],
                ),
            ]
        }
        CapacityCheck::PostgresDisk => {
            let near = pct(POSTGRES_DISK_NEAR_LIMIT_PERCENT);
            let healthy = pct(POSTGRES_DISK_HEALTHY_BELOW_PERCENT);
            let crit = pct(POSTGRES_DISK_CRITICAL_PERCENT);
            vec![
                translator.translate_template(
                    "Near the limit from {{nearLimit}}, healthy again below {{healthyBelow}}.",
                    &[("nearLimit", &near), ("healthyBelow", &healthy)],
                ),
                translator.translate_template(
                    "Critical from {{critical}}: master admins are emailed again.",
                    &[("critical", &crit)],
                ),
            ]
        }
        CapacityCheck::ClickhouseDisk => {
            let near_val = result
                .near_limit_percent
                .unwrap_or(CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT);
            let near = pct(near_val);
            let healthy = pct(clickhouse_disk_healthy_below_percent(near_val));
            let crit = pct(clickhouse_disk_critical_percent(near_val));
            let near_days = format_forecast_days(
                CLICKHOUSE_DISK_FORECAST_NEAR_LIMIT_DAYS,
                translator,
                for_person,
            );
            let crit_days = format_forecast_days(
                CLICKHOUSE_DISK_FORECAST_CRITICAL_DAYS,
                translator,
                for_person,
            );
            vec![
                translator.translate_template(
                    "Near the limit from {{nearLimit}}, healthy again below {{healthyBelow}}.",
                    &[("nearLimit", &near), ("healthyBelow", &healthy)],
                ),
                translator.translate_template(
                    "Critical from {{critical}}: master admins are emailed again, and sent an outage notification by push and SMS.",
                    &[("critical", &crit)],
                ),
                translator.translate_template(
                    "Near the limit too once it is forecast to fill within {{nearDays}}; within {{criticalDays}}, master admins are emailed again.",
                    &[("nearDays", &near_days), ("criticalDays", &crit_days)],
                ),
            ]
        }
        CapacityCheck::ProbeBacklog => {
            let near = pct(PROBE_BACKLOG_NEAR_LIMIT_PERCENT);
            let minimum = format_number(PROBE_BACKLOG_NEAR_LIMIT_MIN_LATE_MONITORS, lang);
            let healthy = pct(PROBE_BACKLOG_HEALTHY_BELOW_PERCENT);
            vec![translator.translate_template(
                "Near the limit once a probe is late on {{nearLimit}} of its monitors and on at least {{minimum}}, healthy again below {{healthyBelow}}.",
                &[
                    ("nearLimit", &near),
                    ("minimum", &minimum),
                    ("healthyBelow", &healthy),
                ],
            )]
        }
    }
}

pub(super) fn workers_setting_template(
    install_kind: Option<InstallKind>,
    run_by: Option<QueueJobsRunBy>,
) -> (&'static str, &'static [(&'static str, &'static str)]) {
    match (run_by, install_kind) {
        (Some(QueueJobsRunBy::App), Some(InstallKind::DockerCompose)) => (
            "The app runs the background jobs: give it more memory and CPU, or start the worker profile of docker-compose.scale.yml to run them on workers of their own ({{composeFile}} and {{composeProfiles}} in config.env, with {{disableQueueWorkers}}).",
            &[
                ("composeFile", "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml"),
                ("composeProfiles", "COMPOSE_PROFILES=worker"),
                ("disableQueueWorkers", "DISABLE_QUEUE_WORKERS=true"),
            ],
        ),
        (Some(QueueJobsRunBy::Workers), Some(InstallKind::DockerCompose)) => (
            "Let more workers run: raise {{workerReplicas}} in config.env, or let each run more jobs at once with {{workerConcurrency}}, and give them the memory and CPU to match.",
            &[
                ("workerReplicas", "WORKER_REPLICAS"),
                ("workerConcurrency", "WORKER_CONCURRENCY"),
            ],
        ),
        (Some(QueueJobsRunBy::CriticalWorkers), Some(InstallKind::DockerCompose)) => (
            "Let more critical workers run: raise {{criticalWorkerReplicas}} in config.env, and give them the memory and CPU to match.",
            &[("criticalWorkerReplicas", "CRITICAL_WORKER_REPLICAS")],
        ),
        (Some(QueueJobsRunBy::App), Some(InstallKind::Kubernetes)) => (
            "The app pods run the background jobs while {{workerEnabled}} is false: raise {{appReplicaCount}} ({{appKedaMaxReplicas}} with KEDA), or turn the worker tier on.",
            &[
                ("workerEnabled", "worker.enabled"),
                ("appReplicaCount", "app.replicaCount"),
                ("appKedaMaxReplicas", "app.keda.maxReplicas"),
            ],
        ),
        (Some(QueueJobsRunBy::Workers), Some(InstallKind::Kubernetes)) => (
            "Let more workers run: raise {{kedaMaxReplicas}} with KEDA, or {{replicaCount}}.",
            &[
                ("kedaMaxReplicas", "worker.keda.maxReplicas"),
                ("replicaCount", "worker.replicaCount"),
            ],
        ),
        (Some(QueueJobsRunBy::CriticalWorkers), Some(InstallKind::Kubernetes)) => (
            "Let more critical workers run: raise {{kedaMaxReplicas}} with KEDA, or {{replicaCount}}.",
            &[
                ("kedaMaxReplicas", "criticalWorker.keda.maxReplicas"),
                ("replicaCount", "criticalWorker.replicaCount"),
            ],
        ),
        (Some(QueueJobsRunBy::App) | None, Some(InstallKind::DockerComposeQuickstart)) => (
            "The app works the queue itself: give the server more memory and CPU, and read the app's log for jobs that keep failing with docker compose -f compose.quickstart.yml logs app.",
            &[],
        ),
        (Some(QueueJobsRunBy::Workers), Some(InstallKind::DockerComposeQuickstart)) => (
            "In .env beside compose.quickstart.yml, set DISABLE_QUEUE_WORKERS=false and leave WORKER_QUEUES out, so the app works every queue itself: the quickstart runs no worker containers. Then run docker compose -f compose.quickstart.yml up -d.",
            &[],
        ),
        (Some(QueueJobsRunBy::CriticalWorkers), Some(InstallKind::DockerComposeQuickstart)) => (
            "WORKER_QUEUES in .env beside compose.quickstart.yml leaves the critical queues to critical workers of their own, which the quickstart does not run. Remove WORKER_QUEUES from .env so the app works them too, then run docker compose -f compose.quickstart.yml up -d.",
            &[],
        ),
        (Some(QueueJobsRunBy::App), _) => (
            "The app runs the background jobs: on Docker Compose, give it more memory and CPU or start the worker profile of docker-compose.scale.yml ({{composeFile}} and {{composeProfiles}} in config.env, with {{disableQueueWorkers}}); on Kubernetes, raise {{appReplicaCount}} ({{appKedaMaxReplicas}} with KEDA), or turn on the worker tier ({{workerEnabled}}).",
            &[
                ("composeFile", "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml"),
                ("composeProfiles", "COMPOSE_PROFILES=worker"),
                ("disableQueueWorkers", "DISABLE_QUEUE_WORKERS=true"),
                ("appReplicaCount", "app.replicaCount"),
                ("appKedaMaxReplicas", "app.keda.maxReplicas"),
                ("workerEnabled", "worker.enabled"),
            ],
        ),
        (Some(QueueJobsRunBy::Workers), _) => (
            "Let more workers run: on Docker Compose, raise {{workerReplicas}} or {{workerConcurrency}} in config.env; on Kubernetes, raise {{kedaMaxReplicas}} with KEDA, or {{replicaCount}}.",
            &[
                ("workerReplicas", "WORKER_REPLICAS"),
                ("workerConcurrency", "WORKER_CONCURRENCY"),
                ("kedaMaxReplicas", "worker.keda.maxReplicas"),
                ("replicaCount", "worker.replicaCount"),
            ],
        ),
        (Some(QueueJobsRunBy::CriticalWorkers), _) => (
            "Let more critical workers run: on Docker Compose, raise {{criticalWorkerReplicas}} in config.env; on Kubernetes, raise {{kedaMaxReplicas}} with KEDA, or {{replicaCount}}.",
            &[
                ("criticalWorkerReplicas", "CRITICAL_WORKER_REPLICAS"),
                ("kedaMaxReplicas", "criticalWorker.keda.maxReplicas"),
                ("replicaCount", "criticalWorker.replicaCount"),
            ],
        ),
        (None, Some(InstallKind::DockerCompose)) => (
            "Let more workers run: start the worker profile of docker-compose.scale.yml ({{composeFile}} and {{composeProfiles}} in config.env, with {{disableQueueWorkers}}) and raise {{workerReplicas}}, or let each run more jobs at once with {{workerConcurrency}}.",
            &[
                ("composeFile", "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml"),
                ("composeProfiles", "COMPOSE_PROFILES=worker"),
                ("disableQueueWorkers", "DISABLE_QUEUE_WORKERS=true"),
                ("workerReplicas", "WORKER_REPLICAS"),
                ("workerConcurrency", "WORKER_CONCURRENCY"),
            ],
        ),
        (None, Some(InstallKind::Kubernetes)) => (
            "Let more workers run: raise {{kedaMaxReplicas}} with KEDA, or {{replicaCount}}. While {{workerEnabled}} is false, the app pods run the jobs: raise {{appReplicaCount}}, or turn the worker tier on.",
            &[
                ("kedaMaxReplicas", "worker.keda.maxReplicas"),
                ("replicaCount", "worker.replicaCount"),
                ("workerEnabled", "worker.enabled"),
                ("appReplicaCount", "app.replicaCount"),
            ],
        ),
        (None, _) => (
            "Let more workers run: on Docker Compose, start the worker profile of docker-compose.scale.yml and raise {{workerReplicas}}; on Kubernetes, raise {{kedaMaxReplicas}} with KEDA, or {{replicaCount}}.",
            &[
                ("workerReplicas", "WORKER_REPLICAS"),
                ("kedaMaxReplicas", "worker.keda.maxReplicas"),
                ("replicaCount", "worker.replicaCount"),
            ],
        ),
    }
}

fn capacity_setting_sentence(
    setting: CapacitySetting,
    install_kind: Option<InstallKind>,
    queue_jobs_run_by: Option<QueueJobsRunBy>,
    translator: &ServerTranslator,
    for_person: bool,
) -> String {
    let lang = translator.language();
    if setting == CapacitySetting::ValkeyMemory {
        let share = format_pct(VALKEY_MAXMEMORY_SHARE_OF_LIMIT_PERCENT, 0, lang, for_person);
        let pshare = format_pct(
            VALKEY_MAXMEMORY_SHARE_WITH_PERSISTENCE_PERCENT,
            0,
            lang,
            for_person,
        );
        return match install_kind {
            Some(InstallKind::DockerCompose) => translator.translate_template(
                "Give Valkey more memory: raise {{compose}} in config.env, or {{scale}} when you run the scale overlay (docker-compose.scale.yml). On an external Valkey, raise its {{external}}.",
                &[
                    ("compose", "VALKEY_MAX_MEMORY"),
                    ("scale", "SCALE_VALKEY_MAX_MEMORY"),
                    ("external", "maxmemory"),
                ],
            ),
            Some(InstallKind::Kubernetes) => translator.translate_template(
                "Give Valkey more memory: raise {{memoryLimit}}, of which Valkey uses {{share}} ({{persistenceShare}} with persistence), or set {{maxmemory}}. On an external Valkey, raise its {{external}}.",
                &[
                    ("memoryLimit", "valkey.master.resources.limits.memory"),
                    ("share", &share),
                    ("persistenceShare", &pshare),
                    ("maxmemory", "valkey.maxmemory"),
                    ("external", "maxmemory"),
                ],
            ),
            Some(InstallKind::DockerComposeQuickstart) => translator.translate_template(
                "Give Valkey more memory: raise {{compose}} in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d. On an external Valkey, raise its {{external}}.",
                &[("compose", "VALKEY_MAX_MEMORY"), ("external", "maxmemory")],
            ),
            _ => translator.translate_template(
                "Give Valkey more memory: raise {{memoryLimit}}, of which Valkey uses {{share}} ({{persistenceShare}} with persistence), or set {{maxmemory}}. On Docker Compose, raise {{compose}}. On an external Valkey, raise its {{external}}.",
                &[
                    ("memoryLimit", "valkey.master.resources.limits.memory"),
                    ("share", &share),
                    ("persistenceShare", &pshare),
                    ("maxmemory", "valkey.maxmemory"),
                    ("compose", "VALKEY_MAX_MEMORY"),
                    ("external", "maxmemory"),
                ],
            ),
        };
    }

    let (template, slots): (&str, &[(&str, &str)]) = match (setting, install_kind) {
        (CapacitySetting::Workers, _) => workers_setting_template(install_kind, queue_jobs_run_by),
        (CapacitySetting::TelemetryWriters, Some(InstallKind::DockerCompose)) => (
            "The telemetry writers are turning inserts away: raise {{replicaCount}} in config.env.",
            &[("replicaCount", "TELEMETRY_WRITER_REPLICAS")],
        ),
        (CapacitySetting::TelemetryWriters, Some(InstallKind::Kubernetes)) => (
            "The telemetry writers are turning inserts away: raise {{replicaCount}}.",
            &[("replicaCount", "telemetryWriter.replicaCount")],
        ),
        (CapacitySetting::TelemetryWriters, Some(InstallKind::DockerComposeQuickstart)) => (
            "The telemetry writers are turning inserts away. The quickstart runs none of its own: these are the ones {{writerUrl}} in .env beside compose.quickstart.yml names. Give them more room where they run, or remove {{writerUrl}} so the app inserts telemetry itself, then run docker compose -f compose.quickstart.yml up -d.",
            &[("writerUrl", "TELEMETRY_WRITER_URL")],
        ),
        (CapacitySetting::TelemetryWriters, _) => (
            "The telemetry writers are turning inserts away: on Docker Compose, raise {{composeReplicaCount}} in config.env; on Kubernetes, raise {{replicaCount}} in the Helm values.",
            &[
                ("composeReplicaCount", "TELEMETRY_WRITER_REPLICAS"),
                ("replicaCount", "telemetryWriter.replicaCount"),
            ],
        ),
        (CapacitySetting::PgBouncer, Some(InstallKind::DockerCompose)) => (
            "Turn on PgBouncer: start the pgbouncer profile of docker-compose.scale.yml ({{composeFile}} and {{composeProfiles}} in config.env), with {{databaseHost}} and {{databasePort}}. Or raise PostgreSQL's {{maxConnections}}.",
            &[
                ("composeFile", "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml"),
                ("composeProfiles", "COMPOSE_PROFILES=pgbouncer"),
                ("databaseHost", "DATABASE_HOST=pgbouncer"),
                ("databasePort", "DATABASE_PORT=6432"),
                ("maxConnections", "POSTGRES_MAX_CONNECTIONS"),
            ],
        ),
        (CapacitySetting::PgBouncer, Some(InstallKind::Kubernetes)) => (
            "Turn on PgBouncer ({{pgbouncer}}), lower {{maxOpenConnections}}, or raise PostgreSQL's {{maxConnections}}.",
            &[
                ("pgbouncer", "pgbouncer.enabled: true"),
                ("maxOpenConnections", "deployment.databaseMaxOpenConnections"),
                ("maxConnections", "max_connections"),
            ],
        ),
        (CapacitySetting::PgBouncer, Some(InstallKind::DockerComposeQuickstart)) => (
            "Raise PostgreSQL's {{maxConnections}} in .env beside compose.quickstart.yml, or lower the connections the app opens with {{maxOpenConnections}}, then run docker compose -f compose.quickstart.yml up -d.",
            &[
                ("maxConnections", "POSTGRES_MAX_CONNECTIONS"),
                ("maxOpenConnections", "DATABASE_MAX_OPEN_CONNECTIONS"),
            ],
        ),
        (CapacitySetting::PgBouncer, _) => (
            "Turn on PgBouncer or raise PostgreSQL's connection limit: on Docker Compose, start the pgbouncer profile of docker-compose.scale.yml or raise {{composeMaxConnections}} in config.env; on Kubernetes, set {{pgbouncer}}, lower {{maxOpenConnections}}, or raise PostgreSQL's {{maxConnections}}.",
            &[
                ("composeMaxConnections", "POSTGRES_MAX_CONNECTIONS"),
                ("pgbouncer", "pgbouncer.enabled: true"),
                ("maxOpenConnections", "deployment.databaseMaxOpenConnections"),
                ("maxConnections", "max_connections"),
            ],
        ),
        (CapacitySetting::PgBouncerPools, Some(InstallKind::DockerCompose)) => (
            "Give PgBouncer's pool more connections: raise {{poolSize}} and {{maxDbConnections}} in config.env together with {{maxConnections}}. Or give PostgreSQL more CPU, so each statement holds its connection for less time.",
            &[
                ("poolSize", "PGBOUNCER_DEFAULT_POOL_SIZE"),
                ("maxDbConnections", "PGBOUNCER_MAX_DB_CONNECTIONS"),
                ("maxConnections", "POSTGRES_MAX_CONNECTIONS"),
            ],
        ),
        (CapacitySetting::PgBouncerPools, Some(InstallKind::Kubernetes)) => (
            "Give PgBouncer's pool more connections: raise {{poolSize}} and {{maxDbConnections}} together with PostgreSQL's {{maxConnections}}, and run {{upgrade}}. Or give PostgreSQL more CPU, so each statement holds its connection for less time.",
            &[
                ("poolSize", "pgbouncer.defaultPoolSize"),
                ("maxDbConnections", "pgbouncer.maxDbConnections"),
                ("maxConnections", "max_connections"),
                ("upgrade", "helm upgrade"),
            ],
        ),
        (CapacitySetting::PgBouncerPools, Some(InstallKind::DockerComposeQuickstart)) => (
            "Give PgBouncer's pool more connections: raise its {{poolSize}} and {{maxDbConnections}} where it runs, together with PostgreSQL's {{maxConnections}} in .env beside compose.quickstart.yml, then run docker compose -f compose.quickstart.yml up -d. Or give PostgreSQL more CPU, so each statement holds its connection for less time.",
            &[
                ("poolSize", "default_pool_size"),
                ("maxDbConnections", "max_db_connections"),
                ("maxConnections", "POSTGRES_MAX_CONNECTIONS"),
            ],
        ),
        (CapacitySetting::PgBouncerPools, _) => (
            "Give PgBouncer's pool more connections: raise {{poolSize}} and {{maxDbConnections}} together with PostgreSQL's {{maxConnections}} ({{composePoolSize}}, {{composeMaxDbConnections}} and {{composeMaxConnections}} in config.env on Docker Compose). Or give PostgreSQL more CPU, so each statement holds its connection for less time.",
            &[
                ("poolSize", "pgbouncer.defaultPoolSize"),
                ("maxDbConnections", "pgbouncer.maxDbConnections"),
                ("maxConnections", "max_connections"),
                ("composePoolSize", "PGBOUNCER_DEFAULT_POOL_SIZE"),
                ("composeMaxDbConnections", "PGBOUNCER_MAX_DB_CONNECTIONS"),
                ("composeMaxConnections", "POSTGRES_MAX_CONNECTIONS"),
            ],
        ),
        (CapacitySetting::PostgresDiskChart, Some(InstallKind::DockerCompose))
        | (CapacitySetting::PostgresDiskCnpg, Some(InstallKind::DockerCompose))
        | (CapacitySetting::PostgresDiskExternal, Some(InstallKind::DockerCompose)) => (
            "Give PostgreSQL more disk: grow the disk it keeps its data on, then set {{size}} in config.env to its new size.",
            &[("size", "POSTGRES_VOLUME_SIZE_BYTES")],
        ),
        (CapacitySetting::PostgresDiskChart, Some(InstallKind::DockerComposeQuickstart))
        | (CapacitySetting::PostgresDiskCnpg, Some(InstallKind::DockerComposeQuickstart))
        | (CapacitySetting::PostgresDiskExternal, Some(InstallKind::DockerComposeQuickstart)) => (
            "Give PostgreSQL more disk: grow the disk it keeps its data on, then set {{size}} in .env beside compose.quickstart.yml to its new size, then run docker compose -f compose.quickstart.yml up -d.",
            &[("size", "POSTGRES_VOLUME_SIZE_BYTES")],
        ),
        (CapacitySetting::PostgresDiskChart, _) => (
            "Give PostgreSQL more disk: raise {{size}} in the Helm values and run {{upgrade}}. Its volume grows in place when its StorageClass allows volume expansion.",
            &[
                ("size", "postgresql.primary.persistence.size"),
                ("upgrade", "helm upgrade"),
            ],
        ),
        (CapacitySetting::PostgresDiskCnpg, _) => (
            "Give PostgreSQL more disk: raise {{size}} in the Helm values and run {{upgrade}}. CloudNativePG grows its volumes in place when their StorageClass allows volume expansion.",
            &[
                ("size", "postgresOperator.cnpg.persistence.size"),
                ("upgrade", "helm upgrade"),
            ],
        ),
        (CapacitySetting::PostgresDiskExternal, Some(InstallKind::Kubernetes)) => (
            "Give PostgreSQL more disk: grow the disk it keeps its data on, then set {{size}} in the Helm values to its new size and run {{upgrade}}.",
            &[
                ("size", "externalPostgres.volumeSize"),
                ("upgrade", "helm upgrade"),
            ],
        ),
        (CapacitySetting::PostgresDiskExternal, _) => (
            "Give PostgreSQL more disk: grow the disk it keeps its data on, then set its new size: {{helmSize}} in the Helm values, or {{composeSize}} in config.env on Docker Compose.",
            &[
                ("helmSize", "externalPostgres.volumeSize"),
                ("composeSize", "POSTGRES_VOLUME_SIZE_BYTES"),
            ],
        ),
        (
            CapacitySetting::ClickhouseDisk
            | CapacitySetting::ClickhouseDiskKubernetes
            | CapacitySetting::ClickhouseDiskDockerCompose,
            Some(InstallKind::DockerCompose | InstallKind::DockerComposeQuickstart),
        )
        | (CapacitySetting::ClickhouseDiskDockerCompose, None | Some(InstallKind::Unknown)) => (
            "Give ClickHouse more disk: grow the disk of the server Docker Compose runs on, which holds the {{volume}} volume. Or keep less telemetry: lower its retention, or turn on automatic pruning under ClickHouse capacity policy on the ClickHouse page.",
            &[("volume", "clickhouse")],
        ),
        (
            CapacitySetting::ClickhouseDisk
            | CapacitySetting::ClickhouseDiskKubernetes
            | CapacitySetting::ClickhouseDiskDockerCompose,
            Some(InstallKind::Kubernetes),
        )
        | (CapacitySetting::ClickhouseDiskKubernetes, None | Some(InstallKind::Unknown)) => (
            "Give ClickHouse more disk: raise {{size}} in the Helm values ({{altinitySize}} with the Altinity operator) and run {{upgrade}}. Or keep less telemetry: lower its retention, or turn on automatic pruning under ClickHouse capacity policy on the ClickHouse page.",
            &[
                ("size", "clickhouse.persistence.size"),
                ("altinitySize", "clickhouseOperator.altinity.persistence.size"),
                ("upgrade", "helm upgrade"),
            ],
        ),
        (CapacitySetting::ClickhouseDisk, _) => (
            "Give ClickHouse more disk: on Kubernetes, raise {{size}} in the Helm values and run {{upgrade}}; on Docker Compose, grow the server's disk. Or keep less telemetry: lower its retention, or turn on automatic pruning under ClickHouse capacity policy on the ClickHouse page.",
            &[
                ("size", "clickhouse.persistence.size"),
                ("upgrade", "helm upgrade"),
            ],
        ),
        (CapacitySetting::ProbeCapacity, Some(InstallKind::DockerCompose)) => (
            "Let the probe check more monitors at once, and give it the CPU and memory to match: raise {{compose1}} in config.env if {{name1}} is the probe's name, or {{compose2}} if {{name2}} is.",
            &[
                ("compose1", "GLOBAL_PROBE_1_MONITORING_WORKERS"),
                ("name1", "GLOBAL_PROBE_1_NAME"),
                ("compose2", "GLOBAL_PROBE_2_MONITORING_WORKERS"),
                ("name2", "GLOBAL_PROBE_2_NAME"),
            ],
        ),
        (CapacitySetting::ProbeCapacity, Some(InstallKind::Kubernetes)) => (
            "Run more replicas of the probe, or let it check more monitors at once: raise its {{replicaCount}}, {{monitoringWorkers}} or {{monitorFetchLimit}} in the Helm values.",
            &[
                ("replicaCount", "replicaCount"),
                ("monitoringWorkers", "monitoringWorkers"),
                ("monitorFetchLimit", "monitorFetchLimit"),
            ],
        ),
        (CapacitySetting::ProbeCapacity, Some(InstallKind::DockerComposeQuickstart)) => (
            "Let the probe check more monitors at once, and give it the CPU and memory to match: raise {{compose1}} in .env beside compose.quickstart.yml if {{name1}} is the probe's name, then run docker compose -f compose.quickstart.yml up -d.",
            &[
                ("compose1", "GLOBAL_PROBE_1_MONITORING_WORKERS"),
                ("name1", "GLOBAL_PROBE_1_NAME"),
            ],
        ),
        (CapacitySetting::ProbeCapacity, _) => (
            "Run more replicas of the probe, or let it check more monitors at once: raise its {{replicaCount}}, {{monitoringWorkers}} or {{monitorFetchLimit}} in the Helm values. On Docker Compose, raise {{compose1}} if {{name1}} is the probe's name, or {{compose2}} if {{name2}} is.",
            &[
                ("replicaCount", "replicaCount"),
                ("monitoringWorkers", "monitoringWorkers"),
                ("monitorFetchLimit", "monitorFetchLimit"),
                ("compose1", "GLOBAL_PROBE_1_MONITORING_WORKERS"),
                ("name1", "GLOBAL_PROBE_1_NAME"),
                ("compose2", "GLOBAL_PROBE_2_MONITORING_WORKERS"),
                ("name2", "GLOBAL_PROBE_2_NAME"),
            ],
        ),
        (CapacitySetting::ValkeyMemory, _) => ("", &[]),
    };
    translator.translate_template(template, slots)
}

/// Renders all human-facing words for `result` in `language` (`InstanceCapacityUtil.getWords`).
pub fn render_capacity_words(
    result: &CapacityResult,
    now: DateTime<Utc>,
    language: &str,
    for_person: bool,
) -> CapacityWords {
    let translator = if for_person {
        ServerTranslator::for_reader(Some(language))
    } else {
        ServerTranslator::plain(Some(language))
    };
    CapacityWords {
        title: translator.translate_text(capacity_title_key(result.check)),
        measure: capacity_measure(result, &translator, for_person),
        limits: capacity_limits(result, &translator, for_person),
        setting: capacity_setting_sentence(
            result.setting,
            result.install_kind,
            result.queue_jobs_run_by,
            &translator,
            for_person,
        ),
        forecast: capacity_forecast_sentence(result, now, &translator, for_person),
    }
}

/// Renders the warning email subject and Handlebars variables in `language`
/// (`getCapacityEmailWords` + `sendInstanceHealthNotificationToMasterAdmins`).
pub fn render_capacity_warning_email(
    result: &CapacityResult,
    host: &str,
    base_url: &str,
    now: DateTime<Utc>,
    language: &str,
) -> CapacityWarningEmail {
    let translator = ServerTranslator::for_reader(Some(language));
    let words = render_capacity_words(result, now, language, true);
    let subject = capacity_subject(result, host, &translator, true);
    let critical = is_critical(result);
    let badge_text = translator.translate_text(if critical {
        "Capacity Critical"
    } else {
        "Capacity Warning"
    });
    let health_link = if base_url.is_empty() {
        String::new()
    } else {
        format!("{base_url}/admin/health/capacity")
    };
    let button_text = translator.translate_text("View Capacity");

    let mut details: Vec<(String, String)> = vec![
        (
            translator.translate_text("What is running out:"),
            words.title,
        ),
        (translator.translate_text("How close it is:"), words.measure),
    ];
    if let Some(forecast) = words.forecast {
        details.push((translator.translate_text("When it runs out:"), forecast));
    }
    if !words.limits.is_empty() {
        details.push((
            translator.translate_text("Its limit:"),
            words.limits.join(" "),
        ));
    }
    details.push((
        translator.translate_text("The setting to change:"),
        words.setting.clone(),
    ));

    let mut vars = Map::new();
    vars.insert("subject".to_string(), json!(subject));
    vars.insert(
        "badgeType".to_string(),
        json!(if critical { "critical" } else { "warning" }),
    );
    vars.insert("badgeText".to_string(), json!(badge_text));
    vars.insert("oneuptimeHost".to_string(), json!(host));
    vars.insert("homeURL".to_string(), json!(base_url));
    vars.insert("healthPageLink".to_string(), json!(health_link));
    vars.insert("healthPageButtonText".to_string(), json!(button_text));
    vars.insert("remediation".to_string(), json!(words.setting));
    for (idx, (title, text)) in details.into_iter().take(6).enumerate() {
        let n = idx + 1;
        vars.insert(format!("detail{n}Title"), json!(title));
        vars.insert(format!("detail{n}Text"), json!(text));
    }

    CapacityWarningEmail { subject, vars }
}

/// Renders the resolved recovery email subject and HTML body in `language`
/// (`getResolvedEmail` + `getResolvedEmailHtml`).
pub fn render_capacity_resolved_email(
    result: &CapacityResult,
    host: &str,
    base_url: &str,
    lasted_ms: Option<f64>,
    now: DateTime<Utc>,
    language: &str,
) -> CapacityResolvedEmail {
    let translator = ServerTranslator::for_reader(Some(language));
    let words = render_capacity_words(result, now, language, true);
    let subject_key = if result.is_not_applicable {
        "{{title}} capacity notification no longer applies"
    } else {
        "Healthy again: {{title}}"
    };
    let msg_key = if result.is_not_applicable {
        "The {{title}} capacity notification was resolved: {{measure}}"
    } else {
        "{{title}}: healthy again. {{measure}}"
    };
    let raw_subject = translator.translate_template(subject_key, &[("title", &words.title)]);
    let subject = with_host(raw_subject, host, &translator);
    let base_msg = translator.translate_template(
        msg_key,
        &[("title", &words.title), ("measure", &words.measure)],
    );
    let lasted = match lasted_ms.filter(|ms| ms.is_finite() && *ms >= 0.0) {
        Some(ms) => {
            let dur = format_capacity_duration(ms, &translator, true);
            format!(
                " {}",
                translator.translate_template("It lasted {{duration}}.", &[("duration", &dur)])
            )
        }
        None => String::new(),
    };
    let escaped = safe_html_escape(&format!("{base_msg}{lasted}"));
    let html = if base_url.is_empty() {
        escaped
    } else {
        let link = safe_html_escape(&format!("{base_url}/admin/health/capacity"));
        format!("{escaped} <br/> <br/> <a href=\"{link}\">{link}</a>")
    };
    CapacityResolvedEmail { subject, html }
}

/// Builds the `InstanceHealthLog` `messageTemplate` + `messageValues` payload
/// for a capacity breach (`toInstanceHealthCheckResult` + `getWordsAboutBreach`).
pub fn breach_log_words(
    result: &CapacityResult,
    outer_template: &'static str,
    extra_values: Option<Map<String, Value>>,
) -> (String, Value) {
    let result_json = serde_json::to_value(result).unwrap_or_else(|_| json!({}));
    let has_forecast = result
        .clickhouse_disk
        .as_ref()
        .and_then(|d| d.forecast.as_ref())
        .or(result.forecast.as_ref())
        .is_some();
    let title = capacity_title_key(result.check);
    let inner = if has_forecast {
        json!({
            "template": log_templates::NEAR_LIMIT_WITH_FORECAST,
            "values": {
                "title": { "translatableTerm": title, "inSentence": false },
                "measure": { "capacityCheck": result_json, "part": "measure" },
                "forecast": { "capacityCheck": result_json, "part": "forecast" },
            }
        })
    } else {
        json!({
            "template": log_templates::NEAR_LIMIT,
            "values": {
                "title": { "translatableTerm": title, "inSentence": false },
                "measure": { "capacityCheck": result_json, "part": "measure" },
            }
        })
    };
    let mut values = extra_values.unwrap_or_default();
    values.insert("breach".to_string(), inner);
    (outer_template.to_string(), Value::Object(values))
}

/// Builds the `InstanceHealthLog` `messageTemplate` + `messageValues` payload
/// for a resolved capacity row (`resolvedWords`).
pub fn resolved_log_words(result: &CapacityResult) -> (String, Value) {
    let result_json = serde_json::to_value(result).unwrap_or_else(|_| json!({}));
    let title = capacity_title_key(result.check);
    let template = if result.is_not_applicable {
        log_templates::NO_LONGER_APPLIES
    } else {
        log_templates::HEALTHY_AGAIN
    };
    let values = json!({
        "title": { "translatableTerm": title, "inSentence": false },
        "measure": { "capacityCheck": result_json, "part": "measure" },
    });
    (template.to_string(), values)
}
