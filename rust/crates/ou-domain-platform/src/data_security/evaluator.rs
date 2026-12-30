//! Working out what is true of a project's stores, and what is wrong (Node's
//! `Server/Utils/DataSecurity/DataSecurityEvaluator.ts` at `9d77202ce4e`).
//!
//! Run after every scan and configuration read, after a person changes anything that decides a
//! check, and once a day for every project. For each store, from what its scans found lately and
//! what its configuration says:
//!
//! 1. its sensitivity and data types - a person's override wins;
//! 2. its exposure, and whose data it holds;
//! 3. every applicable check, with the project's check settings and residency rules;
//! 4. its issues, opened, updated and resolved;
//! 5. its summary - open issues, worst severity, risk - for every list, and for the workflows that
//!    wait for a change of the store ([`super::store_row`]).
//!
//! Flows and copies are worked out first, because a copy of production data is evidence for a
//! check. What a store's issues start when they open or become worse - alerts, incidents, cases,
//! risk, the owners' email, OneUptime AI's work - starts as soon as that store is through, in jobs
//! of its own ([`super::opened_issues`]), as the alert of an issue that closes is resolved in one
//! ([`super::issue_alerts`]). Then every identity the stores' grants name is worked out from them,
//! and the project's Entity Criticality lists the stores that turned out to be sensitive.

use super::access::{read_access, AccessRow};
use super::ai::jobs::queue_telemetry_fixes;
use super::checks::{
    custom_data_type_id, evaluate_checks, telemetry_check_of_data_type, CheckInput, CheckResult,
    CheckedFinding, EvaluatedCheck,
};
use super::cloud::principal_type;
use super::content_scan::findings::password_fields_of;
use super::entity_criticality::list_sensitive_stores;
use super::flows::{compute_project_flows, flow_kind};
use super::identities::{build_identities, write_identities, IdentityStore};
use super::integrations::{
    is_automatic_ai_on, DATA_SECURITY_DETECTION_SOURCE, DATA_STORE_ENTITY_TYPE,
};
use super::jobs::queue_issue_grouping;
use super::kinds::{data_store_entity_value, family, kind_info};
use super::opened_issues;
use super::posture::{access_uses_of, exposure, exposure_of, Posture, ACCESS};
use super::reconciler::{
    status, ExistingIssue, ReconcileInput, ReconcileOutput, Reconciler, ISSUE_COLUMNS,
};
use super::risk::{
    is_residency_judged, residency_violations, store_sensitivity, subject_countries, ResidencyRule,
    ResidencyStore, Sensitivity, SensitivityFinding, Severity, StoreSensitivity,
};
use super::row_changes::is_seen_since;
use super::settings::settings_of;
use super::store::{read_stores, Store, MAX_STORES_PER_EVALUATION};
use super::store_row::StoreRow;
use crate::data_observability::personal_data_columns::read_new_personal_data_columns;
use crate::security_entity_risk::score::entity_risk_key;
use chrono::{DateTime, Duration, Utc};
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// A project's own data type: what it is called, and what it makes a store.
#[derive(Debug, Clone)]
struct CustomDataType {
    name: String,
    sensitivity: Option<Sensitivity>,
    category: String,
}

/// What an evaluation reads of one store beside its row (`StoreFacts`).
#[derive(Debug, Default)]
struct StoreFacts {
    /// Since when a scan must have seen a finding that counts.
    counted_since: DateTime<Utc>,
    findings: Vec<SensitivityFinding>,
    unscrubbed: BTreeSet<String>,
    /// A telemetry store's data types a scrub rule hides at ingest.
    contained: BTreeSet<String>,
    has_owner: bool,
    readers: HashSet<String>,
    /// Whether these are all of them.
    is_every_reader_known: bool,
    /// The readers not used in 90 days, by the name people know them by.
    unused_readers: BTreeMap<String, String>,
    /// Of which types of identities it is not known when they last used their access.
    unread_uses_of: Vec<&'static str>,
    copied_from: Option<String>,
    ai_providers: Vec<String>,
    has_recent_security_activity: bool,
    issues: Vec<ExistingIssue>,
}

