//! `SecurityCaseNote` model hooks (`SecurityCaseNoteService.ts`): a note added to a case is a
//! line on the case's timeline, credited to the note's author.

use super::common::{id_of, person_of, truthy_text_of};
use super::security_case_feed::{create_security_case_feed_item, SecurityCaseFeedItem};
use async_trait::async_trait;
use ou_db_pg::{DbError, HookContext, ModelHooks, OnCreate, PgRow};
use ou_markdown::FeedMarkdown;

/// `SecurityCaseFeedEventType.PrivateNote`.
pub const EVENT_PRIVATE_NOTE: &str = "PrivateNote";
/// `Gray500`.
const GRAY_500: &str = "#6b7280";

/// `📝 Added a note:` and the note, as the person wrote it (`noteAddedMarkdown`).
pub fn note_added_markdown(note: &str) -> String {
    let note = FeedMarkdown::as_markdown(note);
    FeedMarkdown::builder()
        .lit("📝 Added a note:\n\n")
        .markdown(&note)
        .build()
        .into_string()
}

/// Model hooks for `SecurityCaseNote` (`SecurityCaseNoteService`).
#[derive(Debug, Clone, Default)]
pub struct SecurityCaseNoteHooks;

#[async_trait]
impl ModelHooks for SecurityCaseNoteHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let data = &on_create.create_by.data;
        let project_id = id_of(&created, "projectId").or_else(|| id_of(data, "projectId"));
        let case_id = id_of(&created, "securityCaseId").or_else(|| id_of(data, "securityCaseId"));
        let note = truthy_text_of(&created, "note").or_else(|| truthy_text_of(data, "note"));
        if let (Some(project_id), Some(case_id), Some(note)) = (project_id, case_id, note) {
            let author = id_of(&created, "createdByUserId")
                .or_else(|| person_of(&on_create.create_by.props).map(str::to_string));
            let markdown = note_added_markdown(note);
            create_security_case_feed_item(
                ctx.service,
                &SecurityCaseFeedItem {
                    project_id: &project_id,
                    security_case_id: &case_id,
                    feed_info_in_markdown: &markdown,
                    event_type: EVENT_PRIVATE_NOTE,
                    more_information_in_markdown: None,
                    display_color: Some(GRAY_500),
                    user_id: author.as_deref(),
                    posted_at: None,
                },
            )
            .await;
        }
        Ok(created)
    }
}
