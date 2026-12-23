//! What a workflow's Page steps page with (Node's `OnCallPageService.page`): people, teams,
//! on-call schedules and on-call policies, about an incident, an alert, or something new, which
//! becomes an alert.
//!
//! The page is the run's own ([`RunPrincipal`]): what the workflow runs as decides whether it may
//! page at all, which teams, schedules, policies, incidents and alerts it finds, and whether it
//! may create the alert. A private incident or alert is never found: no workflow sees one.
//!
//! Whom the page names is looked up before anything is written, so a page that can reach nobody
//! leaves no alert behind. One target that cannot be found does not stop the others.
//!
//! People, teams and schedules are paged directly ([`EscalationEngine::start_direct_page`]). A
//! policy named for an existing record is started as the run, and its rules page from there; one
//! named for something new goes on the new alert, which starts it as it starts its own. Node waited
//! for a new record's Slack and Microsoft Teams channels before it paged; here what is said of a
//! record before its channels are open is posted in them once they are, so the page never waits.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use ou_db_pg::hooks::CreateBy;
use ou_db_pg::table_permission::{check_model_permissions, ModelPermissions};
use ou_db_pg::{find_table, DatabaseRequestType, DbError, InteractionProps, PgRow, PgService};
use ou_domain_incidents::escalation::direct_page::MAX_DIRECT_PAGE_TARGETS;
use ou_domain_incidents::escalation::{
    DirectPageAbout, DirectPageNotPaged, DirectPageNotPagedReason, DirectPageOutcome,
    DirectPagePaged, DirectPageRequest, DirectPageTargets, DirectPageWorkflow, EscalationEngine,
};
use ou_domain_incidents::state::DomainError;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_schema_ir::PgTableDescriptor;
use ou_workflow::{
    OnCallPageAbout, OnCallPageAs, OnCallPageBackend, OnCallPageRequest, OnCallPageResult,
    PageTargetKind, PagedPerson, RunPrincipal, WorkflowError,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// What a run about an incident, and one about an alert, page people with
/// (`UserNotificationEventType`, as it is stored).
const INCIDENT_CREATED: &str = "Incident Created";
const ALERT_CREATED: &str = "Alert Created";

/// A page's run, whoever starts it.
const RUNS: &str = "OnCallDutyPolicyExecutionLog";

/// How many of the people paged a summary names before "and N others".
const MAX_NAMES_IN_SUMMARY: usize = 5;

/// What a page that failed for a reason that is not the workflow's says; why is in the log.
const COULD_NOT_BE_SENT: &str = "Nobody was paged: the page could not be sent.";

/// Why a page with nobody to act as is refused: every page of a run has its run.
const NOBODY_ASKS: &str =
    "Nobody was paged. This page does not say which workflow run it is of, so OneUptime cannot tell whom it may page.";

/// What somebody who may start on-call runs, and may not page people directly, is told first
/// (`ON_CALL_DIRECT_PAGE_NOT_ALLOWED_MESSAGE`); why follows it.
const DIRECT_PAGE_NOT_ALLOWED: &str =
    "Paging people, teams or on-call schedules directly takes access to every on-call policy of the project.";

/// `ON_CALL_OBSERVERS_NEED_A_RECORD_MESSAGE`.
const OBSERVERS_NEED_A_RECORD: &str =
    "Observers are kept informed about an incident or an alert that is already there, while somebody else responds. To page about something new, page responders.";

/// A person of the project, or whom a page reached.
#[derive(Debug, Clone)]
struct Person {
    id: Uuid,
    name: Option<String>,
    email: Option<String>,
}

impl Person {
    /// What a summary calls them: their name, else their email address.
    fn shown_as(&self) -> &str {
        [&self.name, &self.email]
            .into_iter()
            .filter_map(|text| text.as_deref().map(str::trim))
            .find(|text| !text.is_empty())
            .unwrap_or("Someone")
    }
}

/// A team, schedule or policy the run found, by its name.
#[derive(Debug, Clone)]
struct NamedTarget {
    id: Uuid,
    name: String,
}

/// Whom a page names, as the run found them (`ResolvedTargets`).
#[derive(Debug, Default)]
struct ResolvedTargets {
    people: Vec<Person>,
    teams: Vec<NamedTarget>,
    schedules: Vec<NamedTarget>,
    policies: Vec<NamedTarget>,
    /// What was named and cannot be paged, each as a sentence.
    not_found: Vec<String>,
}

impl ResolvedTargets {
    fn is_empty(&self) -> bool {
        self.policies.is_empty() && self.direct().count() == 0
    }

    /// Whom the page reaches with no policy behind it.
    fn direct(&self) -> DirectPageTargets {
        let ids = |targets: &[NamedTarget]| targets.iter().map(|t| t.id.to_string()).collect();
        DirectPageTargets {
            user_ids: self.people.iter().map(|p| p.id.to_string()).collect(),
            team_ids: ids(&self.teams),
            schedule_ids: ids(&self.schedules),
        }
    }
}

/// The kinds of record a page is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordKind {
    Incident,
    Alert,
}

