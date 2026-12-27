//! Adding somebody to the people who follow a request, from the form's own page and from the page
//! of the record it created (`FormFollowUp.addPersonTo`): both read who it is, refuse and tell
//! them alike.

use super::*;
use crate::public_form::{
    clean_single_line_answer, is_whole_email_address, FORM_SUBMITTER_NAME_MAX_LENGTH,
};
use crate::state::{FormFollowUpDetail, FormFollowerRecord, FormRecord};
use crate::{PlatformError, RequestHeaders};
use ou_config::js::utf16_len;
use ou_domain_core::message_limits::{MessageKind, MessagePermit};
use ou_security::sanitize_key_segment;
use serde_json::{json, Map, Value};

/// Somebody to add to a request.
pub(super) struct PersonToAdd {
    email: String,
    name: Option<String>,
}

impl PersonToAdd {
    /// Reads who `body` asks to add (`FormFollowUp.readPerson`): one address, and a name on one
    /// line if there is one.
    ///
    /// The form's page knows the sentences of this file and shows them in the reader's language
    /// (`FormFollowUpMessage.ts`), so each is Node's to the letter.
    pub(super) fn read(body: &Value) -> Result<Self, PlatformError> {
        let email = parse_follow_up_email(body.get("email").and_then(Value::as_str))
            .filter(|email| is_whole_email_address(email))
            .ok_or_else(|| {
                PlatformError::BadData(
                    "Enter one email address, such as jane@example.com.".to_string(),
                )
            })?;
        let name_too_long = || {
            PlatformError::BadData(format!(
                "A name cannot be more than {FORM_SUBMITTER_NAME_MAX_LENGTH} characters."
            ))
        };
        let name = match body.get("name") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(name)) => clean_single_line_answer(name),
            Some(_) => return Err(name_too_long()),
        };
        if utf16_len(&name) > FORM_SUBMITTER_NAME_MAX_LENGTH {
            return Err(name_too_long());
        }
        Ok(Self {
            email,
            name: Some(name).filter(|name| !name.is_empty()),
        })
    }

    /// Refuses somebody who follows the request already, and one more than may follow it.
    pub(super) fn check_room(&self, detail: &FormFollowUpDetail) -> Result<(), PlatformError> {
        let people = &detail.followers;
        if people
            .iter()
            .any(|person| person.email.eq_ignore_ascii_case(&self.email))
        {
            return Err(PlatformError::BadData(
                "That person is already following this request.".to_string(),
            ));
        }
        if people.len() >= FORM_FOLLOW_UP_MAX_PEOPLE {
            return Err(PlatformError::BadData(format!(
                "A request can have at most {FORM_FOLLOW_UP_MAX_PEOPLE} people following it."
            )));
        }
        Ok(())
    }

    /// Counts the email they are about to be sent, against what the caller of `headers` may send
    /// and what their address may be sent.
    pub(super) async fn count_email(
        &self,
        state: &PlatformDomainState,
        headers: &RequestHeaders,
    ) -> Result<MessagePermit, PlatformError> {
        let client = headers
            .client_ip()
            .map(|ip| sanitize_key_segment(ip, false))
            .filter(|client| !client.is_empty())
            .unwrap_or_else(|| "unknown".to_string());
        state
            .message_limits
            .assert_may_send(&client, MessageKind::FormFollowUpInvite, &self.email)
            .await
            .map_err(platform_error_from_message_limit)
    }

    /// Stores them as somebody who follows the request, with a link of their own.
    pub(super) async fn add_to(
        self,
        state: &PlatformDomainState,
        detail: &FormFollowUpDetail,
    ) -> Result<FormFollowerRecord, PlatformError> {
        let person = new_follower(state, self.email, self.name);
        state.store.add_follow_up_follower(detail, &person).await?;
        Ok(person)
    }
}

/// Emails somebody who was added to a request their own link to it, and who added them
/// (`FormFollowUpPersonAdded.hbs`).
pub(super) async fn tell_added_person(
    state: &PlatformDomainState,
    form: &FormRecord,
    detail: &FormFollowUpDetail,
    person: &FormFollowerRecord,
    added_by: &str,
) {
    let request_title = get_request_title(form, detail.title.as_deref(), &detail.record.answers);
    let (request_url, is_sign_in_required) = resolve_form_follow_up_link(
        state,
        form,
        &detail.submission_id,
        &person.id,
        person.access_token.as_deref().unwrap_or_default(),
        detail.status_page_id.as_deref(),
    )
    .await;
    let mut vars = Map::new();
    vars.insert("formName".to_string(), json!(form.title.trim()));
    vars.insert("requestTitle".to_string(), json!(request_title));
    vars.insert("addedBy".to_string(), json!(added_by));
    vars.insert("requestUrl".to_string(), json!(request_url));
    vars.insert(
        "isSignInRequired".to_string(),
        json!(if is_sign_in_required { "true" } else { "" }),
    );
    send_form_follow_up_email(
        state,
        &form.project_id,
        &person.email,
        format!("You were added to a request: {request_title}"),
        "FormFollowUpPersonAdded.hbs",
        vars,
    )
    .await;
}
