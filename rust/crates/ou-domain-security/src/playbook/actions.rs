//! What each step of a playbook does (`SecurityPlaybookActions.ts`). Every step acts as OneUptime
//! itself on the case's own project: each record it names is looked up within that project.
//!
//! This server takes the steps that change the case - assign it, set its priority or status, add
//! a note, labels or tasks - those that look into it ([`super::investigate`]: threat intel, entity
//! activity), the ones that escalate it ([`super::escalate`]: a page, an incident), a status page
//! announcement ([`super::respond`]), the steps that tell
//! people ([`super::notify`]: email, Slack and Microsoft Teams), those that hand the case on
//! ([`super::automate`]: a webhook, a workflow), and the Stop step ([`super::engine`]). Any other
//! step fails, saying this server does not take it yet, and stops the run unless it carries on
//! past a failure: nothing says it contained or escalated what it did not.

use super::action::PlaybookAction;
use super::address_blocks::{self, read_block_address_config, BlockStepRequest};
use super::containment::{self, containment_action_of};
use super::data_store_response::{self, response_action_of};
use super::engine::{ai_name, Run, EVENT_PLAYBOOK_STEP};
use super::lines::CaseValues as TemplateValues;
use super::result::{StepStatus, Target};
use super::step::Step;
use super::targets;
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::{InteractionProps, UpdateBy};
use ou_domain_platform::security_case_values::{CaseValues, StateRow};
use ou_domain_platform::security_data_hooks::common::{object, table};
use ou_domain_platform::security_data_hooks::security_block_rules::Source as BlockSource;
use ou_domain_platform::security_data_hooks::security_case::PLAYBOOK_NAME_KEY;
use ou_domain_platform::security_playbook_containment::{Clouds, ConnectorTransport};
use ou_domain_platform::security_protected_entities::protected_rules;
use ou_domain_platform::security_signals::entities::{
    merge_security_entities, read_security_entities, SecurityEntity, ENTITY_IP_ADDRESS,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{team_name, user_text, FEED_NOBODY_NAMED};
use ou_model_hooks::js;
use ou_model_hooks::DashboardUrl;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

/// What an update OneUptime AI made carries (`SECURITY_CASE_AI_ACTOR_KEY`).
pub const AI_ACTOR_KEY: &str = "byOneUptimeAi";
/// The issue that tracks the steps this server does not take yet.
pub const STEPS_ISSUE_URL: &str = "https://github.com/OneUptime/oneuptime/issues/14511";
/// Who a case nobody has is assigned to, as its values say it.
pub(crate) const UNASSIGNED: &str = "Unassigned";

/// Whether this server takes a step of `action`. Stop is the engine's own.
pub fn is_taken(action: PlaybookAction) -> bool {
    matches!(
        action,
        PlaybookAction::AssignCase
            | PlaybookAction::SetCasePriority
            | PlaybookAction::SetCaseStatus
            | PlaybookAction::AddCaseNote
            | PlaybookAction::AddCaseLabels
            | PlaybookAction::AddCaseTasks
            | PlaybookAction::CheckThreatIntel
            | PlaybookAction::LookUpEntityActivity
            | PlaybookAction::PageOnCall
            | PlaybookAction::DeclareIncident
            | PlaybookAction::PostStatusPageAnnouncement
            | PlaybookAction::RunRunbook
            | PlaybookAction::PreserveEvidence
            | PlaybookAction::FixWithAi
            | PlaybookAction::EmailPeople
            | PlaybookAction::NotifyDataStoreOwners
            | PlaybookAction::PostToSlack
            | PlaybookAction::PostToMicrosoftTeams
            | PlaybookAction::BlockAddress
            | PlaybookAction::LiftAddressBlock
            | PlaybookAction::SuspendOktaUser
            | PlaybookAction::UnsuspendOktaUser
            | PlaybookAction::EndOktaSessions
            | PlaybookAction::ContainCrowdStrikeHost
            | PlaybookAction::LiftCrowdStrikeContainment
            | PlaybookAction::IsolateDefenderDevice
            | PlaybookAction::ReleaseDefenderDevice
            | PlaybookAction::QuarantineNeuVectorWorkload
            | PlaybookAction::UnquarantineNeuVectorWorkload
            | PlaybookAction::DisableEntraIdUser
            | PlaybookAction::EnableEntraIdUser
            | PlaybookAction::SignOutEntraIdUser
            | PlaybookAction::SuspendGoogleWorkspaceUser
            | PlaybookAction::UnsuspendGoogleWorkspaceUser
            | PlaybookAction::SignOutGoogleWorkspaceUser
            | PlaybookAction::BlockDataStorePublicAccess
            | PlaybookAction::RevokeDataStoreSharing
            | PlaybookAction::SendWebhook
            | PlaybookAction::RunWorkflow
            | PlaybookAction::StopRun
    )
}

/// What a step this server does not take yet fails with.
pub fn not_taken_message(action: PlaybookAction) -> String {
    format!(
        "This OneUptime server does not take the step \"{}\" yet ({STEPS_ISSUE_URL}). Nothing was done.",
        action.title()
    )
}

/// A step about to run (`PlaybookStepContext`).
#[derive(Debug, Clone)]
pub struct StepContext<'a> {
    /// What it reaches.
    pub deps: &'a ExecutorDeps,
    /// Its run.
    pub run: &'a Run,
    /// The step.
    pub step: &'a Step,
    /// Its number in the run, from 1.
    pub number: usize,
    /// The case, as it is right before the step runs.
    pub case: &'a CaseRow,
    /// The targets chosen for the step (or passed by a one-step run / approver).
    pub targets: Option<&'a [Target]>,
    /// Optional HTTP transport override for external product containment steps (tests).
    pub containment_transport: Option<Arc<dyn ConnectorTransport>>,
    /// Optional cloud SDK override for data store response steps (tests).
    pub clouds: Option<Arc<Clouds>>,
}