/// The project's check settings (`readCheckSettings`).
#[derive(Debug, Default)]
struct CheckSettings {
    disabled: HashSet<String>,
    overrides: HashMap<String, Severity>,
}

/// What one evaluation did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EvaluationResult {
    /// The stores evaluated.
    pub stores: usize,
    /// The issues that opened, or opened again.
    pub opened: usize,
    /// The issues that resolved.
    pub closed: usize,
}

type Facts = HashMap<Uuid, StoreFacts>;
/// A custom data type's id, name, sensitivity and category.
type CustomTypeRow = (Uuid, Option<String>, Option<String>, Option<String>);
/// A flow's kind, the stores it goes from and to, and where else it goes.
type FlowRow = (String, Option<Uuid>, Option<Uuid>, Option<String>);
/// A residency rule's name, data categories, subjects' countries and allowed regions.
type ResidencyRuleRow = (Option<String>, Option<Value>, Option<Value>, Option<Value>);

/// `evaluateProject`: every store of the project, its checks and its issues. Does nothing for a
/// project that turned its checks off.
pub async fn evaluate_project(
    deps: &ExecutorDeps,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<EvaluationResult, String> {
    let pool = &deps.pool;
    let settings = settings_of(&deps.service, pool, project_id).await?;
    if !settings.is_configuration_scan_enabled {
        // Checks are off for the project: nothing new opens, nothing closes.
        return Ok(EvaluationResult::default());
    }
    let failed = |error: sqlx::Error| error.to_string();
    let stores = read_stores(pool, project_id).await.map_err(failed)?;
    if stores.is_empty() {
        // The last store's entry goes with it.
        list_sensitive_stores(deps, project_id).await;
        return Ok(EvaluationResult::default());
    }
    // Flows and copies first: a copy of production data is a check's evidence, and so is when a
    // service last used a store.
    let scan_interval = Duration::hours(settings.content_scan_interval_in_hours);
    let clickhouse = deps.clickhouse.as_ref();
    let calls = compute_project_flows(pool, clickhouse, project_id, &stores, scan_interval, now)
        .await
        .unwrap_or_else(|error| {
            tracing::error!(
                "DataSecurity: could not work out flows of project {project_id}: {error}"
            );
            None
        });
    let mut facts: Facts = stores
        .iter()
        .map(|store| {
            let facts = StoreFacts {
                counted_since: store.counted_since(now, scan_interval),
                ..StoreFacts::default()
            };
            (store.id, facts)
        })
        .collect();
    let custom = read_custom_types(pool, project_id).await.map_err(failed)?;
    let names: HashMap<String, String> = custom
        .iter()
        .filter(|(_, custom)| !custom.name.is_empty())
        .map(|(id, custom)| (id.clone(), custom.name.clone()))
        .collect();
    read_findings(pool, project_id, &custom, &mut facts)
        .await
        .map_err(failed)?;
    read_owners(pool, project_id, &mut facts)
        .await
        .map_err(failed)?;
    let grants = read_grants(pool, project_id, &stores, &mut facts)
        .await
        .map_err(failed)?;
    read_flows(pool, project_id, &stores, &mut facts)
        .await
        .map_err(failed)?;
    read_issues(pool, project_id, &mut facts)
        .await
        .map_err(failed)?;
    read_security_activity(pool, project_id, &stores, now, &mut facts)
        .await
        .map_err(failed)?;
    let checks = read_check_settings(pool, project_id)
        .await
        .map_err(failed)?;
    let residency = read_residency_rules(pool, project_id)
        .await
        .map_err(failed)?;
    let is_ai_working = is_automatic_ai_on(pool, project_id).await.map_err(failed)?;

    let (mut opened, mut closed) = (0, 0);
    // Each store as this evaluation found it, for the identities that reach it.
    let mut evaluated: HashMap<Uuid, IdentityStore> = HashMap::new();
    for store in &stores {
        let Some(facts) = facts.get(&store.id) else {
            continue;
        };
        let evaluation = StoreEvaluation {
            project_id,
            store,
            last_activity_at: match &calls {
                Some(calls) => calls.last_use(store.id, store.last_activity_at, now),
                None => store.last_activity_at,
            },
            facts,
            checks: &checks,
            residency: &residency,
            names: &names,
            tells_owners: settings.notify_owners,
            is_ai_working,
            now,
        };
        match evaluation.run(deps).await {
            Ok((output, sensitivity, computed)) => {
                evaluated.insert(
                    store.id,
                    IdentityStore {
                        sensitivity,
                        data_type_ids: computed.data_type_ids,
                        estimated_records: store.estimated_records,
                        provider: store.provider.clone(),
                    },
                );
                opened += output.opened.len();
                closed += output.closed;
            }
            Err(error) => {
                tracing::error!(
                    "DataSecurity: could not evaluate store {}: {error}",
                    store.id
                );
            }
        }
    }
    // Who can reach the stores, one identity at a time.
    let identities = build_identities(&grants, &evaluated, now);
    if let Err(error) = write_identities(pool, project_id, &identities, now).await {
        tracing::error!(
            "DataSecurity: could not work out the identities of project {project_id}: {error}"
        );
    }
    // Whether an issue opened or not.
    list_sensitive_stores(deps, project_id).await;
    // The issues one mistake made, grouped by what made them, a little after.
    queue_issue_grouping(pool, project_id).await;
    // Services still leaking sensitive data to telemetry get one combined code-fix proposal each.
    queue_telemetry_fixes(pool, project_id).await;
    Ok(EvaluationResult {
        stores: evaluated.len(),
        opened,
        closed,
    })
}

/// One store's evaluation (`evaluateStore`).
struct StoreEvaluation<'a> {
    project_id: Uuid,
    store: &'a Store,
    /// When a service was last seen using it, by now.
    last_activity_at: Option<DateTime<Utc>>,
    facts: &'a StoreFacts,
    checks: &'a CheckSettings,
    residency: &'a [ResidencyRule],
    names: &'a HashMap<String, String>,
    tells_owners: bool,
    is_ai_working: bool,
    now: DateTime<Utc>,
}

