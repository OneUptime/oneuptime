//! What a warehouse spent on each job over the last day, kept (Node's
//! `Types/DataObservability/DataWarehouseSpend.ts` and `DataWarehouseSpendIngest.ts`, at
//! `9d77202ce4e`).
//!
//! An hourly collection that read spend (Snowflake's `QUERY_ATTRIBUTION_HISTORY` /
//! `QUERY_HISTORY`, BigQuery's `INFORMATION_SCHEMA.JOBS`) says what each job spent over the last
//! day. Its `DataWarehouseJob` rows are made to match (a job that did not run in the last day is
//! gone), each job's written tables are tied to watched ones, a job whose every table has gone
//! unread for 90 days is marked (`writesOnlyUnusedTables`), and each table's write spend over the
//! last day is its jobs' spend, a job's shared evenly among the tables it writes.

use crate::data_observability::asset_facts::{data_table_key, UNUSED_AFTER_DAYS};
use crate::data_observability::database_agents::read_number;
use crate::data_observability::js::{clamp_utf16, decimal_column_text, js_trim};
use crate::data_observability::read_scope::iso;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{find_table, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The most jobs one collection keeps, the costliest first.
pub const MAX_SPEND_JOBS: usize = 500;
/// The most tables one job is said to write.
pub const MAX_WRITTEN_TABLES_PER_JOB: usize = 20;
/// The window spend is read over, in hours.
pub const SPEND_WINDOW_IN_HOURS: i64 = 24;
/// Longest job/team/warehouse name kept.
const MAX_NAME_LENGTH: usize = 240;
/// The longest key of a job kept.
const MAX_JOB_KEY_LENGTH: usize = 200;

/// A table a warehouse job wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenTableRef {
    pub schema: String,
    pub table: String,
}

/// One warehouse job's spend over the last day (`CollectedJobSpend`).
#[derive(Debug, Clone, PartialEq)]
pub struct CollectedJobSpend {
    /// The warehouse's own key for the query, its values left out.
    pub job_key: String,
    pub name: String,
    pub user: Option<String>,
    pub warehouse: Option<String>,
    pub team: Option<String>,
    pub runs: u64,
    pub failed_runs: u64,
    /// Snowflake's compute credits; `None` where the warehouse bills otherwise.
    pub credits: Option<f64>,
    /// BigQuery's bytes billed; `None` where the warehouse bills otherwise.
    pub bytes_billed: Option<u64>,
    /// The tables of the store it writes.
    pub written_tables: Vec<WrittenTableRef>,
    pub seconds_since_last_run: Option<u64>,
}

/// A name of a job a probe sent: trimmed, and held to `max` (`readText`).
fn read_text(value: Option<&Value>, max: usize) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| clamp_utf16(js_trim(text), max).into_owned())
        .unwrap_or_default()
}

/// `readCollectedJobSpend`: a job a probe sent, its names held to their lengths and its numbers
/// whole; none when it names no job.
pub fn read_collected_job_spend(value: &Value) -> Option<CollectedJobSpend> {
    let item = value.as_object()?;
    let name = |key: &str| read_text(item.get(key), MAX_NAME_LENGTH);
    let named = |key: &str| Some(name(key)).filter(|text| !text.is_empty());
    let amount = |key: &str| read_number(item.get(key)).filter(|number| *number >= 0.0);
    let whole = |key: &str| amount(key).map(|number| number.floor() as u64);
    let job_key = read_text(item.get("jobKey"), MAX_JOB_KEY_LENGTH);
    if job_key.is_empty() {
        return None;
    }
    Some(CollectedJobSpend {
        job_key,
        name: named("name")?,
        user: named("user"),
        warehouse: named("warehouse"),
        team: named("team"),
        runs: whole("runs").unwrap_or(0),
        failed_runs: whole("failedRuns").unwrap_or(0),
        credits: amount("credits"),
        bytes_billed: whole("bytesBilled"),
        written_tables: item
            .get("writtenTables")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|written| {
                let table = read_text(written.get("table"), MAX_NAME_LENGTH);
                (!table.is_empty()).then(|| WrittenTableRef {
                    schema: read_text(written.get("schema"), MAX_NAME_LENGTH),
                    table,
                })
            })
            .take(MAX_WRITTEN_TABLES_PER_JOB)
            .collect(),
        seconds_since_last_run: whole("secondsSinceLastRun"),
    })
}

