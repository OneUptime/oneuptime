//! A project's auto import rules at work on what its scans found (OneUptime issue #3378), as
//! Node's `NetworkDeviceAutoImportRuleEngineService` runs them: on its own after each scan
//! ([`AutoImporter::process_scan`]), and for one rule when a person runs it
//! ([`AutoImporter::run_rule`]).
//!
//! Every host an import rule takes and no exclusion vetoes becomes a device, unless the list
//! has it, named by the naming rules, with the OID template and polling interval of the first
//! of its rules that has one; and the device gets a monitor of each of its rules' templates,
//! unless it has one that checks the same. A pass makes at most [`MAX_DEVICES_PER_RUN`] devices
//! and [`MAX_MONITORS_PER_RUN`] monitors: a scan it did not finish is left for the next. When
//! ten monitors in a row are refused alike and none was made, the rest are not tried.
//!
//! What a finished scan read about the devices its probe knows at its addresses is recorded
//! whether or not any rule imports: better names ([`super::name_upgrades`]) and discovered
//! details.

use super::details::{address_findings, plan_details, AddressFindings, DeviceAtAddress};
use super::devices::{devices_at, known_devices, ListedDevice, SeenDevice};
use super::hosts::{
    device_of_scan_host, fallback_device_name, has_usable_address, host_address, DiscoveredHost,
    ImportScan, ScanDeviceOptions, SCAN_COLUMNS,
};
use super::make::{Actor, MadeMonitor, Maker};
use super::model::read_polling_interval;
use super::name_upgrades::improve_names;
use super::names::cut;
use super::other_networks;
use crate::device_monitors::{
    find_duplicate, load_device_templates, monitors_of_device, DeviceMonitor, DeviceTemplate,
    NETWORK_DEVICE_MONITOR_TYPE,
};
use crate::infra_jobs::discovered_inventory::{merge_discovered_details, WhenHeld};
use crate::infra_jobs::discovery_scans::DISCOVERY_SCAN_STARTED_MESSAGE;
use crate::network_alert_policy_engine::MonitorPlanCheck;
use crate::network_naming::{load_context, NamingContext};
use crate::network_rule_matching::{
    evaluate_auto_import_host, AutoImportHostEvaluation, AutoImportRuleCandidate,
    DiscoveredHostFacts,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The lock under which the automatic imports run, the sweep's and a person's: one at a time, as
/// both would make the same devices.
pub(crate) const AUTO_IMPORT_LOCK: &str = "network-auto-import";

/// Devices one run makes, at most (`MAX_DEVICES_PER_AUTO_IMPORT_RUN`).
pub const MAX_DEVICES_PER_RUN: usize = 500;
/// Monitors one run makes, at most (`MAX_MONITORS_PER_AUTO_IMPORT_RUN`).
pub const MAX_MONITORS_PER_RUN: usize = 500;
/// Scans a person's run of a rule looks at (`MAX_SCANS_PER_AUTO_IMPORT_RULE_RUN`).
pub(super) const MAX_SCANS_PER_RULE_RUN: usize = 100;
/// Monitors refused alike in a row, with none made, before no more are tried
/// (`MAX_CONSECUTIVE_MONITOR_CREATE_FAILURES`).
const MAX_ALIKE_MONITOR_FAILURES: u32 = 10;
/// The oldest result a sweep imports from on its own (`MAX_RESULT_AGE_IN_HOURS`).
pub const MAX_RESULT_AGE_IN_HOURS: i64 = 24;
/// The addresses a run lists of those it matched (`MAX_MATCHED_IP_SAMPLE`).
const MAX_MATCHED_SAMPLE: usize = 50;
/// The failures a run tells (`MAX_RUN_FAILURE_REASONS`).
const MAX_FAILURE_REASONS: usize = 3;
/// The longest of them (`MAX_RUN_FAILURE_REASON_LENGTH`).
const MAX_FAILURE_REASON_LENGTH: usize = 300;

/// What a rule whose template is gone is told.
const TEMPLATE_NOT_LOADED: &str = "This rule's Monitor Template could not be loaded. It may have been deleted, moved to another project, or changed to a kind of monitor that cannot check a device. Edit the rule and pick a Network Device, Ping, IP, Port, NTP, Website, API or SSL Certificate template.";

/// One of a project's auto import rules.
#[derive(Debug, Clone, Default)]
pub struct ImportRule {
    /// The rule.
    pub id: Uuid,
    /// What it takes, or vetoes.
    pub candidate: AutoImportRuleCandidate,
    /// The template its devices get a monitor from.
    pub monitor_template_id: Option<Uuid>,
    /// The OIDs its devices are polled for.
    pub oid_template_id: Option<Uuid>,
    /// How often they are polled, when it says one of the choices.
    pub polling_interval_in_minutes: Option<i64>,
    /// Whether it is on.
    pub is_enabled: bool,
}

/// The columns [`ImportRule::of_row`] reads.
const RULE_COLUMNS: &str = r#""_id", "criteria", "ipMatchTarget", "sysNamePattern", "sysDescrPattern",
    "sysObjectIdPattern", "includePingOnlyHosts", "isExclusion", "isEnabled",
    "monitorTemplateId", "oidTemplateId", "pollingIntervalInMinutes""#;

impl ImportRule {
    fn of_row(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        let minutes: Option<i32> = row.try_get("pollingIntervalInMinutes")?;
        Ok(Self {
            id: row.try_get("_id")?,
            candidate: AutoImportRuleCandidate::of_row(row),
            monitor_template_id: row.try_get("monitorTemplateId")?,
            oid_template_id: row.try_get("oidTemplateId")?,
            polling_interval_in_minutes: minutes
                .and_then(|minutes| read_polling_interval(&json!(minutes))),
            is_enabled: row.try_get("isEnabled")?,
        })
    }
}

/// The project's rule `rule_id`.
pub(super) async fn rule_by_id(
    pool: &PgPool,
    project_id: Uuid,
    rule_id: Uuid,
) -> Result<Option<ImportRule>, sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {RULE_COLUMNS} FROM "NetworkDeviceAutoImportRule"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
    )))
    .bind(rule_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?
    .as_ref()
    .map(ImportRule::of_row)
    .transpose()
}

/// The project's scans that have results, the latest first, at most `limit`.
pub(super) async fn scans_with_results(
    pool: &PgPool,
    project_id: Uuid,
    limit: usize,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "NetworkDeviceDiscoveryScan"
           WHERE "projectId" = $1 AND "status" IN ('Completed', 'In Progress')
             AND "deletedAt" IS NULL
           ORDER BY "completedAt" DESC, "_id" ASC LIMIT $2"#,
    )
    .bind(project_id)
    .bind(i64::try_from(limit).unwrap_or(i64::MAX))
    .fetch_all(pool)
    .await
}

