//! `POST /on-call-readiness/send-setup-reminder` (`OnCallSetupReminderService`): emails each
//! person named what is missing from their notification setup, at most once a day, and answers
//! what became of it for each. Nobody with nothing missing gets one, nor anybody who has not
//! joined the project.

use super::*;
use crate::readiness::{ReadinessFacts, Standing};
use crate::state::SETUP_REMINDER_NOT_SENT_MESSAGE;
use ou_config::js::is_valid_email;

/// How long somebody who was reminded is left alone (`REMINDER_WINDOW_IN_SECONDS`).
const WINDOW_SECONDS: i64 = 24 * 60 * 60;
/// Where the shared cache keeps who was reminded (`REMINDER_THROTTLE_NAMESPACE`).
const THROTTLE_NAMESPACE: &str = "oncall-setup-reminder";
/// How many people one request may name (`SETUP_REMINDER_MAX_RECIPIENTS`).
const MAX_RECIPIENTS: usize = 250;

/// What became of one person's reminder (`SetupReminderOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
enum Outcome {
    Sent,
    SkippedThrottled,
    SkippedNotAMember,
    SkippedNothingMissing,
    Failed,
}

/// One person's line in the answer (`SetupReminderUserResult`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PersonReminded {
    user_id: String,
    outcome: Outcome,
    message: &'static str,
}

pub(super) async fn readiness_send_setup_reminder(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    assert_credentials_present(&props)?;
    state.assert_product_enabled(None, "OnCall").await?;
    let (project_id, _caller_id) = assert_authenticated_project_member(&props)?;
    assert_credential_can_write(&props)?;
    if !holds_any_permission(&props, &project_id, ACT_ON_MEMBER_PERMS) {
        return Err(DomainError::NotAuthorized(NOT_AUTHORIZED.to_string()));
    }
    let user_ids = people_named(&body.map_or(Value::Null, |Json(body)| body))?;

    let now = state.clock.now();
    let store = state.oncall_store.as_ref();
    let people = readiness::of_people(store, &project_id, &user_ids, now).await?;
    let mut results = Vec::with_capacity(user_ids.len());
    for user_id in user_ids {
        let person = people
            .iter()
            .find(|(facts, _)| facts.profile.user_id.eq_ignore_ascii_case(&user_id));
        let (outcome, message) = remind(&state, &project_id, person, now).await;
        results.push(PersonReminded {
            user_id,
            outcome,
            message,
        });
    }
    let count = |outcome: Outcome| {
        let results = results.iter();
        results.filter(|result| result.outcome == outcome).count()
    };
    let (sent, failed) = (count(Outcome::Sent), count(Outcome::Failed));
    Ok(json_no_cache(&json!({
        "projectId": project_id,
        "requestedCount": results.len(),
        "sentCount": sent,
        "skippedCount": results.len() - sent - failed,
        "failedCount": failed,
        "results": results,
    })))
}

/// The `userIds` of a request, each once, in their order.
fn people_named(body: &Value) -> Result<Vec<String>, DomainError> {
    let Some(named) = body.get("userIds").and_then(Value::as_array) else {
        return Err(DomainError::BadData(
            "userIds is required and must be an array of user ids.".to_string(),
        ));
    };
    let mut seen = HashSet::new();
    let mut user_ids: Vec<String> = Vec::new();
    for named in named {
        let user_id = named.as_str().ok_or_else(|| {
            DomainError::BadData("Every entry in userIds must be a user id string.".to_string())
        })?;
        let user_id = parse_uuid(user_id, "Invalid user ID.")?;
        if seen.insert(user_id.clone()) {
            user_ids.push(user_id);
        }
    }
    if user_ids.is_empty() {
        return Err(DomainError::BadData(
            "Select at least one responder to send a setup reminder to.".to_string(),
        ));
    }
    if user_ids.len() > MAX_RECIPIENTS {
        return Err(DomainError::BadData(format!(
            "A setup reminder can be sent to at most {MAX_RECIPIENTS} responders at a time. Received {}. Send the rest in a second batch.",
            user_ids.len()
        )));
    }
    Ok(user_ids)
}