impl RecordKind {
    /// Its table, which is also what a label calls it.
    const fn table(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
        }
    }

    /// Its word in the middle of a sentence.
    const fn noun(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
        }
    }

    /// The column of a run that names one.
    const fn run_column(self) -> &'static str {
        match self {
            Self::Incident => "triggeredByIncidentId",
            Self::Alert => "triggeredByAlertId",
        }
    }

    const fn event_type(self) -> &'static str {
        match self {
            Self::Incident => INCIDENT_CREATED,
            Self::Alert => ALERT_CREATED,
        }
    }

    /// The columns of its number, as the project writes it and as it is.
    const fn number_columns(self) -> [&'static str; 2] {
        match self {
            Self::Incident => ["incidentNumberWithPrefix", "incidentNumber"],
            Self::Alert => ["alertNumberWithPrefix", "alertNumber"],
        }
    }

    fn select(self) -> Map<String, Value> {
        let [prefixed, number] = self.number_columns();
        select_of(&["_id", "title", prefixed, number])
    }
}

/// The incident or the alert a page is about (`OnCallPageRecord`).
#[derive(Debug)]
struct PageRecord {
    kind: RecordKind,
    id: Uuid,
    /// "Incident INC-8", "Alert #12".
    label: String,
    title: String,
    /// The page created it: it is about something new.
    is_new: bool,
}

impl PageRecord {
    /// The record of `row`, read with [`RecordKind::select`].
    fn of_row(kind: RecordKind, row: &PgRow, is_new: bool) -> Option<Self> {
        let [prefixed, number] = kind.number_columns();
        let number = match text(row, prefixed) {
            Some(prefixed) => prefixed,
            None => format!(
                "#{}",
                row.get(number)
                    .filter(|number| !number.is_null())
                    .map(|number| number.as_str().map_or(number.to_string(), str::to_string))
                    .unwrap_or_default()
            ),
        };
        Some(Self {
            kind,
            id: id_of(row)?,
            label: format!("{} {number}", kind.table()),
            title: text(row, "title").unwrap_or_default(),
            is_new,
        })
    }

    fn about(&self) -> DirectPageAbout {
        let id = self.id.to_string();
        match self.kind {
            RecordKind::Incident => DirectPageAbout::Incident { id },
            RecordKind::Alert => DirectPageAbout::Alert { id },
        }
    }
}

/// Everybody a page reached and did not, by name (`nameOutcome`).
#[derive(Debug, Default)]
struct NamedOutcome {
    paged: Vec<PagedPerson>,
    /// "Jane Doe", "Jane Doe (on call in Primary)", "Sam Lee (covering for Alex Kim)".
    described: Vec<String>,
    not_paged: Vec<String>,
}

/// Pages for the Page steps, as the run they are of.
pub(super) struct PgWorkflowOnCallPageBackend {
    pool: PgPool,
    service: Arc<PgService>,
    pager: Arc<EscalationEngine>,
}

impl fmt::Debug for PgWorkflowOnCallPageBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgWorkflowOnCallPageBackend")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl OnCallPageBackend for PgWorkflowOnCallPageBackend {
    /// A page of no run has nobody's permissions, so it pages nobody.
    async fn page(&self, _request: OnCallPageRequest) -> Result<OnCallPageResult, WorkflowError> {
        Err(WorkflowError::NotAuthorized(NOBODY_ASKS.to_string()))
    }

    async fn page_with_principal(
        &self,
        request: OnCallPageRequest,
        principal: Option<&RunPrincipal>,
    ) -> Result<OnCallPageResult, WorkflowError> {
        match principal {
            Some(principal) => self.page_as(&request, principal).await,
            None => self.page(request).await,
        }
    }
}