impl StoreEvaluation<'_> {
    async fn run(
        &self,
        deps: &ExecutorDeps,
    ) -> Result<(ReconcileOutput, Sensitivity, StoreSensitivity), String> {
        let (store, facts, now) = (self.store, self.facts, self.now);
        let computed = store_sensitivity(&facts.findings);
        let sensitivity = store
            .sensitivity_override
            .as_deref()
            .and_then(Sensitivity::parse)
            .unwrap_or(computed.sensitivity);
        let posture = store.facts();
        let exposure = exposure_of(&posture, Some(&store.kind));
        // Who can reach it was read only by a cloud's own API.
        let is_access_read = posture.is_from_cloud_api();
        let countries = subject_countries(&computed.data_type_ids);
        let placed = ResidencyStore {
            region: store.region.clone(),
            replication_regions: posture.list("replicationRegions").unwrap_or_default(),
            data_categories: computed.data_categories.clone(),
            subject_countries: countries.clone(),
        };
        let is_placed = store
            .region
            .as_ref()
            .is_some_and(|region| !region.is_empty())
            && posture.is_whole("replicationRegions");
        let is_telemetry =
            kind_info(&store.kind).is_some_and(|info| info.family == family::TELEMETRY);
        let input = CheckInput {
            kind: &store.kind,
            environment: &store.environment,
            sensitivity,
            data_type_ids: &computed.data_type_ids,
            posture: &posture,
            is_public_by_design: store.is_public_by_design,
            has_owner: facts.has_owner,
            last_activity_at: self.last_activity_at,
            reader_count: is_access_read.then_some(facts.readers.len()),
            is_every_reader_known: facts.is_every_reader_known,
            unused_reader_names: is_access_read.then(|| {
                let mut names: Vec<String> = facts.unused_readers.values().cloned().collect();
                names.sort();
                names
            }),
            is_every_use_known: facts.unread_uses_of.is_empty(),
            copied_from_production_store_name: facts.copied_from.as_deref(),
            unscrubbed_data_type_ids: if is_telemetry {
                facts.unscrubbed.iter().cloned().collect()
            } else {
                Vec::new()
            },
            data_type_names: self.names,
            ai_providers_reached: facts.ai_providers.clone(),
            is_ai_data: store.is_ai_data,
            residency_violations: residency_violations(self.residency, &placed),
            is_every_region_known: is_placed || !is_residency_judged(self.residency, &placed),
            plaintext_password_fields: password_fields_of(
                store.content_scan_state.as_ref().and_then(Value::as_object),
            ),
            // Only a store whose tables are collected can say: the others have no columns to
            // judge.
            new_personal_data_columns: store.table_health_collected_at.map(|_| {
                read_new_personal_data_columns(store.new_personal_data_columns.as_ref(), now)
                    .iter()
                    .map(|found| format!("{} ({})", found.column, found.data_type))
                    .collect()
            }),
            now,
        };
        let mut checks = evaluate_checks(&input, &self.checks.disabled, &self.checks.overrides);
        if exposure == exposure::UNKNOWN {
            keep_severity_of_exposure(&mut checks, &facts.issues, &self.checks.overrides);
        }
        let unread = posture.list("readWarnings").unwrap_or_default();
        // A telemetry check whose data only a scrub rule hides is contained, not fixed.
        let contained: HashSet<&'static str> = if is_telemetry {
            facts
                .contained
                .iter()
                .map(|id| telemetry_check_of_data_type(id))
                .collect()
        } else {
            HashSet::new()
        };
        let reconciler = Reconciler {
            service: &deps.service,
            pool: &deps.pool,
        };
        let output = reconciler
            .reconcile_store(&ReconcileInput {
                project_id: self.project_id,
                data_store_id: store.id,
                sensitivity,
                exposure,
                estimated_records: store.estimated_records,
                is_production: store.is_production(),
                has_recent_security_activity: facts.has_recent_security_activity,
                data_type_ids: &computed.data_type_ids,
                checks: &checks,
                unread: &unread,
                existing: &facts.issues,
                contained_check_ids: &contained,
                tells_owners: self.tells_owners,
                is_ai_working: self.is_ai_working,
                now,
            })
            .await;
        let row = StoreRow {
            service: Some(&deps.service),
            pool: &deps.pool,
            id: store.id,
            project_id: Some(self.project_id),
        };
        let written = row
            .write(json!({
                "sensitivity": computed.sensitivity.as_str(),
                "dataTypeIds": computed.data_type_ids,
                "dataCategories": computed.data_categories,
                "subjectCountries": countries,
                "exposure": exposure,
                "findingCount": i32::try_from(facts.findings.len()).unwrap_or(i32::MAX),
                "openIssueCount": i32::try_from(output.open_issue_count).unwrap_or(i32::MAX),
                "highestIssueSeverity": output.highest_severity.map(Severity::as_str),
                "riskScore": i32::try_from(output.highest_risk_score).unwrap_or(i32::MAX),
                "lastActivityAt": self.last_activity_at,
            }))
            .await;
        let starting = [output.opened.as_slice(), output.worse.as_slice()].concat();
        opened_issues::start(&deps.pool, store.id, &starting).await;
        written.map_err(|error| error.to_string())?;
        Ok((output, sensitivity, computed))
    }
}

