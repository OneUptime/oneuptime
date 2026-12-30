//! Project scannability checks and ClickHouse telemetry sampling loops.

use super::statements::*;
use super::*;
use crate::data_security::ai::scan_tuning::read_string_list;
use crate::data_security::content_scan::sampler::ContentScanResult;
use crate::data_security::content_scan::setup::ScanSetup;
use crate::data_security::kinds::{kind, telemetry_store_key_owner, TELEMETRY_KINDS};
use crate::data_security::telemetry_scrub_target::METRIC_NAME_LOCATION;
use chrono::{DateTime, Duration, Utc};
use ou_data_classifier::content_fields::{DataStoreLocationKind, FindingSampleRecord};
use ou_data_classifier::field_collector::{FieldCollector, FieldCollectorLimits};
use ou_data_classifier::js::JsString;
use ou_data_classifier::FieldValue;
use ou_database_agent::js::is_js_uuid;
use ou_db_ch::ClickHouseClient;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

// ============================================================================
// Project & Store Scannability Rules (DataSecurityTelemetryScanRule.ts)
// ============================================================================

/// Owners whose telemetry stores turned content scanning off (`TelemetryOwnersNotScanned`).
pub type TelemetryOwnersNotScanned = HashMap<String, HashSet<String>>;

/// What the settings of a project's telemetry stores leave out of its scans.
#[derive(Debug, Clone, Default)]
pub struct TelemetryLeftOut {
    /// The owners whose store of a kind has its scanning off, in lower case.
    pub not_scanned: TelemetryOwnersNotScanned,
    /// The **Scan Exclusions** of each store that has some, by its [`store_name`].
    pub exclusions: HashMap<String, Vec<String>>,
}

impl TelemetryLeftOut {
    /// The **Scan Exclusions** of the store of `store_kind` that belongs to `owner_id`.
    pub(super) fn exclusions_of(&self, store_kind: &str, owner_id: &str) -> &[String] {
        self.exclusions
            .get(&store_name(store_kind, owner_id))
            .map_or(&[], Vec::as_slice)
    }
}

/// What a scan knows a store by: its kind and its owner, whose id is in lower case (`storeKey`).
pub(super) fn store_name(store_kind: &str, owner_id: &str) -> String {
    format!("{store_kind}|{}", owner_id.to_lowercase())
}

pub(super) fn is_owner_not_scanned(
    not_scanned: &TelemetryOwnersNotScanned,
    store_kind: &str,
    owner_id: &str,
) -> bool {
    not_scanned
        .get(store_kind)
        .is_some_and(|set| set.contains(&owner_id.to_lowercase()))
}

pub(super) fn active_statuses() -> Vec<String> {
    ACTIVE_SUBSCRIPTION_STATUSES
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

/// Lists every project eligible for `DataSecurity:ScanTelemetry` (`listTelemetryScanProjectIds`).
pub async fn telemetry_scan_projects(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let seen_since = now - Duration::minutes(TELEMETRY_SEEN_WINDOW_MINUTES);
    let statuses = active_statuses();
    let mut after = Uuid::nil();
    let mut projects = Vec::new();
    let mut seen = HashSet::new();

    loop {
        let page: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT p."_id"
               FROM "Project" p
               LEFT JOIN "DataSecuritySetting" s
                 ON s."projectId" = p."_id" AND s."deletedAt" IS NULL
               WHERE p."_id" > $1
                 AND COALESCE(s."isTelemetryScanEnabled", true) = true
                 AND p."deletedAt" IS NULL
                 AND p."isBlocked" = false
                 AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($3::text[]))
                 AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($3::text[]))
                 AND (
                   EXISTS (SELECT 1 FROM "Service" WHERE "projectId" = p."_id" AND "deletedAt" IS NULL AND "lastSeenAt" >= $4)
                   OR EXISTS (SELECT 1 FROM "RumApplication" WHERE "projectId" = p."_id" AND "deletedAt" IS NULL AND "lastSeenAt" >= $4)
                 )
               ORDER BY p."_id" ASC
               LIMIT $2"#,
        )
        .bind(after)
        .bind(PROJECTS_PAGE_SIZE)
        .bind(&statuses)
        .bind(seen_since)
        .fetch_all(pool)
        .await?;

        if page.is_empty() {
            break;
        }
        let mut added = 0usize;
        for id in &page {
            if seen.insert(*id) {
                projects.push(*id);
                added += 1;
            }
        }
        if added == 0 || (page.len() as i64) < PROJECTS_PAGE_SIZE {
            break;
        }
        if let Some(&last) = page.last() {
            after = last;
        } else {
            break;
        }
    }

    Ok(projects)
}