/// The project's enabled rules, the oldest first (`loadEnabledRules`).
pub(super) async fn enabled_rules(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<ImportRule>, sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {RULE_COLUMNS} FROM "NetworkDeviceAutoImportRule"
           WHERE "projectId" = $1 AND "isEnabled" = TRUE AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC"#
    )))
    .bind(project_id)
    .fetch_all(pool)
    .await?
    .iter()
    .map(ImportRule::of_row)
    .collect()
}

/// What a run did (`AutoImportRuleRunResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoImportResult {
    /// Hosts looked at.
    pub hosts_evaluated: u64,
    /// Hosts a rule takes.
    pub hosts_matched: u64,
    /// Hosts an exclusion vetoed.
    pub hosts_excluded: u64,
    /// Matched hosts the list has.
    pub hosts_skipped_already_registered: u64,
    /// Devices made.
    pub devices_created: u64,
    /// Devices that could not be made.
    pub devices_failed: u64,
    /// Monitors a dry run would make.
    pub monitors_would_create: u64,
    /// Monitors made.
    pub monitors_created: u64,
    /// Monitors the devices had.
    pub monitors_skipped_already_existing: u64,
    /// Devices that take their status from a monitor.
    pub monitors_skipped_unsupported_host: u64,
    /// Monitors that could not be made.
    pub monitors_failed: u64,
    /// Why devices could not.
    pub device_failure_reasons: Vec<String>,
    /// Why monitors could not.
    pub monitor_failure_reasons: Vec<String>,
    /// Whether no more monitors were tried.
    pub monitor_provisioning_halted: bool,
    /// Whether the run reached its cap.
    pub is_truncated: bool,
    /// Hosts left for the next.
    pub hosts_pending_import: u64,
    /// Monitors left for the next.
    pub monitors_pending_creation: u64,
    /// Whether it left scans it did not look at.
    pub has_unevaluated_scans: bool,
    /// Whether there are more scans than one run looks at.
    pub has_more_scans: bool,
    /// Whether nothing was made.
    pub is_dry_run: bool,
    /// Some of the matched hosts' addresses.
    pub matched_ip_address_sample: Vec<String>,
}

impl AutoImportResult {
    /// As the route answers it.
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| json!({}))
    }
}

fn describe(error: &str) -> String {
    error.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `recordFailureReason`: the first few, each once.
fn record_reason(reasons: &mut Vec<String>, error: &str) {
    let reason = cut(&describe(error), MAX_FAILURE_REASON_LENGTH);
    if !reason.is_empty() && !reasons.contains(&reason) && reasons.len() < MAX_FAILURE_REASONS {
        reasons.push(reason);
    }
}

/// What a run tried to make so far, against its caps (`ImportAttemptBudget`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Attempts {
    /// Devices.
    pub devices: usize,
    /// Monitors.
    pub monitors: usize,
}

/// What a run remembers from one scan, and one host, to the next.
#[derive(Debug, Default)]
struct RunState {
    /// The devices known at an address, as the probe of a scan sees it.
    devices: HashMap<(Option<Uuid>, String), ListedDevice>,
    /// What it tried to make.
    tried: Attempts,
    /// The monitors it would make, by device: a dry run makes none to find again.
    would_make: HashMap<Uuid, Vec<DeviceMonitor>>,
    /// Devices and templates it is done with.
    settled: HashSet<(Uuid, Uuid)>,
    alike_failures: u32,
    last_failure: String,
    has_made_a_monitor: bool,
    /// Whether no more monitors are tried.
    is_halted: bool,
    /// Templates that could not be read.
    unreadable: HashSet<Uuid>,
}

/// Why a rule could not be run, as the person is told it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunRefusal {
    /// It may not be run as it is.
    Refused(String),
    /// The server could not.
    Server(String),
}

impl From<sqlx::Error> for RunRefusal {
    fn from(err: sqlx::Error) -> Self {
        Self::Server(err.to_string())
    }
}

impl From<DbError> for RunRefusal {
    fn from(err: DbError) -> Self {
        Self::Server(err.to_string())
    }
}

/// Runs auto import rules.
#[derive(Clone, Copy)]
pub struct AutoImporter<'a> {
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// Its pool.
    pub pool: &'a PgPool,
    /// What projects' plans allow.
    pub plans: &'a MonitorPlanCheck,
}

impl std::fmt::Debug for AutoImporter<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AutoImporter").finish_non_exhaustive()
    }
}

/// What one pass over a scan is made with.
struct Pass<'a> {
    scan: &'a ImportScan,
    rules: &'a [ImportRule],
    templates: &'a HashMap<Uuid, DeviceTemplate>,
    actor: &'a Actor,
    is_dry_run: bool,
}