/// The team a query tag names (`readTeamOfTag`): JSON `{ "team": "..." }` or `team:finance` /
/// `team=finance`.
pub fn read_team_of_tag(tag: Option<&str>) -> Option<String> {
    let text = clamp_utf16(js_trim(tag?), 2_000);
    if text.is_empty() {
        return None;
    }
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&text) {
        if let Some(team) = map
            .get("team")
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|t| !t.is_empty())
        {
            return Some(clamp_utf16(team, MAX_NAME_LENGTH).into_owned());
        }
        return None;
    }
    // `\bteam[:=]\s*([\w.-]+)` case-insensitive.
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 5 <= bytes.len() {
        let is_word_before =
            i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if !is_word_before
            && bytes[i..i + 4].eq_ignore_ascii_case(b"team")
            && matches!(bytes[i + 4], b':' | b'=')
        {
            let mut j = i + 5;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let start = j;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric() || matches!(bytes[j], b'_' | b'.' | b'-'))
            {
                j += 1;
            }
            if j > start {
                let matched = &text[start..j];
                return Some(clamp_utf16(matched, MAX_NAME_LENGTH).into_owned());
            }
        }
        i += 1;
    }
    None
}

/// A job's name, never its query's text (`nameJob`).
pub fn name_job(
    tag: Option<&str>,
    query_type: Option<&str>,
    written_table: Option<&str>,
    user: Option<&str>,
) -> String {
    let tag_text = tag
        .map(|t| clamp_utf16(js_trim(t), MAX_NAME_LENGTH).into_owned())
        .unwrap_or_default();
    if !tag_text.is_empty() && !tag_text.starts_with('{') {
        return tag_text;
    }
    let qtype = query_type
        .map(|q| clamp_utf16(js_trim(q), MAX_NAME_LENGTH).to_uppercase())
        .filter(|q| !q.is_empty())
        .unwrap_or_else(|| "QUERY".to_string());
    if let Some(table) = written_table.filter(|t| !t.is_empty()) {
        return clamp_utf16(&format!("{qtype} {table}"), MAX_NAME_LENGTH).into_owned();
    }
    let named = match user.filter(|u| !u.is_empty()) {
        Some(user) => format!("{qtype} by {user}"),
        None => qtype,
    };
    clamp_utf16(&named, MAX_NAME_LENGTH).into_owned()
}

/// One planned job row.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedWarehouseJob {
    pub job: CollectedJobSpend,
    pub written_tables: Vec<(Uuid, String)>,
    pub writes_only_unused_tables: bool,
    pub last_run_at: Option<DateTime<Utc>>,
}

/// Per-table write spend over the last day.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TableWriteSpend {
    pub credits: f64,
    pub bytes_billed: u64,
}

/// Planned warehouse jobs and per-table spend (`WarehouseSpendPlan`).
#[derive(Debug, Clone, PartialEq)]
pub struct WarehouseSpendPlan {
    pub jobs: Vec<PlannedWarehouseJob>,
    pub table_spend: HashMap<Uuid, TableWriteSpend>,
}

/// `planWarehouseSpend`: ties each job's written tables to watched assets, flags jobs writing only
/// unused tables, and splits each job's spend evenly across the tables it writes.
pub fn plan_warehouse_spend(
    spend: &[CollectedJobSpend],
    asset_id_by_key: &HashMap<String, Uuid>,
    unused_asset_ids: &HashSet<Uuid>,
    collected_at: DateTime<Utc>,
) -> WarehouseSpendPlan {
    let mut table_spend: HashMap<Uuid, TableWriteSpend> = HashMap::new();
    let mut jobs = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();

    for job in spend.iter().take(MAX_SPEND_JOBS) {
        if !seen.insert(job.job_key.as_str()) {
            continue;
        }
        let mut written_tables: Vec<(Uuid, String)> = Vec::new();
        for table in &job.written_tables {
            let key = data_table_key(&table.schema, &table.table);
            if let Some(&id) = asset_id_by_key.get(&key) {
                if !written_tables
                    .iter()
                    .any(|(existing_id, _)| *existing_id == id)
                {
                    let display = if table.schema.is_empty() {
                        table.table.clone()
                    } else {
                        format!("{}.{}", table.schema, table.table)
                    };
                    written_tables.push((id, display));
                }
            }
        }
        let share_count = written_tables.len();
        if share_count > 0 {
            let credits_share = job.credits.unwrap_or(0.0) / share_count as f64;
            let bytes_share = job.bytes_billed.unwrap_or(0) / share_count as u64;
            for (id, _) in &written_tables {
                let entry = table_spend.entry(*id).or_default();
                entry.credits += credits_share;
                entry.bytes_billed = entry.bytes_billed.saturating_add(bytes_share);
            }
        }
        let writes_only_unused_tables = !written_tables.is_empty()
            && written_tables
                .iter()
                .all(|(id, _)| unused_asset_ids.contains(id));
        let last_run_at = job.seconds_since_last_run.map(|secs| {
            collected_at - Duration::seconds(i64::try_from(secs).unwrap_or(i64::MAX / 1000))
        });
        jobs.push(PlannedWarehouseJob {
            job: job.clone(),
            written_tables,
            writes_only_unused_tables,
            last_run_at,
        });
    }

    WarehouseSpendPlan { jobs, table_spend }
}

