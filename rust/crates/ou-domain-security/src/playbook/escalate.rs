//! The step that escalates the case to an incident (`SecurityPlaybookActions.declareIncident`,
//! `declareIncidentForCase`).
//!
//! An incident declared for the case, as OneUptime, the two linked both ways: the case keeps the
//! incident's id and says so on its timeline, and the incident's description and feed name the
//! case. Node linked the incident to the hosts, clusters and services the case is exactly
//! connected to (Security Connections' `readIncidentLinks`); this server does not read those
//! connections yet, so the incident is declared without them, as Node declared one when they
//! could not be read.

use super::actions::{said, Outcome, StepContext};
use super::engine::ai_name;
use ou_db_pg::{find_table, InteractionProps};
use ou_domain_platform::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::incident_feed::{
    create_incident_feed_item, IncidentFeedEventType, IncidentFeedItem,
};
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// A case's timeline line of an incident declared for it (`IncidentDeclared`).
pub const EVENT_INCIDENT_DECLARED: &str = "IncidentDeclared";
/// What a case with no number is called (`"Security case"`).
const SECURITY_CASE: &str = "Security case";

impl StepContext<'_> {
    /// Declares an incident of the step's severity for the case (`declareIncident`); skipped when
    /// one is declared already.
    pub(super) async fn declare_incident(&self) -> Result<Outcome, String> {
        if self.case.incident_id.is_some() {
            return Ok(Outcome::skipped(said(
                &["An incident is already declared for this case."],
                &[],
            )));
        }
        let wanted = Uuid::try_parse(self.step.text("incidentSeverityId")).ok();
        let severity: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncidentSeverity"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(wanted)
        .bind(self.case.project_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(|error| format!("The incident severity could not be read: {error}"))?;
        let Some(severity) = severity else {
            return Ok(Outcome::failed(
                "The incident severity this step names no longer exists.",
            ));
        };
        let case_number = if self.case.number.is_empty() {
            SECURITY_CASE
        } else {
            self.case.number.as_str()
        };
        let case_url = self.case_url();
        let title = if self.case.title.is_empty() {
            SECURITY_CASE
        } else {
            self.case.title.as_str()
        };
        // "Declared from security case [SEC-1](link).", and the case's own description below.
        let declared = FeedMarkdown::template(
            &["Declared from security case [", "](", ")."],
            &[MarkdownArg::Text(case_number), MarkdownArg::Text(&case_url)],
        );
        let description = if self.case.description.is_empty() {
            declared.clone()
        } else {
            let own = FeedMarkdown::as_markdown(&self.case.description);
            FeedMarkdown::template(
                &["", "\n\n", ""],
                &[
                    MarkdownArg::Markdown(&declared),
                    MarkdownArg::Markdown(&own),
                ],
            )
        };
        let incidents = find_table("Incident").ok_or("The Incident table is not known.")?;
        let record = Map::from_iter([
            ("projectId".to_string(), json!(self.case.project_id)),
            (
                "title".to_string(),
                json!(format!("{case_number}: {title}")),
            ),
            ("incidentSeverityId".to_string(), json!(severity)),
            ("description".to_string(), json!(description.as_str())),
            ("isCreatedAutomatically".to_string(), json!(true)),
        ]);
        let created = self
            .deps
            .service
            .create(incidents, record, &InteractionProps::root(), Vec::new())
            .await
            .map_err(|error| format!("The incident could not be declared: {error}"))?;
        let incident_id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::try_parse(id).ok())
            .ok_or("The incident was declared without an id.")?;
        // Its number as the project writes it, else "#7", else "the incident".
        let numbered: Option<(Option<String>, Option<i64>)> = sqlx::query_as(
            r#"SELECT "incidentNumberWithPrefix", "incidentNumber"::bigint FROM "Incident"
               WHERE "_id" = $1"#,
        )
        .bind(incident_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(|error| format!("The incident's number could not be read: {error}"))?;
        let incident_number = match numbered {
            Some((Some(prefixed), _)) if !prefixed.is_empty() => prefixed,
            Some((_, Some(number))) => format!("#{number}"),
            _ => "the incident".to_string(),
        };
        // The case keeps the incident, without its hooks (`updateColumnsByIdWithoutHooks`).
        sqlx::query(
            r#"UPDATE "SecurityCase" SET "incidentId" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#,
        )
        .bind(self.case.id)
        .bind(incident_id)
        .execute(&self.deps.pool)
        .await
        .map_err(|error| format!("The case could not keep its incident: {error}"))?;
        let incident_url = DashboardUrl::from_env(&self.deps.env).add_route(&format!(
            "/{}/incidents/{incident_id}",
            self.case.project_id
        ));
        // "🚨 Declared incident [INC-7](link) (playbook **Triage**)." (`incidentDeclaredMarkdown`).
        let by = if self.run.is_ai() {
            let ai = ai_name(self.deps).await;
            said(&[" (by **", "**)"], &[&ai])
        } else {
            said(&[" (playbook **", "**)"], &[&self.run.playbook_name])
        };
        let line = FeedMarkdown::template(
            &["🚨 Declared incident [", "](", ")", "."],
            &[
                MarkdownArg::Text(&incident_number),
                MarkdownArg::Text(&incident_url),
                MarkdownArg::Markdown(&by),
            ],
        );
        create_security_case_feed_item(
            &self.deps.service,
            &SecurityCaseFeedItem {
                project_id: &self.case.project_id.to_string(),
                security_case_id: &self.case.id.to_string(),
                feed_info_in_markdown: line.as_str(),
                event_type: EVENT_INCIDENT_DECLARED,
                more_information_in_markdown: None,
                display_color: None,
                user_id: None,
                posted_at: None,
            },
        )
        .await;
        // "🛡️ Declared from security case [SEC-1](link)." on the incident's feed
        // (`incidentDeclaredFromCaseMarkdown`, with no records linked).
        let from_case: MarkdownText = FeedMarkdown::template(
            &["🛡️ Declared from security case [", "](", ")."],
            &[MarkdownArg::Text(case_number), MarkdownArg::Text(&case_url)],
        );
        let _ = create_incident_feed_item(
            &self.deps.service,
            IncidentFeedItem::new(
                &incident_id.to_string(),
                &self.case.project_id.to_string(),
                IncidentFeedEventType::INCIDENT_UPDATED,
                from_case.as_str(),
            ),
        )
        .await;
        Ok(
            Outcome::succeeded(said(&["Declared incident **", "**."], &[&incident_number]))
                .written(),
        )
    }
}
