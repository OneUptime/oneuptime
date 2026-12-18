//! The answers (`SetupHealthService`): a project's findings, worked out once a minute and
//! shared by whoever asks meanwhile, cut to what each caller may read, with the dismissed ones
//! set apart.

use super::facts::{read_dismissals, read_facts, Blockers};
use super::model::{
    apply_dismissals, counts, facts_for_reader, findings_for_record, get_setup_health_findings,
    has_private_event, iso, record_ids, redact_findings, Answer, Facts, Finding, Readable,
    RecordAnswer, RecordKind, READ_KINDS, SETUP_HEALTH_CACHE_TTL_IN_MS,
};
use super::{SetupHealthSettings, NOT_SERVED_INHERITED_RESOURCES};
use crate::state::{DomainError, IncidentsDomainState};
use crate::who_is_told::reader::read_hidden_from_caller;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use parking_lot::{Mutex, RwLock};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::watch;
use uuid::Uuid;

/// The most projects whose findings are kept (`InMemoryTTLCache`'s 10,000).
const MAX_KEPT_PROJECTS: usize = 10_000;

/// The most records of a kind read for a caller (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: u32 = 10_000;

/// What a caller waiting on a computation is told when it stopped without an answer.
const STOPPED: &str = "Setup Health stopped working this project's findings out before it finished. Try again in a moment.";

/// A project's findings, as worked out at `checked_at` (`ProjectFindings`), with what they
/// leave out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectFindings {
    /// The findings, in the order they are shown.
    pub findings: Vec<Finding>,
    /// How many monitors' chains were looked at.
    pub monitor_count: usize,
    /// When the facts were read.
    pub checked_at: String,
    /// The facts the findings were worked out from, kept only when a monitor would open a
    /// private record: a person who may not read it is told them again without it
    /// ([`findings_for_caller`]).
    pub facts: Option<Arc<Facts>>,
    /// What the findings leave out.
    pub blockers: Blockers,
}

type Outcome = Option<Result<Arc<ProjectFindings>, DomainError>>;

/// A computation under way, so two asks at once share one.
#[derive(Debug)]
struct Running {
    run: u64,
    outcome: watch::Receiver<Outcome>,
}

/// Findings kept until `expires_at`.
#[derive(Debug)]
struct Kept {
    expires_at: DateTime<Utc>,
    written: u64,
    findings: Arc<ProjectFindings>,
}

/// Setup Health's settings, its kept findings and its computations under way.
#[derive(Debug, Default)]
pub struct SetupHealthHub {
    settings: RwLock<SetupHealthSettings>,
    kept: Mutex<HashMap<String, Kept>>,
    running: Mutex<HashMap<String, Running>>,
    counter: AtomicU64,
}

impl SetupHealthHub {
    /// Sets what Setup Health reads of the server it runs on.
    pub fn configure(&self, settings: SetupHealthSettings) {
        *self.settings.write() = settings;
    }

    /// What Setup Health reads of the server it runs on.
    pub fn settings(&self) -> SetupHealthSettings {
        self.settings.read().clone()
    }

    /// Forgets every kept answer and every computation under way (`clearCache`).
    pub fn clear(&self) {
        self.kept.lock().clear();
        self.running.lock().clear();
    }

    fn next(&self) -> u64 {
        self.counter.fetch_add(1, Ordering::Relaxed)
    }

    fn kept(&self, key: &str, now: DateTime<Utc>) -> Option<Arc<ProjectFindings>> {
        let mut kept = self.kept.lock();
        let entry = kept.get(key)?;
        if now > entry.expires_at {
            kept.remove(key);
            return None;
        }
        Some(Arc::clone(&entry.findings))
    }

    fn keep(&self, key: &str, findings: Arc<ProjectFindings>, now: DateTime<Utc>) {
        let written = self.next();
        let mut kept = self.kept.lock();
        if kept.len() >= MAX_KEPT_PROJECTS && !kept.contains_key(key) {
            kept.retain(|_, entry| now <= entry.expires_at);
            if kept.len() >= MAX_KEPT_PROJECTS {
                let oldest = kept
                    .iter()
                    .min_by_key(|(_, entry)| entry.written)
                    .map(|(key, _)| key.clone());
                if let Some(oldest) = oldest {
                    kept.remove(&oldest);
                }
            }
        }
        kept.insert(
            key.to_string(),
            Kept {
                expires_at: now
                    .checked_add_signed(Duration::milliseconds(SETUP_HEALTH_CACHE_TTL_IN_MS))
                    .unwrap_or(DateTime::<Utc>::MAX_UTC),
                written,
                findings,
            },
        );
    }
}

