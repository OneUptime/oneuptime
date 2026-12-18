//! The steps that respond through the rest of OneUptime (`SecurityPlaybookResponseSteps`): a
//! status page announcement.
//!
//! Post a status page announcement posts the step's announcement, now, on the project's status
//! pages it names, as OneUptime: the announcement's own hooks notify the pages' subscribers when
//! the step asks for it, as every announcement does.

use super::actions::{Outcome, StepContext};
use super::engine::EVENT_NOTIFICATION;
use chrono::{SecondsFormat, Utc};
use ou_db_pg::{find_table, InteractionProps};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Map, Value};
use uuid::Uuid;

impl StepContext<'_> {
    /// Posts the step's announcement on the status pages it names that the project still has
    /// (`postStatusPageAnnouncement`).
    pub(super) async fn post_status_page_announcement(&self) -> Result<Outcome, String> {
        let wanted: Vec<Uuid> = self
            .step
            .ids("statusPageIds")
            .iter()
            .filter_map(|id| Uuid::try_parse(id).ok())
            .collect();
        let pages: Vec<(Uuid, Option<String>)> = if wanted.is_empty() {
            Vec::new()
        } else {
            sqlx::query_as(
                r#"SELECT "_id", "name" FROM "StatusPage"
                   WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
                   ORDER BY array_position($2, "_id")"#,
            )
            .bind(self.case.project_id)
            .bind(&wanted)
            .fetch_all(&self.deps.pool)
            .await
            .map_err(|error| format!("The status pages could not be read: {error}"))?
        };
        if pages.is_empty() {
            return Ok(Outcome::failed(
                "None of the status pages this step posts on exists any more. Pick the pages again on the playbook.",
            ));
        }
        let title = self.step.text("announcementTitle").to_string();
        let notifies = self.step.config.get("notifySubscribers") == Some(&Value::Bool(true));
        let announcements = find_table("StatusPageAnnouncement")
            .ok_or("The StatusPageAnnouncement table is not known.")?;
        let record = Map::from_iter([
            ("projectId".to_string(), json!(self.case.project_id)),
            ("title".to_string(), json!(title)),
            (
                "description".to_string(),
                json!(self.step.text("announcementDescription")),
            ),
            (
                "showAnnouncementAt".to_string(),
                json!(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
            ),
            (
                "statusPages".to_string(),
                Value::Array(pages.iter().map(|(id, _)| json!({ "_id": id })).collect()),
            ),
            (
                "shouldStatusPageSubscribersBeNotified".to_string(),
                json!(notifies),
            ),
        ]);
        let created = self
            .deps
            .service
            .create(announcements, record, &InteractionProps::root(), Vec::new())
            .await
            .map_err(|error| format!("The announcement could not be posted: {error}"))?;
        let id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("The announcement was posted without an id.")?
            .to_string();
        let address = DashboardUrl::from_env(&self.deps.env).add_route(&format!(
            "/{}/status-pages/announcements/{id}",
            self.case.project_id
        ));
        let link = FeedMarkdown::link(MarkdownArg::Text(&title), &address);
        let names: Vec<MarkdownText> = pages
            .iter()
            .map(|(_, name)| {
                FeedMarkdown::template(
                    &["**", "**"],
                    &[MarkdownArg::Text(name.as_deref().unwrap_or_default())],
                )
            })
            .collect();
        let names: Vec<MarkdownArg<'_>> = names.iter().map(MarkdownArg::Markdown).collect();
        let names = FeedMarkdown::join(&names, ", ");
        let mut outcome = Outcome::succeeded(FeedMarkdown::template(
            &["Posted the announcement ", " on ", "."],
            &[MarkdownArg::Markdown(&link), MarkdownArg::Markdown(&names)],
        ))
        .about(EVENT_NOTIFICATION);
        outcome.details = Some(FeedMarkdown::as_markdown(if notifies {
            "The pages' subscribers are being notified."
        } else {
            "The pages' subscribers were not notified."
        }));
        Ok(outcome)
    }
}