/// Whether a project's telemetry may be scanned now (`isProjectTelemetryScannable`).
pub async fn is_project_telemetry_scannable(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let statuses = active_statuses();
    let found: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT p."_id"
           FROM "Project" p
           LEFT JOIN "DataSecuritySetting" s
             ON s."projectId" = p."_id" AND s."deletedAt" IS NULL
           WHERE p."_id" = $1
             AND COALESCE(s."isTelemetryScanEnabled", true) = true
             AND p."deletedAt" IS NULL
             AND p."isBlocked" = false
             AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($2::text[]))
             AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($2::text[]))"#,
    )
    .bind(project_id)
    .bind(&statuses)
    .fetch_optional(pool)
    .await?;
    Ok(found.is_some())
}

/// What the settings of a project's telemetry stores leave out of its scans: the stores whose
/// scanning is off (`getTelemetryOwnersNotScanned`), and what the **Scan Exclusions** of the others
/// name. An error when that cannot be read whole: then nothing may be scanned.
pub async fn telemetry_left_out(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<TelemetryLeftOut, String> {
    type LeftOutRow = (Option<String>, Option<String>, bool, Option<Value>);
    let kinds: Vec<String> = TELEMETRY_KINDS.iter().map(|k| (*k).to_string()).collect();
    let rows: Vec<LeftOutRow> = sqlx::query_as(
        r#"SELECT ds."storeKey", ds."kind", (ds."isContentScanEnabled" = true) IS NOT TRUE,
                  ds."scanExclusions"
           FROM "DataStore" ds
           WHERE ds."projectId" = $1
             AND ds."deletedAt" IS NULL
             AND ds."kind" = ANY($2::text[])
             AND ((ds."isContentScanEnabled" = true) IS NOT TRUE
                  OR ds."scanExclusions" <> '[]'::jsonb)
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&kinds)
    .bind(MAX_TELEMETRY_STORES_LEFT_OUT)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    if (rows.len() as i64) >= MAX_TELEMETRY_STORES_LEFT_OUT {
        return Err(format!(
            "The project has {MAX_TELEMETRY_STORES_LEFT_OUT} or more telemetry stores whose content scanning is off or that exclude something from it, so the scan cannot tell what to leave out."
        ));
    }

    let mut left_out = TelemetryLeftOut::default();
    for (store_key, store_kind, is_off, exclusions) in rows {
        let (Some(store_key), Some(store_kind)) = (store_key, store_kind) else {
            continue;
        };
        let Some(owner_id) = telemetry_store_key_owner(&store_key) else {
            continue;
        };
        if is_off {
            left_out
                .not_scanned
                .entry(store_kind)
                .or_default()
                .insert(owner_id.to_lowercase());
        } else {
            left_out.exclusions.insert(
                store_name(&store_kind, owner_id),
                read_string_list(exclusions.as_ref()),
            );
        }
    }
    Ok(left_out)
}

/// Reads each service's saved metric rotation cursor (`DataSecurityRunner.readMetricCursors`).
pub async fn read_metric_cursors(pool: &PgPool, project_id: Uuid) -> HashMap<String, u64> {
    type MetricCursorRow = (Option<Uuid>, Option<Value>);
    let mut cursors = HashMap::new();
    let rows: Result<Vec<MetricCursorRow>, sqlx::Error> = sqlx::query_as(
        r#"SELECT "serviceId", "contentScanState"
           FROM "DataStore"
           WHERE "projectId" = $1 AND "kind" = $2 AND "deletedAt" IS NULL
           LIMIT 10000"#,
    )
    .bind(project_id)
    .bind(kind::TELEMETRY_METRICS)
    .fetch_all(pool)
    .await;
    match rows {
        Ok(rows) => {
            for (service_id, state) in rows {
                if let (Some(service_id), Some(cursor)) =
                    (service_id, read_metric_rotation_cursor(state.as_ref()))
                {
                    cursors.insert(service_id.to_string().to_lowercase(), cursor);
                }
            }
        }
        Err(error) => {
            tracing::warn!(
                %project_id,
                %error,
                "DataSecurity: could not read where project metrics were read up to; each service's turn starts again"
            );
        }
    }
    cursors
}

// ============================================================================
// Core Telemetry Scanner Engine (`scanProjectTelemetry`)
// ============================================================================

/// Result of scanning one telemetry store of one service/RUM application (`TelemetryStoreScan`).
#[derive(Debug, Clone)]
pub struct TelemetryStoreScan {
    pub service_id: String,
    pub service_name: Option<String>,
    pub kind: &'static str,
    pub result: ContentScanResult,
}

#[derive(Debug)]
pub(super) struct SourceRead {
    pub(super) label: &'static str,
    pub(super) records_in_window: u64,
    pub(super) records_read: u64,
    pub(super) metrics_read: Option<usize>,
}

pub(super) struct StoreSample {
    pub(super) owner_id: String,
    pub(super) kind: &'static str,
    pub(super) is_rum_application: bool,
    /// The places that the store's settings leave out.
    pub(super) exclusions: Vec<String>,
    pub(super) collector: FieldCollector,
    pub(super) location_kinds: HashMap<String, DataStoreLocationKind>,
    pub(super) value_counts: HashMap<String, usize>,
    pub(super) records_by_location: HashMap<String, Vec<Option<FindingSampleRecord>>>,
    pub(super) seen_sessions: HashSet<String>,
    pub(super) reads: Vec<SourceRead>,
    pub(super) warnings: Vec<String>,
    pub(super) rows_read: u64,
    pub(super) bytes_read: u64,
    pub(super) is_complete: bool,
    pub(super) too_many_locations: bool,
    pub(super) out_of_budget: bool,
    pub(super) metric_cursor: Option<u64>,
    pub(super) new_metrics_read: usize,
    pub(super) extra_metric_reads: usize,
    pub(super) max_values_per_location: usize,
    pub(super) is_distinct_values: bool,
    pub(super) seen_values: HashMap<String, HashSet<String>>,
}

impl StoreSample {
    pub(super) fn new(
        owner_id: String,
        kind: &'static str,
        is_rum_application: bool,
        max_values_per_location: usize,
        is_distinct_values: bool,
    ) -> Self {
        Self {
            owner_id,
            kind,
            is_rum_application,
            exclusions: Vec::new(),
            collector: FieldCollector::new(FieldCollectorLimits {
                max_fields: TELEMETRY_SCAN_MAX_LOCATIONS_PER_STORE,
                max_values_per_field: max_values_per_location,
                max_value_length: TELEMETRY_SCAN_MAX_CONVERSATION_VALUE_LENGTH,
                ..FieldCollectorLimits::default()
            }),
            location_kinds: HashMap::new(),
            value_counts: HashMap::new(),
            records_by_location: HashMap::new(),
            seen_sessions: HashSet::new(),
            reads: Vec::new(),
            warnings: Vec::new(),
            rows_read: 0,
            bytes_read: 0,
            is_complete: true,
            too_many_locations: false,
            out_of_budget: false,
            metric_cursor: None,
            new_metrics_read: 0,
            extra_metric_reads: 0,
            max_values_per_location,
            is_distinct_values,
            seen_values: HashMap::new(),
        }
    }

    /// What the scan knows the store by.
    pub(super) fn name(&self) -> String {
        store_name(self.kind, &self.owner_id)
    }

    pub(super) fn warn(&mut self, warning: &str) {
        if !self.warnings.iter().any(|written| written == warning) {
            self.warnings.push(warning.to_string());
        }
    }

    /// Says what was not read, of a scan that is not complete without it.
    pub(super) fn leave_out(&mut self, warning: &str) {
        self.warn(warning);
        self.is_complete = false;
    }

    pub(super) fn add_value(
        &mut self,
        location: &str,
        location_kind: DataStoreLocationKind,
        value: &str,
        bytes_left: &mut u64,
        record: Option<FindingSampleRecord>,
    ) {
        if value.is_empty() {
            return;
        }
        if !self.location_kinds.contains_key(location) {
            // Not one of the places that a scan keeps apart either.
            if is_excluded_location(location, &self.exclusions) {
                return;
            }
            if self.location_kinds.len() >= TELEMETRY_SCAN_MAX_LOCATIONS_PER_STORE {
                self.too_many_locations = true;
                return;
            }
            self.location_kinds
                .insert(location.to_string(), location_kind);
        }
        if self.is_distinct_values {
            let seen = self.seen_values.entry(location.to_string()).or_default();
            if !seen.insert(value.to_string()) {
                return;
            }
        }
        let count = self.value_counts.get(location).copied().unwrap_or(0);
        if count >= self.max_values_per_location {
            return;
        }
        let value_len = value.encode_utf16().count() as u64;
        if *bytes_left < value_len {
            self.out_of_budget = true;
            *bytes_left = 0;
            return;
        }
        *bytes_left -= value_len;
        self.bytes_read += value_len;
        self.value_counts.insert(location.to_string(), count + 1);
        self.collector
            .add_value(&JsString::from(location), FieldValue::from(value));
        self.records_by_location
            .entry(location.to_string())
            .or_default()
            .push(record);
    }
}

pub(super) struct ScanState<'a> {
    pub(super) window: TelemetryReadWindow,
    pub(super) setup: &'a ScanSetup,
    pub(super) per_owner_limit: usize,
    pub(super) max_owners: usize,
    pub(super) bytes_left: u64,
    pub(super) stores: Vec<(String, StoreSample)>,
    pub(super) store_index: HashMap<String, usize>,
    pub(super) left_out: &'a TelemetryLeftOut,
    pub(super) metric_names_as_keys: HashMap<String, bool>,
    pub(super) metric_cursors: &'a HashMap<String, u64>,
    pub(super) listed_with: HashMap<TelemetrySampleSource, Vec<TelemetrySampleSource>>,
    pub(super) owners_listed:
        HashMap<TelemetrySampleSource, Result<Vec<Map<String, Value>>, String>>,
}

