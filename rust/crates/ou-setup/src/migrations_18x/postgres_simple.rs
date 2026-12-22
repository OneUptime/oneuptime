//! Rust ports of 8 PostgreSQL data migrations introduced in OneUptime
//! `18.0.0`..`18.7.0`:
//!
//! - `RecordWhatPausedMonitorsOnStatusTimelines`
//! - `ScrubRulesOfPostalCodesAndCoordinatesUseTheirPatternType`
//! - `RecordPoliciesMonitorsWereLetGoFrom`
//! - `ClearServiceOnProviderLlmCostBudgets`
//! - `SwitchNextOnCallTo24HourShiftReminder`
//! - `AddIconsToNetworkDeviceRoles`
//! - `BackfillInventoryCoarseLastSeenAt`
//! - `AddCustomCertificateExpiresAt`

use crate::error_text;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;
use x509_parser::pem::Pem;

const PAUSED_PAGE_SIZE: i64 = 500;
const INVENTORY_PAGE_SIZE: i64 = 1000;
const INVENTORY_PAGE_ATTEMPTS: usize = 3;
const METRIC_SCRUB_PAGE_SIZE: i64 = 500;
const DEVICE_ROLE_PAGE_SIZE: i64 = 1000;
const CERT_DOMAIN_PAGE_SIZE: i64 = 1000;

const ENTITY_SOURCE_DISCOVERED: &str = "discovered";
const LLM_SPEND_SOURCE_PROVIDERS: &str = "providers";
const DEFAULT_MINUTES_BEFORE_SHIFT: i32 = 24 * 60;

const EVENT_NEXT_ON_CALL: &str = "When user is next on-call roster";
const EVENT_BEFORE_SHIFT: &str = "Before user's on-call shift starts";
const EVENT_SHIFT_REASSIGNED: &str = "User's upcoming on-call shift is reassigned";

const RECORD_WHAT_PAUSED_SQL: &str = r#"UPDATE "MonitorStatusTimeline" AS "timeline"
SET "pausedBy" = CASE
    WHEN "timeline"."rootCause" LIKE 'Monitoring is paused by scheduled maintenance (%' THEN 'ScheduledMaintenance'
    WHEN "timeline"."rootCause" LIKE 'Monitoring is paused by %, declared by hand, and by scheduled maintenance (%' THEN 'IncidentAndScheduledMaintenance'
    ELSE 'Incident'
END
WHERE "timeline"."monitorId" = ANY($1::uuid[])
  AND "timeline"."isMonitoringOff" = true
  AND "timeline"."pausedBy" IS NULL
  AND "timeline"."rootCause" LIKE 'Monitoring is paused by %'"#;

const RECORD_POLICY_MONITORS_LET_GO_EARLIER_SQL: &str = r#"UPDATE "Monitor" AS "monitor"
SET "releasedFromNetworkAlertPolicyId" = "policy"."_id"
FROM "NetworkAlertPolicy" AS "policy"
WHERE "monitor"."networkAlertPolicyId" IS NULL
  AND "monitor"."releasedFromNetworkAlertPolicyId" IS NULL
  AND "monitor"."autoProvisionedNetworkDeviceId" IS NOT NULL
  AND "monitor"."createdFromMonitorTemplateId" IS NOT NULL
  AND "monitor"."monitorTemplateId" IS DISTINCT FROM "monitor"."createdFromMonitorTemplateId"
  AND "monitor"."deletedAt" IS NULL
  AND "policy"."projectId" = "monitor"."projectId"
  AND "policy"."monitorTemplateId" = "monitor"."createdFromMonitorTemplateId"
  AND "policy"."deletedAt" IS NULL"#;

/// Exact frozen regexes Scrub It wrote for postal codes and coordinates before
/// built-in pattern types existed (`#11502`).
const FROZEN_POSTAL_AND_COORD_PATTERNS: &[(&str, &str)] = &[
    (
        r"(?:(?<![A-Za-z0-9])[A-Z]{1,2}[0-9][A-Z0-9]?[ ][0-9][A-BD-HJLNP-UW-Z]{2}(?![A-Za-z0-9]))|(?:(?<![A-Za-z0-9])[ABCEGHJ-NPRSTVXY][0-9][ABCEGHJ-NPRSTV-Z][ ]?[0-9][ABCEGHJ-NPRSTV-Z][0-9](?![A-Za-z0-9]))",
        "postalCode",
    ),
    (
        r"(?<![0-9.-])-?[0-9]{1,2}\.[0-9]{4,10}[ ]?,[ ]?-?[0-9]{1,3}\.[0-9]{4,10}(?![0-9])",
        "coordinates",
    ),
];