impl PgWorkflowOnCallPageBackend {
    pub(super) fn new(pool: PgPool, service: Arc<PgService>, pager: Arc<EscalationEngine>) -> Self {
        Self {
            pool,
            service,
            pager,
        }
    }

    /// Pages whom `request` names, as the run of `principal`.
    async fn page_as(
        &self,
        request: &OnCallPageRequest,
        principal: &RunPrincipal,
    ) -> Result<OnCallPageResult, WorkflowError> {
        let grant = principal.grant().map_err(WorkflowError::NotAuthorized)?;
        let props = principal.props(&grant);
        let project = Uuid::parse_str(request.project_id.trim()).map_err(|_| {
            WorkflowError::BadData(format!("Invalid projectId: {}", request.project_id))
        })?;
        if props.normalized_tenant_id() != Some(project.to_string()) {
            return Err(WorkflowError::NotAuthorized(NOBODY_ASKS.to_string()));
        }
        assert_well_formed(request)?;
        self.assert_may_page(project, request, &props).await?;

        let targets = self.resolve_targets(project, request, &props).await?;
        if targets.is_empty() {
            return Err(nobody_was_paged(&targets.not_found.join(" ")));
        }
        let record = self
            .resolve_record(project, request, &targets.policies, &props)
            .await?;

        let is_observer_page = !record.is_new && request.page_as == OnCallPageAs::Observers;
        let mut not_paged = targets.not_found.clone();
        let mut started = Vec::new();
        for policy in &targets.policies {
            // A new alert names the policies itself, and starts them.
            if !record.is_new {
                if let Err(error) = self
                    .start_policy(project, policy, &record, is_observer_page, &props)
                    .await
                {
                    tracing::error!(
                        project_id = %project,
                        policy_id = %policy.id,
                        %error,
                        "A workflow's page could not start an on-call policy"
                    );
                    not_paged.push(format!(
                        "On-call policy {} could not be started: {}",
                        policy.name,
                        as_sentence(&words_of(&error).unwrap_or("an error occurred".to_string()))
                    ));
                    continue;
                }
            }
            started.push(policy);
        }

        let direct = targets.direct();
        let outcome = if direct.count() == 0 {
            NamedOutcome::default()
        } else {
            let run = self
                .pager
                .start_direct_page(DirectPageRequest {
                    project_id: project.to_string(),
                    about: record.about(),
                    title: record.title.clone(),
                    targets: direct,
                    workflow: Some(DirectPageWorkflow {
                        id: principal.workflow_id.to_lowercase(),
                        name: workflow_name(&props).unwrap_or_default(),
                    }),
                    is_observer_page,
                })
                .await
                .map_err(|error| match error {
                    DomainError::BadData(words) => WorkflowError::BadData(words),
                    other => could_not_be_sent(&other),
                })?;
            self.name_outcome(&run.outcome, &targets).await?
        };
        not_paged.extend(outcome.not_paged);

        let summary = summary_of(
            &record.label,
            &outcome.described,
            &started,
            &not_paged,
            is_observer_page,
        );
        let succeeded = !outcome.paged.is_empty() || !started.is_empty();
        let id_when = |kind| (record.kind == kind).then(|| record.id.to_string());
        Ok(OnCallPageResult {
            succeeded,
            error: (!succeeded).then(|| summary.clone()),
            summary,
            paged_users: outcome.paged,
            started_policy_ids: started.iter().map(|p| p.id.to_string()).collect(),
            alert_id: id_when(RecordKind::Alert),
            incident_id: id_when(RecordKind::Incident),
        })
    }

    /// Whether the run may page at all - the permission to start an on-call run, on a plan that
    /// includes on-call - and, for people, teams and schedules, whether it may page with no policy
    /// behind the page (`assertCallerMayPageDirectly`): what creating such a run itself would ask
    /// of it, so that a workflow that may only start one team's policies cannot page whoever it
    /// likes by naming no policy. Asked before anything named is read, so a refusal tells nobody
    /// what the project has.
    async fn assert_may_page(
        &self,
        project: Uuid,
        request: &OnCallPageRequest,
        props: &InteractionProps,
    ) -> Result<(), WorkflowError> {
        let runs = table(RUNS)?;
        check_model_permissions(
            &ModelPermissions::for_table(runs),
            props,
            DatabaseRequestType::Create,
        )
        .map_err(refused)?;
        if request.target_kind == PageTargetKind::OnCallPolicies {
            return Ok(());
        }
        let event_type = match request.about {
            OnCallPageAbout::Incident { .. } => INCIDENT_CREATED,
            OnCallPageAbout::Alert { .. } | OnCallPageAbout::NewAlert { .. } => ALERT_CREATED,
        };
        let run = Map::from_iter([
            ("projectId".to_string(), json!(project)),
            ("userNotificationEventType".to_string(), json!(event_type)),
        ]);
        self.service
            .check_caller_may_create(runs, run, props)
            .await
            .map_err(|error| match error {
                DbError::NotAuthorized(words) => {
                    WorkflowError::NotAuthorized(format!("{DIRECT_PAGE_NOT_ALLOWED} {words}"))
                }
                other => refused(other),
            })
    }