impl<'a> ScanState<'a> {
    pub(super) fn sample_mut(
        &mut self,
        source: SourceDefinition,
        owner_id: &str,
    ) -> &mut StoreSample {
        let key = store_name(source.store_kind, owner_id);
        if let Some(&idx) = self.store_index.get(&key) {
            return &mut self.stores[idx].1;
        }
        let mut sample = StoreSample::new(
            owner_id.to_string(),
            source.store_kind,
            source.owner != SampleOwner::Service,
            self.per_owner_limit,
            source.source == TelemetrySampleSource::Metrics,
        );
        sample.exclusions = self
            .left_out
            .exclusions_of(source.store_kind, owner_id)
            .to_vec();
        let idx = self.stores.len();
        self.stores.push((key.clone(), sample));
        self.store_index.insert(key, idx);
        &mut self.stores[idx].1
    }

    /// Says for each of `owner_ids` which of its metrics were not read. Its rotation stays where
    /// the last scan left it, so that the metrics whose turn it was come again.
    fn leave_out_metrics<'m>(
        &mut self,
        source: SourceDefinition,
        owner_ids: impl IntoIterator<Item = &'m str>,
        warning: &str,
    ) {
        for owner_id in owner_ids {
            let cursor = self.last_metric_cursor(owner_id);
            let sample = self.sample_mut(source, owner_id);
            sample.leave_out(warning);
            sample.metric_cursor = cursor;
        }
    }

    /// Where the last scan stopped in the metrics of a service.
    fn last_metric_cursor(&self, owner_id: &str) -> Option<u64> {
        self.metric_cursors.get(&owner_id.to_lowercase()).copied()
    }

    pub(super) fn is_metric_key(&mut self, metric_name: &str) -> bool {
        if let Some(&cached) = self.metric_names_as_keys.get(metric_name) {
            return cached;
        }
        let safe = is_metric_name_a_key(metric_name, &self.setup.custom_detectors);
        self.metric_names_as_keys
            .insert(metric_name.to_string(), safe);
        safe
    }
}