fn pool_of(state: &IncidentsDomainState) -> Result<PgPool, DomainError> {
    state.incidents_store.pg_pool().cloned().ok_or_else(|| {
        DomainError::Internal(
            "Setup Health reads a project's records from PostgreSQL, which this server is not connected to."
                .to_string(),
        )
    })
}

/// Works the project's findings out (`compute`).
async fn compute(
    state: &IncidentsDomainState,
    project: Uuid,
) -> Result<ProjectFindings, DomainError> {
    let pool = pool_of(state)?;
    let settings = state.setup_health.settings();
    let read = read_facts(&pool, state, &settings, project).await?;
    let findings = get_setup_health_findings(&read.facts);
    let monitor_count = read.facts.chains.len();
    let checked_at = iso(read.facts.now);
    let facts = has_private_event(&read.facts).then(|| Arc::new(read.facts));
    Ok(ProjectFindings {
        findings,
        monitor_count,
        checked_at,
        facts,
        blockers: read.blockers,
    })
}

/// The project's findings as this person's cards say them (`getFindingsForCaller`, #9370):
/// without what a private record they may not read would raise - read as each monitor's card
/// reads it for them - or the project's own, when nothing is hidden from them.
async fn findings_for_caller(
    pool: &PgPool,
    computed: &ProjectFindings,
    props: &InteractionProps,
) -> Result<Vec<Finding>, DomainError> {
    let Some(facts) = computed.facts.as_deref() else {
        return Ok(computed.findings.clone());
    };
    let hidden = read_hidden_from_caller(pool, props, &facts.chains).await?;
    Ok(
        match facts_for_reader(facts, &|event| hidden.is_hidden(event)) {
            Some(told) => get_setup_health_findings(&told),
            None => computed.findings.clone(),
        },
    )
}

async fn wait(mut outcome: watch::Receiver<Outcome>) -> Result<Arc<ProjectFindings>, DomainError> {
    let answer: Outcome = match outcome.wait_for(Option::is_some).await {
        Ok(seen) => seen.clone(),
        Err(_) => None,
    };
    answer.unwrap_or_else(|| Err(DomainError::Internal(STOPPED.to_string())))
}

/// The project's findings, kept a minute; `refresh` works them out again now
/// (`getProjectFindings`). The work goes on when the caller who started it goes away, so
/// whoever waits on it - and the next minute's callers - still have its answer.
pub async fn project_findings(
    state: &Arc<IncidentsDomainState>,
    project: Uuid,
    refresh: bool,
) -> Result<Arc<ProjectFindings>, DomainError> {
    let hub = &state.setup_health;
    let key = project.to_string();
    if !refresh {
        if let Some(kept) = hub.kept(&key, state.clock.now()) {
            return Ok(kept);
        }
        let running = hub
            .running
            .lock()
            .get(&key)
            .map(|running| running.outcome.clone());
        if let Some(outcome) = running {
            return wait(outcome).await;
        }
    }
    let run = hub.next();
    let (tell, outcome) = watch::channel::<Outcome>(None);
    hub.running.lock().insert(
        key.clone(),
        Running {
            run,
            outcome: outcome.clone(),
        },
    );
    let worker = Arc::clone(state);
    tokio::spawn(async move {
        let worked = compute(&worker, project).await.map(Arc::new);
        let hub = &worker.setup_health;
        if let Ok(found) = &worked {
            hub.keep(&key, Arc::clone(found), worker.clock.now());
        }
        {
            let mut running = hub.running.lock();
            if running.get(&key).is_some_and(|running| running.run == run) {
                running.remove(&key);
            }
        }
        let _previous = tell.send_replace(Some(worked));
    });
    wait(outcome).await
}

/// The refusal of an answer the findings leave something out of: whom a monitor's incidents
/// and alerts page, while an owner or label rule inherits from a resource.
fn refusal_of_answer(blockers: &Blockers) -> Option<&'static str> {
    (!blockers.chain_monitor_ids.is_empty()).then_some(NOT_SERVED_INHERITED_RESOURCES)
}

/// The refusal of a record's answer its findings leave something out of: what a monitor's
/// incidents and alerts page is about the monitor and the policies they page. The people
/// paged and the server are no record with a page.
fn refusal_of_record(blockers: &Blockers, kind: RecordKind, id: &str) -> Option<&'static str> {
    let is_left_out = match kind {
        RecordKind::Monitor => blockers.chain_monitor_ids.contains(id),
        RecordKind::OnCallDutyPolicy => !blockers.chain_monitor_ids.is_empty(),
        _ => false,
    };
    is_left_out.then_some(NOT_SERVED_INHERITED_RESOURCES)
}