/// `DataWarehouseSpendIngest.record`: persists `DataWarehouseJob` rows and updates
/// `DataAsset.writeCredits` and `DataAsset.writeBytesBilled`.
pub async fn record_warehouse_spend(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    data_store_id: Uuid,
    spend: &[CollectedJobSpend],
    asset_id_by_key: &HashMap<String, Uuid>,
    collected_at: DateTime<Utc>,
) -> Result<(), String> {
    let mut written_ids: Vec<Uuid> = Vec::new();
    for job in spend {
        for table in &job.written_tables {
            if let Some(&id) = asset_id_by_key.get(&data_table_key(&table.schema, &table.table)) {
                written_ids.push(id);
            }
        }
    }
    let cutoff = collected_at - Duration::days(UNUSED_AFTER_DAYS);
    let unused_asset_ids: HashSet<Uuid> = if written_ids.is_empty() {
        HashSet::new()
    } else {
        sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "_id" FROM "DataAsset"
               WHERE "projectId" = $1 AND "_id" = ANY($2)
                 AND "unreadSince" <= $3 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&written_ids)
        .bind(cutoff)
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .collect()
    };

    let plan = plan_warehouse_spend(spend, asset_id_by_key, &unused_asset_ids, collected_at);
    keep_jobs(pool, service, project_id, data_store_id, &plan).await?;
    keep_table_spend(pool, project_id, data_store_id, &plan).await?;
    Ok(())
}