    /// Everything the page names, as the run reads it (`resolveTargets`): a team, schedule or
    /// policy it may not read is not found, exactly as one that is not there. People are held to
    /// the project's members.
    async fn resolve_targets(
        &self,
        project: Uuid,
        request: &OnCallPageRequest,
        props: &InteractionProps,
    ) -> Result<ResolvedTargets, WorkflowError> {
        let mut targets = ResolvedTargets::default();
        let ids = &request.target_ids;
        match request.target_kind {
            PageTargetKind::Users => {
                self.resolve_people(project, ids, &request.target_emails, &mut targets)
                    .await?;
            }
            PageTargetKind::Teams => {
                let found = self.read_named("Team", ids, &[], props).await?;
                for (id, row) in found {
                    match row {
                        Some(row) => targets.teams.push(named(&row, id, "Unnamed team")),
                        None => targets.not_found.push(format!("No team has the ID {id}.")),
                    }
                }
            }
            PageTargetKind::OnCallSchedules => {
                let found = self
                    .read_named("OnCallDutyPolicySchedule", ids, &[], props)
                    .await?;
                for (id, row) in found {
                    match row {
                        Some(row) => targets.schedules.push(named(&row, id, "Unnamed schedule")),
                        None => targets
                            .not_found
                            .push(format!("No on-call schedule has the ID {id}.")),
                    }
                }
            }
            PageTargetKind::OnCallPolicies => {
                let found = self
                    .read_named("OnCallDutyPolicy", ids, &["isArchived"], props)
                    .await?;
                for (id, row) in found {
                    let Some(row) = row else {
                        targets
                            .not_found
                            .push(format!("No on-call policy has the ID {id}."));
                        continue;
                    };
                    let policy = named(&row, id, "Unnamed policy");
                    if row.get("isArchived") == Some(&Value::Bool(true)) {
                        targets.not_found.push(format!(
                            "On-call policy {} is archived, so it pages no one.",
                            policy.name
                        ));
                    } else {
                        targets.policies.push(policy);
                    }
                }
            }
        }
        Ok(targets)
    }