impl AutoImporter<'_> {
    /// The scan `scan_id` with its hosts and credentials.
    async fn read_scan(&self, scan_id: Uuid) -> Result<Option<ImportScan>, DbError> {
        let table = find_table("NetworkDeviceDiscoveryScan")
            .ok_or_else(|| DbError::NotFound("NetworkDeviceDiscoveryScan".to_string()))?;
        let select: Map<String, Value> = SCAN_COLUMNS
            .into_iter()
            .map(|column| (column.to_string(), Value::Bool(true)))
            .collect();
        let mut props = InteractionProps::root();
        props.ignore_hooks = true;
        Ok(self
            .service
            .find_one_by_id(table, scan_id, Some(&select), &props)
            .await?
            .as_ref()
            .and_then(ImportScan::of_row))
    }

    /// The templates `rules` make monitors from, by id.
    async fn templates(
        &self,
        project_id: Uuid,
        rules: &[ImportRule],
    ) -> Result<HashMap<Uuid, DeviceTemplate>, sqlx::Error> {
        let mut ids: Vec<Uuid> = rules
            .iter()
            .filter(|rule| !rule.candidate.is_exclusion)
            .filter_map(|rule| rule.monitor_template_id)
            .collect();
        ids.sort();
        ids.dedup();
        Ok(load_device_templates(self.pool, project_id, &ids)
            .await?
            .into_iter()
            .map(|template| (template.id, template))
            .collect())
    }

    /// Takes a scan's new results through its project's rules (`processCompletedScan`): `None`
    /// when there was nothing to import. `tried` is what the sweep made of each project so far:
    /// its scans share the caps.
    pub async fn process_scan(
        &self,
        scan_id: Uuid,
        tried: &mut HashMap<Uuid, Attempts>,
        now: DateTime<Utc>,
    ) -> Result<Option<AutoImportResult>, DbError> {
        let db = |err: sqlx::Error| DbError::Database(err.to_string());
        let Some(scan) = self.read_scan(scan_id).await?.filter(|scan| {
            !scan.is_auto_import_processed
                && matches!(scan.status.as_deref(), Some("Completed" | "In Progress"))
        }) else {
            return Ok(None);
        };
        if scan.is_waiting_for_first_report() {
            // These hosts are the run before's, and were processed then.
            self.stamp(&scan, true).await.map_err(db)?;
            return Ok(None);
        }
        let is_too_old = scan
            .completed_at
            .is_some_and(|at| at < now - Duration::hours(MAX_RESULT_AGE_IN_HOURS));
        self.tell_known_devices(&scan, is_too_old).await;
        let rules = enabled_rules(self.pool, scan.project_id)
            .await
            .map_err(db)?;
        if !rules.iter().any(|rule| !rule.candidate.is_exclusion) {
            // Nothing imports them: retired, so a first rule written later does not import every
            // host ever found.
            self.stamp(&scan, false).await.map_err(db)?;
            return Ok(None);
        }
        if is_too_old {
            tracing::warn!(
                project_id = %scan.project_id,
                "Auto-import: scan {} completed more than {MAX_RESULT_AGE_IN_HOURS} hours ago; stamping it processed without importing. Use the rule's Run Now to import old results deliberately.",
                scan.id
            );
            self.stamp(&scan, false).await.map_err(db)?;
            return Ok(None);
        }
        let templates = self.templates(scan.project_id, &rules).await.map_err(db)?;
        let tried = tried.entry(scan.project_id).or_default();
        let shares_caps = *tried != Attempts::default();
        let mut result = AutoImportResult::default();
        let mut state = RunState {
            tried: *tried,
            ..RunState::default()
        };
        let pass = Pass {
            scan: &scan,
            rules: &rules,
            templates: &templates,
            actor: &Actor::Rules(None),
            is_dry_run: false,
        };
        let imported = self.import_scan(&pass, &mut state, &mut result).await;
        *tried = state.tried;
        imported.map_err(db)?;
        // A scan a cap cut short is looked at again by the next sweep, as long as this pass got
        // somewhere, or had only what another scan's left it.
        let resumes = result.is_truncated
            && (result.devices_created > 0 || result.monitors_created > 0 || shares_caps);
        if result.is_truncated && !resumes {
            tracing::error!(
                project_id = %scan.project_id,
                "Auto-import: scan {} hit a per-pass cap without making progress ({} device failure(s), {} monitor failure(s)); stamping it processed so the sweep does not retry it forever. Inspect the failures and use the rule's Run Now to retry deliberately.",
                scan.id,
                result.devices_failed,
                result.monitors_failed
            );
        }
        if !resumes {
            self.stamp(&scan, false).await.map_err(db)?;
        }
        Ok(Some(result))
    }

    /// Marks the scan's results processed, only while its run state is what this pass read
    /// (`stampScan`): results that landed meanwhile keep the marker clear for the next sweep.
    async fn stamp(&self, scan: &ImportScan, is_waiting: bool) -> Result<bool, sqlx::Error> {
        let stamped = sqlx::query(
            r#"UPDATE "NetworkDeviceDiscoveryScan"
               SET "autoImportProcessedAt" = now(), "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1
                 AND "status" IS NOT DISTINCT FROM $2
                 AND date_trunc('milliseconds', "completedAt")
                     IS NOT DISTINCT FROM date_trunc('milliseconds', $3::timestamptz)
                 AND "version"::bigint IS NOT DISTINCT FROM $4
                 AND "respondedHostCount"::bigint IS NOT DISTINCT FROM $5
                 AND (NOT $6 OR "statusMessage" = $7)"#,
        )
        .bind(scan.id)
        .bind(&scan.status)
        .bind(scan.completed_at)
        .bind(scan.version)
        .bind(scan.responded_host_count)
        .bind(is_waiting)
        .bind(DISCOVERY_SCAN_STARTED_MESSAGE)
        .execute(self.pool)
        .await?;
        Ok(stamped.rows_affected() > 0)
    }

    /// Names the devices the project has by the better names a finished scan found, unless its
    /// results are old, and records what it read of them. Only those the scan's probe knows at
    /// the addresses, and only where it can tell which one it found: sites number their networks
    /// alike, and another site's device at an address is another machine.
    async fn tell_known_devices(&self, scan: &ImportScan, is_too_old: bool) {
        if scan.status.as_deref() != Some("Completed") {
            return;
        }
        let findings = address_findings(&scan.hosts);
        let addresses: Vec<String> = findings
            .iter()
            .map(|(address, _)| address.clone())
            .collect();
        let known = known_devices(self.pool, scan.project_id, &addresses, scan.probe_id).await;
        let known = match known {
            Ok(known) => known,
            Err(err) => {
                tracing::error!(
                    project_id = %scan.project_id,
                    "Discovery: could not tell which devices scan {} found at its addresses, so it names none and records nothing of them; continuing with the import: {err}",
                    scan.id
                );
                return;
            }
        };
        match other_networks::forget(self.pool, scan, &known, &findings).await {
            Ok(0) => {}
            Ok(devices) => tracing::info!(
                project_id = %scan.project_id,
                "Discovery: scan {} knows {devices} device(s) that scans of another network had left something on; that is taken off them.",
                scan.id
            ),
            Err(err) => tracing::error!(
                project_id = %scan.project_id,
                "Discovery: could not take what scans of another network left off the devices scan {} knows; continuing: {err}",
                scan.id
            ),
        }
        if !is_too_old {
            match improve_names(self.service, self.pool, scan, &known).await {
                Ok(0) => {}
                Ok(renamed) => tracing::info!(
                    project_id = %scan.project_id,
                    "Auto-import: scan {} named {renamed} device(s) by a better name than the one discovery had given them.",
                    scan.id
                ),
                Err(err) => tracing::error!(
                    project_id = %scan.project_id,
                    "Auto-import: could not give the devices scan {} named better names; continuing with the import: {err}",
                    scan.id
                ),
            }
        }
        if let Err(err) = self.record_details(scan, &known, &findings).await {
            tracing::error!(
                project_id = %scan.project_id,
                "Discovery: could not record what scan {} read about the devices at its addresses; continuing with the import: {err}",
                scan.id
            );
        }
    }

    /// Writes what a finished scan read about `known`, the devices its probe knows at its
    /// addresses, onto them (`recordDiscoveredDetails`). Returns how many it says something new
    /// of.
    async fn record_details(
        &self,
        scan: &ImportScan,
        known: &[ListedDevice],
        findings: &[(String, AddressFindings)],
    ) -> Result<u64, sqlx::Error> {
        let known: Vec<Uuid> = known.iter().map(|device| device.id).collect();
        let mut devices: Vec<DeviceAtAddress> = Vec::new();
        for chunk in known.chunks(500) {
            let rows = sqlx::query(
                r#"SELECT "_id", "hostname", "sysName", "sysObjectId", "dnsName",
                          "discoveredName", "discoveredNameSource", "discoveredDetails"
                   FROM "NetworkDevice"
                   WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
                     AND COALESCE("isArchived", false) = false"#,
            )
            .bind(scan.project_id)
            .bind(chunk)
            .fetch_all(self.pool)
            .await?;
            for row in rows {
                devices.push(DeviceAtAddress {
                    id: row.try_get("_id")?,
                    hostname: row.try_get("hostname")?,
                    sys_name: row.try_get("sysName")?,
                    sys_object_id: row.try_get("sysObjectId")?,
                    dns_name: row.try_get("dnsName")?,
                    discovered_name: row.try_get("discoveredName")?,
                    discovered_name_source: row.try_get("discoveredNameSource")?,
                    discovered_details: row.try_get("discoveredDetails")?,
                });
            }
        }
        let patches = plan_details(&scan.details(scan.completed_at), findings, &devices);
        merge_discovered_details(self.pool, scan.project_id, &patches, WhenHeld::Leave).await
    }

    /// Runs one rule over its project's scans, the latest first, for the person who asked
    /// (`applyRuleToCompletedScans`): the exclusions veto as they always do. A dry run says what
    /// it would make.
    pub async fn run_rule(
        &self,
        project_id: Uuid,
        rule_id: Uuid,
        expected_template: Option<Uuid>,
        is_dry_run: bool,
        props: &InteractionProps,
    ) -> Result<AutoImportResult, RunRefusal> {
        let refuse = |message: &str| Err(RunRefusal::Refused(message.to_string()));
        let Some(rule) = rule_by_id(self.pool, project_id, rule_id).await? else {
            return refuse("Auto-import rule not found.");
        };
        if rule.monitor_template_id != expected_template {
            return refuse("This auto-import rule changed while the run was being authorized. Review it and run it again.");
        }
        if !rule.is_enabled && !is_dry_run {
            return refuse("This auto-import rule is disabled. Enable it before running it, or use Dry Run to preview what it would import.");
        }
        if rule.candidate.is_exclusion {
            return refuse("An exclusion rule only vetoes other rules and imports nothing by itself, so running it alone would do nothing. Run one of the import rules it applies to instead.");
        }
        let mut rules = vec![rule];
        rules.extend(
            enabled_rules(self.pool, project_id)
                .await?
                .into_iter()
                .filter(|rule| rule.candidate.is_exclusion),
        );
        let templates = self.templates(project_id, &rules).await?;
        let mut scans =
            scans_with_results(self.pool, project_id, MAX_SCANS_PER_RULE_RUN + 1).await?;
        let mut result = AutoImportResult {
            is_dry_run,
            has_more_scans: scans.len() > MAX_SCANS_PER_RULE_RUN,
            ..AutoImportResult::default()
        };
        scans.truncate(MAX_SCANS_PER_RULE_RUN);
        let mut state = RunState::default();
        let actor = Actor::Rules(Some(props.clone()));
        let last = scans.len().saturating_sub(1);
        for (index, scan_id) in scans.into_iter().enumerate() {
            let Some(scan) = self
                .read_scan(scan_id)
                .await?
                .filter(|scan| !scan.is_waiting_for_first_report())
            else {
                continue;
            };
            let pass = Pass {
                scan: &scan,
                rules: &rules,
                templates: &templates,
                actor: &actor,
                is_dry_run,
            };
            self.import_scan(&pass, &mut state, &mut result).await?;
            if result.is_truncated {
                result.has_unevaluated_scans = index < last;
                break;
            }
        }
        Ok(result)
    }

    /// `importHostsFromScan`.
    async fn import_scan(
        &self,
        pass: &Pass<'_>,
        state: &mut RunState,
        result: &mut AutoImportResult,
    ) -> Result<(), sqlx::Error> {
        let scan = pass.scan;
        let candidates: Vec<AutoImportRuleCandidate> = pass
            .rules
            .iter()
            .map(|rule| rule.candidate.clone())
            .collect();
        let addresses: Vec<String> = scan
            .hosts
            .iter()
            .filter(|host| has_usable_address(host))
            .map(|host| host_address(host).to_string())
            .collect();
        let seen = devices_at(self.pool, scan.project_id, &addresses, scan.probe_id).await?;
        let mut ambiguous: HashSet<String> = HashSet::new();
        for (address, device) in seen {
            match device {
                SeenDevice::Device(device) => {
                    state.devices.insert((scan.probe_id, address), *device);
                }
                SeenDevice::Ambiguous => {
                    ambiguous.insert(address);
                }
            }
        }
        let mut naming: Option<Option<NamingContext>> = None;
        let mut pending_hosts: HashSet<String> = HashSet::new();
        let mut pending_monitors: HashSet<(Uuid, Uuid)> = HashSet::new();
        for host in scan.hosts.iter().filter(|host| has_usable_address(host)) {
            result.hosts_evaluated += 1;
            let facts = DiscoveredHostFacts::of(&Value::Object(host.clone()));
            let matched = match evaluate_auto_import_host(scan.project_id, &candidates, &facts) {
                AutoImportHostEvaluation::Excluded(_) => {
                    result.hosts_excluded += 1;
                    continue;
                }
                AutoImportHostEvaluation::NotMatched => continue,
                AutoImportHostEvaluation::Imported(matched) => matched,
            };
            result.hosts_matched += 1;
            let matched: Vec<&ImportRule> = matched
                .into_iter()
                .filter_map(|index| pass.rules.get(index))
                .collect();
            let address = host_address(host).to_string();
            let key = (scan.probe_id, address.clone());
            let known = state.devices.get(&key).cloned();
            let is_ambiguous = known.is_none() && ambiguous.contains(&address);
            if known.is_some() || is_ambiguous {
                result.hosts_skipped_already_registered += 1;
            }
            let sample = &mut result.matched_ip_address_sample;
            if sample.len() < MAX_MATCHED_SAMPLE && !sample.contains(&address) {
                sample.push(address.clone());
            }
            if is_ambiguous {
                continue;
            }
            let device = match known {
                Some(device) => device,
                None => {
                    if state.tried.devices >= MAX_DEVICES_PER_RUN {
                        result.is_truncated = true;
                        if pending_hosts.insert(address) {
                            result.hosts_pending_import += 1;
                        }
                        continue;
                    }
                    state.tried.devices += 1;
                    let options = ScanDeviceOptions {
                        apply_vendor_template: true,
                        oid_template_id: matched.iter().find_map(|rule| rule.oid_template_id),
                        polling_interval_in_minutes: matched
                            .iter()
                            .find_map(|rule| rule.polling_interval_in_minutes),
                    };
                    let made = if pass.is_dry_run {
                        Some(ListedDevice {
                            id: Uuid::new_v4(),
                            name: Some(super::hosts::device_name(
                                host,
                                scan.use_short_device_names,
                            )),
                            hostname: Some(address.clone()),
                            probe_id: scan.probe_id,
                            ..ListedDevice::default()
                        })
                    } else {
                        if naming.is_none() {
                            let context =
                                load_context(self.pool, scan.project_id).await.unwrap_or_else(|err| {
                                    tracing::error!(
                                        project_id = %scan.project_id,
                                        "Auto-import: could not read the naming rules, so devices are created under their discovered names: {err}"
                                    );
                                    None
                                });
                            naming = Some(context);
                        }
                        let naming = naming.as_mut().and_then(Option::as_mut);
                        self.make_device(pass, host, options, naming, result)
                            .await?
                    };
                    let Some(device) = made else {
                        continue;
                    };
                    state.devices.insert(key, device.clone());
                    device
                }
            };
            let mut template_ids: Vec<Uuid> = Vec::new();
            for id in matched.iter().filter_map(|rule| rule.monitor_template_id) {
                if !template_ids.contains(&id) {
                    template_ids.push(id);
                }
            }
            for template_id in template_ids {
                let is_done = self
                    .give_monitor(pass, &device, template_id, state, result)
                    .await?;
                if !is_done {
                    result.is_truncated = true;
                    if pending_monitors.insert((device.id, template_id)) {
                        result.monitors_pending_creation += 1;
                    }
                }
            }
        }
        Ok(())
    }

    /// The device made of a host (`createDeviceForHost`): `None` when none could be, or when
    /// the address came to be several devices' meanwhile.
    async fn make_device(
        &self,
        pass: &Pass<'_>,
        host: &DiscoveredHost,
        options: ScanDeviceOptions,
        mut naming: Option<&mut NamingContext>,
        result: &mut AutoImportResult,
    ) -> Result<Option<ListedDevice>, sqlx::Error> {
        let scan = pass.scan;
        let short = scan.use_short_device_names;
        let address = host_address(host);
        let maker = self.maker(scan.project_id);
        let mut attempts = Vec::with_capacity(3);
        if let Some(name) = naming
            .as_mut()
            .map(|naming| naming.name_scan_host(host, short))
            .filter(|name| name.given().is_some())
        {
            let mut device = device_of_scan_host(host, scan, name.given(), options);
            name.put_on(&mut device, address, false);
            attempts.push(device);
        }
        attempts.push(device_of_scan_host(host, scan, None, options));
        let fallback = fallback_device_name(host, short);
        attempts.push(device_of_scan_host(host, scan, Some(&fallback), options));
        let last = attempts.len() - 1;
        for (attempt, data) in attempts.into_iter().enumerate() {
            let err = match maker.device(data, pass.actor).await {
                Ok(device) => {
                    if let (Some(naming), Some(name)) = (naming.as_mut(), &device.name) {
                        naming.hold(name);
                    }
                    result.devices_created += 1;
                    return Ok(Some(device));
                }
                Err(err) => err,
            };
            if attempt == last {
                result.devices_failed += 1;
                record_reason(&mut result.device_failure_reasons, &err.to_string());
                tracing::error!(
                    project_id = %scan.project_id,
                    "Auto-import: could not create a device for {address} (scan {}): {err}",
                    scan.id
                );
                break;
            }
            let seen = devices_at(
                self.pool,
                scan.project_id,
                &[address.to_string()],
                scan.probe_id,
            )
            .await?
            .remove(address);
            if let Some(seen) = seen {
                result.hosts_skipped_already_registered += 1;
                return Ok(match seen {
                    SeenDevice::Device(device) => Some(*device),
                    SeenDevice::Ambiguous => None,
                });
            }
        }
        Ok(None)
    }

    fn maker(&self, project_id: Uuid) -> Maker<'_> {
        Maker {
            service: self.service,
            pool: self.pool,
            plans: self.plans,
            project_id,
        }
    }

    /// Gives a device the monitor of a template, unless it has it (`ensureMonitorsForDevice`).
    /// Returns `false` when the run's cap leaves it for the next.
    async fn give_monitor(
        &self,
        pass: &Pass<'_>,
        device: &ListedDevice,
        template_id: Uuid,
        state: &mut RunState,
        result: &mut AutoImportResult,
    ) -> Result<bool, sqlx::Error> {
        let project_id = pass.scan.project_id;
        let template = pass.templates.get(&template_id);
        let reads_polls = template.is_none_or(|t| t.monitor_type == NETWORK_DEVICE_MONITOR_TYPE);
        if reads_polls && device.is_monitor_backed() {
            result.monitors_skipped_unsupported_host += 1;
            return Ok(true);
        }
        let key = (device.id, template_id);
        if state.settled.contains(&key) {
            return Ok(true);
        }
        if state.is_halted || state.unreadable.contains(&template_id) {
            state.settled.insert(key);
            result.monitors_failed += 1;
            result.monitor_provisioning_halted = true;
            return Ok(true);
        }
        let mut monitors =
            monitors_of_device(self.pool, project_id, device.id, device.monitor_id).await?;
        monitors.extend(
            state
                .would_make
                .get(&device.id)
                .into_iter()
                .flatten()
                .cloned(),
        );
        let is_there = template
            .is_some_and(|template| find_duplicate(&template.as_monitor(), &monitors).is_some());
        if is_there {
            state.settled.insert(key);
            result.monitors_skipped_already_existing += 1;
            return Ok(true);
        }
        if state.tried.monitors >= MAX_MONITORS_PER_RUN {
            return Ok(false);
        }
        state.tried.monitors += 1;
        state.settled.insert(key);
        let Some(template) = template else {
            state.unreadable.insert(template_id);
            result.monitors_failed += 1;
            result.monitor_provisioning_halted = true;
            record_reason(&mut result.monitor_failure_reasons, TEMPLATE_NOT_LOADED);
            tracing::error!(
                %project_id,
                "Auto-import: monitor template {template_id} is missing, deleted, or not a template that can check a device. No monitors will be provisioned from it for the rest of this run."
            );
            return Ok(true);
        };
        if pass.is_dry_run {
            result.monitors_would_create += 1;
            state
                .would_make
                .entry(device.id)
                .or_default()
                .push(template.as_monitor());
            return Ok(true);
        }
        let maker = self.maker(project_id);
        let made = match template.monitor_for(
            project_id,
            device.id,
            device.name.as_deref(),
            device.hostname.as_deref(),
        ) {
            Ok(data) => {
                maker
                    .monitor(
                        device,
                        template,
                        data,
                        device.probe_id.or(pass.scan.probe_id),
                        pass.actor,
                    )
                    .await
            }
            Err(reason) => Err(DbError::BadData(reason)),
        };
        let error = match made {
            Ok(made) => {
                match made {
                    MadeMonitor::Created(_) => result.monitors_created += 1,
                    MadeMonitor::AlreadyThere(_) => result.monitors_skipped_already_existing += 1,
                }
                state.alike_failures = 0;
                state.last_failure.clear();
                state.has_made_a_monitor = true;
                return Ok(true);
            }
            Err(err) => err.to_string(),
        };
        if maker.duplicate(device, template).await?.is_some() {
            result.monitors_skipped_already_existing += 1;
            return Ok(true);
        }
        result.monitors_failed += 1;
        record_reason(&mut result.monitor_failure_reasons, &error);
        tracing::error!(
            %project_id,
            "Auto-import: could not create monitor from template {template_id} for network device {}: {error}",
            device.id
        );
        let reason = describe(&error);
        if reason == state.last_failure {
            state.alike_failures += 1;
        } else {
            state.last_failure = reason;
            state.alike_failures = 1;
        }
        if !state.has_made_a_monitor && state.alike_failures >= MAX_ALIKE_MONITOR_FAILURES {
            state.is_halted = true;
            result.monitor_provisioning_halted = true;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_runs_failures_are_told_once_and_a_few() {
        let mut reasons = Vec::new();
        for error in [
            "The  name is taken.",
            "The name is taken.",
            "",
            "b",
            "c",
            "d",
        ] {
            record_reason(&mut reasons, error);
        }
        assert_eq!(reasons, ["The name is taken.", "b", "c"]);
    }

    #[test]
    fn a_result_reads_as_the_dialog_reads_it() {
        let result = AutoImportResult {
            hosts_matched: 2,
            matched_ip_address_sample: vec!["10.0.0.9".to_string()],
            ..AutoImportResult::default()
        }
        .to_json();
        assert_eq!(result["hostsMatched"], json!(2));
        assert_eq!(result["matchedIpAddressSample"], json!(["10.0.0.9"]));
        assert_eq!(result["hostsSkippedAlreadyRegistered"], json!(0));
        assert_eq!(result["monitorsSkippedUnsupportedHost"], json!(0));
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn coverage_push_auto_import_process_scan_and_run_rule_pg() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let probe_id = Uuid::new_v4();
        let status_id = Uuid::new_v4();
        let tpl_id = Uuid::new_v4();
        let missing_tpl_id = Uuid::new_v4();
        let sfx = pid.simple().to_string();

        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'AutoCo', $2, 1)"#)
            .bind(pid).bind(format!("auto-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "Probe" ("_id", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe", "version") VALUES ($1, $2, 'P1', $3, $3, '1.0', FALSE, 1)"#)
            .bind(probe_id).bind(pid).bind(format!("pr-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "version") VALUES ($1, $2, 'Up', $3, '#00ff00', 1, TRUE, 1)"#)
            .bind(status_id).bind(pid).bind(format!("up-{sfx}")).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "MonitorTemplate"
               ("_id", "projectId", "templateName", "slug", "monitorType", "monitorSteps", "version")
               VALUES ($1, $2, 'AutoTpl', $3, 'Network Device', '{"_type":"MonitorSteps","value":{"monitorStepsInstanceArray":[{"_type":"MonitorStep","value":{"id":"step-1","networkDeviceMonitor":{"networkDeviceId":""},"monitorCriteria":{"_type":"MonitorCriteria","value":{"monitorCriteriaInstanceArray":[]}}}}]}}'::jsonb, 1)"#,
        )
        .bind(tpl_id).bind(pid).bind(format!("atpl-{sfx}")).execute(&pool).await?;

        let mut cfg = PgServiceConfig::default();
        let mut hook_deps = ou_model_hooks::ModelHookDeps::default();
        hook_deps.postgres = Some(pool.clone());
        ou_model_hooks::register_model_hooks(&mut cfg.hooks, &hook_deps)?;
        let service = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), cfg);
        let plans = MonitorPlanCheck::off();
        let importer = AutoImporter {
            service: &service,
            pool: &pool,
            plans: &plans,
        };
        assert!(format!("{importer:?}").contains("AutoImporter"));
        let _ = RunRefusal::from(sqlx::Error::RowNotFound);
        let _ = RunRefusal::from(DbError::NotFound("x".to_string()));

        // Seed scans: waiting scan, no-rules scan, old scan, and active scan
        let waiting_scan = Uuid::new_v4();
        let no_rules_scan = Uuid::new_v4();
        let old_scan = Uuid::new_v4();
        let active_scan = Uuid::new_v4();
        let now = Utc::now();
        let hosts = json!([
            {"ipAddress": "10.60.0.1", "hostname": "core-1", "isReachable": true},
            {"ipAddress": "10.60.0.2", "hostname": "excluded-host", "isReachable": true},
            {"ipAddress": "10.60.0.3", "hostname": "already-reg", "isReachable": true}
        ]);
        // Pre-seed already-reg device at 10.60.0.3
        let reg_dev_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "probeId", "name", "slug", "hostname", "version")
               VALUES ($1, $2, $3, 'already-reg', $4, '10.60.0.3', 1)"#,
        )
        .bind(reg_dev_id).bind(pid).bind(probe_id).bind(format!("reg-{}", reg_dev_id.simple()))
        .execute(&pool).await?;

        sqlx::query(
            r#"INSERT INTO "NetworkDeviceDiscoveryScan"
               ("_id", "projectId", "probeId", "cidr", "status", "statusMessage", "discoveredDevices", "version")
               VALUES ($1, $2, $3, '10.60.0.0/24', 'In Progress', $4, '[]'::jsonb, 1)"#,
        )
        .bind(waiting_scan).bind(pid).bind(probe_id).bind(DISCOVERY_SCAN_STARTED_MESSAGE)
        .execute(&pool).await?;

        for (sid, comp_at) in [
            (no_rules_scan, now - Duration::minutes(5)),
            (old_scan, now - Duration::hours(MAX_RESULT_AGE_IN_HOURS + 5)),
            (active_scan, now - Duration::minutes(2)),
        ] {
            sqlx::query(
                r#"INSERT INTO "NetworkDeviceDiscoveryScan"
                   ("_id", "projectId", "probeId", "cidr", "status", "completedAt", "discoveredDevices", "version")
                   VALUES ($1, $2, $3, '10.60.0.0/24', 'Completed', $4, $5, 1)"#,
            )
            .bind(sid).bind(pid).bind(probe_id).bind(comp_at).bind(&hosts)
            .execute(&pool).await?;
        }

        let mut tried = HashMap::new();
        // Waiting scan -> None (stamped)
        assert!(importer
            .process_scan(waiting_scan, &mut tried, now)
            .await?
            .is_none());
        // No rules -> None (stamped)
        assert!(importer
            .process_scan(no_rules_scan, &mut tried, now)
            .await?
            .is_none());
        // Unknown scan -> None
        assert!(importer
            .process_scan(Uuid::new_v4(), &mut tried, now)
            .await?
            .is_none());

        // Seed import rule (with template) + exclusion rule (excludes 10.60.0.2) + disabled rule
        let import_rule_id = Uuid::new_v4();
        let excl_rule_id = Uuid::new_v4();
        let disabled_rule_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceAutoImportRule"
               ("_id", "projectId", "name", "isEnabled", "isExclusion", "monitorTemplateId", "ipMatchTarget", "version")
               VALUES ($1, $2, 'Import All', TRUE, FALSE, $3, '10.60.0.0/24', 1)"#,
        )
        .bind(import_rule_id).bind(pid).bind(tpl_id).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceAutoImportRule"
               ("_id", "projectId", "name", "isEnabled", "isExclusion", "ipMatchTarget", "version")
               VALUES ($1, $2, 'Exclude .2', TRUE, TRUE, '10.60.0.2/32', 1)"#,
        )
        .bind(excl_rule_id)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceAutoImportRule"
               ("_id", "projectId", "name", "isEnabled", "isExclusion", "ipMatchTarget", "version")
               VALUES ($1, $2, 'Disabled Rule', FALSE, FALSE, '10.60.0.0/24', 1)"#,
        )
        .bind(disabled_rule_id)
        .bind(pid)
        .execute(&pool)
        .await?;

        // Old scan -> None (too old, stamped)
        assert!(importer
            .process_scan(old_scan, &mut tried, now)
            .await?
            .is_none());

        // run_rule refusals: missing, template mismatch, disabled (non-dry-run), exclusion
        let mut root_props = InteractionProps::root();
        root_props.tenant_id = Some(pid.to_string());
        assert!(importer
            .run_rule(pid, Uuid::new_v4(), None, false, &root_props)
            .await
            .is_err());
        assert!(importer
            .run_rule(
                pid,
                import_rule_id,
                Some(missing_tpl_id),
                false,
                &root_props
            )
            .await
            .is_err());
        assert!(importer
            .run_rule(pid, disabled_rule_id, None, false, &root_props)
            .await
            .is_err());
        assert!(importer
            .run_rule(pid, excl_rule_id, None, false, &root_props)
            .await
            .is_err());

        // run_rule dry run succeeds (including on disabled rule!)
        let dry = importer
            .run_rule(pid, import_rule_id, Some(tpl_id), true, &root_props)
            .await;
        assert!(dry
            .is_ok_and(|r| r.is_dry_run && r.hosts_excluded >= 1 && r.monitors_would_create >= 1));

        // process_scan on active_scan imports core-1, excludes .2, skips already-reg .3, creates monitors!
        let live = importer.process_scan(active_scan, &mut tried, now).await?;
        assert!(live.is_some_and(|r| r.devices_created == 1
            && r.hosts_excluded == 1
            && r.monitors_created >= 1));

        // run_rule live run again -> already registered & monitors already existing
        let again = importer
            .run_rule(pid, import_rule_id, Some(tpl_id), false, &root_props)
            .await;
        assert!(again
            .is_ok_and(|r| r.hosts_skipped_already_registered >= 2
                && r.monitors_skipped_already_existing >= 1));

        // Non-device template triggers unreadable halt inside give_monitor
        let bad_tpl_rule = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorTemplate"
               ("_id", "projectId", "templateName", "slug", "monitorType", "version")
               VALUES ($1, $2, 'ManualTpl', $3, 'Manual', 1)"#,
        )
        .bind(missing_tpl_id)
        .bind(pid)
        .bind(format!("mtpl-{sfx}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceAutoImportRule"
               ("_id", "projectId", "name", "isEnabled", "isExclusion", "monitorTemplateId", "ipMatchTarget", "version")
               VALUES ($1, $2, 'Missing Tpl Rule', TRUE, FALSE, $3, '10.60.0.0/24', 1)"#,
        )
        .bind(bad_tpl_rule).bind(pid).bind(missing_tpl_id).execute(&pool).await?;
        let halted = importer
            .run_rule(pid, bad_tpl_rule, Some(missing_tpl_id), false, &root_props)
            .await;
        assert!(halted.is_ok_and(|r| r.monitor_provisioning_halted && r.monitors_failed >= 1));

        // Old scan (> MAX_RESULT_AGE_IN_HOURS) warns and stamps processed without importing
        assert!(importer
            .process_scan(old_scan, &mut tried, now)
            .await?
            .is_none());

        // Monitor-backed device skipped by NetworkDevice template in give_monitor
        let mon_dev_id = Uuid::new_v4();
        let backing_mon_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "version")
               VALUES ($1, $2, 'BackingPing', $3, 'Ping', $4, 1)"#,
        )
        .bind(backing_mon_id)
        .bind(pid)
        .bind(format!("bm-{sfx}"))
        .bind(status_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkDevice"
               ("_id", "projectId", "probeId", "name", "slug", "hostname", "monitorId", "monitoringMethod", "version")
               VALUES ($1, $2, $3, 'mon-backed', $4, '10.60.0.4', $5, 'monitor', 1)"#,
        )
        .bind(mon_dev_id)
        .bind(pid)
        .bind(probe_id)
        .bind(format!("mb-{sfx}"))
        .bind(backing_mon_id)
        .execute(&pool)
        .await?;
        let mb_scan = Uuid::new_v4();
        let mb_hosts = json!([
            {"ipAddress": "10.60.0.4", "hostname": "mon-backed", "isReachable": true},
            {"ipAddress": "10.60.0.5", "hostname": "unpriv-host", "isReachable": true}
        ]);
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceDiscoveryScan"
               ("_id", "projectId", "probeId", "cidr", "status", "completedAt", "discoveredDevices", "version")
               VALUES ($1, $2, $3, '10.60.0.0/24', 'Completed', $4, $5, 1)"#,
        )
        .bind(mb_scan)
        .bind(pid)
        .bind(probe_id)
        .bind(now - Duration::minutes(1))
        .bind(&mb_hosts)
        .execute(&pool)
        .await?;
        let mb_res = importer
            .run_rule(pid, import_rule_id, Some(tpl_id), false, &root_props)
            .await;
        assert!(mb_res.is_ok_and(|r| r.monitors_skipped_unsupported_host >= 1));

        // Unprivileged person actor fails make_device (covers retry & devices_failed)
        // and repeated monitor failures hit MAX_ALIKE_MONITOR_FAILURES -> monitor_provisioning_halted
        let unpriv_props = InteractionProps {
            user_id: Some(Uuid::new_v4().to_string()),
            tenant_id: Some(pid.to_string()),
            ..Default::default()
        };
        let fail_scan = Uuid::new_v4();
        let fail_hosts = json!([
            {"ipAddress": "10.60.0.10", "hostname": "fail-a", "isReachable": true},
            {"ipAddress": "10.60.0.11", "hostname": "fail-b", "isReachable": true},
            {"ipAddress": "10.60.0.12", "hostname": "fail-c", "isReachable": true},
            {"ipAddress": "10.60.0.13", "hostname": "fail-d", "isReachable": true}
        ]);
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceDiscoveryScan"
               ("_id", "projectId", "probeId", "cidr", "status", "completedAt", "discoveredDevices", "version")
               VALUES ($1, $2, $3, '10.60.0.0/24', 'Completed', $4, $5, 1)"#,
        )
        .bind(fail_scan)
        .bind(pid)
        .bind(probe_id)
        .bind(now)
        .bind(&fail_hosts)
        .execute(&pool)
        .await?;
        // Use a valid non-NetworkDevice template (Ping) on devices created with root, then fail monitor creation with unpriv!
        let ping_tpl_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorTemplate"
               ("_id", "projectId", "templateName", "slug", "monitorType", "monitorSteps", "version")
               VALUES ($1, $2, 'PingTpl', $3, 'Ping', '{"_type":"MonitorSteps","value":{"monitorStepsInstanceArray":[]}}'::jsonb, 1)"#,
        )
        .bind(ping_tpl_id)
        .bind(pid)
        .bind(format!("ptpl-{sfx}"))
        .execute(&pool)
        .await?;
        // Pre-seed 11 devices so give_monitor runs 11 times under limited_importer -> hits MAX_ALIKE_MONITOR_FAILURES (10)!
        let mut fail_hosts_list = Vec::new();
        for i in 10..=20 {
            let did = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "NetworkDevice"
                   ("_id", "projectId", "probeId", "name", "slug", "hostname", "version")
                   VALUES ($1, $2, $3, $4, $5, $6, 1)"#,
            )
            .bind(did)
            .bind(pid)
            .bind(probe_id)
            .bind(format!("fail-{i}"))
            .bind(format!("fail-{i}-{sfx}"))
            .bind(format!("10.60.0.{i}"))
            .execute(&pool)
            .await?;
            fail_hosts_list.push(json!({
                "ipAddress": format!("10.60.0.{i}"),
                "hostname": format!("fail-{i}"),
                "isReachable": true
            }));
        }
        fail_hosts_list.push(json!({
            "ipAddress": "10.60.0.21",
            "hostname": "new-unpriv",
            "isReachable": true
        }));
        let fail_hosts_with_new = Value::Array(fail_hosts_list);
        sqlx::query(
            r#"UPDATE "NetworkDeviceDiscoveryScan" SET "discoveredDevices" = $2 WHERE "_id" = $1"#,
        )
        .bind(fail_scan)
        .bind(&fail_hosts_with_new)
        .execute(&pool)
        .await?;
        let loaded_fail_scan = importer
            .read_scan(fail_scan)
            .await?
            .ok_or("missing fail_scan")?;
        let unpriv_rules: Vec<ImportRule> = enabled_rules(&pool, pid)
            .await?
            .into_iter()
            .filter(|r| r.id == import_rule_id)
            .collect();
        let unpriv_templates = importer.templates(pid, &unpriv_rules).await?;
        let unpriv_pass = Pass {
            scan: &loaded_fail_scan,
            rules: &unpriv_rules,
            templates: &unpriv_templates,
            actor: &Actor::Person(unpriv_props),
            is_dry_run: false,
        };
        // Enable plan limit (max 1 active monitor, already exceeded) so maker.monitor fails repeatedly -> MAX_ALIKE_MONITOR_FAILURES!
        sqlx::query(
            r#"UPDATE "Project" SET "paymentProviderPlanId" = 'plan_free_m', "paymentProviderSubscriptionStatus" = 'active' WHERE "_id" = $1"#,
        )
        .bind(pid)
        .execute(&pool)
        .await?;
        let env_lim = ou_config::EnvSource::from_pairs([
            (
                "SUBSCRIPTION_PLAN_FREE",
                "Free,plan_free_m,plan_free_y,0,0,0",
            ),
            ("ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN", "1"),
        ]);
        let limited_plans = MonitorPlanCheck::from_env(&env_lim, true);
        let limited_importer = AutoImporter {
            service: &service,
            pool: &pool,
            plans: &limited_plans,
        };
        let mut unpriv_state = RunState::default();
        let mut unpriv_result = AutoImportResult::default();
        limited_importer
            .import_scan(&unpriv_pass, &mut unpriv_state, &mut unpriv_result)
            .await?;
        assert!(unpriv_result.devices_failed >= 1);
        assert!(unpriv_result.monitors_failed >= 1);
        assert!(unpriv_result.monitor_provisioning_halted);

        Ok(())
    }
}