async fn keep_jobs(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    data_store_id: Uuid,
    plan: &WarehouseSpendPlan,
) -> Result<(), String> {
    let existing = sqlx::query(
        r#"SELECT "_id", "jobKey" FROM "DataWarehouseJob"
           WHERE "dataStoreId" = $1 AND "deletedAt" IS NULL
           LIMIT $2"#,
    )
    .bind(data_store_id)
    .bind(i64::try_from(MAX_SPEND_JOBS * 4).unwrap_or(2_000))
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;
    let mut by_key: HashMap<String, Uuid> = HashMap::new();
    for row in &existing {
        let id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
        let key: Option<String> = row.try_get("jobKey").map_err(|e| e.to_string())?;
        by_key.insert(key.unwrap_or_default(), id);
    }
    let mut seen: HashSet<&str> = HashSet::new();
    let table = find_table("DataWarehouseJob").ok_or("The DataWarehouseJob table is unknown.")?;
    // Through the service, as OneUptime itself: the workflows that wait for a job start.
    let root = InteractionProps::root();

    for planned in &plan.jobs {
        let job = &planned.job;
        seen.insert(job.job_key.as_str());
        let written_tables: Vec<Value> = (planned.written_tables.iter())
            .map(|(id, name)| json!({ "dataAssetId": id.to_string(), "table": name }))
            .collect();
        let mut fields = Map::new();
        for (column, value) in [
            ("name", json!(job.name)),
            ("userName", json!(job.user)),
            ("warehouseName", json!(job.warehouse)),
            ("team", json!(job.team)),
            (
                "runCount",
                json!(i32::try_from(job.runs).unwrap_or(i32::MAX)),
            ),
            (
                "failedRunCount",
                json!(i32::try_from(job.failed_runs).unwrap_or(i32::MAX)),
            ),
            ("credits", json!(job.credits)),
            (
                "bytesBilled",
                json!(job.bytes_billed.and_then(|b| i64::try_from(b).ok())),
            ),
            ("writtenTables", Value::Array(written_tables)),
            (
                "writesOnlyUnusedTables",
                json!(planned.writes_only_unused_tables),
            ),
            ("lastRunAt", json!(planned.last_run_at.map(iso))),
        ] {
            fields.insert(column.to_string(), value);
        }

        if let Some(&known_id) = by_key.get(job.job_key.as_str()) {
            service
                .update_one_by_id(table, known_id, fields, None, &root)
                .await
                .map_err(|e| e.to_string())?;
            continue;
        }
        fields.retain(|_, value| !value.is_null());
        for (column, value) in [
            ("projectId", json!(project_id.to_string())),
            ("dataStoreId", json!(data_store_id.to_string())),
            ("jobKey", json!(job.job_key)),
        ] {
            fields.insert(column.to_string(), value);
        }
        service
            .create(table, fields, &root, Vec::new())
            .await
            .map_err(|e| e.to_string())?;
    }

    // A job that ran in none of the last day is no longer one of the warehouse's.
    for (key, id) in by_key {
        if !seen.contains(key.as_str()) {
            service
                .delete_one_by_id(table, id, false, &root)
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

async fn keep_table_spend(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
    plan: &WarehouseSpendPlan,
) -> Result<(), String> {
    let previous_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "DataAsset"
           WHERE "projectId" = $1 AND "dataStoreId" = $2
             AND ("writeCredits" IS NOT NULL OR "writeBytesBilled" IS NOT NULL)
             AND "deletedAt" IS NULL
           LIMIT 10000"#,
    )
    .bind(project_id)
    .bind(data_store_id)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let to_clear: Vec<Uuid> = previous_ids
        .into_iter()
        .filter(|id| !plan.table_spend.contains_key(id))
        .collect();
    if !to_clear.is_empty() {
        sqlx::query(
            r#"UPDATE "DataAsset"
               SET "writeCredits" = NULL, "writeBytesBilled" = NULL, "updatedAt" = NOW()
               WHERE "_id" = ANY($1)"#,
        )
        .bind(&to_clear)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
    }

    for (&id, spend) in &plan.table_spend {
        let credits = (spend.credits > 0.0)
            .then(|| decimal_column_text(spend.credits))
            .flatten();
        let bytes = (spend.bytes_billed > 0)
            .then(|| i64::try_from(spend.bytes_billed).ok())
            .flatten();
        sqlx::query(
            r#"UPDATE "DataAsset"
               SET "writeCredits" = $2::numeric, "writeBytesBilled" = $3, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(credits)
        .bind(bytes)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn team_and_job_name_follow_node_rules() {
        assert_eq!(
            read_team_of_tag(Some(r#"{"team":"finance","env":"prod"}"#)),
            Some("finance".to_string())
        );
        assert_eq!(
            read_team_of_tag(Some("dbt run team:analytics-core")),
            Some("analytics-core".to_string())
        );
        assert_eq!(
            read_team_of_tag(Some("team=growth_ops")),
            Some("growth_ops".to_string())
        );
        assert_eq!(read_team_of_tag(Some("not-a-team")), None);
        assert_eq!(read_team_of_tag(None), None);
        assert_eq!(read_team_of_tag(Some("   ")), None);
        assert_eq!(read_team_of_tag(Some(r#"{"env":"prod"}"#)), None);
        assert_eq!(
            read_team_of_tag(Some("myteam:ignored team:  core.eng")),
            Some("core.eng".to_string())
        );

        assert_eq!(
            name_job(
                Some("nightly_orders"),
                Some("MERGE"),
                Some("a.b"),
                Some("u")
            ),
            "nightly_orders"
        );
        assert_eq!(
            name_job(
                Some(r#"{"team":"data"}"#),
                Some("insert"),
                Some("public.orders"),
                Some("u")
            ),
            "INSERT public.orders"
        );
        assert_eq!(
            name_job(None, Some("select"), None, Some("dbt_user")),
            "SELECT by dbt_user"
        );
        assert_eq!(name_job(None, None, None, None), "QUERY");
    }

    #[test]
    fn plan_splits_spend_evenly_and_marks_unused_only_jobs() -> Result<(), chrono::ParseError> {
        let now = DateTime::parse_from_rfc3339("2026-01-01T12:00:00Z")?.to_utc();
        let orders_id = Uuid::new_v4();
        let archive_id = Uuid::new_v4();
        let bare_id = Uuid::new_v4();
        let mut assets = HashMap::new();
        assets.insert("public.orders".to_string(), orders_id);
        assets.insert("public.archive".to_string(), archive_id);
        assets.insert(data_table_key("", "raw_events"), bare_id);
        let unused = HashSet::from([archive_id]);
        let spend = vec![
            CollectedJobSpend {
                job_key: "k1".to_string(),
                name: "nightly".to_string(),
                user: Some("etl".to_string()),
                warehouse: Some("wh".to_string()),
                team: Some("data".to_string()),
                runs: 10,
                failed_runs: 1,
                credits: Some(6.0),
                bytes_billed: Some(1001),
                written_tables: vec![
                    WrittenTableRef {
                        schema: "public".to_string(),
                        table: "orders".to_string(),
                    },
                    WrittenTableRef {
                        schema: "public".to_string(),
                        table: "orders".to_string(),
                    },
                    WrittenTableRef {
                        schema: "public".to_string(),
                        table: "archive".to_string(),
                    },
                ],
                seconds_since_last_run: Some(600),
            },
            // Duplicate job_key is skipped.
            CollectedJobSpend {
                job_key: "k1".to_string(),
                name: "duplicate".to_string(),
                user: None,
                warehouse: None,
                team: None,
                runs: 1,
                failed_runs: 0,
                credits: Some(99.0),
                bytes_billed: None,
                written_tables: vec![],
                seconds_since_last_run: None,
            },
            CollectedJobSpend {
                job_key: "k2".to_string(),
                name: "archive_only".to_string(),
                user: None,
                warehouse: None,
                team: None,
                runs: 1,
                failed_runs: 0,
                credits: Some(2.0),
                bytes_billed: None,
                written_tables: vec![WrittenTableRef {
                    schema: "public".to_string(),
                    table: "archive".to_string(),
                }],
                seconds_since_last_run: None,
            },
            CollectedJobSpend {
                job_key: "k3".to_string(),
                name: "bare_table".to_string(),
                user: None,
                warehouse: None,
                team: None,
                runs: 2,
                failed_runs: 0,
                credits: None,
                bytes_billed: Some(400),
                written_tables: vec![WrittenTableRef {
                    schema: String::new(),
                    table: "raw_events".to_string(),
                }],
                seconds_since_last_run: None,
            },
        ];
        let plan = plan_warehouse_spend(&spend, &assets, &unused, now);
        assert_eq!(plan.jobs.len(), 3);
        assert!(!plan.jobs[0].writes_only_unused_tables);
        assert!(plan.jobs[1].writes_only_unused_tables);
        assert_eq!(
            plan.jobs[2].written_tables,
            vec![(bare_id, "raw_events".to_string())]
        );
        assert_eq!(
            plan.table_spend
                .get(&orders_id)
                .map(|s| (s.credits, s.bytes_billed)),
            Some((3.0, 500))
        );
        assert_eq!(
            plan.table_spend
                .get(&archive_id)
                .map(|s| (s.credits, s.bytes_billed)),
            Some((5.0, 500))
        );
        Ok(())
    }

    #[test]
    fn read_collected_job_spend_parses_clamps_and_rejects_incomplete_jobs() {
        assert!(read_collected_job_spend(&json!(null)).is_none());
        assert!(read_collected_job_spend(&json!({ "jobKey": "  ", "name": "x" })).is_none());
        assert!(read_collected_job_spend(&json!({ "jobKey": "k1", "name": "   " })).is_none());

        let many_tables: Vec<Value> = (0..25)
            .map(|i| json!({ "schema": "public", "table": format!("t_{i}") }))
            .collect();
        let parsed = read_collected_job_spend(&json!({
            "jobKey": "  key-1  ",
            "name": "  Nightly ETL  ",
            "user": "dbt",
            "warehouse": "COMPUTE_WH",
            "team": "analytics",
            "runs": 12.9,
            "failedRuns": -3,
            "credits": 4.25,
            "bytesBilled": 2048,
            "secondsSinceLastRun": 30,
            "writtenTables": many_tables,
        }));
        assert!(parsed.is_some());
        if let Some(job) = parsed {
            assert_eq!(job.job_key, "key-1");
            assert_eq!(job.name, "Nightly ETL");
            assert_eq!(job.user.as_deref(), Some("dbt"));
            assert_eq!(job.warehouse.as_deref(), Some("COMPUTE_WH"));
            assert_eq!(job.team.as_deref(), Some("analytics"));
            assert_eq!(job.runs, 12);
            assert_eq!(job.failed_runs, 0);
            assert_eq!(job.credits, Some(4.25));
            assert_eq!(job.bytes_billed, Some(2048));
            assert_eq!(job.seconds_since_last_run, Some(30));
            assert_eq!(job.written_tables.len(), MAX_WRITTEN_TABLES_PER_JOB);
        }
    }
}