    /// The people named by id or by the email address they sign in with. Somebody who is not a
    /// member - they left, never accepted, or the id is nobody's - is answered the same way:
    /// whether an id is somebody's outside the project is nobody's to learn here.
    async fn resolve_people(
        &self,
        project: Uuid,
        ids: &[String],
        emails: &[String],
        targets: &mut ResolvedTargets,
    ) -> Result<(), WorkflowError> {
        let ids = unique_ids(ids);
        let emails: Vec<String> = unique(emails.iter().map(|email| email.trim().to_lowercase()));
        let found: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT DISTINCT u."_id", u."name", u."email"
               FROM "TeamMember" tm
               JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
               WHERE tm."projectId" = $1 AND tm."deletedAt" IS NULL
                 AND tm."hasAcceptedInvitation" = TRUE
                 AND (u."_id" = ANY($2) OR LOWER(u."email") = ANY($3))"#,
        )
        .bind(project)
        .bind(&ids)
        .bind(&emails)
        .fetch_all(&self.pool)
        .await
        .map_err(|error| could_not_be_sent(&error))?;
        let members: Vec<Person> = found
            .into_iter()
            .map(|(id, name, email)| Person { id, name, email })
            .collect();
        let mut add = |member: Option<&Person>, not_found: String| match member {
            Some(member) => {
                if !targets.people.iter().any(|person| person.id == member.id) {
                    targets.people.push(member.clone());
                }
            }
            None => targets.not_found.push(not_found),
        };
        for id in ids {
            add(
                members.iter().find(|member| member.id == id),
                format!("No member of this project has the ID {id}."),
            );
        }
        for email in emails {
            add(
                members.iter().find(|member| {
                    member
                        .email
                        .as_deref()
                        .is_some_and(|own| own.to_lowercase() == email)
                }),
                format!("No member of this project has the email {email}."),
            );
        }
        Ok(())
    }

    /// The rows of `table_name` that `ids` name, each id with its row as `props` read it, in the
    /// order they were named.
    async fn read_named(
        &self,
        table_name: &str,
        ids: &[String],
        more_columns: &[&str],
        props: &InteractionProps,
    ) -> Result<Vec<(Uuid, Option<PgRow>)>, WorkflowError> {
        let ids = unique_ids(ids);
        let query = Map::from_iter([(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": ids }),
        )]);
        let mut columns = vec!["_id", "name"];
        columns.extend(more_columns);
        let found = self
            .service
            .find_by(
                table(table_name)?,
                query,
                Some(&select_of(&columns)),
                None,
                0,
                u32::try_from(ids.len()).unwrap_or(u32::MAX),
                props,
                false,
            )
            .await
            .map_err(refused)?;
        let mut rows: HashMap<Uuid, PgRow> = found
            .rows
            .into_iter()
            .filter_map(|row| Some((id_of(&row)?, row)))
            .collect();
        Ok(ids.into_iter().map(|id| (id, rows.remove(&id))).collect())
    }

    /// The record the page is about: the incident or the alert it names, as the run reads it, or
    /// the alert that something new becomes (`resolveRecord`).
    async fn resolve_record(
        &self,
        project: Uuid,
        request: &OnCallPageRequest,
        policies: &[NamedTarget],
        props: &InteractionProps,
    ) -> Result<PageRecord, WorkflowError> {
        let (kind, named) = match &request.about {
            OnCallPageAbout::Incident { incident_id } => (RecordKind::Incident, incident_id.trim()),
            OnCallPageAbout::Alert { alert_id } => (RecordKind::Alert, alert_id.trim()),
            OnCallPageAbout::NewAlert {
                title,
                message,
                alert_severity,
            } => {
                let severity = self
                    .alert_severity(project, alert_severity.as_deref())
                    .await?;
                return self
                    .create_alert(
                        project,
                        (title, message.as_deref(), severity),
                        policies,
                        props,
                    )
                    .await;
            }
        };
        let row = match Uuid::parse_str(named) {
            Ok(id) => self
                .service
                .find_one_by_id(table(kind.table())?, id, Some(&kind.select()), props)
                .await
                .map_err(refused)?,
            Err(_) => None,
        };
        row.and_then(|row| PageRecord::of_row(kind, &row, false))
            .ok_or_else(|| nobody_was_paged(&format!("No {} has the ID {named}.", kind.noun())))
    }

    /// The severity of the alert something new becomes: the one the page names, when it is the
    /// project's, else the project's most severe that is not archived.
    async fn alert_severity(
        &self,
        project: Uuid,
        named: Option<&str>,
    ) -> Result<Uuid, WorkflowError> {
        let named = named.map(str::trim).filter(|named| !named.is_empty());
        let found: Option<Uuid> = match named {
            Some(named) => match Uuid::parse_str(named) {
                Ok(id) => {
                    sqlx::query_scalar(
                        r#"SELECT "_id" FROM "AlertSeverity"
                           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                    )
                    .bind(id)
                    .bind(project)
                    .fetch_optional(&self.pool)
                    .await
                }
                Err(_) => Ok(None),
            },
            None => {
                sqlx::query_scalar(
                    r#"SELECT "_id" FROM "AlertSeverity"
                       WHERE "projectId" = $1 AND "deletedAt" IS NULL
                         AND COALESCE("isArchived", FALSE) = FALSE
                       ORDER BY "order" ASC LIMIT 1"#,
                )
                .bind(project)
                .fetch_optional(&self.pool)
                .await
            }
        }
        .map_err(|error| could_not_be_sent(&error))?;
        found.ok_or_else(|| {
            nobody_was_paged(&match named {
                Some(named) => format!("No alert severity has the ID {named}."),
                None => "This project has no alert severities, and a page about something new is an alert. Add one in Project Settings.".to_string(),
            })
        })
    }

    /// The alert a page about something new becomes, created as the run, with the policies the
    /// page names, which it starts as it starts its own (`createAlert`).
    async fn create_alert(
        &self,
        project: Uuid,
        (title, message, severity): (&str, Option<&str>, Uuid),
        policies: &[NamedTarget],
        props: &InteractionProps,
    ) -> Result<PageRecord, WorkflowError> {
        let alerts = table("Alert")?;
        let mut alert = Map::from_iter([
            ("projectId".to_string(), json!(project)),
            ("title".to_string(), json!(title.trim())),
            ("alertSeverityId".to_string(), json!(severity)),
        ]);
        if let Some(message) = message.map(str::trim).filter(|message| !message.is_empty()) {
            alert.insert("description".to_string(), json!(message));
        }
        if !policies.is_empty() {
            let policies: Vec<Value> = policies.iter().map(|p| json!({ "_id": p.id })).collect();
            alert.insert("onCallDutyPolicies".to_string(), json!(policies));
        }
        // Where the alert came from, for whoever opens it.
        if let Some(name) = workflow_name(props) {
            let root_cause = FeedMarkdown::template(
                &["Created by workflow **", "** to page people."],
                &[MarkdownArg::Text(&name)],
            );
            alert.insert("rootCause".to_string(), json!(root_cause.as_str()));
        }
        let created = self
            .service
            .create(alerts, alert, props, Vec::new())
            .await
            .map_err(refused)?;
        let id =
            id_of(&created.record).ok_or_else(|| could_not_be_sent(&"the new alert has no id"))?;
        // Read back as OneUptime: a run that may create an alert, and not read one, still says
        // which it created.
        self.service
            .find_one_by_id(
                alerts,
                id,
                Some(&RecordKind::Alert.select()),
                &InteractionProps::root(),
            )
            .await
            .map_err(refused)?
            .and_then(|row| PageRecord::of_row(RecordKind::Alert, &row, true))
            .ok_or_else(|| could_not_be_sent(&"the new alert could not be read"))
    }

    /// Starts a policy for a record that is there already, as the run (`startPolicy`): the run of
    /// it the Dashboard's Execute On-Call Policy creates, which its hooks schedule. Which workflow
    /// started it is OneUptime's to write, and no caller's.
    async fn start_policy(
        &self,
        project: Uuid,
        policy: &NamedTarget,
        record: &PageRecord,
        is_observer_page: bool,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        let mut run = Map::from_iter([
            ("projectId".to_string(), json!(project)),
            ("onCallDutyPolicyId".to_string(), json!(policy.id)),
            (record.kind.run_column().to_string(), json!(record.id)),
            (
                "userNotificationEventType".to_string(),
                json!(record.kind.event_type()),
            ),
        ]);
        if is_observer_page {
            run.insert("isObserverPage".to_string(), json!(true));
        }
        let mut create_by = CreateBy::new(run, props.clone());
        create_by.server_set_columns = [
            ("triggeredByWorkflowId", props.workflow_id.clone()),
            ("triggeredByWorkflowName", workflow_name(props)),
        ]
        .into_iter()
        .filter_map(|(column, value)| Some((column.to_string(), json!(value?))))
        .collect();
        let runs =
            find_table(RUNS).ok_or_else(|| DbError::Database(format!("{RUNS} is not known.")))?;
        self.service.create_with(runs, create_by).await.map(|_| ())
    }

    /// Who a direct page reached and did not, by name (`nameOutcome`): the people from the
    /// project's users, the teams and schedules from what the page names.
    async fn name_outcome(
        &self,
        outcome: &DirectPageOutcome,
        targets: &ResolvedTargets,
    ) -> Result<NamedOutcome, WorkflowError> {
        let ids: Vec<Uuid> = outcome
            .paged
            .iter()
            .flat_map(|paged| [Some(&paged.user_id), paged.covering_for_user_id.as_ref()])
            .chain(
                outcome
                    .not_paged
                    .iter()
                    .map(|skipped| skipped.user_id.as_ref()),
            )
            .flatten()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        let rows: Vec<(Uuid, Option<String>, Option<String>)> =
            sqlx::query_as(r#"SELECT "_id", "name", "email" FROM "User" WHERE "_id" = ANY($1)"#)
                .bind(&ids)
                .fetch_all(&self.pool)
                .await
                .map_err(|error| could_not_be_sent(&error))?;
        let people: HashMap<Uuid, Person> = rows
            .into_iter()
            .map(|(id, name, email)| (id, Person { id, name, email }))
            .collect();
        let names = Names { people, targets };
        let mut named = NamedOutcome::default();
        for paged in &outcome.paged {
            named.described.push(names.describe(paged));
            let person = names.person(Some(&paged.user_id));
            named.paged.push(PagedPerson {
                user_id: paged.user_id.clone(),
                name: names.of_person(Some(&paged.user_id)).to_string(),
                email: person.and_then(|person| person.email.clone()),
            });
        }
        named.not_paged = unique(
            outcome
                .not_paged
                .iter()
                .map(|skipped| names.why_not(skipped)),
        );
        Ok(named)
    }
}