/// What a step did (`PlaybookStepOutcome`).
#[derive(Debug, Clone)]
pub struct Outcome {
    /// Whether it worked.
    pub status: StepStatus,
    /// What it did, for the timeline.
    pub summary: MarkdownText,
    /// More of it, shown when its line is opened.
    pub details: Option<MarkdownText>,
    /// Why it failed.
    pub error: Option<String>,
    /// Whether an entity of the case matched threat intel.
    pub threat_intel_matched: bool,
    /// For a step that looks something up: whether it found something.
    pub found: Option<bool>,
    /// Whether what it did is on the timeline already: a change to the case says so itself.
    pub has_written_own_line: bool,
    /// What kind of line it is.
    pub event_type: &'static str,
    /// Updated targets with per-target outcomes.
    pub targets: Option<Vec<Target>>,
}

impl Outcome {
    fn of(status: StepStatus, summary: MarkdownText) -> Self {
        Self {
            status,
            summary,
            details: None,
            error: None,
            threat_intel_matched: false,
            found: None,
            has_written_own_line: false,
            event_type: EVENT_PLAYBOOK_STEP,
            targets: None,
        }
    }

    /// It worked.
    pub fn succeeded(summary: MarkdownText) -> Self {
        Self::of(StepStatus::Succeeded, summary)
    }

    /// It had nothing to do.
    pub fn skipped(summary: MarkdownText) -> Self {
        Self::of(StepStatus::Skipped, summary)
    }

    /// It did not work, for `error`.
    pub fn failed(error: impl Into<String>) -> Self {
        Self {
            error: Some(error.into()),
            ..Self::of(StepStatus::Failed, MarkdownText::default())
        }
    }

    /// Its line on the timeline is of `event_type`.
    pub fn about(self, event_type: &'static str) -> Self {
        Self { event_type, ..self }
    }