/// The owners a listing leaves out: those whose store of this kind has its scanning off, and of
/// the spans the services whose conversations are restricted. The AI calls of these are listed,
/// their ids and counts only, so that their stores say that they were not read.
pub(super) fn excluded_owners_for(
    source: SourceDefinition,
    not_scanned: &TelemetryOwnersNotScanned,
    restricted: &HashSet<String>,
) -> Vec<String> {
    let mut excluded: HashSet<String> = not_scanned
        .get(source.store_kind)
        .cloned()
        .unwrap_or_default();
    if source.source == TelemetrySampleSource::Traces {
        excluded.extend(restricted.iter().cloned());
    }
    let mut out: Vec<String> = excluded.into_iter().collect();
    out.sort();
    out
}

pub(super) fn read_newest_times(value: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(arr)) = value else {
        return Vec::new();
    };
    arr.iter()
        .map(|v| read_text(Some(v)))
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .collect()
}

pub(super) fn per_owner_cap(
    source: SourceDefinition,
    per_owner_limit: usize,
    owner_count: usize,
) -> usize {
    let max_records = if source.source == TelemetrySampleSource::AiConversations {
        TELEMETRY_SCAN_MAX_CONVERSATIONS_PER_READ
    } else {
        TELEMETRY_SCAN_MAX_RECORDS_PER_READ
    };
    (max_records / owner_count.max(1))
        .min(per_owner_limit.max(1))
        .max(1)
}

pub(super) async fn has_rum_applications(pool: &PgPool, project_id: Uuid) -> bool {
    match sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "_id" FROM "RumApplication" WHERE "projectId" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(found) => found.is_some(),
        Err(error) => {
            tracing::warn!(
                %project_id,
                %error,
                "DataSecurity: could not read whether project has a RUM application; its RUM telemetry is listed all the same"
            );
            true
        }
    }
}