/// The names of whom a page reached.
struct Names<'a> {
    people: HashMap<Uuid, Person>,
    targets: &'a ResolvedTargets,
}

impl Names<'_> {
    fn person(&self, id: Option<&String>) -> Option<&Person> {
        self.people.get(&Uuid::parse_str(id?).ok()?)
    }

    fn of_person(&self, id: Option<&String>) -> &str {
        self.person(id).map_or("Someone", Person::shown_as)
    }

    fn of_target<'b>(&self, targets: &'b [NamedTarget], id: Option<&String>) -> Option<&'b str> {
        let id = Uuid::parse_str(id?).ok()?;
        targets
            .iter()
            .find(|target| target.id == id)
            .map(|target| target.name.as_str())
    }

    /// "Jane Doe (on call in Primary, covering for Alex Kim)" (`describePagedPerson`).
    fn describe(&self, paged: &DirectPagePaged) -> String {
        let schedule = self.of_target(&self.targets.schedules, paged.schedule_id.as_ref());
        let team = self.of_target(&self.targets.teams, paged.team_id.as_ref());
        let mut notes = Vec::new();
        match (schedule, team) {
            (Some(schedule), _) => notes.push(format!("on call in {schedule}")),
            (None, Some(team)) => notes.push(format!("member of {team}")),
            (None, None) => {}
        }
        if paged.covering_for_user_id.is_some() {
            notes.push(format!(
                "covering for {}",
                self.of_person(paged.covering_for_user_id.as_ref())
            ));
        }
        let name = self.of_person(Some(&paged.user_id));
        if notes.is_empty() {
            name.to_string()
        } else {
            format!("{name} ({})", notes.join(", "))
        }
    }

    /// Why somebody, or a team or schedule, was not paged, as a sentence.
    fn why_not(&self, skipped: &DirectPageNotPaged) -> String {
        let person = self.of_person(skipped.user_id.as_ref());
        match skipped.reason {
            DirectPageNotPagedReason::Away => match skipped.away_until {
                Some(until) => format!(
                    "{person} was not paged: they are away until {}, and nobody is named to cover for them.",
                    until.format("%Y-%m-%d %H:%M UTC")
                ),
                None => format!(
                    "{person} was not paged: they are away, and nobody is named to cover for them."
                ),
            },
            DirectPageNotPagedReason::NotAProjectMember => {
                format!("{person} was not paged: they are not a member of this project.")
            }
            DirectPageNotPagedReason::NobodyOnCall => format!(
                "Nobody is on call in schedule {} right now.",
                self.of_target(&self.targets.schedules, skipped.schedule_id.as_ref())
                    .unwrap_or("(unnamed)")
            ),
            DirectPageNotPagedReason::EmptyTeam => format!(
                "Team {} has no members.",
                self.of_target(&self.targets.teams, skipped.team_id.as_ref())
                    .unwrap_or("(unnamed)")
            ),
            // Node counted them as paged; nobody was told, so the page says so.
            DirectPageNotPagedReason::PageNotSent => format!(
                "{person} was not paged: none of their notification rules or methods could reach them."
            ),
        }
    }
}