/// Network device role icon keywords in picker order
/// (`NetworkDeviceRoleIcon.ts`).
const ROLE_ICON_KEYWORDS: &[(&str, &[&str])] = &[
    ("router", &["router", "gateway", "sd wan", "bgp"]),
    ("switch", &["switch", "hub"]),
    (
        "firewall",
        &[
            "firewall",
            "utm",
            "ngfw",
            "waf",
            "vpn",
            "security appliance",
        ],
    ),
    (
        "wireless-access-point",
        &[
            "access point",
            "ap",
            "wap",
            "wireless",
            "wifi",
            "wi fi",
            "wlan",
        ],
    ),
    (
        "load-balancer",
        &["load balancer", "balancer", "loadbalancer", "lb", "adc"],
    ),
    ("modem", &["modem", "dsl", "ont", "onu"]),
    (
        "cellular",
        &["cellular", "lte", "3g", "4g", "5g", "antenna", "radio"],
    ),
    ("internet", &["internet", "isp", "wan", "uplink"]),
    ("cloud", &["cloud", "vpc", "saas"]),
    (
        "server",
        &["server", "hypervisor", "esxi", "blade", "compute"],
    ),
    (
        "virtual-machine",
        &[
            "virtual machine",
            "vm",
            "virtual",
            "container",
            "docker",
            "kubernetes",
            "k8s",
        ],
    ),
    (
        "storage",
        &["storage", "nas", "san", "database", "db", "disk", "backup"],
    ),
    (
        "desktop",
        &["desktop", "pc", "workstation", "computer", "thin client"],
    ),
    ("laptop", &["laptop", "notebook", "macbook"]),
    (
        "mobile-phone",
        &[
            "mobile phone",
            "mobile",
            "smartphone",
            "cell phone",
            "iphone",
            "android",
            "handheld",
        ],
    ),
    ("tablet", &["tablet", "ipad"]),
    (
        "ip-phone",
        &[
            "phone",
            "ip phone",
            "voip",
            "handset",
            "telephone",
            "deskphone",
        ],
    ),
    (
        "printer",
        &["printer", "mfp", "copier", "plotter", "multifunction"],
    ),
    (
        "camera",
        &["camera", "cctv", "nvr", "dvr", "webcam", "surveillance"],
    ),
    (
        "display",
        &[
            "display",
            "screen",
            "tv",
            "television",
            "signage",
            "projector",
            "video wall",
        ],
    ),
    (
        "speaker",
        &["speaker", "audio", "intercom", "paging", "pa system"],
    ),
    ("barcode-scanner", &["scanner", "barcode", "rfid"]),
    (
        "pos-terminal",
        &[
            "pos",
            "epos",
            "point of sale",
            "pos terminal",
            "till",
            "cash register",
            "card terminal",
            "payment terminal",
        ],
    ),
    (
        "kiosk",
        &["kiosk", "atm", "self service", "vending", "check in"],
    ),
    (
        "ups",
        &[
            "ups",
            "battery",
            "battery backup",
            "uninterruptible",
            "inverter",
        ],
    ),
    (
        "power",
        &["power", "pdu", "generator", "psu", "power strip"],
    ),
    (
        "sensor",
        &[
            "sensor",
            "temperature",
            "humidity",
            "environmental",
            "thermostat",
            "hvac",
        ],
    ),
    (
        "iot-device",
        &["iot", "plc", "scada", "embedded", "industrial"],
    ),
    (
        "door-access",
        &[
            "door",
            "access control",
            "badge reader",
            "card reader",
            "turnstile",
            "lock",
        ],
    ),
];

/// Built-in `NetworkDeviceRole.key` fallback icons (`DefaultNetworkDeviceRole.ts`).
/// `"host"` intentionally maps to `None`.
const BUILTIN_ROLE_KEY_ICONS: &[(&str, &str)] = &[
    ("router", "router"),
    ("switch", "switch"),
    ("firewall", "firewall"),
    ("wirelessaccesspoint", "wireless-access-point"),
    ("loadbalancer", "load-balancer"),
    ("server", "server"),
    ("storage", "storage"),
    ("printer", "printer"),
    ("camera", "camera"),
    ("phone", "ip-phone"),
];