pub(super) async fn list_owners_for_source(
    clickhouse: &ClickHouseClient,
    source: SourceDefinition,
    state: &mut ScanState<'_>,
    restricted: &HashSet<String>,
) -> Result<Vec<Map<String, Value>>, String> {
    if let Some(cached) = state.owners_listed.remove(&source.source) {
        return cached;
    }

    let settings = telemetry_query_settings();
    if let Some(later) = state.listed_with.get(&source.source).cloned() {
        let mut group = vec![source.source];
        group.extend(later);
        let group_with_exclusions: Vec<(TelemetrySampleSource, Vec<String>)> = group
            .iter()
            .map(|&s| {
                (
                    s,
                    excluded_owners_for(s.definition(), &state.left_out.not_scanned, restricted),
                )
            })
            .collect();
        let newest = source.reads_keys_first.then_some(state.per_owner_limit);
        if let Some(stmt) = build_telemetry_owners_of_table_statement(
            state.window,
            &group_with_exclusions,
            state.max_owners,
            newest,
        ) {
            match clickhouse
                .query_statement_json_values(&stmt, &settings)
                .await
            {
                Ok(rows) => {
                    let mut split = split_owners_by_source(&rows, &group);
                    let mine = split.remove(&source.source).unwrap_or_default();
                    for (other_src, other_rows) in split {
                        state.owners_listed.insert(other_src, Ok(other_rows));
                    }
                    return Ok(mine);
                }
                Err(error) => {
                    let msg = error.to_string();
                    for &other_src in &group[1..] {
                        state.owners_listed.insert(other_src, Err(msg.clone()));
                    }
                    return Err(msg);
                }
            }
        }
    }

    let excluded = excluded_owners_for(source, &state.left_out.not_scanned, restricted);
    let newest = source.reads_keys_first.then_some(state.per_owner_limit);
    let stmt = build_telemetry_owners_statement(
        state.window,
        source.source,
        &excluded,
        state.max_owners,
        newest,
    );
    let rows = clickhouse
        .query_statement_json_values(&stmt, &settings)
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .filter_map(|v| v.as_object().cloned())
        .collect())
}

pub(super) async fn sample_source(
    clickhouse: &ClickHouseClient,
    source: SourceDefinition,
    state: &mut ScanState<'_>,
    restricted: &HashSet<String>,
) {
    let owners_rows = match list_owners_for_source(clickhouse, source, state, restricted).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                project_id = %state.window.project_id,
                source = source.source.as_str(),
                %error,
                "DataSecurity: could not list telemetry owners"
            );
            return;
        }
    };

    let mut owner_ids: Vec<String> = Vec::new();
    let mut counts_by_owner: HashMap<String, u64> = HashMap::new();
    let mut times_by_owner: HashMap<String, Vec<String>> = HashMap::new();

    for row in &owners_rows {
        let owner_id = read_text(row.get("ownerId"));
        if !is_js_uuid(&owner_id) {
            continue;
        }
        let lower = owner_id.to_lowercase();
        if is_owner_not_scanned(&state.left_out.not_scanned, source.store_kind, &lower) {
            continue;
        }
        let records = read_count(row.get("records"));
        if records == 0 {
            continue;
        }
        let sample = state.sample_mut(source, &owner_id);
        if source.source.is_service_spans() && restricted.contains(&lower) {
            sample.leave_out(warnings::RESTRICTED_CONVERSATIONS);
            continue;
        }
        owner_ids.push(owner_id.clone());
        counts_by_owner.insert(lower.clone(), records);
        if source.reads_keys_first {
            times_by_owner.insert(lower, read_newest_times(row.get("newestTimes")));
        }
    }

    if owner_ids.is_empty() {
        return;
    }

    let per_owner = per_owner_cap(source, state.per_owner_limit, owner_ids.len());
    let max_records = if source.source == TelemetrySampleSource::AiConversations {
        TELEMETRY_SCAN_MAX_CONVERSATIONS_PER_READ
    } else {
        TELEMETRY_SCAN_MAX_RECORDS_PER_READ
    };
    let mut record_times: Vec<String> = Vec::new();
    if source.reads_keys_first {
        let mut seen_times: HashSet<String> = HashSet::new();
        for owner_id in &owner_ids {
            if let Some(times) = times_by_owner.get(&owner_id.to_lowercase()) {
                for t in times.iter().take(per_owner) {
                    if seen_times.insert(t.clone()) {
                        record_times.push(t.clone());
                    }
                }
            }
        }
    }

    let caps = TelemetrySampleCaps::for_source(
        source.source,
        Some(state.setup.limits.max_bytes_per_object),
    );
    let stmt = build_telemetry_sample_statement(
        state.window,
        source.source,
        &owner_ids,
        per_owner,
        max_records,
        caps,
        &record_times,
    );
    let rows = match clickhouse
        .query_statement_json_values(&stmt, &telemetry_query_settings())
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                project_id = %state.window.project_id,
                source = source.source.as_str(),
                %error,
                "DataSecurity: could not sample telemetry records"
            );
            for owner_id in &owner_ids {
                state
                    .sample_mut(source, owner_id)
                    .leave_out(warnings::unread(source.source));
            }
            return;
        }
    };

    let mut read_by_owner: HashMap<String, u64> = HashMap::new();
    for val in &rows {
        let Some(row) = val.as_object() else {
            continue;
        };
        let owner_id = read_text(row.get("ownerId"));
        if !is_js_uuid(&owner_id) {
            continue;
        }
        let lower = owner_id.to_lowercase();
        // Only the owners the read was for: never one left out of it.
        if !counts_by_owner.contains_key(&lower) {
            continue;
        }
        let record_ref = read_sample_record(row);
        let extracted = read_telemetry_record_values(source.source, row, caps);
        let mut bytes_left = state.bytes_left;
        let sample = state.sample_mut(source, &owner_id);
        if source.source == TelemetrySampleSource::RumSessions {
            let sid = read_text(row.get("readSessionId"));
            if !sid.is_empty() && !sample.seen_sessions.insert(sid) {
                continue;
            }
        }
        sample.rows_read += 1;
        *read_by_owner.entry(lower).or_insert(0) += 1;
        for item in extracted {
            sample.add_value(
                &item.location,
                item.location_kind,
                &item.value,
                &mut bytes_left,
                record_ref.clone(),
            );
        }
        state.bytes_left = bytes_left;
    }

    for owner_id in &owner_ids {
        let lower = owner_id.to_lowercase();
        let records_in_window = counts_by_owner.get(&lower).copied().unwrap_or(0);
        let records_read = read_by_owner.get(&lower).copied().unwrap_or(0);
        let sample = state.sample_mut(source, owner_id);
        sample.reads.push(SourceRead {
            label: source.label,
            records_in_window,
            records_read,
            metrics_read: None,
        });
    }
}