/// Refuses a page with nobody to page, with nothing to say what it is about, or that keeps
/// people informed about something nobody responds to yet (`assertRequestIsWellFormed`).
fn assert_well_formed(request: &OnCallPageRequest) -> Result<(), WorkflowError> {
    let refuse = |words: String| Err(WorkflowError::BadData(words));
    let count = request.target_ids.len() + request.target_emails.len();
    if count == 0 {
        return refuse("A page needs somebody to page: a person, a team, an on-call schedule or an on-call policy.".to_string());
    }
    if count > MAX_DIRECT_PAGE_TARGETS {
        return refuse(format!(
            "A page names at most {MAX_DIRECT_PAGE_TARGETS} people, teams, on-call schedules and on-call policies. This one names {count}."
        ));
    }
    if let OnCallPageAbout::NewAlert { title, .. } = &request.about {
        if title.trim().is_empty() {
            return refuse(
                "A page about something new needs a title: it is what the people paged are told."
                    .to_string(),
            );
        }
        // Somebody has to respond to something new.
        if request.page_as == OnCallPageAs::Observers {
            return refuse(OBSERVERS_NEED_A_RECORD.to_string());
        }
    }
    Ok(())
}

/// The whole page in a few sentences: who was paged about what, which policies started, and who
/// was not paged and why (`getSummary`).
fn summary_of(
    label: &str,
    paged: &[String],
    started: &[&NamedTarget],
    not_paged: &[String],
    is_observer_page: bool,
) -> String {
    let as_observers = if is_observer_page {
        " as observers"
    } else {
        ""
    };
    let mut sentences = Vec::new();
    if !paged.is_empty() {
        sentences.push(format!(
            "Paged {}{as_observers} about {label}.",
            join_names(paged)
        ));
    }
    if !started.is_empty() {
        let names: Vec<String> = started.iter().map(|policy| policy.name.clone()).collect();
        sentences.push(format!(
            "Started on-call {} {}{as_observers} for {label}.",
            if names.len() == 1 {
                "policy"
            } else {
                "policies"
            },
            join_names(&names)
        ));
    }
    if sentences.is_empty() {
        sentences.push(format!("Nobody was paged about {label}."));
    }
    sentences.extend(not_paged.iter().cloned());
    sentences.join(" ")
}