/// `RecordWhatPausedMonitorsOnStatusTimelines` (`#11433`).
pub(crate) async fn record_what_paused_monitors_on_status_timelines(
    pool: &PgPool,
) -> Result<(), String> {
    let mut last_id: Option<Uuid> = None;
    let mut read: usize = 0;
    let mut recorded: u64 = 0;
    let mut failed: usize = 0;

    loop {
        let ids: Vec<Uuid> = match last_id {
            Some(cursor) => sqlx::query_scalar(
                r#"SELECT "_id" FROM "Monitor" WHERE "_id" > $2 ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(PAUSED_PAGE_SIZE)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => {
                sqlx::query_scalar(r#"SELECT "_id" FROM "Monitor" ORDER BY "_id" ASC LIMIT $1"#)
                    .bind(PAUSED_PAGE_SIZE)
                    .fetch_all(pool)
                    .await
                    .map_err(error_text)?
            }
        };

        if ids.is_empty() {
            break;
        }
        read += ids.len();

        match sqlx::query(RECORD_WHAT_PAUSED_SQL)
            .bind(&ids)
            .execute(pool)
            .await
        {
            Ok(done) => recorded += done.rows_affected(),
            Err(err) => {
                failed += ids.len();
                let after = last_id
                    .map(|id| id.to_string())
                    .unwrap_or_else(|| "the first".to_string());
                tracing::error!(
                    "RecordWhatPausedMonitorsOnStatusTimelines: what paused the monitors after {after} was not recorded; their paused time keeps reading as monitoring off: {err}"
                );
            }
        }

        if (ids.len() as i64) < PAUSED_PAGE_SIZE {
            break;
        }
        last_id = ids.last().copied();
    }

    tracing::info!(
        "RecordWhatPausedMonitorsOnStatusTimelines: recorded what paused {recorded} status event(s) of {read} monitor(s); {failed} monitor(s) could not be read."
    );
    Ok(())
}

/// `ClearServiceOnProviderLlmCostBudgets` (`#6557`).
pub(crate) async fn clear_service_on_provider_llm_cost_budgets(
    pool: &PgPool,
) -> Result<(), String> {
    let done = sqlx::query(
        r#"UPDATE "LlmCostBudget" SET "serviceId" = NULL WHERE "spendSource" = $1 AND "serviceId" IS NOT NULL"#,
    )
    .bind(LLM_SPEND_SOURCE_PROVIDERS)
    .execute(pool)
    .await
    .map_err(error_text)?;

    tracing::info!(
        "ClearServiceOnProviderLlmCostBudgets: cleared serviceId on {} provider-account LLM cost budget(s).",
        done.rows_affected()
    );
    Ok(())
}

/// `RecordPoliciesMonitorsWereLetGoFrom` (`#11541`).
pub(crate) async fn record_policies_monitors_were_let_go_from(pool: &PgPool) -> Result<(), String> {
    let done = sqlx::query(RECORD_POLICY_MONITORS_LET_GO_EARLIER_SQL)
        .execute(pool)
        .await
        .map_err(error_text)?;

    tracing::info!(
        "RecordPoliciesMonitorsWereLetGoFrom: {} monitors a person moved off an alert policy have the policy they were let go from recorded.",
        done.rows_affected()
    );
    Ok(())
}

/// `BackfillInventoryCoarseLastSeenAt` (`#12217`).
pub(crate) async fn backfill_inventory_coarse_last_seen_at(pool: &PgPool) -> Result<(), String> {
    for (table, label) in [
        ("InventoryItem", "items"),
        ("InventoryItemRelationship", "relationships"),
    ] {
        backfill_coarse_last_seen_table(pool, table, label).await?;
    }
    Ok(())
}

async fn backfill_coarse_last_seen_table(
    pool: &PgPool,
    table: &str,
    label: &str,
) -> Result<(), String> {
    let mut after_id: Option<Uuid> = None;
    let mut total_written: i64 = 0;
    let mut pages: usize = 0;

    loop {
        let mut attempt = 0usize;
        let (read, written, last_id) = loop {
            attempt += 1;
            match backfill_coarse_last_seen_page(pool, table, after_id).await {
                Ok(page) => break page,
                Err(err) if attempt < INVENTORY_PAGE_ATTEMPTS => {
                    let after = after_id
                        .map(|id| id.to_string())
                        .unwrap_or_else(|| "the first id".to_string());
                    tracing::warn!(
                        "BackfillInventoryCoarseLastSeenAt: a page of {label} after {after} failed (attempt {attempt} of {INVENTORY_PAGE_ATTEMPTS}); trying it again: {err}"
                    );
                }
                Err(err) => return Err(err),
            }
        };

        total_written += i64::from(written);
        pages += 1;

        if i64::from(read) < INVENTORY_PAGE_SIZE || last_id.is_none() {
            break;
        }
        after_id = last_id;
    }

    tracing::info!(
        "BackfillInventoryCoarseLastSeenAt: coarseLastSeenAt written for {total_written} discovered {label}, in {pages} pages."
    );
    Ok(())
}

async fn backfill_coarse_last_seen_page(
    pool: &PgPool,
    table: &str,
    after_id: Option<Uuid>,
) -> Result<(i32, i32, Option<Uuid>), String> {
    let cursor_clause = if after_id.is_some() {
        "\n    AND \"_id\" > $3"
    } else {
        ""
    };
    let sql = format!(
        r#"WITH "page" AS (
  SELECT "_id"
  FROM "{table}"
  WHERE "source" = $2
    AND "coarseLastSeenAt" IS NULL
    AND "lastSeenAt" IS NOT NULL{cursor_clause}
  ORDER BY "_id" ASC
  LIMIT $1
),
"written" AS (
  UPDATE "{table}" AS r
  SET "coarseLastSeenAt" = r."lastSeenAt"
  FROM "page" AS p
  WHERE r."_id" = p."_id"
    AND r."coarseLastSeenAt" IS NULL
  RETURNING r."_id"
)
SELECT
  (SELECT COUNT(*) FROM "page")::int AS "read",
  (SELECT COUNT(*) FROM "written")::int AS "written",
  (SELECT p."_id" FROM "page" AS p ORDER BY p."_id" DESC LIMIT 1) AS "lastId""#
    );

    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(INVENTORY_PAGE_SIZE)
        .bind(ENTITY_SOURCE_DISCOVERED);
    if let Some(cursor) = after_id {
        q = q.bind(cursor);
    }
    let row = q.fetch_one(pool).await.map_err(error_text)?;
    let read: i32 = row.try_get("read").map_err(error_text)?;
    let written: i32 = row.try_get("written").map_err(error_text)?;
    let last_id: Option<Uuid> = row.try_get("lastId").map_err(error_text)?;
    Ok((read, written, last_id))
}

