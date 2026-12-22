//! Nothing is sent for a blocked project, as Node's `BlockedProjectNotifications`
//! (`Common/Server/Utils/Notification/BlockedProjectNotifications.ts`) refuses it.
//!
//! A master admin blocks a project to take it offline, and a blocked project sends
//! nothing until it is unblocked. A sender asked to send for one answers what it
//! answers for a message the project does not send, and an on-call page's timeline
//! entry says why rather than Sending. Whether a project is blocked is kept per server
//! for [`BLOCKED_PROJECT_CACHE_TTL`]; a lookup that fails sends the message as usual.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::notification_records::NotificationRecords;

/// What a blocked project's refusals say (`ExceptionMessages.ProjectBlocked`).
pub const PROJECT_BLOCKED_MESSAGE: &str =
    "This project has been blocked. Please contact your administrator.";

/// How long a server trusts its answer to whether a project is blocked
/// (`BLOCKED_PROJECT_CACHE_TTL_MS`).
pub const BLOCKED_PROJECT_CACHE_TTL: Duration = Duration::from_secs(60);

/// How many projects' answers a server keeps (`new InMemoryTTLCache(10_000)`).
pub const BLOCKED_PROJECT_CACHE_MAX_ENTRIES: usize = 10_000;

/// Why nothing was sent on `channel` for a blocked project (`getNotSentReason`).
pub fn not_sent_reason(channel: &str) -> String {
    format!("{channel} not sent: {PROJECT_BLOCKED_MESSAGE}")
}

/// Whether each project is blocked, as one server keeps it (`blockedProjectCache`, an
/// `InMemoryTTLCache`): by the project's id lowercased, each answer for
/// [`BLOCKED_PROJECT_CACHE_TTL`], at most [`BLOCKED_PROJECT_CACHE_MAX_ENTRIES`] of them.
#[derive(Debug, Default)]
pub struct BlockedProjectCache {
    answers: Mutex<HashMap<String, (bool, Instant)>>,
}

impl BlockedProjectCache {
    /// The answer kept for `project_id` at `now`, while it has not run out.
    pub fn get(&self, project_id: &str, now: Instant) -> Option<bool> {
        let key = project_id.to_lowercase();
        let mut answers = self.answers.lock();
        let (is_blocked, expires_at) = *answers.get(&key)?;
        if now > expires_at {
            answers.remove(&key);
            return None;
        }
        Some(is_blocked)
    }

    /// Keeps `is_blocked` for `project_id` from `now`. A full cache first drops what has
    /// run out, then, still full, the answer that runs out first: the oldest kept.
    pub fn set(&self, project_id: &str, is_blocked: bool, now: Instant) {
        let key = project_id.to_lowercase();
        let mut answers = self.answers.lock();
        if answers.len() >= BLOCKED_PROJECT_CACHE_MAX_ENTRIES && !answers.contains_key(&key) {
            answers.retain(|_, (_, expires_at)| now <= *expires_at);
            if answers.len() >= BLOCKED_PROJECT_CACHE_MAX_ENTRIES {
                let oldest = answers
                    .iter()
                    .min_by_key(|(_, (_, expires_at))| *expires_at)
                    .map(|(oldest, _)| oldest.clone());
                if let Some(oldest) = oldest {
                    answers.remove(&oldest);
                }
            }
        }
        answers.insert(key, (is_blocked, now + BLOCKED_PROJECT_CACHE_TTL));
    }
}

/// Why nothing may be sent on `channel` for the project (`getRefusal`): blocked by a
/// master admin, which an on-call page's timeline entry is told; `None` when it may
/// send, when no project is named, or when whether it is blocked cannot be told.
pub async fn refusal(
    cache: &BlockedProjectCache,
    records: &dyn NotificationRecords,
    channel: &str,
    project_id: Option<&str>,
    user_on_call_log_timeline_id: Option<&str>,
) -> Option<String> {
    let project_id = project_id?;
    if !is_blocked(cache, records, project_id).await {
        return None;
    }
    let reason = not_sent_reason(channel);
    tracing::debug!(project_id, "{reason}");
    // `UserOnCallLogTimelineService.markNotSent`: never fails the refusal.
    if let Some(timeline) = user_on_call_log_timeline_id {
        if let Err(error) = records.record_send_result(timeline, false, &reason).await {
            tracing::error!("On-call timeline {timeline}: could not record that a notification was not sent ({reason}): {error}");
        }
    }
    Some(reason)
}

/// Whether nothing may be sent for the project (`isBlocked`): kept per server, and
/// false when it cannot be told.
async fn is_blocked(
    cache: &BlockedProjectCache,
    records: &dyn NotificationRecords,
    project_id: &str,
) -> bool {
    if let Some(is_blocked) = cache.get(project_id, Instant::now()) {
        return is_blocked;
    }
    match records.is_project_blocked(project_id).await {
        Ok(is_blocked) => {
            cache.set(project_id, is_blocked, Instant::now());
            is_blocked
        }
        Err(error) => {
            tracing::error!("Could not tell whether project {project_id} is blocked; its notifications are sent as usual.");
            tracing::error!("{error}");
            false
        }
    }
}