/// Secrets weigh more in a store that others can reach. While nobody could read whether they can,
/// an open issue about them keeps the severity it had, unless the project set its own.
fn keep_severity_of_exposure(
    checks: &mut [EvaluatedCheck],
    issues: &[ExistingIssue],
    overrides: &HashMap<String, Severity>,
) {
    const CHECK: &str = "secrets-stored";
    let known = issues
        .iter()
        .find(|issue| issue.check_id == CHECK && issue.status == status::OPEN)
        .and_then(|issue| Severity::parse(&issue.severity));
    if overrides.contains_key(CHECK) {
        return;
    }
    for checked in checks
        .iter_mut()
        .filter(|checked| checked.check.id == CHECK)
    {
        if matches!(checked.result, CheckResult::Fail { .. }) {
            checked.severity = checked.severity.max(known);
        }
    }
}

async fn read_custom_types(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<HashMap<String, CustomDataType>, sqlx::Error> {
    let rows: Vec<CustomTypeRow> = sqlx::query_as(
        r#"SELECT "_id", "name", "sensitivity", "category" FROM "DataSecurityCustomDataType"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL LIMIT 500"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, name, sensitivity, category)| {
            Some((
                custom_data_type_id(&id.to_string()),
                CustomDataType {
                    name: name.unwrap_or_default(),
                    sensitivity: Sensitivity::parse(&sensitivity?),
                    category: category.filter(|category| !category.is_empty())?,
                },
            ))
        })
        .collect())
}

