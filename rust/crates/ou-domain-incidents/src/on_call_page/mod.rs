//! A page that somebody asks for (Node's `OnCallPageService.page`): people, teams, on-call
//! schedules and on-call policies, about an incident, an alert, or something new, which becomes
//! an alert. The chats ask for one, and a workflow's Page steps.
//!
//! What whoever asks may do decides whether the page goes out at all, which teams, schedules,
//! policies, incidents and alerts are found, and whether the alert may be created.
//!
//! Whom the page names is looked up before anything is written, so a page that can reach nobody
//! leaves no alert behind. One target that cannot be found does not stop the others.
//!
//! People, teams and schedules are paged directly ([`EscalationEngine::start_direct_page`]). A
//! policy named for an existing record is started as whoever asks, and its rules page from there;
//! one named for something new goes on the new alert, which starts it as it starts its own. Node
//! waited for a new record's Slack and Microsoft Teams channels before it paged; here what is said
//! of a record before its channels are open is posted in them once they are, so the page never
//! waits.

mod record;
mod targets;
mod words;

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use ou_db_pg::table_permission::{check_model_permissions, ModelPermissions};
use ou_db_pg::{find_table, DatabaseRequestType, DbError, InteractionProps, PgRow, PgService};
use ou_notifications::on_call_pages::{
    OnCallPages, PageAbout, PageError, PageRecord, PageRecordKind, PageRequest, PageResult,
    StartedPolicy, MAX_PAGE_TARGETS, OBSERVERS_NEED_A_RECORD,
};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::escalation::{DirectPageAsk, DirectPageRequest, DirectPageWorkflow, EscalationEngine};
use crate::on_their_way;
use crate::policy_runs::run_message::{
    refresh_on_call_policy_run_message_now, runs_of_record, RunMessageConfig,
};
use crate::state::DomainError;
use words::{as_sentence, summary_of, NamedOutcome};

/// What a run about an incident, and one about an alert, page people with
/// (`UserNotificationEventType`, as it is stored).
const INCIDENT_CREATED: &str = "Incident Created";
const ALERT_CREATED: &str = "Alert Created";

/// A page's run, whoever starts it.
const RUNS: &str = "OnCallDutyPolicyExecutionLog";

/// What somebody who may start on-call runs, and may not page people directly, is told first
/// (`ON_CALL_DIRECT_PAGE_NOT_ALLOWED_MESSAGE`); why follows it.
const DIRECT_PAGE_NOT_ALLOWED: &str =
    "Paging people, teams or on-call schedules directly takes access to every on-call policy of the project.";

/// Pages whom somebody asks for.
#[derive(Clone)]
pub struct OnCallPager {
    pool: PgPool,
    service: Arc<PgService>,
    engine: Arc<EscalationEngine>,
}

impl fmt::Debug for OnCallPager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OnCallPager").finish_non_exhaustive()
    }
}

impl OnCallPager {
    /// A pager that reads and writes through `service`, and pages people through `engine`.
    pub fn new(pool: PgPool, service: Arc<PgService>, engine: Arc<EscalationEngine>) -> Self {
        Self {
            pool,
            service,
            engine,
        }
    }

