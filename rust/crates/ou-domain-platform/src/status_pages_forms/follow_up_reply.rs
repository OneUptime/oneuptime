//! A message from somebody following a request, sent from the form's own page
//! (`FormFollowUp.reply`): kept with the submission, written on the record as a private note with
//! its files, and emailed to everybody else following.

use super::*;
use crate::pg_store::id_of;
use crate::public_form::{
    delete_stored_form_files, pg_create_target_internal_note, read_follow_up_reply,
    store_form_files, FormFileToStore, StoredFormFile, TargetInternalNoteInput,
};
use crate::state::{FormFollowUpDetail, FormFollowerRecord, FormRecord};
use crate::PlatformError;
use axum::Json;
use ou_db_pg::InteractionProps;
use serde_json::{json, Map};
use uuid::Uuid;

/// Who a message is from: whoever follows the request, or the signed-in visitor who does not.
struct MessageAuthor {
    follower_id: Option<String>,
    /// The name they gave, if any.
    name: Option<String>,
    email: String,
}

impl MessageAuthor {
    fn of(reader: &VerifiedFollowUpReader) -> Self {
        let follower = reader.follower.as_ref();
        Self {
            follower_id: follower.map(|follower| follower.id.clone()),
            name: follower
                .and_then(|follower| follower.name.clone())
                .filter(|name| !name.trim().is_empty()),
            email: follower
                .map(|follower| follower.email.clone())
                .or_else(|| reader.signed_in_as.clone())
                .unwrap_or_default(),
        }
    }

    /// What the others are shown of them (`getFormFollowUpPersonLabel`).
    fn label(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.email)
    }

    fn is(&self, person: &FormFollowerRecord) -> bool {
        person.email.eq_ignore_ascii_case(&self.email)
            || self
                .follower_id
                .as_ref()
                .is_some_and(|id| person.id.eq_ignore_ascii_case(id))
    }
}

/// Keeps a message to the team from the person the access names: text, files, or both, checked as
/// a form's own Markdown and file questions are. Counted against the form's hourly ceiling, as a
/// submission is: each one reaches the team.
///
/// Its files are the ones the request itself carries, stored as a submission's are. Nothing in the
/// request can name a file that is stored already, and when the message cannot be kept, the files
/// that go are the ones stored for it.
pub(super) async fn handle_public_follow_up_reply(
    state: &PlatformDomainState,
    form: &FormRecord,
    headers: &HeaderMap,
    payload: &Value,
    page: FormPage<'_>,
) -> Result<Json<Value>, PlatformError> {
    let mut reader = find_follow_up_reader(state, form, headers, payload, page).await?;
    let reply = read_follow_up_reply(payload.get("answers")).map_err(PlatformError::BadData)?;

    // A record deleted: nobody would read the message.
    let record = &reader.detail.record;
    if let Some(pool) = state.store.pg_pool() {
        if read_record_facts(Some(pool), &record.record_type, &record.record_id)
            .await
            .is_none()
        {
            return Err(PlatformError::BadData(
                FORM_FOLLOW_UP_RECORD_GONE_MESSAGE.to_string(),
            ));
        }
    }
    reserve_per_form_hourly_submission(state, form).await?;

    let sent: Vec<FormFileToStore<'_>> = reply
        .files
        .iter()
        .map(|file| FormFileToStore {
            label: "Files",
            file,
        })
        .collect();
    let files = store_form_files(state, form, &sent, "a form's follow-up message").await?;

    if let Err(error) = follow_with_message(state, form, &mut reader).await {
        tracing::error!(
            submission_id = %reader.detail.submission_id,
            %error,
            "Could not add the author of a follow-up message to those following the request."
        );
    }
    let author = MessageAuthor::of(&reader);

    // Made inert where it is shown: on the page and in emails.
    let message = if reply.message.is_empty() {
        String::new()
    } else {
        ou_markdown::FeedMarkdown::written_outside(&reply.message).to_string()
    };
    let mut kept = json!({
        "id": Uuid::new_v4().to_string(),
        "author": "Requester",
        "authorName": author.label(),
        "authorEmail": author.email,
        "message": message,
        "files": files.iter().map(StoredFormFile::to_value).collect::<Vec<_>>(),
        "createdAt": state.config.now().to_rfc3339(),
    });
    if let Some(follower_id) = &author.follower_id {
        kept["formSubmissionFollowerId"] = json!(follower_id);
    }
    if let Err(error) = state
        .store
        .add_follow_up_message(&reader.detail, &kept)
        .await
    {
        delete_stored_form_files(state, form, &files).await;
        return Err(error);
    }

    note_message_on_record(state, form, &reader.detail, &author, &reply.message, &files).await;

    // The conversation as it is stored now, with what others wrote meanwhile. The message is kept
    // either way, so a store that cannot be read any more does not turn it away.
    match find_detail(state, form, &reader.detail).await {
        Ok(Some(detail)) => reader.detail = detail,
        _ => reader.detail.record.replies.push(kept),
    }
    email_message_to_others(state, form, &reader.detail, &author, &message, &files).await;

    Ok(Json(
        build_public_follow_up_view(state, form, &reader).await,
    ))
}

