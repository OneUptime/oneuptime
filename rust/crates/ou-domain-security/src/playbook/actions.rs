//! What each step of a playbook does (`SecurityPlaybookActions.ts`). A step that this server does
//! not take yet fails, saying so, and the run with it: nothing says it contained what it did not.

use super::action::PlaybookAction;
use super::engine::{ai_name, Run};
use super::lines::{self, CaseValues as TemplateValues};
use super::result::{StepStatus, Target};
use super::step::{read_task_lines, Step, VERDICT_UNDETERMINED};
use crate::incidents;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_ch::{format_clickhouse_datetime64, ChParamType, ParamOptions, QuerySettings, Statement};
use ou_db_pg::{InteractionProps, UpdateBy};
use ou_domain_platform::detection_reads::{read_date, read_number, read_text};
use ou_domain_platform::security_case_summary::CaseSummary;
use ou_domain_platform::security_case_values::CaseValues;
use ou_domain_platform::security_data_hooks::common::{object, table};
use ou_domain_platform::security_data_hooks::security_case::PLAYBOOK_NAME_KEY;
use ou_domain_platform::security_signals::entities::{
    merge_security_entities, read_security_entities, SecurityEntity,
};
use ou_domain_platform::security_signals::ocsf_severity_name;
use ou_domain_platform::threat_intel_indicators::{best_by_value, find_active_indicators};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{team_name, user_text, FEED_NOBODY_NAMED};
use ou_model_hooks::DashboardUrl;
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

/// The entities a lookup asks about at most.
const ACTIVITY_ENTITY_LIMIT: usize = 20;
/// The indicators a line names before it only counts them.
const NAMED_INDICATORS: usize = 10;

/// A step about to run (`PlaybookStepContext`).
#[derive(Debug, Clone)]
pub struct StepContext<'a> {
    /// What it reaches.
    pub deps: &'a ExecutorDeps,
    /// Its run.
    pub run: &'a Run,
    /// The step.
    pub step: &'a Step,
    /// Its number, from 1.
    pub number: usize,
    /// The case, as it is now.
    pub case: &'a CaseRow,
    /// What it acts on, for a step that contains.
    pub targets: Option<Vec<Target>>,
}

/// What a step did (`PlaybookStepOutcome`).
#[derive(Debug, Clone)]
pub struct Outcome {
    /// Whether it worked.
    pub status: StepStatus,
    /// What it did, for the timeline.
    pub summary: MarkdownText,
    /// More of it.
    pub details: Option<MarkdownText>,
    /// Why it failed.
    pub error: Option<String>,
    /// Whether an entity of the case matched threat intel.
    pub threat_intel_matched: bool,
    /// Whether it found what it looked for.
    pub found: Option<bool>,
    /// Whether what it wrote is on the timeline already: a change to the case says so itself.
    pub has_written_own_line: bool,
    /// What kind of line it is.
    pub event_type: &'static str,
    /// What became of what it acted on.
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
            event_type: super::engine::EVENT_PLAYBOOK_STEP,
            targets: None,
        }
    }

    /// It worked.
    pub fn succeeded(summary: MarkdownText) -> Self {
        Self::of(StepStatus::Succeeded, summary)
    }

    /// It had nothing to do.
    pub fn skipped(why: &str) -> Self {
        Self::of(StepStatus::Skipped, said(&[why], &[]))
    }

    /// It did not work, for `error`.
    pub fn failed(error: impl Into<String>) -> Self {
        Self {
            error: Some(error.into()),
            ..Self::of(StepStatus::Failed, MarkdownText::default())
        }
    }

    /// Its change to the case is on the timeline already.
    fn written(self) -> Self {
        Self {
            has_written_own_line: true,
            ..self
        }
    }

    fn event(self, event_type: &'static str) -> Self {
        Self { event_type, ..self }
    }
}

/// A line of `literals` around `values`, each kept as text.
fn said(literals: &[&str], values: &[&str]) -> MarkdownText {
    let values: Vec<MarkdownArg<'_>> = values.iter().map(|value| MarkdownArg::Text(value)).collect();
    FeedMarkdown::template(literals, &values)
}