#[derive(Debug)]
struct FindingRow {
    data_store_id: Uuid,
    data_type_id: String,
    confidence: String,
    is_scrubbed: bool,
    match_count: i32,
    is_confirmed: bool,
    is_ai_suggested: bool,
    fixed_at: Option<DateTime<Utc>>,
    last_seen_at: DateTime<Utc>,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for FindingRow {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            data_store_id: row.try_get("dataStoreId")?,
            data_type_id: row.try_get("dataTypeId")?,
            confidence: row.try_get("confidence")?,
            is_scrubbed: row.try_get("isScrubbed")?,
            match_count: row.try_get("matchCount")?,
            is_confirmed: row.try_get("isConfirmed")?,
            is_ai_suggested: row.try_get("isAiSuggested")?,
            fixed_at: row.try_get("fixedAt")?,
            last_seen_at: row.try_get("lastSeenAt")?,
        })
    }
}

async fn read_findings(
    pool: &PgPool,
    project_id: Uuid,
    custom: &HashMap<String, CustomDataType>,
    facts: &mut Facts,
) -> Result<(), sqlx::Error> {
    let since = facts.values().map(|facts| facts.counted_since).min();
    let findings: Vec<FindingRow> = sqlx::query_as(
        r#"SELECT "dataStoreId", "dataTypeId", "confidence", "isScrubbed", "matchCount",
                  "isConfirmed", "isAiSuggested", "fixedAt", "lastSeenAt"
           FROM "DataStoreFinding"
           WHERE "projectId" = $1 AND "isSuppressed" = false AND "lastSeenAt" >= $2
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT $3"#,
    )
    .bind(project_id)
    .bind(since)
    .bind(MAX_STORES_PER_EVALUATION * 20)
    .fetch_all(pool)
    .await?;
    for finding in findings {
        let Some(facts) = facts.get_mut(&finding.data_store_id) else {
            continue;
        };
        if finding.last_seen_at < facts.counted_since {
            continue;
        }
        let checked = CheckedFinding {
            confidence: Some(&finding.confidence),
            match_count: i64::from(finding.match_count),
            is_confirmed: finding.is_confirmed,
            is_ai_suggested: finding.is_ai_suggested,
            is_scrubbed: finding.is_scrubbed,
            is_fixed: finding.fixed_at.is_some(),
        };
        if finding.data_type_id.is_empty() || !checked.is_counted() {
            continue;
        }
        // Only a telemetry store's findings are scrubbed.
        if checked.is_unscrubbed_telemetry() {
            facts.unscrubbed.insert(finding.data_type_id.clone());
        } else if checked.is_contained_telemetry() {
            facts.contained.insert(finding.data_type_id.clone());
        }
        let custom = custom.get(&finding.data_type_id);
        facts.findings.push(SensitivityFinding {
            confidence: finding.confidence,
            custom_sensitivity: custom.and_then(|custom| custom.sensitivity),
            custom_category: custom.map(|custom| custom.category.clone()),
            data_type_id: finding.data_type_id,
        });
    }
    Ok(())
}

async fn read_owners(
    pool: &PgPool,
    project_id: Uuid,
    facts: &mut Facts,
) -> Result<(), sqlx::Error> {
    let owned: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "dataStoreId" FROM "DataStoreOwnerUser"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "dataStoreId" IS NOT NULL
           UNION
           SELECT "dataStoreId" FROM "DataStoreOwnerTeam"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "dataStoreId" IS NOT NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    for store_id in owned {
        if let Some(facts) = facts.get_mut(&store_id) {
            facts.has_owner = true;
        }
    }
    Ok(())
}