/// Replaces frozen Scrub It regex filters on a metric `RedactAttribute` rule
/// with `Matches Pattern Type` filters. Returns `None` when nothing changed.
pub(crate) fn move_metric_filters_for_patterns(
    stored: &Value,
    attribute_key: Option<&str>,
    patterns: &[(&str, &str)],
) -> Option<Value> {
    let key = attribute_key.unwrap_or("").trim();
    let filters = stored.as_array()?;
    if key.is_empty() {
        return None;
    }

    let mut moved = false;
    let mut next = Vec::with_capacity(filters.len());
    for filter in filters {
        let replacement = filter.as_object().and_then(|obj| {
            let check_on = obj.get("checkOn").and_then(Value::as_str)?;
            if check_on != "Attribute" {
                return None;
            }
            let attr = obj.get("attributeKey").and_then(Value::as_str)?;
            if attr.trim() != key {
                return None;
            }
            let cond = obj.get("conditionType").and_then(Value::as_str)?;
            if cond != "Matches Regex" {
                return None;
            }
            let val = obj.get("value").and_then(Value::as_str)?;
            let (_, pattern_type) = patterns.iter().find(|(pattern, _)| *pattern == val)?;
            Some(json!({
                "checkOn": "Attribute",
                "attributeKey": attr,
                "conditionType": "Matches Pattern Type",
                "value": pattern_type,
            }))
        });

        match replacement {
            Some(updated) => {
                moved = true;
                next.push(updated);
            }
            None => next.push(filter.clone()),
        }
    }

    moved.then_some(Value::Array(next))
}

/// Replaces frozen Scrub It postal-code/coordinate regex filters on a metric
/// `RedactAttribute` rule with `Matches Pattern Type` filters. Returns `None`
/// when nothing changed.
#[cfg(test)]
pub fn move_postal_and_coordinate_metric_filters(
    stored: &Value,
    attribute_key: Option<&str>,
) -> Option<Value> {
    move_metric_filters_for_patterns(stored, attribute_key, FROZEN_POSTAL_AND_COORD_PATTERNS)
}