fn list(items: &[MarkdownText]) -> MarkdownText {
    let items: Vec<MarkdownArg<'_>> = items.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::bullet_list(&items, None)
}

fn plural(count: usize, one: &'static str, many: &'static str) -> &'static str {
    if count == 1 {
        one
    } else {
        many
    }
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
    /// Its status.
    pub status_id: Option<Uuid>,
    /// Its priority.
    pub priority_id: Option<Uuid>,
    /// What opened it.
    pub source: String,
    /// What its detections are grouped on.
    pub grouping_key: String,
    /// The users, hosts and addresses it is about.
    pub entities: Vec<SecurityEntity>,
    /// The MITRE ATT&CK tactics its detections name.
    pub mitre_tactics: Vec<String>,
    /// Their techniques.
    pub mitre_techniques: Vec<String>,
    /// How many detections it holds.
    pub detection_count: i64,
    /// Who it is assigned to.
    pub assigned_to_user_id: Option<Uuid>,
    /// The team it is assigned to.
    pub assigned_to_team_id: Option<Uuid>,
    /// The incident declared from it.
    pub incident_id: Option<Uuid>,
    /// When its first detection was.
    pub first_detected_at: Option<DateTime<Utc>>,
    /// When its latest was.
    pub last_detected_at: Option<DateTime<Utc>>,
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
        r#"SELECT "caseNumberWithPrefix", "title", "description", "securityCaseStatusId",
                  "securityCasePriorityId", "source", "groupingKey", "entities", "mitreTactics",
                  "mitreTechniques", "detectionCount"::bigint AS "detections", "assignedToUserId",
                  "assignedToTeamId", "incidentId", "firstDetectedAt", "lastDetectedAt"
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
        let texts = |column: &str| -> Vec<String> {
            json(column)
                .as_ref()
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|text| text.as_str().map(str::to_string))
                .collect()
        };
        let stored = read_security_entities(json("entities").as_ref());
        CaseRow {
            id: case_id,
            project_id,
            number: text("caseNumberWithPrefix"),
            title: text("title"),
            description: text("description"),
            status_id: id("securityCaseStatusId"),
            priority_id: id("securityCasePriorityId"),
            source: text("source"),
            grouping_key: text("groupingKey"),
            entities: merge_security_entities(&[&stored]),
            mitre_tactics: texts("mitreTactics"),
            mitre_techniques: texts("mitreTechniques"),
            detection_count: row
                .try_get::<Option<i64>, _>("detections")
                .ok()
                .flatten()
                .unwrap_or(0),
            assigned_to_user_id: id("assignedToUserId"),
            assigned_to_team_id: id("assignedToTeamId"),
            incident_id: id("incidentId"),
            first_detected_at: row.try_get("firstDetectedAt").ok().flatten(),
            last_detected_at: row.try_get("lastDetectedAt").ok().flatten(),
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
        PlaybookAction::LookUpEntityActivity => context.look_up_activity().await,
        PlaybookAction::EmailPeople => context.email_people().await,
        PlaybookAction::PageOnCall => context.page_on_call().await,
        PlaybookAction::DeclareIncident => context.declare_incident().await,
        PlaybookAction::SendWebhook => super::webhook::send(context).await,
        PlaybookAction::BlockAddress => super::address_blocks::block(context).await,
        PlaybookAction::LiftAddressBlock => super::address_blocks::lift(context).await,
        action => Err(format!(
            "This OneUptime server does not take the step \"{}\" yet (https://github.com/OneUptime/oneuptime/issues/14511). Nothing was done.",
            action.title()
        )),
    };
    taken.unwrap_or_else(Outcome::failed)
}