/// The most grants one evaluation reads.
const MAX_GRANTS_PER_EVALUATION: i64 = MAX_STORES_PER_EVALUATION * 20;

/// `readAccess`: the identities that read each store, and the ones of them not used in 90 days,
/// for its checks - and every grant of a store this evaluation reads, for the identities. A
/// grant the store's last read could not ask for is known, but not counted: whether it is still
/// so is what nobody could tell.
async fn read_grants(
    pool: &PgPool,
    project_id: Uuid,
    stores: &[Store],
    facts: &mut Facts,
) -> Result<Vec<AccessRow>, sqlx::Error> {
    let rows = read_access(pool, project_id, MAX_GRANTS_PER_EVALUATION).await?;
    let is_every_row_read =
        i64::try_from(rows.len()).unwrap_or(i64::MAX) < MAX_GRANTS_PER_EVALUATION;
    // Since when a store's grants must have been seen to count, where not all were asked for.
    let mut counted_since: HashMap<Uuid, DateTime<Utc>> = HashMap::new();
    for store in stores {
        let posture = store.facts();
        if let Some(facts) = facts.get_mut(&store.id) {
            let is_whole = posture.is_whole(ACCESS);
            facts.is_every_reader_known = is_whole && is_every_row_read;
            facts.unread_uses_of = [principal_type::USER, principal_type::ROLE]
                .into_iter()
                .filter(|principal_type| !posture.is_whole(&access_uses_of(principal_type)))
                .collect();
            if let Some(read_at) = read_at(&posture).filter(|_| !is_whole) {
                counted_since.insert(store.id, read_at);
            }
        }
    }
    let mut grants = Vec::new();
    for row in rows {
        let Some(facts) = facts.get_mut(&row.data_store_id) else {
            continue;
        };
        if row.principal.is_empty() {
            continue;
        }
        let is_counted = row.is_seen_in_traces
            || counted_since
                .get(&row.data_store_id)
                .is_none_or(|since| is_seen_since(row.last_seen_at, *since));
        if !row.is_public && is_counted {
            facts.readers.insert(row.principal.clone());
            let is_use_known = row
                .principal_type
                .as_deref()
                .is_none_or(|principal_type| !facts.unread_uses_of.contains(&principal_type));
            if row.is_unused && is_use_known {
                let name = row
                    .principal_name
                    .clone()
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| row.principal.clone());
                facts.unused_readers.insert(row.principal.clone(), name);
            }
        }
        grants.push(row);
    }
    Ok(grants)
}

/// When a store's posture was read.
fn read_at(posture: &Posture) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(posture.text("readAt")?)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

async fn read_flows(
    pool: &PgPool,
    project_id: Uuid,
    stores: &[Store],
    facts: &mut Facts,
) -> Result<(), sqlx::Error> {
    // Only a production store's copies are evidence that production data was copied.
    let production: HashMap<Uuid, &str> = stores
        .iter()
        .filter(|store| store.is_production())
        .map(|store| (store.id, store.name()))
        .collect();
    let flows: Vec<FlowRow> = sqlx::query_as(
        r#"SELECT "kind", "sourceDataStoreId", "destinationDataStoreId", "destination"
           FROM "DataSecurityFlow"
           WHERE "projectId" = $1 AND "kind" IN ('Copy', 'AI Provider') AND "deletedAt" IS NULL
           ORDER BY "createdAt", "_id" LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_STORES_PER_EVALUATION * 10)
    .fetch_all(pool)
    .await?;
    for (kind, source, destination_store, destination) in flows {
        if kind == flow_kind::COPY {
            if let (Some(name), Some(facts)) = (
                source.and_then(|id| production.get(&id)),
                destination_store.and_then(|id| facts.get_mut(&id)),
            ) {
                facts.copied_from = Some((*name).to_string());
            }
        } else if let (Some(provider), Some(facts)) = (
            destination.filter(|provider| !provider.is_empty()),
            source.and_then(|id| facts.get_mut(&id)),
        ) {
            if !facts.ai_providers.contains(&provider) {
                facts.ai_providers.push(provider);
            }
        }
    }
    Ok(())
}