    /// Pages whom `request` names, as whoever asks.
    ///
    /// # Errors
    ///
    /// [`PageError`] when nobody could be paged, and why.
    pub async fn page(&self, request: &PageRequest) -> Result<PageResult, PageError> {
        assert_well_formed(request)?;
        self.assert_may_page(request).await?;

        let targets = self.resolve_targets(request).await?;
        if targets.is_empty() {
            return Err(nobody_was_paged(&targets.not_found.join(" ")));
        }
        let record = self.resolve_record(request, &targets.policies).await?;
        let message = match &request.about {
            PageAbout::Record { message, .. } => message.clone(),
            // Its alert's title says what it is about.
            PageAbout::NewAlert { .. } => None,
        };

        let mut left_out = targets.not_found.clone();
        let mut started = Vec::new();
        // A new alert names the policies itself, and has started them.
        let started_already = if record.is_new && !targets.policies.is_empty() {
            self.runs_of_new(&record).await
        } else {
            HashMap::new()
        };
        for policy in &targets.policies {
            let run_id = if record.is_new {
                Ok(started_already.get(&policy.id).copied())
            } else {
                self.start_policy(request, policy.id, &record, message.as_deref())
                    .await
            };
            match run_id {
                Ok(run_id) => started.push(StartedPolicy {
                    id: policy.id,
                    name: policy.name.clone(),
                    run_id,
                }),
                Err(error) => {
                    tracing::error!(
                        project_id = %request.project_id,
                        policy_id = %policy.id,
                        %error,
                        "A page could not start an on-call policy"
                    );
                    let why = words_of(&error).unwrap_or("an error occurred".to_string());
                    left_out.push(format!(
                        "On-call policy {} could not be started: {}",
                        policy.name,
                        as_sentence(&why)
                    ));
                }
            }
        }

        let direct = targets.direct();
        let (run_id, outcome) = if direct.count() == 0 {
            (None, NamedOutcome::default())
        } else {
            let props = &request.props;
            let run = self
                .engine
                .start_direct_page(DirectPageRequest {
                    project_id: request.project_id.to_string(),
                    about: record.about(),
                    title: record.title.clone(),
                    targets: direct,
                    asked: DirectPageAsk {
                        user_id: props.user_id.clone(),
                        message,
                    },
                    workflow: props.workflow_id.as_ref().map(|id| DirectPageWorkflow {
                        id: id.to_lowercase(),
                        name: workflow_name(props).unwrap_or_default(),
                    }),
                    is_observer_page: request.as_observers,
                })
                .await
                .map_err(|error| match error {
                    DomainError::BadData(words) => PageError::Refused(words),
                    other => could_not_be_sent(&other),
                })?;
            let outcome = self.name_outcome(&run.outcome, &targets).await?;
            (Uuid::parse_str(&run.execution_log_id).ok(), outcome)
        };

        Ok(PageResult {
            summary: summary_of(
                &record.label,
                &outcome.described,
                &started,
                &[left_out.as_slice(), &outcome.not_paged].concat(),
                request.as_observers,
            ),
            record: record.named(),
            paged: outcome.paged,
            started_policies: started,
            left_out,
            not_paged: outcome.not_paged,
            run_id,
            is_observer_page: request.as_observers,
        })
    }

    /// Whether whoever asks may page at all - the permission to start an on-call run, on a plan
    /// that includes on-call - and, for people, teams and schedules, whether they may page with no
    /// policy behind the page (`assertCallerMayPageDirectly`): what creating such a run themselves
    /// would ask of them, so that somebody who may only start one team's policies cannot page
    /// whoever they like by naming no policy. Asked before anything named is read, so a refusal
    /// tells nobody what the project has.
    async fn assert_may_page(&self, request: &PageRequest) -> Result<(), PageError> {
        let runs = table(RUNS)?;
        check_model_permissions(
            &ModelPermissions::for_table(runs),
            &request.props,
            DatabaseRequestType::Create,
        )
        .map_err(refused)?;
        if request.targets.count_direct() == 0 {
            return Ok(());
        }
        let kind = match request.about {
            PageAbout::Record { kind, .. } => kind,
            PageAbout::NewAlert { .. } => PageRecordKind::Alert,
        };
        let run = Map::from_iter([
            ("projectId".to_string(), json!(request.project_id)),
            (
                "userNotificationEventType".to_string(),
                json!(record::event_type_of(kind)),
            ),
        ]);
        self.service
            .check_caller_may_create(runs, run, &request.props)
            .await
            .map_err(|error| match error {
                DbError::NotAuthorized(words) => {
                    PageError::NotAllowed(format!("{DIRECT_PAGE_NOT_ALLOWED} {words}"))
                }
                other => refused(other),
            })
    }
}

/// The chats' pages ([`OnCallPages`]). Each is sent behind whoever asks for it: a server that
/// stops waits for it.
#[derive(Debug, Clone)]
pub struct DomainOnCallPages {
    pager: OnCallPager,
    run_messages: RunMessageConfig,
}

impl DomainOnCallPages {
    /// Pages through `pager`, showing the runs as `run_messages` says.
    pub fn new(pager: OnCallPager, run_messages: RunMessageConfig) -> Self {
        Self {
            pager,
            run_messages,
        }
    }
}

