//! The answers (`SetupHealthService`): a project's findings, worked out once a minute and
//! shared by whoever asks meanwhile, cut to what each caller may read, with the dismissed ones
//! set apart.

use super::facts::{read_dismissals, read_facts};
use super::model::{
    apply_dismissals, counts, facts_for_reader, findings_for_record, get_setup_health_findings,
    has_private_event, iso, record_ids, redact_findings, Answer, Facts, Finding, Readable,
    RecordAnswer, RecordKind, READ_KINDS, SETUP_HEALTH_CACHE_TTL_IN_MS,
};
use super::SetupHealthSettings;
use crate::readiness::user_ids_paged_by;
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

/// A project's findings, as worked out at `checked_at` (`ProjectFindings`).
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
    let facts = read_facts(&pool, state, &settings, project).await?;
    let findings = get_setup_health_findings(&facts);
    let monitor_count = facts.chains.len();
    let checked_at = iso(facts.now);
    let facts = has_private_event(&facts).then(|| Arc::new(facts));
    Ok(ProjectFindings {
        findings,
        monitor_count,
        checked_at,
        facts,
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
        match facts_for_reader(facts, &|record| hidden.is_hidden(record)) {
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
    answer.unwrap_or_else(|| Err(DomainError::Failed(STOPPED.to_string())))
}

/// The project's findings, kept a minute; `refresh` works them out again now
/// (`getProjectFindings`). The work goes on when the caller who started it goes away, so
/// whoever waits on it - and the next minute's callers - still have its answer.
pub(crate) async fn project_findings(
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
    ou_runtime::requests::spawn(async move {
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
        RecordKind::IncidentGroupingRule => "IncidentGroupingRule",
        RecordKind::AlertGroupingRule => "AlertGroupingRule",
        RecordKind::IncidentEpisodeOwnerRule => "IncidentEpisodeOwnerRule",
        RecordKind::AlertEpisodeOwnerRule => "AlertEpisodeOwnerRule",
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
        RecordKind::SecurityEventDestination => "SecurityEventDestination",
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

/// The people the findings name whom the caller may read to be on call: those that the on-call
/// policies they may read can page, as Readiness shows them (`canReadResponders`).
async fn read_responders(
    service: &PgService,
    state: &IncidentsDomainState,
    project: Uuid,
    props: &InteractionProps,
    findings: &[Finding],
) -> Result<HashSet<String>, DomainError> {
    let named: HashSet<String> = record_ids(findings, RecordKind::User).into_iter().collect();
    if named.is_empty() {
        return Ok(named);
    }
    let policies = find_table("OnCallDutyPolicy").ok_or_else(|| {
        DomainError::Internal("On-call policies have no table to be read from.".to_string())
    })?;
    let project_id = project.to_string();
    let reader = InteractionProps {
        tenant_id: Some(project_id.clone()),
        is_multi_tenant_request: false,
        ..props.clone()
    };
    if service.reads_every_record(policies, &reader)? {
        return Ok(named);
    }
    let store = state.oncall_store.as_ref();
    let in_service = store.list_policies_in_service(&project_id).await?;
    let in_service: Vec<Uuid> = in_service
        .iter()
        .filter_map(|policy| Uuid::parse_str(&policy.id).ok())
        .collect();
    let read = service
        .ids_read_among(policies, &in_service, &reader)
        .await?;
    if read.is_empty() {
        return Ok(HashSet::new());
    }
    let read: Vec<String> = read.iter().map(Uuid::to_string).collect();
    let paged = user_ids_paged_by(store, &project_id, &read, state.clock.now()).await?;
    Ok(named
        .into_iter()
        .filter(|user| paged.contains(&user.to_lowercase()))
        .collect())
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
            ..PgServiceConfig::without_key()
        },
    );
    let mut readable = Readable::default();
    for kind in READ_KINDS {
        let ids = read_ids(&service, project, props, findings, *kind, &["_id"]).await;
        readable.ids.insert(*kind, ids);
    }
    let responders = read_responders(&service, state, project, props, findings).await;
    let responders = responders.unwrap_or_else(|error| {
        tracing::debug!("Setup health: the caller may not read who is on call: {error}");
        HashSet::new()
    });
    readable.ids.insert(RecordKind::User, responders);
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
pub(crate) async fn answer_for_caller(
    state: &Arc<IncidentsDomainState>,
    project: Uuid,
    props: &InteractionProps,
    refresh: bool,
) -> Result<Answer, DomainError> {
    let computed = project_findings(state, project, refresh).await?;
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
pub(crate) async fn answer_for_record(
    state: &Arc<IncidentsDomainState>,
    project: Uuid,
    props: &InteractionProps,
    kind: RecordKind,
    id: &str,
    refresh: bool,
) -> Result<RecordAnswer, DomainError> {
    let computed = project_findings(state, project, refresh).await?;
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
#[path = "service_tests.rs"]
mod service_tests;

#[cfg(test)]
mod tests {
    use super::*;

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
        });
        hub.keep("p", Arc::clone(&findings), at);
        assert_eq!(hub.kept("p", at + Duration::seconds(60)), Some(findings));
        assert_eq!(hub.kept("p", at + Duration::milliseconds(60_001)), None);
        assert_eq!(hub.kept("p", at), None);
    }
}