async fn find_detail(
    state: &PlatformDomainState,
    form: &FormRecord,
    detail: &FormFollowUpDetail,
) -> Result<Option<FormFollowUpDetail>, PlatformError> {
    state
        .store
        .find_form_follow_up_by_id(&form.id, &detail.submission_id)
        .await
}

/// Adds a signed-in visitor who writes about a teammate's request, seen by
/// `allowSignedInVisitorsToSeeAllRequests`, to those following it, if there is room, so that they
/// are told what comes after.
async fn follow_with_message(
    state: &PlatformDomainState,
    form: &FormRecord,
    reader: &mut VerifiedFollowUpReader,
) -> Result<(), PlatformError> {
    let (None, Some(email)) = (&reader.follower, reader.signed_in_as.clone()) else {
        return Ok(());
    };
    // Somebody may have added them, or somebody else, since the request was read.
    if let Some(detail) = find_detail(state, form, &reader.detail).await? {
        reader.detail = detail;
    }
    let detail = &mut reader.detail;
    let existing = detail
        .followers
        .iter()
        .find(|person| person.email.eq_ignore_ascii_case(&email))
        .cloned();
    if existing.is_some() || detail.followers.len() >= FORM_FOLLOW_UP_MAX_PEOPLE {
        reader.is_following = existing.is_some();
        reader.follower = existing;
        return Ok(());
    }
    let follower = FormFollowerRecord {
        id: Uuid::new_v4().to_string(),
        email,
        name: None,
        is_submitter: false,
        access_token: Some(ou_crypto::generate_password_salt()),
        created_at: state.config.now(),
    };
    state
        .store
        .add_follow_up_follower(detail, &follower)
        .await?;
    detail.record.stopped_emails.remove(&follower.email);
    detail
        .record
        .followers
        .insert(follower.id.clone(), follower.email.clone());
    detail.followers.push(follower.clone());
    reader.is_following = true;
    reader.follower = Some(follower);
    Ok(())
}

/// Writes the message on the record as a private note with its files, which tells the record's
/// owners. Best-effort: the message is kept.
async fn note_message_on_record(
    state: &PlatformDomainState,
    form: &FormRecord,
    detail: &FormFollowUpDetail,
    author: &MessageAuthor,
    message: &str,
    files: &[StoredFormFile],
) {
    let (Some(pool), Some(project_uuid), Some(target_uuid), Some(spec)) = (
        state.store.pg_pool(),
        id_of(&form.project_id),
        id_of(&detail.record.record_id),
        internal_note_spec(&detail.record.record_type),
    ) else {
        return;
    };
    let (table_name, fk_column, join_table, join_fk_column) = spec;
    let note_body =
        format_follow_up_visitor_note(&form.title, author.name.as_deref(), &author.email, message);
    let attachment_file_ids: Vec<Uuid> = files.iter().map(|file| file.id).collect();
    let input = TargetInternalNoteInput {
        table_name,
        fk_column,
        join_table,
        join_fk_column,
        project_uuid,
        target_uuid,
        note_body: &note_body,
        attachment_file_ids: &attachment_file_ids,
        props: InteractionProps::root(),
    };
    if let Err(error) =
        pg_create_target_internal_note(pool, state.hooked_service.as_deref(), input).await
    {
        tracing::error!(
            submission_id = %detail.submission_id,
            %error,
            "Could not write a follow-up message on its record. The message is kept."
        );
    }
}