/// Shared paged runner for `MetricScrubRulesMatchTheirPatternType` (`#10934`),
/// `MetricScrubRulesOfPhoneAndSsnMatchTheirPatternType` (`#11112`), and the
/// metric-rule half of `ScrubRulesOfPostalCodesAndCoordinatesUseTheirPatternType`
/// (`#11502`).
pub(crate) async fn migrate_metric_scrub_rules_for_patterns(
    pool: &PgPool,
    migration_name: &str,
    patterns: &[(&str, &str)],
) -> Result<(u64, usize), String> {
    let mut last_id: Option<Uuid> = None;
    let mut metric_moved: u64 = 0;
    let mut metric_failed: usize = 0;

    loop {
        let rows = match last_id {
            Some(cursor) => sqlx::query(
                r#"SELECT "_id", "addAttributeKey", "filters"
                   FROM "MetricPipelineRule"
                   WHERE "ruleType" = 'RedactAttribute'
                     AND "filters" IS NOT NULL
                     AND "filters"::text LIKE '%Matches Regex%'
                     AND "_id" > $2
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(METRIC_SCRUB_PAGE_SIZE)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => sqlx::query(
                r#"SELECT "_id", "addAttributeKey", "filters"
                   FROM "MetricPipelineRule"
                   WHERE "ruleType" = 'RedactAttribute'
                     AND "filters" IS NOT NULL
                     AND "filters"::text LIKE '%Matches Regex%'
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(METRIC_SCRUB_PAGE_SIZE)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
        };

        let page_len = rows.len();
        let mut page_last: Option<Uuid> = None;

        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(error_text)?;
            page_last = Some(id);
            let attr_key: Option<String> = row.try_get("addAttributeKey").map_err(error_text)?;
            let stored: Value = row.try_get("filters").map_err(error_text)?;

            let Some(updated) =
                move_metric_filters_for_patterns(&stored, attr_key.as_deref(), patterns)
            else {
                continue;
            };

            match sqlx::query(
                r#"UPDATE "MetricPipelineRule" SET "filters" = $1::jsonb WHERE "_id" = $2 AND "filters" = $3::jsonb"#,
            )
            .bind(&updated)
            .bind(id)
            .bind(&stored)
            .execute(pool)
            .await
            {
                Ok(done) => metric_moved += done.rows_affected(),
                Err(err) => {
                    metric_failed += 1;
                    tracing::error!(
                        "{migration_name}: could not move metric rule {id}: {err}"
                    );
                }
            }
        }

        if (page_len as i64) < METRIC_SCRUB_PAGE_SIZE {
            break;
        }
        last_id = page_last;
    }

    Ok((metric_moved, metric_failed))
}

/// `ScrubRulesOfPostalCodesAndCoordinatesUseTheirPatternType` (`#11502`).
pub(crate) async fn scrub_rules_of_postal_codes_and_coordinates_use_their_pattern_type(
    pool: &PgPool,
) -> Result<(), String> {
    let (metric_moved, metric_failed) = migrate_metric_scrub_rules_for_patterns(
        pool,
        "ScrubRulesOfPostalCodesAndCoordinatesUseTheirPatternType",
        FROZEN_POSTAL_AND_COORD_PATTERNS,
    )
    .await?;

    let mut log_trace_moved: u64 = 0;
    for table in ["LogScrubRule", "TraceScrubRule"] {
        for (pattern, pattern_type) in FROZEN_POSTAL_AND_COORD_PATTERNS {
            let sql = format!(
                r#"UPDATE "{table}" SET "patternType" = $1, "customRegex" = NULL WHERE "patternType" = 'custom' AND "customRegex" = $2"#
            );
            let done = sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(*pattern_type)
                .bind(*pattern)
                .execute(pool)
                .await
                .map_err(error_text)?;
            log_trace_moved += done.rows_affected();
        }
    }

    tracing::info!(
        "ScrubRulesOfPostalCodesAndCoordinatesUseTheirPatternType: moved {metric_moved} metric rule(s) ({metric_failed} failed) and {log_trace_moved} log/trace scrub rule(s)."
    );
    Ok(())
}

/// Lower-case words of `text`, collapsing every run of non-ASCII-alphanumeric
/// characters to a single space (`wordsOf` in `NetworkDeviceRoleIcon.ts`).
fn role_words_of(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = true;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            in_space = false;
        } else if !in_space {
            out.push(' ');
            in_space = true;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Suggests an icon key from a network device role's name (`#12555`).
pub(crate) fn suggest_network_device_role_icon(name: Option<&str>) -> Option<&'static str> {
    let words = role_words_of(name?);
    if words.is_empty() {
        return None;
    }
    let padded = format!(" {words} ");
    let mut best: Option<(&'static str, usize, usize)> = None;

    for (icon, keywords) in ROLE_ICON_KEYWORDS {
        for kw in *keywords {
            let kw_words = role_words_of(kw);
            if kw_words.is_empty() {
                continue;
            }
            for suffix in ["", "s", "es"] {
                let form = format!("{kw_words}{suffix}");
                let needle = format!(" {form} ");
                let Some(index) = padded.rfind(&needle) else {
                    continue;
                };
                let end = index + form.len();
                let is_better = match best {
                    None => true,
                    Some((_, best_end, best_len)) => {
                        end > best_end || (end == best_end && form.len() > best_len)
                    }
                };
                if is_better {
                    best = Some((*icon, end, form.len()));
                }
            }
        }
    }

    best.map(|(icon, _, _)| icon)
}

/// Starting icon for a role without one: name suggestion first, else built-in
/// role key (`startingIconForRole` in `DefaultNetworkDeviceRole.ts`).
pub(crate) fn starting_icon_for_role(
    key: Option<&str>,
    name: Option<&str>,
) -> Option<&'static str> {
    if let Some(suggested) = suggest_network_device_role_icon(name) {
        return Some(suggested);
    }
    let normalized_key = key.unwrap_or("").trim().to_ascii_lowercase();
    BUILTIN_ROLE_KEY_ICONS
        .iter()
        .find(|(k, _)| *k == normalized_key)
        .map(|(_, icon)| *icon)
}

/// `AddIconsToNetworkDeviceRoles` (`#12555`).
pub(crate) async fn add_icons_to_network_device_roles(pool: &PgPool) -> Result<(), String> {
    let mut cursor: Option<Uuid> = None;
    let mut updated: u64 = 0;

    loop {
        let rows = match cursor {
            Some(after) => sqlx::query(
                r#"SELECT "_id", "key", "name"
                   FROM "NetworkDeviceRole"
                   WHERE "deletedAt" IS NULL AND "topologyIcon" IS NULL AND "_id" > $2
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(DEVICE_ROLE_PAGE_SIZE)
            .bind(after)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => sqlx::query(
                r#"SELECT "_id", "key", "name"
                   FROM "NetworkDeviceRole"
                   WHERE "deletedAt" IS NULL AND "topologyIcon" IS NULL
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(DEVICE_ROLE_PAGE_SIZE)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
        };

        let page_len = rows.len();
        let mut last_id: Option<Uuid> = None;

        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(error_text)?;
            last_id = Some(id);
            let key: Option<String> = row.try_get("key").map_err(error_text)?;
            let name: Option<String> = row.try_get("name").map_err(error_text)?;

            let Some(icon) = starting_icon_for_role(key.as_deref(), name.as_deref()) else {
                continue;
            };

            match sqlx::query(
                r#"UPDATE "NetworkDeviceRole"
                   SET "topologyIcon" = $1, "updatedAt" = now()
                   WHERE "_id" = $2 AND "deletedAt" IS NULL AND "topologyIcon" IS NULL"#,
            )
            .bind(icon)
            .bind(id)
            .execute(pool)
            .await
            {
                Ok(done) => updated += done.rows_affected(),
                Err(err) => {
                    tracing::error!(
                        "AddIconsToNetworkDeviceRoles: failed to add icon to network device role {id}: {err}"
                    );
                }
            }
        }

        if (page_len as i64) < DEVICE_ROLE_PAGE_SIZE || last_id.is_none() {
            break;
        }
        cursor = last_id;
    }

    tracing::info!(
        "AddIconsToNetworkDeviceRoles: added icons to {updated} network device role(s)."
    );
    Ok(())
}

/// Parses the expiry (`notAfter`) of the first X.509 certificate in a PEM text
/// (matching `UploadedCertificate.expiryOf`).
pub(crate) fn certificate_expiry_of(pem_text: &str) -> Option<DateTime<Utc>> {
    let trimmed = pem_text.trim();
    if trimmed.is_empty() {
        return None;
    }
    for pem in Pem::iter_from_buffer(trimmed.as_bytes()).flatten() {
        if let Ok(cert) = pem.parse_x509() {
            return DateTime::from_timestamp(cert.validity().not_after.timestamp(), 0);
        }
    }
    None
}

/// `AddCustomCertificateExpiresAt` (`#12972`).
pub(crate) async fn add_custom_certificate_expires_at(pool: &PgPool) -> Result<(), String> {
    for (table, kind) in [
        ("StatusPageDomain", "status page"),
        ("DashboardDomain", "dashboard"),
        ("FormDomain", "form"),
    ] {
        backfill_domain_certificate_expiry(pool, table, kind).await?;
    }
    Ok(())
}

async fn backfill_domain_certificate_expiry(
    pool: &PgPool,
    table: &str,
    kind: &str,
) -> Result<(), String> {
    let mut cursor: Option<Uuid> = None;
    let mut written: u64 = 0;
    let mut changed_meanwhile: usize = 0;
    let mut unreadable: usize = 0;
    let mut failed: usize = 0;

    loop {
        let sql = match cursor {
            Some(_) => format!(
                r#"SELECT "_id", "customCertificate"
                   FROM "{table}"
                   WHERE "deletedAt" IS NULL
                     AND "customCertificate" IS NOT NULL
                     AND "customCertificateExpiresAt" IS NULL
                     AND "_id" > $2
                   ORDER BY "_id" ASC
                   LIMIT $1"#
            ),
            None => format!(
                r#"SELECT "_id", "customCertificate"
                   FROM "{table}"
                   WHERE "deletedAt" IS NULL
                     AND "customCertificate" IS NOT NULL
                     AND "customCertificateExpiresAt" IS NULL
                   ORDER BY "_id" ASC
                   LIMIT $1"#
            ),
        };
        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(CERT_DOMAIN_PAGE_SIZE);
        if let Some(after) = cursor {
            q = q.bind(after);
        }
        let rows = q.fetch_all(pool).await.map_err(error_text)?;
        if rows.is_empty() {
            break;
        }
        let page_len = rows.len();

        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(error_text)?;
            cursor = Some(id);
            let cert: Option<String> = row.try_get("customCertificate").map_err(error_text)?;
            let Some(cert) = cert else {
                unreadable += 1;
                continue;
            };
            let Some(expires_at) = certificate_expiry_of(&cert) else {
                unreadable += 1;
                continue;
            };

            let update_sql = format!(
                r#"UPDATE "{table}"
                   SET "customCertificateExpiresAt" = $1
                   WHERE "_id" = $2 AND "deletedAt" IS NULL AND "customCertificate" = $3"#
            );
            match sqlx::query(sqlx::AssertSqlSafe(update_sql))
                .bind(expires_at)
                .bind(id)
                .bind(&cert)
                .execute(pool)
                .await
            {
                Ok(done) => {
                    if done.rows_affected() > 0 {
                        written += 1;
                    } else {
                        changed_meanwhile += 1;
                    }
                }
                Err(err) => {
                    failed += 1;
                    tracing::error!(
                        "AddCustomCertificateExpiresAt: could not keep the expiry of {kind} domain {id}: {err}"
                    );
                }
            }
        }

        if (page_len as i64) < CERT_DOMAIN_PAGE_SIZE {
            break;
        }
    }

    tracing::info!(
        "AddCustomCertificateExpiresAt: kept the expiry of {written} {kind} domain certificate(s); {changed_meanwhile} changed meanwhile; {unreadable} could not be read and keep none; {failed} could not be written."
    );
    Ok(())
}

/// Channel flags read off a `UserNotificationSetting` row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NotificationChannels {
    email: bool,
    sms: bool,
    call: bool,
    push: bool,
    whatsapp: bool,
    telegram: bool,
    slack: bool,
    teams: bool,
    mattermost: bool,
    webhook: bool,
    custom_channel: bool,
}