    /// Its change to the case is on the timeline already.
    pub(super) fn written(self) -> Self {
        Self {
            has_written_own_line: true,
            ..self
        }
    }
}

/// A line of `literals` around `values`, each kept as text (`mdText`).
pub(crate) fn said(literals: &[&str], values: &[&str]) -> MarkdownText {
    let values: Vec<MarkdownArg<'_>> = values
        .iter()
        .map(|value| MarkdownArg::Text(value))
        .collect();
    FeedMarkdown::template(literals, &values)
}

/// A case, as a step reads it.
#[derive(Debug, Clone, Default)]
pub struct CaseRow {
    /// Its id.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Its number, as the project writes it.
    pub number: String,
    /// Its title.
    pub title: String,
    /// What it says of itself.
    pub description: String,
    /// What opened it.
    pub source: String,
    /// Its grouping key (`"entity:..."`).
    pub grouping_key: String,
    /// Its status.
    pub status_id: Option<Uuid>,
    /// Its priority.
    pub priority_id: Option<Uuid>,
    /// The users, hosts and addresses it is about.
    pub entities: Vec<SecurityEntity>,
    /// How many detections it holds.
    pub detection_count: i64,
    /// Who it is assigned to.
    pub assigned_to_user_id: Option<Uuid>,
    /// The team it is assigned to.
    pub assigned_to_team_id: Option<Uuid>,
    /// The incident declared for it.
    pub incident_id: Option<Uuid>,
    /// Its MITRE ATT&CK tactics.
    pub mitre_tactics: Vec<String>,
    /// Its MITRE ATT&CK techniques.
    pub mitre_techniques: Vec<String>,
    /// When its first detection was.
    pub first_detected_at: Option<DateTime<Utc>>,
    /// When its last detection was.
    pub last_detected_at: Option<DateTime<Utc>>,
    /// When the case was created.
    pub created_at: Option<DateTime<Utc>>,
}