async fn read_issues(
    pool: &PgPool,
    project_id: Uuid,
    facts: &mut Facts,
) -> Result<(), sqlx::Error> {
    let sql = format!(
        r#"SELECT {ISSUE_COLUMNS} FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL LIMIT $2"#
    );
    let issues: Vec<ExistingIssue> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(MAX_STORES_PER_EVALUATION * 40)
        .fetch_all(pool)
        .await?;
    for issue in issues {
        if let Some(facts) = facts.get_mut(&issue.data_store_id) {
            facts.issues.push(issue);
        }
    }
    Ok(())
}

/// `readSecurityActivity`: whether a detection rule, a threat intel feed or a connected product
/// added risk to a store lately. Risk from Data Security's own cases is left out, or an issue
/// would raise its own score the next time round.
async fn read_security_activity(
    pool: &PgPool,
    project_id: Uuid,
    stores: &[Store],
    now: DateTime<Utc>,
    facts: &mut Facts,
) -> Result<(), sqlx::Error> {
    let by_key: HashMap<String, Uuid> = stores
        .iter()
        .filter(|store| !store.store_key.is_empty())
        .map(|store| {
            let entity = data_store_entity_value(&store.store_key);
            (entity_risk_key(&entity), store.id)
        })
        .collect();
    let rows: Vec<(String, Option<Value>)> = sqlx::query_as(
        r#"SELECT "entityKey", "contributions" FROM "SecurityEntityRisk"
           WHERE "projectId" = $1 AND "entityType" = $2 AND "riskExpiresAt" > $3
             AND "deletedAt" IS NULL LIMIT $4"#,
    )
    .bind(project_id)
    .bind(DATA_STORE_ENTITY_TYPE)
    .bind(now)
    .bind(MAX_STORES_PER_EVALUATION)
    .fetch_all(pool)
    .await?;
    for (entity_key, contributions) in rows {
        let seen_elsewhere = contributions
            .as_ref()
            .and_then(Value::as_array)
            .is_some_and(|contributions| {
                contributions.iter().any(|contribution| {
                    contribution.is_object()
                        && contribution.get("source").and_then(Value::as_str)
                            != Some(DATA_SECURITY_DETECTION_SOURCE)
                        && contribution
                            .get("points")
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0)
                            > 0.0
                })
            });
        if let Some(facts) = by_key
            .get(&entity_key)
            .filter(|_| seen_elsewhere)
            .and_then(|id| facts.get_mut(id))
        {
            facts.has_recent_security_activity = true;
        }
    }
    Ok(())
}

async fn read_check_settings(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<CheckSettings, sqlx::Error> {
    let rows: Vec<(String, bool, Option<String>)> = sqlx::query_as(
        r#"SELECT "checkId", COALESCE("isEnabled", true), "severityOverride"
           FROM "DataSecurityCheckSetting"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "checkId" IS NOT NULL LIMIT 500"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let mut settings = CheckSettings::default();
    for (check_id, is_enabled, severity) in rows {
        if let Some(severity) = severity.as_deref().and_then(Severity::parse) {
            settings.overrides.insert(check_id.clone(), severity);
        }
        if !is_enabled {
            settings.disabled.insert(check_id);
        }
    }
    Ok(settings)
}

async fn read_residency_rules(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<ResidencyRule>, sqlx::Error> {
    let rows: Vec<ResidencyRuleRow> = sqlx::query_as(
        r#"SELECT "name", to_jsonb("dataCategories"), to_jsonb("subjectCountries"),
                  to_jsonb("allowedRegions")
           FROM "DataSecurityResidencyRule"
           WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 500"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let list = |value: Option<Value>| -> Vec<String> {
        value
            .as_ref()
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    };
    Ok(rows
        .into_iter()
        .map(|(name, categories, countries, regions)| ResidencyRule {
            name: name
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "Residency rule".to_string()),
            data_categories: list(categories),
            subject_countries: list(countries),
            allowed_regions: list(regions),
        })
        .collect())
}