#[async_trait]
impl OnCallPages for DomainOnCallPages {
    async fn page(&self, request: PageRequest) -> Result<PageResult, PageError> {
        let (tell, told) = oneshot::channel();
        let pager = self.pager.clone();
        on_their_way::start(async move {
            // Nobody waits for the answer any more: the page went out all the same.
            let _ = tell.send(pager.page(&request).await);
        });
        told.await
            .unwrap_or_else(|_| Err(could_not_be_sent(&"it was cut off")))
    }

    async fn on_call_now(
        &self,
        project_id: Uuid,
        schedule_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, String>, PageError> {
        self.pager.on_call_now(project_id, schedule_ids).await
    }

    async fn runs_about(&self, record: &PageRecord) -> Vec<Uuid> {
        let table = match record.kind {
            PageRecordKind::Incident => "Incident",
            PageRecordKind::Alert => "Alert",
        };
        runs_of_record(&self.pager.pool, table, record.id)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(record_id = %record.id, %error, "Could not read which runs page about a record that a page created");
                Vec::new()
            })
    }

    async fn show_run(&self, run_id: Uuid) {
        let pool = &self.pager.pool;
        if let Err(error) =
            refresh_on_call_policy_run_message_now(pool, run_id, &self.run_messages).await
        {
            tracing::warn!(%run_id, %error, "The run of a page could not be shown where it was asked for");
        }
    }
}

/// Refuses a page with nobody to page, with nothing to say what it is about, or that keeps
/// people informed about something nobody responds to yet (`assertRequestIsWellFormed`).
fn assert_well_formed(request: &PageRequest) -> Result<(), PageError> {
    let refuse = |words: String| Err(PageError::Refused(words));
    let count = request.targets.count();
    if count == 0 {
        return refuse("A page needs somebody to page: a person, a team, an on-call schedule or an on-call policy.".to_string());
    }
    if count > MAX_PAGE_TARGETS {
        return refuse(format!(
            "A page names at most {MAX_PAGE_TARGETS} people, teams, on-call schedules and on-call policies. This one names {count}."
        ));
    }
    if let PageAbout::NewAlert { title, .. } = &request.about {
        if title.trim().is_empty() {
            return refuse(
                "A page about something new needs a title: it is what the people paged are told."
                    .to_string(),
            );
        }
        // Somebody has to respond to something new.
        if request.as_observers {
            return refuse(OBSERVERS_NEED_A_RECORD.to_string());
        }
    }
    Ok(())
}

/// The words of a refusal, which are written to be read; none for a fault of the server's.
fn words_of(error: &DbError) -> Option<String> {
    match error {
        DbError::Database(_)
        | DbError::DatabaseRefusal(_)
        | DbError::QueryTimeout(_)
        | DbError::ServiceUnavailable(_) => None,
        refusal => Some(refusal.to_string()),
    }
}

/// What whoever asks is told when the database layer refuses the page, or could not answer.
fn refused(error: DbError) -> PageError {
    let Some(words) = words_of(&error) else {
        return could_not_be_sent(&error);
    };
    match error {
        DbError::NotAuthorized(_) | DbError::NotAuthenticated(_) | DbError::Forbidden(_) => {
            PageError::NotAllowed(words)
        }
        _ => PageError::Refused(words),
    }
}

/// A fault of the server's: why is in the log.
fn could_not_be_sent(error: &dyn fmt::Display) -> PageError {
    tracing::error!(%error, "A page could not be sent");
    PageError::Failed
}

fn nobody_was_paged(why: &str) -> PageError {
    PageError::Refused(format!("Nobody was paged. {why}").trim().to_string())
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, PageError> {
    find_table(name).ok_or_else(|| could_not_be_sent(&format!("{name} is not in the schema")))
}

fn select_of(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect()
}

fn text(row: &PgRow, column: &str) -> Option<String> {
    row.get(column)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn id_of(row: &PgRow) -> Option<Uuid> {
    Uuid::parse_str(row.get("_id")?.as_str()?).ok()
}

/// The workflow that asks, by the name it has now.
fn workflow_name(props: &InteractionProps) -> Option<String> {
    props
        .workflow_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests;