pub(super) fn parse_metrics_rows(rows: &[Value], from_rollup: bool) -> Vec<MetricToRead> {
    let mut metrics = Vec::new();
    for val in rows {
        let Some(obj) = val.as_object() else {
            continue;
        };
        let owner_id = read_text(obj.get("ownerId"));
        let metric_name = read_text(obj.get("metricName"));
        if !is_js_uuid(&owner_id) || metric_name.is_empty() {
            continue;
        }
        let points = read_count(obj.get("points"));
        let newest_secs = read_count(obj.get("newestMinute"));
        let newest_minute_points = read_count(obj.get("newestMinutePoints"));
        if points == 0 || newest_secs == 0 {
            continue;
        }
        let Some(newest_minute) = DateTime::<Utc>::from_timestamp(newest_secs as i64, 0) else {
            continue;
        };
        let first_minute = if from_rollup {
            let first_secs = read_count(obj.get("firstMinute"));
            (first_secs > 0)
                .then(|| DateTime::<Utc>::from_timestamp(first_secs as i64, 0))
                .flatten()
        } else {
            None
        };
        metrics.push(MetricToRead {
            owner_id,
            metric_name,
            points,
            newest_minute,
            newest_minute_points,
            first_minute,
        });
    }
    metrics
}

pub(super) async fn sample_metrics(
    clickhouse: &ClickHouseClient,
    source: SourceDefinition,
    state: &mut ScanState<'_>,
) {
    let excluded = excluded_owners_for(source, &state.left_out.not_scanned, &HashSet::new());
    let owners_stmt = build_telemetry_owners_statement(
        state.window,
        TelemetrySampleSource::Metrics,
        &excluded,
        state.max_owners,
        None,
    );
    let settings = telemetry_query_settings();
    let owners_rows = match clickhouse
        .query_statement_json_values(&owners_stmt, &settings)
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                project_id = %state.window.project_id,
                %error,
                "DataSecurity: could not list metric owners"
            );
            return;
        }
    };

    let mut owner_ids: Vec<String> = Vec::new();
    let mut counts_by_owner: HashMap<String, u64> = HashMap::new();
    for val in &owners_rows {
        let Some(row) = val.as_object() else {
            continue;
        };
        let owner_id = read_text(row.get("ownerId"));
        if !is_js_uuid(&owner_id) {
            continue;
        }
        let lower = owner_id.to_lowercase();
        if is_owner_not_scanned(&state.left_out.not_scanned, source.store_kind, &lower) {
            continue;
        }
        let records = read_count(row.get("records"));
        if records == 0 {
            continue;
        }
        // A store's state is written whole after each scan, so a store whose next metrics are
        // not read keeps where the last scan stopped.
        let cursor = state.last_metric_cursor(&owner_id);
        state.sample_mut(source, &owner_id).metric_cursor = cursor;
        owner_ids.push(owner_id);
        counts_by_owner.insert(lower, records);
    }
    if owner_ids.is_empty() {
        return;
    }

    let Some((metrics_list, from_rollup)) =
        list_metrics(clickhouse, state.window, &owner_ids).await
    else {
        state.leave_out_metrics(
            source,
            owner_ids.iter().map(String::as_str),
            warnings::unread(source.source),
        );
        return;
    };

    let plan = plan_metrics_to_read(
        &metrics_list,
        TELEMETRY_SCAN_METRIC_SHARE_PER_OWNER,
        TELEMETRY_SCAN_MAX_METRICS_PER_READ,
        metric_turn(state.window.until),
        from_rollup.then(|| new_metric_since(state.window.until)),
        state.metric_cursors,
    );

    for owner_id in &owner_ids {
        let lower = owner_id.to_lowercase();
        let sample = state.sample_mut(source, owner_id);
        if let Some(&cursor) = plan.cursors.get(&lower) {
            sample.metric_cursor = Some(cursor);
        }
        sample.new_metrics_read = plan.new_metrics_read.get(&lower).copied().unwrap_or(0);
        sample.extra_metric_reads = plan.extra_reads.get(&lower).copied().unwrap_or(0);
    }

    // The ordinary metrics in reads of a hundred, those of many series in reads of a branch each.
    let (large, ordinary): (Vec<MetricToRead>, Vec<MetricToRead>) = plan
        .metrics
        .into_iter()
        .partition(|metric| metric.newest_minute_points > TELEMETRY_SCAN_MAX_BATCHED_METRIC_POINTS);
    let reads: Vec<(&[MetricToRead], bool)> = ordinary
        .chunks(TELEMETRY_SCAN_METRICS_PER_STATEMENT)
        .map(|metrics| (metrics, false))
        .chain(
            large
                .chunks(TELEMETRY_SCAN_LARGE_METRICS_PER_STATEMENT)
                .map(|metrics| (metrics, true)),
        )
        .collect();

    let caps = TelemetrySampleCaps::for_source(
        TelemetrySampleSource::Metrics,
        Some(state.setup.limits.max_bytes_per_object),
    );
    let per_metric = TELEMETRY_SCAN_MAX_SERIES_PER_METRIC.min(state.per_owner_limit.max(1));
    let mut read_by_owner: HashMap<String, u64> = HashMap::new();
    let mut metrics_by_owner: HashMap<String, usize> = HashMap::new();

    for (index, &(metrics, is_large)) in reads.iter().enumerate() {
        if Utc::now() >= state.setup.limits.deadline || state.bytes_left == 0 {
            state.leave_out_metrics(
                source,
                reads[index..]
                    .iter()
                    .flat_map(|(metrics, _)| owners_of(metrics)),
                warnings::METRICS_OUT_OF_BUDGET,
            );
            break;
        }
        let build = if is_large {
            build_telemetry_large_metric_sample_statement
        } else {
            build_telemetry_metric_sample_statement
        };
        let stmt = build(
            state.window,
            metrics,
            per_metric,
            caps,
            &state.setup.custom_detectors,
        );
        match clickhouse
            .query_statement_json_values(&stmt, &settings)
            .await
        {
            Ok(rows) => {
                for owner_id in owners_of(metrics) {
                    *metrics_by_owner.entry(owner_id.to_lowercase()).or_insert(0) += 1;
                }
                ingest_metric_rows(source, &rows, caps, state, &mut read_by_owner);
            }
            Err(error) => {
                tracing::error!(
                    project_id = %state.window.project_id,
                    is_large,
                    %error,
                    "DataSecurity: could not sample a batch of metrics"
                );
                state.leave_out_metrics(source, owners_of(metrics), warnings::SOME_METRICS_UNREAD);
            }
        }
    }

    for owner_id in &owner_ids {
        let lower = owner_id.to_lowercase();
        state.sample_mut(source, owner_id).reads.push(SourceRead {
            label: source.label,
            records_in_window: counts_by_owner.get(&lower).copied().unwrap_or(0),
            records_read: read_by_owner.get(&lower).copied().unwrap_or(0),
            metrics_read: Some(metrics_by_owner.get(&lower).copied().unwrap_or(0)),
        });
    }
}