impl NotificationChannels {
    fn is_untouched_email_only_default(self) -> bool {
        self.email
            && !self.sms
            && !self.call
            && !self.push
            && !self.whatsapp
            && !self.telegram
            && !self.slack
            && !self.teams
            && !self.mattermost
            && !self.webhook
            && !self.custom_channel
    }

    fn has_any_enabled(self) -> bool {
        self.email
            || self.sms
            || self.call
            || self.push
            || self.whatsapp
            || self.telegram
            || self.slack
            || self.teams
            || self.mattermost
            || self.webhook
            || self.custom_channel
    }
}

fn is_pg_unique_violation(err: &sqlx::Error) -> bool {
    matches!(
        err,
        sqlx::Error::Database(db_err) if db_err.code().as_deref() == Some("23505")
    )
}

async fn read_notification_setting(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    event_type: &str,
) -> Result<Option<(Uuid, NotificationChannels)>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id",
                  "alertByEmail", "alertBySMS", "alertByCall", "alertByPush",
                  "alertByWhatsApp", "alertByTelegram", "alertBySlack",
                  "alertByMicrosoftTeams", "alertByMattermost", "alertByWebhook",
                  "alertByCustomChannel"
           FROM "UserNotificationSetting"
           WHERE "projectId" = $1 AND "userId" = $2 AND "eventType" = $3 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(event_type)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some((
        row.try_get("_id")?,
        NotificationChannels {
            email: row.try_get("alertByEmail")?,
            sms: row.try_get("alertBySMS")?,
            call: row.try_get("alertByCall")?,
            push: row.try_get("alertByPush")?,
            whatsapp: row.try_get("alertByWhatsApp")?,
            telegram: row.try_get("alertByTelegram")?,
            slack: row.try_get("alertBySlack")?,
            teams: row.try_get("alertByMicrosoftTeams")?,
            mattermost: row.try_get("alertByMattermost")?,
            webhook: row.try_get("alertByWebhook")?,
            custom_channel: row.try_get("alertByCustomChannel")?,
        },
    )))
}