fn format_follow_up_visitor_note(
    form_name: &str,
    author_name: Option<&str>,
    author_email: &str,
    message: &str,
) -> String {
    let clean_form = form_name.trim();
    let form_part = if clean_form.is_empty() {
        "a form".to_string()
    } else {
        format!("the form **{clean_form}**")
    };
    let name = author_name.map(str::trim).filter(|s| !s.is_empty());
    let email = author_email.trim();
    let sentence = match (name, email.is_empty()) {
        (Some(n), false) => format!("{n} (<{email}>) wrote on this request through {form_part}:"),
        (Some(n), true) => format!("{n} wrote on this request through {form_part}:"),
        (None, false) => format!("<{email}> wrote on this request through {form_part}:"),
        (None, true) => format!("Somebody following this request wrote through {form_part}:"),
    };
    let body = message.trim();
    if body.is_empty() {
        format!("{sentence}\n\nThey sent the attached files.")
    } else {
        format!("{sentence}\n\n{body}")
    }
}

/// Tells everybody following the request but the author about a message
/// (`FormFollowUpMessage.hbs`).
async fn email_message_to_others(
    state: &PlatformDomainState,
    form: &FormRecord,
    detail: &FormFollowUpDetail,
    author: &MessageAuthor,
    message: &str,
    files: &[StoredFormFile],
) {
    let request_title = get_request_title(form, detail.title.as_deref(), &detail.record.answers);
    let message_html = if message.is_empty() {
        String::new()
    } else {
        ou_markdown::render_email_markdown(message)
    };
    let file_names = files
        .iter()
        .map(|file| file.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    for person in detail.followers.iter().filter(|person| !author.is(person)) {
        let token = person.access_token.as_deref().unwrap_or("");
        let (request_url, is_sign_in_required) = resolve_form_follow_up_link(
            state,
            form,
            &detail.submission_id,
            &person.id,
            token,
            detail.status_page_id.as_deref(),
        )
        .await;
        if token.is_empty() && !is_sign_in_required {
            continue;
        }
        let mut vars = Map::new();
        vars.insert("formName".to_string(), json!(form.title.trim()));
        vars.insert("requestTitle".to_string(), json!(request_title));
        vars.insert("authorName".to_string(), json!(author.label()));
        vars.insert("message".to_string(), json!(message_html));
        vars.insert("fileNames".to_string(), json!(file_names));
        vars.insert("requestUrl".to_string(), json!(request_url));
        vars.insert(
            "isSignInRequired".to_string(),
            json!(if is_sign_in_required { "true" } else { "" }),
        );
        send_form_follow_up_email(
            state,
            &form.project_id,
            &person.email,
            format!("New message on your request: {request_title}"),
            "FormFollowUpMessage.hbs",
            vars,
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pg_store::PgPlatformStore;
    use crate::state::{
        FormFollowUpRecord, InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider,
        PlatformConfig,
    };
    use crate::testing::ensure_project;
    use std::collections::{BTreeMap, HashSet};

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

    /// A form whose visitors sign in and see every request, and the request a colleague sent.
    async fn seed_request(
        pool: &sqlx::PgPool,
        state: &PlatformDomainState,
    ) -> TestResult<(FormRecord, String)> {
        let [project, form, incident_state, severity, incident] =
            std::array::from_fn(|_| Uuid::new_v4());
        ensure_project(pool, project).await?;
        for (table, id) in [
            ("IncidentState", incident_state),
            ("IncidentSeverity", severity),
        ] {
            let sql = format!(
                r#"INSERT INTO "{table}" ("_id", "projectId", "name", "slug", "color", "order",
                       "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, 'First', 'first', '#ef4444', 1, 1, NOW(), NOW())"#
            );
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(id)
                .bind(project)
                .execute(pool)
                .await?;
        }
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug",
                   "currentIncidentStateId", "incidentSeverityId", "version",
                   "createdAt", "updatedAt")
               VALUES ($1, $2, 'Down', 'down', $3, $4, 1, NOW(), NOW())"#,
        )
        .bind(incident)
        .bind(project)
        .bind(incident_state)
        .bind(severity)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Form" ("_id", "projectId", "name", "shareKey", "isEnabled",
                   "requireSignIn", "enableFollowUps", "allowSignedInVisitorsToSeeAllRequests",
                   "targetType", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Support', $3, true, true, true, true, 'Incident', 1, NOW(), NOW())"#,
        )
        .bind(form)
        .bind(project)
        .bind(Uuid::new_v4())
        .execute(pool)
        .await?;
        state
            .store
            .upsert_follow_up(FormFollowUpRecord {
                record_id: incident.to_string(),
                record_type: "Incident".to_string(),
                form_id: form.to_string(),
                project_id: project.to_string(),
                submitter_email: "ann@acme.test".to_string(),
                answers: json!([]),
                replies: Vec::new(),
                followers: BTreeMap::from([(
                    Uuid::new_v4().to_string(),
                    "ann@acme.test".to_string(),
                )]),
                stopped_emails: HashSet::from(["bob@acme.test".to_string()]),
            })
            .await?;
        let form = state
            .store
            .get_form(&form.to_string())
            .await?
            .ok_or("no form")?;
        let submission: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "FormSubmission""#)
            .fetch_one(pool)
            .await?;
        Ok((form, submission.to_string()))
    }

    /// Whoever signs in and writes about a colleague's request follows it from then on, also when
    /// they had stopped before, with a link of their own; with twenty people following already
    /// their message is kept all the same.
    #[tokio::test]
    async fn a_signed_in_visitor_who_writes_follows_the_request_if_there_is_room() -> TestResult {
        let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let config = PlatformConfig::default();
        let store = PgPlatformStore::new(pool.clone(), &config);
        let state = PlatformDomainState::with_components(
            config,
            Arc::new(store),
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        );
        let (form, submission) = seed_request(&pool, &state).await?;
        let reply = async |email: &str, text: &str| {
            let page = FormPage::StatusPage {
                id: "00000000-0000-4000-8000-000000000000",
                reader: Some(email),
            };
            let payload = json!({
                "access": { "submissionId": submission },
                "answers": { "message": text },
            });
            handle_public_follow_up_reply(&state, &form, &HeaderMap::new(), &payload, page)
                .await
                .map(|Json(view)| view)
        };
        let people = |view: &Value| -> Vec<String> {
            view["people"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|person| person["email"].as_str().map(str::to_string))
                .collect()
        };

        let view = reply("bob@acme.test", "First").await?;
        assert_eq!(view["isFollowing"], true);
        assert_eq!(people(&view), ["ann@acme.test", "bob@acme.test"]);
        assert_eq!(view["you"]["email"], "bob@acme.test");
        let view = reply("bob@acme.test", "Second").await?;
        assert_eq!(people(&view), ["ann@acme.test", "bob@acme.test"]);
        assert_eq!(view["messages"][1]["isYou"], true);
        let detail = state
            .store
            .find_form_follow_up_by_id(&form.id, &submission)
            .await?
            .ok_or("no request")?;
        let bob = detail.followers.get(1).ok_or("Bob does not follow")?;
        assert!(bob
            .access_token
            .as_deref()
            .is_some_and(|token| token.len() == 64));
        assert!(detail.record.stopped_emails.is_empty());
        for message in &detail.record.replies {
            assert_eq!(message["formSubmissionFollowerId"], json!(bob.id));
        }

        for index in 2..FORM_FOLLOW_UP_MAX_PEOPLE {
            let follower = FormFollowerRecord {
                id: Uuid::new_v4().to_string(),
                email: format!("person{index}@acme.test"),
                name: Some("Somebody".to_string()),
                is_submitter: false,
                access_token: Some("0".repeat(64)),
                created_at: state.config.now(),
            };
            state
                .store
                .add_follow_up_follower(&detail, &follower)
                .await?;
        }
        let view = reply("carol@acme.test", "Third").await?;
        assert_eq!(view["isFollowing"], false);
        assert_eq!(people(&view).len(), FORM_FOLLOW_UP_MAX_PEOPLE);
        assert_eq!(view["messages"][2]["authorName"], "carol@acme.test");
        assert_eq!(view["messages"][2]["isYou"], true);
        Ok(())
    }
}