/// The service of each of `metrics`.
fn owners_of(metrics: &[MetricToRead]) -> impl Iterator<Item = &str> {
    metrics.iter().map(|metric| metric.owner_id.as_str())
}

/// The metrics of the services in `owner_ids`, and whether they come from the per-minute
/// rollup: where that is missing, busy or empty, the data points say the same. `None` when
/// neither could be read.
async fn list_metrics(
    clickhouse: &ClickHouseClient,
    window: TelemetryReadWindow,
    owner_ids: &[String],
) -> Option<(Vec<MetricToRead>, bool)> {
    for from_rollup in [true, false] {
        let stmt = build_telemetry_metrics_statement(
            window,
            owner_ids,
            TELEMETRY_SCAN_MAX_METRICS_LISTED_PER_OWNER,
            TELEMETRY_SCAN_MAX_METRICS_LISTED,
            from_rollup,
        );
        match clickhouse
            .query_statement_json_values(&stmt, &telemetry_query_settings())
            .await
        {
            Ok(rows) if from_rollup && rows.is_empty() => {}
            Ok(rows) => return Some((parse_metrics_rows(&rows, from_rollup), from_rollup)),
            Err(error) => {
                tracing::warn!(
                    project_id = %window.project_id,
                    from_rollup,
                    %error,
                    "DataSecurity: could not list metrics for telemetry scan"
                );
            }
        }
    }
    None
}