/// Reminds one person, unless there is a reason not to: what became of it, and a sentence for
/// the administrator who asked.
async fn remind(
    state: &IncidentsDomainState,
    project_id: &str,
    person: Option<&(ReadinessFacts, PersonReadiness)>,
    now: DateTime<Utc>,
) -> (Outcome, &'static str) {
    let Some((facts, person)) = person.filter(|(facts, _)| facts.standing != Standing::NotAMember)
    else {
        return (
            Outcome::SkippedNotAMember,
            "Not a member of this project - no reminder was sent. Refresh the page; this list may be out of date.",
        );
    };
    if facts.standing == Standing::Invited {
        return (
            Outcome::SkippedNotAMember,
            "Has not joined this project yet - no reminder was sent. Their invitation asks them to join, and they are paged once they do.",
        );
    }
    if !person.has_setup_to_finish() {
        return (
            Outcome::SkippedNothingMissing,
            "Already ready - nothing is missing, so there was nothing to remind them about.",
        );
    }
    let user_id = person.user_id.as_str();
    if !is_valid_email(&person.user_email) {
        tracing::error!(
            project_id,
            user_id,
            "a setup reminder has no address to go to"
        );
        return (
            Outcome::Failed,
            "This responder has no usable account email address, so there is nowhere to send a reminder.",
        );
    }
    let last_sent = facts.profile.last_setup_reminder_sent_at;
    let Some(token) = claim_window(state, project_id, user_id, now, last_sent).await else {
        return (
            Outcome::SkippedThrottled,
            "Already reminded in the last 24 hours - skipped so repeated clicks cannot turn into a mail storm.",
        );
    };
    let dispatcher = &state.notification_dispatcher;
    match dispatcher.dispatch_setup_reminder(project_id, person).await {
        Ok(()) => (
            Outcome::Sent,
            "Reminder sent to their account email address.",
        ),
        Err(error) => {
            tracing::error!(project_id, user_id, %error, "a setup reminder could not be sent");
            release_window(state, project_id, user_id, &token).await;
            (Outcome::Failed, SETUP_REMINDER_NOT_SENT_MESSAGE)
        }
    }
}

fn throttle_key(project_id: &str, user_id: &str) -> String {
    format!(
        "{THROTTLE_NAMESPACE}-{}:{}",
        project_id.to_lowercase(),
        user_id.to_lowercase()
    )
}

/// Takes the day's one reminder of a person, in the shared cache and in this process, which is
/// all there is while the cache cannot be reached. Answers a token to give it back with, or
/// `None` when they were reminded within the day.
async fn claim_window(
    state: &IncidentsDomainState,
    project_id: &str,
    user_id: &str,
    now: DateTime<Utc>,
    last_sent: Option<DateTime<Utc>>,
) -> Option<String> {
    let key = throttle_key(project_id, user_id);
    if last_sent.is_some_and(|last| (now - last).num_seconds() < WINDOW_SECONDS) {
        return None;
    }
    let token = Uuid::new_v4().to_string();
    {
        let mut local = state.setup_reminder_throttle.write();
        if let Some((claimed_at, _)) = local.get(&key) {
            if (now - *claimed_at).num_seconds() < WINDOW_SECONDS {
                return None;
            }
        }
        local.insert(key.clone(), (now, token.clone()));
    }
    if let Some(atomic) = state.atomic_cache_backend() {
        let ttl = StdDuration::from_secs(WINDOW_SECONDS as u64);
        match atomic.set_if_absent(&key, token.clone(), ttl).await {
            Ok(true) => {}
            Ok(false) => {
                return None;
            }
            Err(err) => {
                tracing::warn!(error = %err, key = %key, "setup reminder Valkey claim failed; using local throttle");
            }
        }
    }
    Some(token)
}

/// Gives the day's reminder back after one that could not be sent
/// (`OnCallSetupReminderService.releaseReminderWindow`): the person got none.
async fn release_window(
    state: &IncidentsDomainState,
    project_id: &str,
    user_id: &str,
    token: &str,
) {
    let key = throttle_key(project_id, user_id);
    {
        let mut local = state.setup_reminder_throttle.write();
        if local.get(&key).is_some_and(|(_, t)| t == token) {
            local.remove(&key);
        }
    }
    if let Some(atomic) = state.atomic_cache_backend() {
        if let Err(err) = atomic.delete_if_value(&key, token).await {
            tracing::warn!(error = %err, key = %key, "could not release setup reminder Valkey claim");
        }
    }
}