async fn add_shift_reminder_setting_if_missing(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    event_type: &str,
) -> Result<(), sqlx::Error> {
    let exists: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "UserNotificationSetting"
               WHERE "projectId" = $1 AND "userId" = $2 AND "eventType" = $3 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(event_type)
    .fetch_one(pool)
    .await?;

    if exists {
        return Ok(());
    }

    match sqlx::query(
        r#"INSERT INTO "UserNotificationSetting"
               ("version", "projectId", "userId", "eventType", "alertByEmail", "alertByPush", "createdByActorType")
           VALUES (1, $1, $2, $3, true, true, 'System')"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(event_type)
    .execute(pool)
    .await
    {
        Ok(_) => Ok(()),
        Err(err) if is_pg_unique_violation(&err) => Ok(()),
        Err(err) => Err(err),
    }
}

async fn migrate_shift_reminder_member(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let has_reminders: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "UserOnCallShiftReminder"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_one(pool)
    .await?;

    if has_reminders {
        return Ok(false);
    }

    let Some((next_setting_id, next_channels)) =
        read_notification_setting(pool, project_id, user_id, EVENT_NEXT_ON_CALL).await?
    else {
        return Ok(false);
    };

    if !next_channels.is_untouched_email_only_default() {
        return Ok(false);
    }

    let before_setting =
        read_notification_setting(pool, project_id, user_id, EVENT_BEFORE_SHIFT).await?;

    if let Some((_, channels)) = before_setting {
        if !channels.has_any_enabled() {
            return Ok(false);
        }
    } else {
        add_shift_reminder_setting_if_missing(pool, project_id, user_id, EVENT_BEFORE_SHIFT)
            .await?;
        add_shift_reminder_setting_if_missing(pool, project_id, user_id, EVENT_SHIFT_REASSIGNED)
            .await?;
    }

    let still_no_reminders: bool = !sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(
               SELECT 1 FROM "UserOnCallShiftReminder"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_one(pool)
    .await?;

    if still_no_reminders {
        match sqlx::query(
            r#"INSERT INTO "UserOnCallShiftReminder"
                   ("version", "projectId", "userId", "minutesBeforeShift", "createdByActorType")
               VALUES (1, $1, $2, $3, 'System')"#,
        )
        .bind(project_id)
        .bind(user_id)
        .bind(DEFAULT_MINUTES_BEFORE_SHIFT)
        .execute(pool)
        .await
        {
            Ok(_) => {}
            Err(err) if is_pg_unique_violation(&err) => {}
            Err(err) => return Err(err),
        }
    }

    sqlx::query(
        r#"UPDATE "UserNotificationSetting"
           SET "alertByEmail" = false, "updatedAt" = now()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(next_setting_id)
    .execute(pool)
    .await?;

    Ok(true)
}

/// `SwitchNextOnCallTo24HourShiftReminder` (`#11840`).
pub(crate) async fn switch_next_on_call_to_24_hour_shift_reminder(
    pool: &PgPool,
) -> Result<(), String> {
    let project_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Project" WHERE "deletedAt" IS NULL ORDER BY "_id" ASC"#,
    )
    .fetch_all(pool)
    .await
    .map_err(error_text)?;

    let mut migrated_members: usize = 0;

    for project_id in project_ids {
        let user_ids: Vec<Uuid> = match sqlx::query_scalar(
            r#"SELECT DISTINCT "userId"
               FROM "TeamMember"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "userId" IS NOT NULL"#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await
        {
            Ok(ids) => ids,
            Err(err) => {
                tracing::error!(
                    "SwitchNextOnCallTo24HourShiftReminder: could not list members of project {project_id}: {err}"
                );
                continue;
            }
        };

        for user_id in user_ids {
            match migrate_shift_reminder_member(pool, project_id, user_id).await {
                Ok(true) => migrated_members += 1,
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(
                        "SwitchNextOnCallTo24HourShiftReminder: failed to migrate user {user_id} in project {project_id}: {err}"
                    );
                }
            }
        }
    }

    tracing::info!(
        "SwitchNextOnCallTo24HourShiftReminder: switched {migrated_members} member(s) to the 24-hour shift reminder default."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Datelike;

    #[test]
    fn role_icon_suggestions_match_tie_breakers_and_plurals() {
        assert_eq!(
            suggest_network_device_role_icon(Some("Kiosk Printer")),
            Some("printer")
        );
        assert_eq!(
            suggest_network_device_role_icon(Some("Camera Server")),
            Some("server")
        );
        assert_eq!(
            suggest_network_device_role_icon(Some("Mobile Phone")),
            Some("mobile-phone")
        );
        assert_eq!(
            suggest_network_device_role_icon(Some("Laptop")),
            Some("laptop")
        );
        assert_eq!(
            suggest_network_device_role_icon(Some("Battery Backup")),
            Some("ups")
        );
        assert_eq!(
            suggest_network_device_role_icon(Some("Switches")),
            Some("switch")
        );
        assert_eq!(
            suggest_network_device_role_icon(Some("Kiosks")),
            Some("kiosk")
        );
        assert_eq!(
            starting_icon_for_role(Some("wirelessAccessPoint"), Some("Ubiquiti Box")),
            Some("wireless-access-point")
        );
        assert_eq!(starting_icon_for_role(Some("host"), Some("Host")), None);
        assert_eq!(
            starting_icon_for_role(Some("host"), Some("Workstation")),
            Some("desktop")
        );
    }

    #[test]
    fn postal_and_coordinate_metric_filters_move_only_exact_frozen_patterns() {
        let postal = FROZEN_POSTAL_AND_COORD_PATTERNS[0].0;
        let coords = FROZEN_POSTAL_AND_COORD_PATTERNS[1].0;

        let input = json!([
            {
                "checkOn": "Attribute",
                "attributeKey": "user.postal",
                "conditionType": "Matches Regex",
                "value": postal
            },
            {
                "checkOn": "Attribute",
                "attributeKey": "user.postal",
                "conditionType": "Matches Regex",
                "value": "^[0-9]{5}$"
            },
            {
                "checkOn": "Attribute",
                "attributeKey": "other.key",
                "conditionType": "Matches Regex",
                "value": coords
            }
        ]);

        let moved = move_postal_and_coordinate_metric_filters(&input, Some("user.postal"));
        assert_eq!(
            moved,
            Some(json!([
                {
                    "checkOn": "Attribute",
                    "attributeKey": "user.postal",
                    "conditionType": "Matches Pattern Type",
                    "value": "postalCode"
                },
                {
                    "checkOn": "Attribute",
                    "attributeKey": "user.postal",
                    "conditionType": "Matches Regex",
                    "value": "^[0-9]{5}$"
                },
                {
                    "checkOn": "Attribute",
                    "attributeKey": "other.key",
                    "conditionType": "Matches Regex",
                    "value": coords
                }
            ]))
        );

        assert_eq!(
            move_postal_and_coordinate_metric_filters(&input, Some("unrelated")),
            None
        );
    }

    #[test]
    fn certificate_expiry_reads_first_pem_cert_and_ignores_garbage() -> Result<(), String> {
        let cert = rcgen::generate_simple_self_signed(vec!["status.example.com".to_string()])
            .map_err(error_text)?;
        let pem = cert.cert.pem();
        let expiry = certificate_expiry_of(&format!("  \n{pem}\n  "));
        assert!(expiry.is_some());
        assert!(expiry.is_some_and(|dt| dt.year() >= 2025));

        assert_eq!(certificate_expiry_of(""), None);
        assert_eq!(certificate_expiry_of("not a certificate"), None);
        Ok(())
    }

    #[test]
    fn notification_channel_helpers_match_default_and_muted_states() {
        let default = NotificationChannels {
            email: true,
            sms: false,
            call: false,
            push: false,
            whatsapp: false,
            telegram: false,
            slack: false,
            teams: false,
            mattermost: false,
            webhook: false,
            custom_channel: false,
        };
        assert!(default.is_untouched_email_only_default());
        assert!(default.has_any_enabled());

        let customized = NotificationChannels {
            push: true,
            ..default
        };
        assert!(!customized.is_untouched_email_only_default());

        let muted = NotificationChannels {
            email: false,
            ..default
        };
        assert!(!muted.is_untouched_email_only_default());
        assert!(!muted.has_any_enabled());
    }
}