pub(super) fn ingest_metric_rows(
    source: SourceDefinition,
    rows: &[Value],
    caps: TelemetrySampleCaps,
    state: &mut ScanState<'_>,
    read_by_owner: &mut HashMap<String, u64>,
) {
    for val in rows {
        let Some(row) = val.as_object() else {
            continue;
        };
        let owner_id = read_text(row.get("ownerId"));
        if !is_js_uuid(&owner_id) {
            continue;
        }
        let lower = owner_id.to_lowercase();
        if is_owner_not_scanned(&state.left_out.not_scanned, source.store_kind, &lower) {
            continue;
        }
        let mut record_ref = read_sample_record(row);
        let metric_name = read_text(row.get("readMetricName"));
        if !metric_name.is_empty() && !state.is_metric_key(&metric_name) {
            if let Some(rec) = record_ref.as_mut() {
                rec.metric_name = None;
            }
        }
        let extracted = read_telemetry_record_values(TelemetrySampleSource::Metrics, row, caps);
        let mut bytes_left = state.bytes_left;
        let sample = state.sample_mut(source, &owner_id);
        sample.rows_read += 1;
        *read_by_owner.entry(lower).or_insert(0) += 1;
        for item in extracted {
            // Never keep metricName on a finding in the metric's own name.
            let rec = if item.location == METRIC_NAME_LOCATION {
                record_ref.as_ref().map(|r| FindingSampleRecord {
                    metric_name: None,
                    ..r.clone()
                })
            } else {
                record_ref.clone()
            };
            sample.add_value(
                &item.location,
                item.location_kind,
                &item.value,
                &mut bytes_left,
                rec,
            );
        }
        state.bytes_left = bytes_left;
    }
}

/// The services and the RUM applications that a scan's telemetry belongs to, as they are now.
#[derive(Debug, Default)]
pub(super) struct TelemetryOwners {
    /// The name of each one there is, by its id in lower case; none of one without a name.
    names: HashMap<String, Option<String>>,
    are_services_read: bool,
    are_applications_read: bool,
}

impl TelemetryOwners {
    pub(super) fn name_of(&self, sample: &StoreSample) -> Option<String> {
        self.names
            .get(&sample.owner_id.to_lowercase())
            .cloned()
            .flatten()
    }

    /// Whether the owner of `sample` was deleted. One that could not be looked up is not said
    /// to be.
    pub(super) fn is_gone(&self, sample: &StoreSample) -> bool {
        let is_read = if sample.is_rum_application {
            self.are_applications_read
        } else {
            self.are_services_read
        };
        is_read && !self.names.contains_key(&sample.owner_id.to_lowercase())
    }

    /// Adds the names that `sql` finds for `ids`, and says whether it could be read.
    async fn add_names(
        &mut self,
        pool: &PgPool,
        project_id: Uuid,
        sql: &'static str,
        ids: &[Uuid],
    ) -> bool {
        if ids.is_empty() {
            return true;
        }
        match sqlx::query_as::<_, (Uuid, Option<String>)>(sql)
            .bind(project_id)
            .bind(ids)
            .fetch_all(pool)
            .await
        {
            Ok(rows) => {
                self.names.extend(rows.into_iter().map(|(id, name)| {
                    let name = name.filter(|name| !name.trim().is_empty());
                    (id.to_string(), name)
                }));
                true
            }
            Err(error) => {
                tracing::warn!(
                    %project_id,
                    %error,
                    "DataSecurity: could not read the names of what the scanned telemetry belongs to"
                );
                false
            }
        }
    }
}

pub(super) async fn read_owners(
    pool: &PgPool,
    project_id: Uuid,
    stores: &[(String, StoreSample)],
) -> TelemetryOwners {
    let mut service_ids: Vec<Uuid> = Vec::new();
    let mut rum_ids: Vec<Uuid> = Vec::new();
    for (_, sample) in stores {
        let Ok(id) = Uuid::parse_str(&sample.owner_id) else {
            continue;
        };
        let ids = if sample.is_rum_application {
            &mut rum_ids
        } else {
            &mut service_ids
        };
        if !ids.contains(&id) {
            ids.push(id);
        }
    }

    let mut owners = TelemetryOwners::default();
    owners.are_services_read = owners
        .add_names(
            pool,
            project_id,
            r#"SELECT "_id", "name" FROM "Service"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
            &service_ids,
        )
        .await;
    owners.are_applications_read = owners
        .add_names(
            pool,
            project_id,
            r#"SELECT "_id", "name" FROM "RumApplication"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
            &rum_ids,
        )
        .await;
    owners
}