/// The table a record kind is read from for a caller.
fn table_of(kind: RecordKind) -> Option<&'static str> {
    Some(match kind {
        RecordKind::Monitor => "Monitor",
        RecordKind::OnCallDutyPolicy => "OnCallDutyPolicy",
        RecordKind::OnCallDutyPolicySchedule => "OnCallDutyPolicySchedule",
        RecordKind::StatusPage => "StatusPage",
        RecordKind::Dashboard => "Dashboard",
        RecordKind::Form => "Form",
        RecordKind::TelemetryIngestionKey => "TelemetryIngestionKey",
        RecordKind::Team => "Team",
        RecordKind::IncidentOwnerRule => "IncidentOwnerRule",
        RecordKind::AlertOwnerRule => "AlertOwnerRule",
        RecordKind::ProjectCallSMSConfig => "ProjectCallSMSConfig",
        RecordKind::ProjectSmtpConfig => "ProjectSMTPConfig",
        RecordKind::WorkspaceProjectAuthToken => "WorkspaceProjectAuthToken",
        RecordKind::WorkspaceNotificationRule => "WorkspaceNotificationRule",
        RecordKind::Probe => "Probe",
        RecordKind::Runner => "Runner",
        RecordKind::Host => "Host",
        RecordKind::KubernetesCluster => "KubernetesCluster",
        RecordKind::DockerHost => "DockerHost",
        RecordKind::CloudConnection => "CloudConnection",
        RecordKind::SecurityEventConnection => "SecurityEventConnection",
        RecordKind::DataBiConnection => "DataBiConnection",
        _ => return None,
    })
}

fn id_of(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(id) => Some(id.clone()),
        Value::Object(wrapped) => wrapped
            .get("value")
            .and_then(Value::as_str)
            .map(str::to_string),
        _ => None,
    }
    .map(|id| id.trim().to_string())
    .filter(|id| !id.is_empty())
}

/// The records of `kind` the findings name that the caller may read, asked as they would list
/// them with `columns`: none, when they may not (`readReadable`'s `readIds`).
async fn read_ids(
    service: &PgService,
    project: Uuid,
    props: &InteractionProps,
    findings: &[Finding],
    kind: RecordKind,
    columns: &[&str],
) -> HashSet<String> {
    let ids = record_ids(findings, kind);
    if ids.is_empty() {
        return HashSet::new();
    }
    let Some(table) = table_of(kind).and_then(find_table) else {
        tracing::debug!(
            "Setup health: the caller may not read some {} records: no table holds them",
            kind.as_str()
        );
        return HashSet::new();
    };
    let mut query = Map::new();
    query.insert(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": ids }),
    );
    query.insert("projectId".to_string(), json!(project.to_string()));
    let select: Map<String, Value> = columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect();
    match service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            LIMIT_PER_PROJECT,
            props,
            false,
        )
        .await
    {
        Ok(found) => found
            .rows
            .iter()
            .filter_map(|row| id_of(row.get("_id")))
            .collect(),
        Err(error) => {
            tracing::debug!(
                "Setup health: the caller may not read some {} records: {error}",
                kind.as_str()
            );
            HashSet::new()
        }
    }
}

/// Whether the caller may read who is on call: whether they may read the project's on-call
/// policies, asked only when a finding names a person (`canReadResponders`).
async fn can_read_responders(
    service: &PgService,
    project: Uuid,
    props: &InteractionProps,
    findings: &[Finding],
) -> bool {
    if record_ids(findings, RecordKind::User).is_empty() {
        return false;
    }
    let Some(table) = find_table("OnCallDutyPolicy") else {
        return false;
    };
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project.to_string()));
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    service
        .find_by(table, query, Some(&select), None, 0, 1, props, false)
        .await
        .is_ok()
}

/// What the caller may read of the records the findings name (`readReadable`).
async fn read_readable(
    pool: &PgPool,
    state: &IncidentsDomainState,
    project: Uuid,
    props: &InteractionProps,
    findings: &[Finding],
) -> Readable {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: state.encryption_secret.clone(),
            ..PgServiceConfig::default()
        },
    );
    let mut readable = Readable::default();
    for kind in READ_KINDS {
        let ids = read_ids(&service, project, props, findings, *kind, &["_id"]).await;
        readable.ids.insert(*kind, ids);
    }
    readable.can_read_responders = can_read_responders(&service, project, props, findings).await;
    // What a provider said, for whoever may read a config's sending health or why a
    // connection or a rule's channel broke.
    for (kind, column) in [
        (RecordKind::ProjectCallSMSConfig, "sendingHealth"),
        (RecordKind::ProjectSmtpConfig, "sendingHealth"),
        (RecordKind::WorkspaceProjectAuthToken, "brokenReason"),
        (RecordKind::WorkspaceNotificationRule, "brokenReason"),
    ] {
        let ids = read_ids(&service, project, props, findings, kind, &["_id", column]).await;
        readable.detail_ids.extend(ids);
    }
    readable
}