/// "A", "A and B", "A, B and C", and past five names "A, B, C, D, E and 3 others" (`joinNames`).
fn join_names(names: &[String]) -> String {
    if names.len() > MAX_NAMES_IN_SUMMARY {
        let others = names.len() - MAX_NAMES_IN_SUMMARY;
        return format!(
            "{} and {others} {}",
            names[..MAX_NAMES_IN_SUMMARY].join(", "),
            if others == 1 { "other" } else { "others" }
        );
    }
    match names.split_last() {
        None => String::new(),
        Some((only, [])) => only.clone(),
        Some((last, before)) => format!("{} and {last}", before.join(", ")),
    }
}

/// A message as a sentence of its own, ending once (`asSentence`).
fn as_sentence(message: &str) -> String {
    let trimmed = message.trim();
    if trimmed.ends_with(['.', '!', '?']) {
        trimmed.to_string()
    } else {
        format!("{trimmed}.")
    }
}

/// The words of a refusal, which are written to be read; none for a fault of the server's.
fn words_of(error: &DbError) -> Option<String> {
    match error {
        DbError::Database(_) | DbError::QueryTimeout(_) | DbError::ServiceUnavailable(_) => None,
        refusal => Some(refusal.to_string()),
    }
}

/// What the step says when the database layer refuses it, or could not answer.
fn refused(error: DbError) -> WorkflowError {
    let Some(words) = words_of(&error) else {
        return could_not_be_sent(&error);
    };
    match error {
        DbError::NotAuthorized(_) | DbError::NotAuthenticated(_) | DbError::Forbidden(_) => {
            WorkflowError::NotAuthorized(words)
        }
        _ => WorkflowError::BadData(words),
    }
}

/// A fault of the server's: the step says that the page did not go out, and the log why.
fn could_not_be_sent(error: &dyn fmt::Display) -> WorkflowError {
    tracing::error!(%error, "A workflow's page could not be sent");
    WorkflowError::Internal(COULD_NOT_BE_SENT.to_string())
}

fn nobody_was_paged(why: &str) -> WorkflowError {
    WorkflowError::BadData(format!("Nobody was paged. {why}").trim().to_string())
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, WorkflowError> {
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

fn named(row: &PgRow, id: Uuid, unnamed: &str) -> NamedTarget {
    NamedTarget {
        id,
        name: text(row, "name").unwrap_or_else(|| unnamed.to_string()),
    }
}

/// The run's workflow, by the name it has now.
fn workflow_name(props: &InteractionProps) -> Option<String> {
    props
        .workflow_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

/// Each text once, in order, without the empty ones.
fn unique(texts: impl Iterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    texts
        .filter(|text| !text.is_empty() && seen.insert(text.clone()))
        .collect()
}

/// Each id once, in order. The step hands on only what reads as one.
fn unique_ids(ids: &[String]) -> Vec<Uuid> {
    let mut seen = HashSet::new();
    ids.iter()
        .filter_map(|id| Uuid::parse_str(id.trim()).ok())
        .filter(|id| seen.insert(*id))
        .collect()
}

#[cfg(test)]
#[path = "on_call_page_tests.rs"]
mod tests;