impl StepContext<'_> {
    /// Changes the case through its hooks, the change credited to the playbook (`updateCase`).
    async fn update_case(&self, data: Map<String, Value>) -> Result<(), String> {
        let mut update = UpdateBy::by_id(self.case.id, data, InteractionProps::root());
        if self.run.is_ai() {
            update
                .misc_data_props
                .insert("isOneUptimeAi".to_string(), json!(true));
        } else {
            update.misc_data_props.insert(
                PLAYBOOK_NAME_KEY.to_string(),
                json!(self.run.playbook_name),
            );
        }
        let cases = table("SecurityCase").map_err(|error| error.to_string())?;
        self.deps
            .service
            .update_by(cases, update)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    async fn create(&self, name: &str, record: Map<String, Value>) -> Result<(), String> {
        let table = table(name).map_err(|error| error.to_string())?;
        self.deps
            .service
            .create(table, record, &InteractionProps::root(), Vec::new())
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// The project's priorities and statuses as they are now.
    async fn values(&self) -> Result<CaseValues, String> {
        CaseValues::read(&self.deps.pool, self.case.project_id).await
    }

    /// The records of the project `ids` name, with their names, in the order given
    /// (`findNamed`). `table_name` is this module's own.
    async fn named(
        &self,
        table_name: &'static str,
        ids: &[String],
    ) -> Result<Vec<(Uuid, String)>, String> {
        let wanted: Vec<Uuid> = ids.iter().filter_map(|id| Uuid::parse_str(id).ok()).collect();
        let sql = format!(
            r#"SELECT "_id", COALESCE("name", '') FROM "{table_name}"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
               ORDER BY array_position($2, "_id")"#
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(self.case.project_id)
            .bind(&wanted)
            .fetch_all(&self.deps.pool)
            .await
            .map_err(|error| format!("What the step names could not be read: {error}"))
    }

    /// The people of the project `ids` name, with their addresses.
    async fn people(&self, ids: &[String], teams: &[Uuid]) -> Result<Vec<Person>, String> {
        let ids: Vec<Uuid> = ids.iter().filter_map(|id| Uuid::parse_str(id).ok()).collect();
        let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
            r#"SELECT DISTINCT account."_id", account."email"
               FROM "TeamMember" member
               JOIN "Team" team ON team."_id" = member."teamId" AND team."deletedAt" IS NULL
               JOIN "User" account ON account."_id" = member."userId" AND account."deletedAt" IS NULL
               WHERE member."projectId" = $1 AND member."deletedAt" IS NULL
                 AND member."hasAcceptedInvitation" = true
                 AND (account."_id" = ANY($2) OR team."_id" = ANY($3))
               ORDER BY account."email""#,
        )
        .bind(self.case.project_id)
        .bind(&ids)
        .bind(teams)
        .fetch_all(&self.deps.pool)
        .await
        .map_err(|error| format!("Who the step names could not be read: {error}"))?;
        Ok(rows
            .into_iter()
            .filter_map(|(id, email)| {
                Some(Person {
                    id,
                    email: email.filter(|email| !email.is_empty())?,
                })
            })
            .collect())
    }

    async fn name_of(&self, user_id: &str) -> Result<String, String> {
        let project = self.case.project_id.to_string();
        let name = user_text(&self.deps.service, user_id, Some(&project))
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
        for (setting, column) in [("userId", "assignedToUserId"), ("teamId", "assignedToTeamId")] {
            let id = self.step.text(setting);
            if !id.is_empty() {
                data.insert(column.to_string(), json!(id));
            }
        }
        self.update_case(data).await?;
        Ok(Outcome::succeeded(said(&["Assigned the case."], &[])).written())
    }

    async fn set_priority(&self) -> Result<Outcome, String> {
        let values = self.values().await?;
        let wanted = Uuid::parse_str(self.step.text("priorityId")).ok();
        let priority = values.priority(wanted).ok_or(
            "The priority this step sets is no longer one of the project's. Pick another on the playbook.",
        )?;
        if self.case.priority_id == Some(priority.id) {
            return Ok(Outcome::skipped_at(&priority.name));
        }
        self.update_case(object([("securityCasePriorityId", json!(priority.id))]))
            .await?;
        let summary = said(&["Set the priority to **", "**."], &[&priority.name]);
        Ok(Outcome::succeeded(summary).written())
    }

    async fn set_status(&self) -> Result<Outcome, String> {
        let values = self.values().await?;
        let wanted = Uuid::parse_str(self.step.text("statusId")).ok();
        let status = values.status(wanted).ok_or(
            "The status this step sets is no longer one of the project's. Pick another on the playbook.",
        )?;
        if self.case.status_id == Some(status.id) {
            return Ok(Outcome::skipped_at(&status.name));
        }
        let mut data = object([("securityCaseStatusId", json!(status.id))]);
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
        let labels = self.named("Label", &self.step.ids("labelIds")).await?;
        let mut added = Vec::new();
        for (id, name) in labels {
            let written = sqlx::query(
                r#"INSERT INTO "SecurityCaseLabel" ("securityCaseId", "labelId") VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
            )
            .bind(self.case.id)
            .bind(id)
            .execute(&self.deps.pool)
            .await
            .map_err(|error| format!("A label could not be added: {error}"))?;
            if written.rows_affected() > 0 {
                added.push(said(&["**", "**"], &[&name]));
            }
        }
        if added.is_empty() {
            return Ok(Outcome::skipped("The case already has these labels."));
        }
        let names: Vec<MarkdownArg<'_>> = added.iter().map(MarkdownArg::Markdown).collect();
        let names = FeedMarkdown::join(&names, ", ");
        Ok(Outcome::succeeded(FeedMarkdown::template(
            &["Added the labels ", "."],
            &[MarkdownArg::Markdown(&names)],
        )))
    }

    async fn add_tasks(&self) -> Result<Outcome, String> {
        let existing: Vec<String> = sqlx::query_scalar(
            r#"SELECT lower(btrim("title")) FROM "SecurityCaseTask" WHERE "securityCaseId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(self.case.id)
        .fetch_all(&self.deps.pool)
        .await
        .map_err(|error| format!("The case's tasks could not be read: {error}"))?;
        let tasks: Vec<String> = read_task_lines(self.step.config.get("tasks"))
            .into_iter()
            .filter(|task| !existing.contains(&task.to_lowercase()))
            .collect();
        if tasks.is_empty() {
            return Ok(Outcome::skipped("The case has these tasks already."));
        }
        let wanted = self.step.text("assigneeUserId");
        let assignee = if wanted.is_empty() {
            None
        } else {
            let people = self.people(&[wanted.to_string()], &[]).await?;
            people.into_iter().next()
        };
        for title in &tasks {
            let mut record = object([
                ("projectId", json!(self.case.project_id)),
                ("securityCaseId", json!(self.case.id)),
                ("title", json!(title)),
            ]);
            if let Some(person) = &assignee {
                record.insert("assignedToUserId".to_string(), json!(person.id));
            }
            self.create("SecurityCaseTask", record).await?;
        }
        let count = tasks.len().to_string();
        let tasks = plural(tasks.len(), "task", "tasks");
        let summary = match &assignee {
            Some(person) => {
                let name = self.name_of(&person.id.to_string()).await?;
                said(&["Added ", " ", " for **", "**."], &[&count, tasks, &name])
            }
            None if !wanted.is_empty() => said(
                &["Added ", " ", ". The person this step hands them to is no longer in the project, so they are left for whoever works the case."],
                &[&count, tasks],
            ),
            None => said(&["Added ", " ", "."], &[&count, tasks]),
        };
        Ok(Outcome::succeeded(summary).written())
    }

    async fn check_threat_intel(&self) -> Result<Outcome, String> {
        let entities = &self.case.entities;
        if entities.is_empty() {
            return Ok(Outcome::skipped("The case has no entities to look up."));
        }
        let clickhouse = self
            .deps
            .clickhouse
            .as_ref()
            .ok_or("Threat intel is not reachable from this process.")?;
        let values: Vec<String> = entities
            .iter()
            .map(|entity| entity.value.trim().to_lowercase())
            .collect();
        let indicators =
            find_active_indicators(clickhouse, self.case.project_id, &values, Utc::now()).await?;
        let matches = best_by_value(&indicators);
        if matches.is_empty() {
            let count = entities.len().to_string();
            let summary = said(
                &["Looked up ", " ", " in threat intel: none is known-bad."],
                &[&count, plural(entities.len(), "entity", "entities")],
            );
            return Ok(Outcome {
                found: Some(false),
                ..Outcome::succeeded(summary)
            }
            .event("ThreatIntel"));
        }
        let mut raised = MarkdownText::default();
        let raise_to = Uuid::parse_str(self.step.text("raisePriorityToId")).ok();
        if raise_to.is_some() {
            let values = self.values().await?;
            if let Some(priority) = values
                .priority(raise_to)
                .filter(|_| !values.is_at_least(self.case.priority_id, raise_to))
            {
                self.update_case(object([("securityCasePriorityId", json!(priority.id))]))
                    .await?;
                raised = said(&[" Raised the priority to **", "**."], &[&priority.name]);
            }
        }
        let named: Vec<&str> = matches
            .iter()
            .take(NAMED_INDICATORS)
            .map(|indicator| indicator.matched())
            .collect();
        let count = matches.len().to_string();
        let summary = FeedMarkdown::template(
            &["", " ", " known-bad in threat intel: ", ".", ""],
            &[
                MarkdownArg::Text(&count),
                MarkdownArg::Text(plural(matches.len(), "entity is", "entities are")),
                MarkdownArg::Markdown(&lines::value_list(&named)),
                MarkdownArg::Markdown(&raised),
            ],
        );
        let details: Vec<MarkdownText> = matches
            .iter()
            .map(|indicator| {
                let value = FeedMarkdown::code(indicator.matched());
                let range = if indicator.matched() == indicator.indicator_value {
                    MarkdownText::default()
                } else {
                    let range = FeedMarkdown::code(&indicator.indicator_value);
                    FeedMarkdown::template(&[" (in ", ")"], &[MarkdownArg::Markdown(&range)])
                };
                let name = [&indicator.indicator_name, &indicator.indicator_type]
                    .into_iter()
                    .find(|name| !name.is_empty())
                    .map_or("indicator", String::as_str);
                FeedMarkdown::template(
                    &["", "", ": ", ", feed **", "**, confidence ", ""],
                    &[
                        MarkdownArg::Markdown(&value),
                        MarkdownArg::Markdown(&range),
                        MarkdownArg::Text(name),
                        MarkdownArg::Text(&indicator.feed_name),
                        MarkdownArg::Text(&indicator.confidence.to_string()),
                    ],
                )
            })
            .collect();
        Ok(Outcome {
            threat_intel_matched: true,
            found: Some(true),
            details: Some(list(&details)),
            ..Outcome::succeeded(summary)
        }
        .event("ThreatIntel"))
    }

    async fn look_up_activity(&self) -> Result<Outcome, String> {
        let mut values: Vec<String> = Vec::new();
        let entities = self.case.entities.iter().take(ACTIVITY_ENTITY_LIMIT);
        let asked = entities.len();
        for entity in entities {
            let value = entity.value.trim().to_string();
            if !value.is_empty() && !values.contains(&value) {
                values.push(value);
            }
        }
        if values.is_empty() {
            return Ok(Outcome::skipped("The case has no entities to look up."));
        }
        let clickhouse = self
            .deps
            .clickhouse
            .as_ref()
            .ok_or("Security events are not reachable from this process.")?;
        let hours = read_number(self.step.config.get("lookbackInHours")).max(1);
        let now = Utc::now();
        let mut stmt = Statement::from_sql("SELECT observable AS value, count() AS eventCount, countIf(classUid IN (2004, 2005)) AS findingCount, max(severityId) AS maxSeverityId, max(time) AS lastSeen FROM ");
        stmt.push_identifier(clickhouse.database());
        stmt.push_sql(".SecurityEventItemV1 ARRAY JOIN observables AS observable WHERE projectId = ");
        stmt.push_param(ChParamType::String, self.case.project_id.to_string());
        for (comparison, at) in [(">=", now - Duration::hours(hours)), ("<=", now)] {
            stmt.push_sql(&format!(" AND time {comparison} "));
            stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(at));
        }
        stmt.push_sql(" AND hasAny(observables, ");
        stmt.push_text_array_param(&values, ParamOptions::plain());
        stmt.push_sql(") AND has(");
        stmt.push_text_array_param(&values, ParamOptions::plain());
        stmt.push_sql(", observable) GROUP BY value ORDER BY eventCount DESC LIMIT 50");
        let rows = clickhouse
            .query_statement_json_values(&stmt, &QuerySettings::background())
            .await
            .map_err(|error| format!("The entities' events could not be read: {error}"))?;
        let details: Vec<MarkdownText> = rows
            .iter()
            .map(|row| {
                let count = |column: &str| read_number(row.get(column));
                let (events, findings) = (count("eventCount"), count("findingCount"));
                let value = FeedMarkdown::code(&read_text(row.get("value")));
                let facts = format!(
                    "{events} event{}, {findings} finding{}, worst {}, last seen {}",
                    if events == 1 { "" } else { "s" },
                    if findings == 1 { "" } else { "s" },
                    ocsf_severity_name(count("maxSeverityId")),
                    read_date(row.get("lastSeen")).map_or_else(
                        || "never".to_string(),
                        |at| at.format("%b %-d, %Y %H:%M UTC").to_string()
                    ),
                );
                FeedMarkdown::template(
                    &["", ": ", ""],
                    &[MarkdownArg::Markdown(&value), MarkdownArg::Text(&facts)],
                )
            })
            .collect();
        let quiet = asked.saturating_sub(rows.len());
        let none_for = if quiet > 0 {
            format!(", {quiet} had none")
        } else {
            String::new()
        };
        let summary = format!(
            "Looked up {asked} {} over the last {hours} hour{}: {} had events{none_for}.",
            plural(asked, "entity", "entities"),
            if hours == 1 { "" } else { "s" },
            rows.len(),
        );
        Ok(Outcome {
            found: Some(!rows.is_empty()),
            details: (!details.is_empty()).then(|| list(&details)),
            ..Outcome::succeeded(said(&["", ""], &[&summary]))
        }
        .event("EntityActivity"))
    }

    async fn email_people(&self) -> Result<Outcome, String> {
        let teams: Vec<Uuid> = self
            .named("Team", &self.step.ids("teamIds"))
            .await?
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let people = self.people(&self.step.ids("userIds"), &teams).await?;
        if people.is_empty() {
            return Err("Nobody to email: the users and teams this step names are gone or have no members.".to_string());
        }
        let values = self.template_values().await?;
        let message = self.message(self.step.text("message"), &values).await?;
        let subject = format!("[{}] {}", values.number, values.title);
        let html = ou_markdown::render_email_markdown(message.as_str());
        let mail = self.deps.effective_mail_service();
        let mut not_sent = Vec::new();
        for person in &people {
            let email = OutgoingEmail {
                to_email: person.email.clone(),
                envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("SimpleMessage.hbs".to_string()),
                    vars: object([("subject", json!(subject)), ("message", json!(html))]),
                    ..EmailEnvelope::default()
                },
                ..OutgoingEmail::default()
            };
            let options = EmailSendOptions {
                project_id: Some(self.case.project_id.to_string()),
                ..EmailSendOptions::default()
            };
            if let Err(error) = mail.send(&email, &options).await {
                let name = self.name_of(&person.id.to_string()).await?;
                not_sent.push(format!("{name} was not emailed: {error}"));
            }
        }
        let sent = people.len() - not_sent.len();
        if sent == 0 {
            return Err(format!("No email was sent. {}", not_sent.join(" ")));
        }
        let failed = match not_sent.len() {
            0 => String::new(),
            count => format!("; {count} could not be emailed"),
        };
        let summary = format!("Emailed {sent} {}{failed}.", plural(sent, "person", "people"));
        let details: Vec<MarkdownText> =
            not_sent.iter().map(|why| said(&["", ""], &[why])).collect();
        Ok(Outcome {
            details: (!details.is_empty()).then(|| list(&details)),
            ..Outcome::succeeded(said(&["", ""], &[&summary]))
        }
        .event("Notification"))
    }

    async fn page_on_call(&self) -> Result<Outcome, String> {
        let policies = self
            .named(
                "OnCallDutyPolicy",
                &[self.step.text("onCallPolicyId").to_string()],
            )
            .await?;
        let (policy_id, policy_name) = policies
            .first()
            .ok_or("The on-call policy this step runs no longer exists.")?;
        let values = self.template_values().await?;
        let description = self.message("", &values).await?;
        let paged = incidents::page_policy(
            self.deps,
            self.case,
            *policy_id,
            &format!("Security case {}: {}", values.number, values.title),
            description.as_str(),
        )
        .await?;
        Ok(Outcome::succeeded(said(
            &["Paged on-call with policy **", "** (", ")."],
            &[policy_name, &paged],
        ))
        .event("Notification"))
    }

    async fn declare_incident(&self) -> Result<Outcome, String> {
        if self.case.incident_id.is_some() {
            return Ok(Outcome::skipped(
                "An incident is already declared for this case.",
            ));
        }
        let severities = self
            .named(
                "IncidentSeverity",
                &[self.step.text("incidentSeverityId").to_string()],
            )
            .await?;
        let (severity_id, _) = severities
            .first()
            .ok_or("The incident severity this step names no longer exists.")?;
        let ai = if self.run.is_ai() {
            Some(ai_name(self.deps).await)
        } else {
            None
        };
        let playbook = ai.is_none().then_some(self.run.playbook_name.as_str());
        let number = incidents::declare_for_case(
            self.deps,
            self.case,
            *severity_id,
            &self.case_url(),
            playbook,
            ai.as_deref(),
        )
        .await?;
        Ok(Outcome::succeeded(said(&["Declared incident **", "**."], &[&number])).written())
    }

    /// The case's page.
    pub fn case_url(&self) -> String {
        DashboardUrl::from_env(&self.deps.env).add_route(&format!(
            "/{}/security-events/cases/{}",
            self.case.project_id, self.case.id
        ))
    }

    /// What a step's own text may name of the case (`getTemplateValues`).
    pub async fn template_values(&self) -> Result<TemplateValues, String> {
        let values = self.values().await?;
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
        let name_of = |row: Option<&ou_domain_platform::security_case_values::StateRow>| {
            row.map(|row| row.name.clone()).unwrap_or_default()
        };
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

    /// What a step tells people: its own text, or the case in a few lines
    /// (`getMessageMarkdown`).
    async fn message(
        &self,
        template: &str,
        values: &TemplateValues,
    ) -> Result<MarkdownText, String> {
        if !template.trim().is_empty() {
            return Ok(values.render(template));
        }
        Ok(CaseSummary {
            number: &values.number,
            title: &values.title,
            priority: &values.priority,
            status: &values.status,
            assignee: Some(values.assignee.as_str()).filter(|name| *name != UNASSIGNED),
            detection_count: self.case.detection_count,
            entities: &self.case.entities,
            mitre_tactics: &self.case.mitre_tactics,
            url: &values.url,
        }
        .to_markdown())
    }

    /// The case as a webhook or a workflow is handed it (`getCasePayload`).
    pub async fn payload(&self) -> Result<Value, String> {
        let values = self.template_values().await?;
        let case = self.case;
        let at = |at: Option<DateTime<Utc>>| {
            at.map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true))
        };
        let entities: Vec<Value> = case.entities.iter().map(SecurityEntity::to_json).collect();
        Ok(json!({
            "case": {
                "id": case.id,
                "number": case.number,
                "title": case.title,
                "description": case.description,
                "priority": values.priority,
                "priorityId": case.priority_id.map(|id| id.to_string()).unwrap_or_default(),
                "status": values.status,
                "statusId": case.status_id.map(|id| id.to_string()).unwrap_or_default(),
                "source": case.source,
                "detectionCount": case.detection_count,
                "entities": entities,
                "mitreTactics": case.mitre_tactics,
                "mitreTechniques": case.mitre_techniques,
                "firstDetectedAt": at(case.first_detected_at),
                "lastDetectedAt": at(case.last_detected_at),
                "url": values.url,
            },
            "playbook": {
                "name": self.run.playbook_name,
                "runId": self.run.id,
                "step": self.number,
            },
            "projectId": case.project_id,
        }))
    }
}

const UNASSIGNED: &str = "Unassigned";

/// Somebody a step emails.
#[derive(Debug, Clone)]
struct Person {
    id: Uuid,
    email: String,
}

impl Outcome {
    /// The case is at what the step sets it to already.
    fn skipped_at(name: &str) -> Self {
        Self::of(
            StepStatus::Skipped,
            said(&["The case is already ", "."], &[name]),
        )
    }
}