/// The texts of a stored list.
fn texts_of(value: Option<Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

/// The case `case_id` as it is now; none when it is gone (`readCase`).
///
/// # Errors
///
/// When it cannot be read.
pub async fn read_case(
    deps: &ExecutorDeps,
    project_id: Uuid,
    case_id: Uuid,
) -> Result<Option<CaseRow>, String> {
    let row = sqlx::query(
        r#"SELECT "caseNumberWithPrefix", "title", "description", "source", "groupingKey",
                  "securityCaseStatusId", "securityCasePriorityId", "entities",
                  "detectionCount"::bigint AS "detections", "assignedToUserId", "assignedToTeamId",
                  "incidentId", "mitreTactics", "mitreTechniques", "firstDetectedAt", "lastDetectedAt",
                  "createdAt"
           FROM "SecurityCase" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(case_id)
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|error| format!("The case could not be read: {error}"))?;
    Ok(row.map(|row| {
        let text = |column: &str| {
            row.try_get::<Option<String>, _>(column)
                .ok()
                .flatten()
                .unwrap_or_default()
        };
        let id = |column: &str| row.try_get::<Option<Uuid>, _>(column).ok().flatten();
        let json = |column: &str| row.try_get::<Option<Value>, _>(column).ok().flatten();
        let date = |column: &str| {
            row.try_get::<Option<DateTime<Utc>>, _>(column)
                .ok()
                .flatten()
        };
        let entities: Option<Value> = row.try_get("entities").ok().flatten();
        let stored = read_security_entities(entities.as_ref());
        CaseRow {
            id: case_id,
            project_id,
            number: text("caseNumberWithPrefix"),
            title: text("title"),
            description: text("description"),
            source: text("source"),
            grouping_key: text("groupingKey"),
            status_id: id("securityCaseStatusId"),
            priority_id: id("securityCasePriorityId"),
            entities: merge_security_entities(&[&stored]),
            detection_count: row
                .try_get::<Option<i64>, _>("detections")
                .ok()
                .flatten()
                .unwrap_or(0),
            assigned_to_user_id: id("assignedToUserId"),
            assigned_to_team_id: id("assignedToTeamId"),
            incident_id: id("incidentId"),
            mitre_tactics: texts_of(json("mitreTactics")),
            mitre_techniques: texts_of(json("mitreTechniques")),
            first_detected_at: date("firstDetectedAt"),
            last_detected_at: date("lastDetectedAt"),
            created_at: date("createdAt"),
        }
    }))
}

/// Takes the step, and says what it did. Never an error: a step that could not be taken failed.
pub async fn execute(context: &StepContext<'_>) -> Outcome {
    let taken = match context.step.action {
        PlaybookAction::AssignCase => context.assign_case().await,
        PlaybookAction::SetCasePriority => context.set_priority().await,
        PlaybookAction::SetCaseStatus => context.set_status().await,
        PlaybookAction::AddCaseNote => context.add_note().await,
        PlaybookAction::AddCaseLabels => context.add_labels().await,
        PlaybookAction::AddCaseTasks => context.add_tasks().await,
        PlaybookAction::CheckThreatIntel => context.check_threat_intel().await,
        PlaybookAction::LookUpEntityActivity => context.look_up_entity_activity().await,
        PlaybookAction::PageOnCall => context.page_on_call().await,
        PlaybookAction::DeclareIncident => context.declare_incident().await,
        PlaybookAction::PostStatusPageAnnouncement => context.post_status_page_announcement().await,
        PlaybookAction::RunRunbook => context.run_runbook().await,
        PlaybookAction::PreserveEvidence => context.preserve_evidence().await,
        PlaybookAction::FixWithAi => context.fix_with_ai().await,
        PlaybookAction::EmailPeople => context.email_people().await,
        PlaybookAction::NotifyDataStoreOwners => context.notify_data_store_owners().await,
        PlaybookAction::PostToSlack => context.post_to_channel(WorkspaceType::Slack).await,
        PlaybookAction::PostToMicrosoftTeams => {
            context.post_to_channel(WorkspaceType::MicrosoftTeams).await
        }
        PlaybookAction::BlockAddress | PlaybookAction::LiftAddressBlock => {
            context.block_or_lift_address().await
        }
        action if containment_action_of(action).is_some() => {
            if let Some(containment_action) = containment_action_of(action) {
                containment::run_containment(context, containment_action).await
            } else {
                Err(not_taken_message(action))
            }
        }
        action if response_action_of(action).is_some() => {
            if let Some(response_action) = response_action_of(action) {
                data_store_response::run_data_store_response_step(context, response_action).await
            } else {
                Err(not_taken_message(action))
            }
        }
        PlaybookAction::SendWebhook => context.send_webhook().await,
        PlaybookAction::RunWorkflow => context.run_workflow().await,
        action => Err(not_taken_message(action)),
    };
    taken.unwrap_or_else(|error| {
        Outcome::failed(if error.is_empty() {
            "The step failed on an unexpected error.".to_string()
        } else {
            error
        })
    })
}

impl StepContext<'_> {
    /// Changes the case through its hooks, which say so on its timeline, credited to the playbook,
    /// or to OneUptime AI for a step it took (`updateCase`).
    pub(super) async fn update_case(&self, data: Map<String, Value>) -> Result<(), String> {
        let mut update = UpdateBy::by_id(self.case.id, data, InteractionProps::root());
        if self.run.is_ai() {
            update
                .misc_data_props
                .insert(AI_ACTOR_KEY.to_string(), json!(true));
        } else {
            update
                .misc_data_props
                .insert(PLAYBOOK_NAME_KEY.to_string(), json!(self.run.playbook_name));
        }
        let cases = table("SecurityCase").map_err(|error| error.to_string())?;
        self.deps
            .service
            .update_by(cases, update)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// Makes a record of `name` through its hooks, as OneUptime.
    async fn create(&self, name: &str, record: Map<String, Value>) -> Result<(), String> {
        let table = table(name).map_err(|error| error.to_string())?;
        self.deps
            .service
            .create(table, record, &InteractionProps::root(), Vec::new())
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// The project's priorities and statuses as they are now (`SecurityCaseValues.getForProject`).
    pub(crate) async fn values(&self) -> Result<CaseValues, String> {
        CaseValues::read(&self.deps.pool, self.case.project_id).await
    }

    /// The person `user_id` names when they hold a membership in the project - an invitation
    /// still pending included - as the people pickers offer them (`findNamed(User)`).
    async fn member(&self, user_id: &str) -> Result<Option<Uuid>, String> {
        let Ok(user_id) = Uuid::try_parse(user_id) else {
            return Ok(None);
        };
        sqlx::query_scalar(
            r#"SELECT account."_id" FROM "User" account
               WHERE account."_id" = $1 AND account."deletedAt" IS NULL
                 AND EXISTS (SELECT 1 FROM "TeamMember" member
                     WHERE member."projectId" = $2 AND member."userId" = account."_id"
                       AND member."deletedAt" IS NULL)"#,
        )
        .bind(user_id)
        .bind(self.case.project_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(|error| format!("Who the step names could not be read: {error}"))
    }

    /// How a line names `user_id` (`FeedPersonName`).
    async fn name_of(&self, user_id: Uuid) -> Result<String, String> {
        let project = self.case.project_id.to_string();
        let name = user_text(&self.deps.service, &user_id.to_string(), Some(&project))
            .await
            .map_err(|error| error.to_string())?;
        Ok(if name.is_empty() {
            FEED_NOBODY_NAMED.to_string()
        } else {
            name
        })
    }

    async fn assign_case(&self) -> Result<Outcome, String> {
        let mut data = Map::new();
        for (setting, column) in [
            ("userId", "assignedToUserId"),
            ("teamId", "assignedToTeamId"),
        ] {
            let id = self.step.text(setting);
            if !id.is_empty() {
                data.insert(column.to_string(), json!(id));
            }
        }
        // The case's own line says who it went to, naming the playbook.
        self.update_case(data).await?;
        Ok(Outcome::succeeded(said(&["Assigned the case."], &[])).written())
    }

    /// The step names one of the project's priorities by id: one the project no longer has fails
    /// the step, saying so, rather than leaving the case where it is without a word.
    async fn set_priority(&self) -> Result<Outcome, String> {
        let values = self.values().await?;
        let wanted = Uuid::try_parse(self.step.text("priorityId")).ok();
        let priority = values.priority(wanted).ok_or(
            "The priority this step sets is no longer one of the project's. Pick another on the playbook.",
        )?;
        if self.case.priority_id == Some(priority.id) {
            return Ok(Outcome::skipped(said(
                &["The case is already ", "."],
                &[&priority.name],
            )));
        }
        self.update_case(object([("securityCasePriorityId", json!(priority.id))]))
            .await?;
        let summary = said(&["Set the priority to **", "**."], &[&priority.name]);
        Ok(Outcome::succeeded(summary).written())
    }

    async fn set_status(&self) -> Result<Outcome, String> {
        let values = self.values().await?;
        let wanted = Uuid::try_parse(self.step.text("statusId")).ok();
        let status = values.status(wanted).ok_or(
            "The status this step sets is no longer one of the project's. Pick another on the playbook.",
        )?;
        if self.case.status_id == Some(status.id) {
            return Ok(Outcome::skipped(said(
                &["The case is already ", "."],
                &[&status.name],
            )));
        }
        let mut data = object([("securityCaseStatusId", json!(status.id))]);
        // A status that closes the case closes it with the step's verdict.
        if values.is_closed(Some(status.id)) {
            let verdict = match self.step.text("verdict") {
                "" => VERDICT_UNDETERMINED,
                verdict => verdict,
            };
            data.insert("verdict".to_string(), json!(verdict));
        }
        self.update_case(data).await?;
        let summary = said(&["Set the status to **", "**."], &[&status.name]);
        Ok(Outcome::succeeded(summary).written())
    }

    async fn add_note(&self) -> Result<Outcome, String> {
        let note = self.template_values().await?.render(self.step.text("note"));
        // The note's hooks put it on the timeline.
        self.create(
            "SecurityCaseNote",
            object([
                ("projectId", json!(self.case.project_id)),
                ("securityCaseId", json!(self.case.id)),
                ("note", json!(note.as_str())),
            ]),
        )
        .await?;
        Ok(Outcome::succeeded(said(&["Added a note."], &[])).written())
    }

    async fn add_labels(&self) -> Result<Outcome, String> {
        let wanted: Vec<Uuid> = self
            .step
            .ids("labelIds")
            .iter()
            .filter_map(|id| Uuid::try_parse(id).ok())
            .collect();
        // The project's labels the case does not have yet, in the order the step names them.
        let labels: Vec<(Uuid, Option<String>)> = sqlx::query_as(
            r#"SELECT label."_id", label."name" FROM "Label" label
               WHERE label."projectId" = $1 AND label."_id" = ANY($2) AND label."deletedAt" IS NULL
                 AND NOT EXISTS (SELECT 1 FROM "SecurityCaseLabel" held
                     WHERE held."securityCaseId" = $3 AND held."labelId" = label."_id")
               ORDER BY array_position($2, label."_id")"#,
        )
        .bind(self.case.project_id)
        .bind(&wanted)
        .bind(self.case.id)
        .fetch_all(&self.deps.pool)
        .await
        .map_err(|error| format!("The labels could not be read: {error}"))?;
        if labels.is_empty() {
            return Ok(Outcome::skipped(said(
                &["The case already has these labels."],
                &[],
            )));
        }
        let ids: Vec<Uuid> = labels.iter().map(|(id, _)| *id).collect();
        sqlx::query(
            r#"INSERT INTO "SecurityCaseLabel" ("securityCaseId", "labelId")
               SELECT $1, label FROM UNNEST($2::uuid[]) AS label
               ON CONFLICT DO NOTHING"#,
        )
        .bind(self.case.id)
        .bind(&ids)
        .execute(&self.deps.pool)
        .await
        .map_err(|error| format!("The labels could not be added: {error}"))?;
        let names: Vec<MarkdownText> = labels
            .iter()
            .map(|(_, name)| said(&["**", "**"], &[name.as_deref().unwrap_or_default()]))
            .collect();
        let names: Vec<MarkdownArg<'_>> = names.iter().map(MarkdownArg::Markdown).collect();
        let names = FeedMarkdown::join(&names, ", ");
        Ok(Outcome::succeeded(FeedMarkdown::template(
            &["Added the labels ", "."],
            &[MarkdownArg::Markdown(&names)],
        )))
    }

    /// The step's tasks on the case's checklist, each once whatever its case, handed to the person
    /// it names while they are in the project (`addCaseTasks`). The tasks' hooks put each on the
    /// timeline and tell the person.
    async fn add_tasks(&self) -> Result<Outcome, String> {
        let existing: Vec<Option<String>> = sqlx::query_scalar(
            r#"SELECT "title" FROM "SecurityCaseTask"
               WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(self.case.project_id)
        .bind(self.case.id)
        .fetch_all(&self.deps.pool)
        .await
        .map_err(|error| format!("The case's tasks could not be read: {error}"))?;
        let known: Vec<String> = existing
            .iter()
            .map(|title| js::trim(title.as_deref().unwrap_or_default()).to_lowercase())
            .collect();
        let tasks: Vec<String> = task_lines(self.step.config.get("tasks"))
            .into_iter()
            .filter(|task| !known.contains(&task.to_lowercase()))
            .collect();
        if tasks.is_empty() {
            return Ok(Outcome::skipped(said(
                &["The case has these tasks already."],
                &[],
            )));
        }
        let wanted = self.step.text("assigneeUserId");
        let assignee = if wanted.is_empty() {
            None
        } else {
            self.member(wanted).await?
        };
        for title in &tasks {
            let mut record = object([
                ("projectId", json!(self.case.project_id)),
                ("securityCaseId", json!(self.case.id)),
                ("title", json!(title)),
            ]);
            if let Some(user_id) = assignee {
                record.insert("assignedToUserId".to_string(), json!(user_id));
            }
            self.create("SecurityCaseTask", record).await?;
        }
        let count = tasks.len().to_string();
        let plural = if tasks.len() == 1 { "" } else { "s" };
        let summary = match assignee {
            Some(user_id) => {
                let name = self.name_of(user_id).await?;
                said(&["Added ", " task", " for **", "**."], &[&count, plural, &name])
            }
            None if !wanted.is_empty() => said(
                &["Added ", " task", ". The person this step hands them to is no longer in the project, so they are left for whoever works the case."],
                &[&count, plural],
            ),
            None => said(&["Added ", " task", "."], &[&count, plural]),
        };
        Ok(Outcome::succeeded(summary).written())
    }

    /// The case's page.
    pub fn case_url(&self) -> String {
        DashboardUrl::from_env(&self.deps.env).add_route(&format!(
            "/{}/security-events/cases/{}",
            self.case.project_id, self.case.id
        ))
    }

    /// `Block Address` and `Lift Address Block` (`SecurityPlaybookActions.blockOrLiftAddress`).
    async fn block_or_lift_address(&self) -> Result<Outcome, String> {
        let targets = match self.targets {
            Some(existing) => {
                let rules = protected_rules(
                    &self.deps.service,
                    &self.run.project_id.to_string(),
                    ENTITY_IP_ADDRESS,
                )
                .await
                .map_err(|error| format!("Protected entities could not be read: {error}"))?;
                targets::protect(existing.to_vec(), &rules)
            }
            None => {
                targets::select_targets(
                    self.deps,
                    self.run.project_id,
                    self.case,
                    ENTITY_IP_ADDRESS,
                )
                .await?
            }
        };

        if self.step.action == PlaybookAction::LiftAddressBlock {
            let reason = if self.run.is_ai() {
                format!("Lifted by {}, closing the case.", ai_name(self.deps).await)
            } else {
                format!("Lifted by playbook {}.", self.run.playbook_name)
            };
            return Ok(address_blocks::lift(
                self.deps,
                self.run.project_id,
                targets,
                Some(&reason),
            )
            .await);
        }

        let person_id = self
            .run
            .is_one_step
            .then_some(self.run.triggered_by_user_id)
            .flatten();
        let automatic_response = if self.run.is_one_step {
            self.run
                .automatic_response_policy_id
                .map(|policy_id| (policy_id, self.run.playbook_name.clone()))
        } else {
            None
        };
        let source = self.run.is_ai().then_some(BlockSource::OneUptimeAi);
        let reason = (!self.case.title.is_empty()).then_some(self.case.title.as_str());

        Ok(address_blocks::block(
            self.deps,
            BlockStepRequest {
                project_id: self.run.project_id,
                run_id: self.run.id,
                security_case_id: self.case.id,
                reason,
                config: read_block_address_config(&self.step.config),
                targets,
                person_id,
                automatic_response,
                source,
            },
        )
        .await)
    }

    /// What a step's own text may name of the case (`getTemplateValues`).
    pub async fn template_values(&self) -> Result<TemplateValues, String> {
        let mut assignee = String::new();
        if let Some(user_id) = self.case.assigned_to_user_id {
            let project = self.case.project_id.to_string();
            assignee = user_text(&self.deps.service, &user_id.to_string(), Some(&project))
                .await
                .map_err(|error| error.to_string())?;
        } else if let Some(team_id) = self.case.assigned_to_team_id {
            assignee = team_name(&self.deps.service, &team_id.to_string())
                .await
                .map_err(|error| error.to_string())?
                .unwrap_or_default();
        }
        let values = self.values().await?;
        let name_of = |row: Option<&StateRow>| row.map(|row| row.name.clone()).unwrap_or_default();
        let entities: Vec<&str> = self
            .case
            .entities
            .iter()
            .map(|entity| entity.value.as_str())
            .collect();
        Ok(TemplateValues {
            number: self.case.number.clone(),
            title: self.case.title.clone(),
            priority: name_of(values.priority(self.case.priority_id)),
            status: name_of(values.status(self.case.status_id)),
            assignee: if assignee.is_empty() {
                UNASSIGNED.to_string()
            } else {
                assignee
            },
            url: self.case_url(),
            entities: entities.join(", "),
            detections: self.case.detection_count.to_string(),
        })
    }
}

/// The verdict a status that closes a case closes it with when the step names none.
const VERDICT_UNDETERMINED: &str = "Undetermined";

/// The tasks of an Add tasks step: a list, or text with one a line, each trimmed, without empty
/// lines or the same task twice (`readTaskLines`).
fn task_lines(value: Option<&Value>) -> Vec<String> {
    let lines: Vec<&str> = match value {
        Some(Value::Array(lines)) => lines.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(text)) => text.split('\n').collect(),
        _ => Vec::new(),
    };
    let mut tasks: Vec<String> = Vec::new();
    for line in lines {
        let task = js::trim(line);
        if !task.is_empty() && !tasks.iter().any(|known| known == task) {
            tasks.push(task.to_string());
        }
    }
    tasks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn containment_and_data_store_response_steps_are_taken() {
        assert!(is_taken(PlaybookAction::AddCaseNote));
        assert!(is_taken(PlaybookAction::BlockAddress));
        assert!(is_taken(PlaybookAction::LiftAddressBlock));
        assert!(is_taken(PlaybookAction::SuspendOktaUser));
        assert!(is_taken(PlaybookAction::UnsuspendOktaUser));
        assert!(is_taken(PlaybookAction::EndOktaSessions));
        assert!(is_taken(PlaybookAction::ContainCrowdStrikeHost));
        assert!(is_taken(PlaybookAction::LiftCrowdStrikeContainment));
        assert!(is_taken(PlaybookAction::IsolateDefenderDevice));
        assert!(is_taken(PlaybookAction::ReleaseDefenderDevice));
        assert!(is_taken(PlaybookAction::QuarantineNeuVectorWorkload));
        assert!(is_taken(PlaybookAction::UnquarantineNeuVectorWorkload));
        assert!(is_taken(PlaybookAction::DisableEntraIdUser));
        assert!(is_taken(PlaybookAction::EnableEntraIdUser));
        assert!(is_taken(PlaybookAction::SignOutEntraIdUser));
        assert!(is_taken(PlaybookAction::SuspendGoogleWorkspaceUser));
        assert!(is_taken(PlaybookAction::UnsuspendGoogleWorkspaceUser));
        assert!(is_taken(PlaybookAction::SignOutGoogleWorkspaceUser));
        assert!(is_taken(PlaybookAction::BlockDataStorePublicAccess));
        assert!(is_taken(PlaybookAction::RevokeDataStoreSharing));
    }

    #[test]
    fn tasks_are_read_one_a_line_each_once() {
        assert_eq!(
            task_lines(Some(&json!("Call\n\n Call \nWrite"))),
            ["Call", "Write"]
        );
        assert_eq!(task_lines(Some(&json!(["a", 1, " b "]))), ["a", "b"]);
        assert!(task_lines(None).is_empty());
    }
}