/// The answer for one person: the findings about records they may read, with the dismissed
/// ones set apart (`getForCaller`).
pub async fn answer_for_caller(
    state: &Arc<IncidentsDomainState>,
    project: Uuid,
    props: &InteractionProps,
    refresh: bool,
) -> Result<Answer, DomainError> {
    let computed = project_findings(state, project, refresh).await?;
    if let Some(refusal) = refusal_of_answer(&computed.blockers) {
        return Err(DomainError::BadData(refusal.to_string()));
    }
    let pool = pool_of(state)?;
    let findings = findings_for_caller(&pool, &computed, props).await?;
    let readable = read_readable(&pool, state, project, props, &findings).await;
    let visible = redact_findings(&findings, &readable);
    let dismissals = read_dismissals(&pool, project).await?;
    let (open, dismissed) = apply_dismissals(visible, &dismissals);
    Ok(Answer {
        counts: counts(&open),
        findings: open,
        dismissed,
        monitor_count: computed.monitor_count,
        checked_at: computed.checked_at.clone(),
    })
}

/// A record's open findings, for the line at the top of its page (`getForRecord`).
pub async fn answer_for_record(
    state: &Arc<IncidentsDomainState>,
    project: Uuid,
    props: &InteractionProps,
    kind: RecordKind,
    id: &str,
    refresh: bool,
) -> Result<RecordAnswer, DomainError> {
    let computed = project_findings(state, project, refresh).await?;
    if let Some(refusal) = refusal_of_record(&computed.blockers, kind, id) {
        return Err(DomainError::BadData(refusal.to_string()));
    }
    let nothing = || RecordAnswer {
        findings: Vec::new(),
        checked_at: computed.checked_at.clone(),
    };
    let pool = pool_of(state)?;
    let about = findings_for_record(
        &findings_for_caller(&pool, &computed, props).await?,
        kind,
        id,
    );
    if about.is_empty() {
        return Ok(nothing());
    }
    let readable = read_readable(&pool, state, project, props, &about).await;
    let visible = redact_findings(&about, &readable);
    if visible.is_empty() {
        return Ok(nothing());
    }
    let dismissals = read_dismissals(&pool, project).await?;
    Ok(RecordAnswer {
        findings: apply_dismissals(visible, &dismissals).0,
        checked_at: computed.checked_at.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blockers(monitors: &[&str]) -> Blockers {
        Blockers {
            chain_monitor_ids: monitors.iter().map(|id| (*id).to_string()).collect(),
        }
    }

    #[test]
    fn an_answer_is_refused_while_a_rule_inherits_what_its_chains_leave_out() {
        assert_eq!(refusal_of_answer(&blockers(&[])), None);
        assert_eq!(
            refusal_of_answer(&blockers(&["m"])),
            Some(NOT_SERVED_INHERITED_RESOURCES)
        );
    }

    #[test]
    fn a_record_is_refused_only_when_its_own_findings_would_be_left_out() {
        let some = blockers(&["m"]);
        assert_eq!(
            refusal_of_record(&some, RecordKind::Monitor, "m"),
            Some(NOT_SERVED_INHERITED_RESOURCES)
        );
        assert_eq!(refusal_of_record(&some, RecordKind::Monitor, "other"), None);
        assert_eq!(
            refusal_of_record(&some, RecordKind::OnCallDutyPolicy, "p"),
            Some(NOT_SERVED_INHERITED_RESOURCES)
        );
        assert_eq!(
            refusal_of_record(&some, RecordKind::OnCallDutyPolicySchedule, "s"),
            None
        );
        assert_eq!(refusal_of_record(&some, RecordKind::StatusPage, "s"), None);
        let none = blockers(&[]);
        assert_eq!(
            refusal_of_record(&none, RecordKind::OnCallDutyPolicy, "p"),
            None
        );
    }

    #[test]
    fn kept_findings_last_a_minute() {
        let hub = SetupHealthHub::default();
        let at =
            DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap_or(DateTime::<Utc>::MIN_UTC);
        let findings = Arc::new(ProjectFindings {
            findings: Vec::new(),
            monitor_count: 0,
            checked_at: iso(at),
            facts: None,
            blockers: Blockers::default(),
        });
        hub.keep("p", Arc::clone(&findings), at);
        assert_eq!(hub.kept("p", at + Duration::seconds(60)), Some(findings));
        assert_eq!(hub.kept("p", at + Duration::milliseconds(60_001)), None);
        assert_eq!(hub.kept("p", at), None);
    }
}
