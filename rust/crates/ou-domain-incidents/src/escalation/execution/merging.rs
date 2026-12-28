//! One page for somebody two pages reach about one record (`OnCallPageMerge.findCovers`): a page
//! is left to the open page its person has from another run.

use super::*;
use ou_model_hooks::feed::member_name;
use ou_notifications::rules::{
    find_cover_page, is_on_call_page_mergeable, OnCallPageCover, OnCallRunDescriptor,
    PolicyRunStatus, UserNotificationEventType, UserOnCallPageRecord, UserOnCallPageStatus,
};
use std::collections::HashMap;

/// A run as a line names it, and whether it is still paging.
type NamedRun = (OnCallRunDescriptor, PolicyRunStatus);

impl EscalationEngine {
    /// The person's open page about the run's record from another run that stands for a page of
    /// theirs in `run`, and the line that says so. `pages` are theirs about the record. There is
    /// none when it cannot be read: being told twice is better than not being told.
    pub(super) async fn cover_of(
        &self,
        run: &ExecutionLogRecord,
        user_id: &str,
        pages: &[UserOnCallLogRecord],
    ) -> Option<OnCallPageCover> {
        match self.read_cover_of(run, user_id, pages).await {
            Ok(cover) => cover,
            Err(error) => {
                tracing::error!(execution_log_id = %run.id, %user_id, %error, "Could not read which open page stands for a person's page; they are paged");
                None
            }
        }
    }

    async fn read_cover_of(
        &self,
        run: &ExecutionLogRecord,
        user_id: &str,
        pages: &[UserOnCallLogRecord],
    ) -> Result<Option<OnCallPageCover>, DomainError> {
        let incoming = describe_run(run);
        if !is_on_call_page_mergeable(&incoming) {
            return Ok(None);
        }
        let mut runs: HashMap<String, Option<NamedRun>> = HashMap::new();
        let mut candidates = Vec::new();
        for page in pages {
            let Some(status) = open_status_of(page) else {
                continue;
            };
            let run_id = page.execution_log_id.to_lowercase();
            if run_id.eq_ignore_ascii_case(&run.id) {
                continue;
            }
            let of_run = match runs.get(&run_id) {
                Some(known) => known.clone(),
                None => {
                    let read = self.read_named_run(&run_id).await?;
                    runs.insert(run_id, read.clone());
                    read
                }
            };
            // The page of a run that is gone stands for nothing.
            let Some((of_run, run_status)) = of_run else {
                continue;
            };
            candidates.push(UserOnCallPageRecord {
                user_on_call_log_id: page.id.clone(),
                user_id: page.user_id.clone(),
                record_key: record_key(page.record_kind, &page.record_id),
                status,
                run_status,
                created_at: page.created_at,
                acknowledged_at: page.acknowledged_at,
                run: of_run,
                executed_claims: HashMap::new(),
            });
        }
        let about = record_key(run.record_kind, &run.record_id);
        Ok(find_cover_page(&incoming, user_id, &about, &candidates))
    }

    /// A run with what a line names it by: its policy, or the workflow or the person whose
    /// direct page it is.
    async fn read_named_run(&self, run_id: &str) -> Result<Option<NamedRun>, DomainError> {
        let store = &self.oncall_store;
        let Some(run) = store.get_execution_log(run_id).await? else {
            return Ok(None);
        };
        let mut named = describe_run(&run);
        if let Some(policy_id) = &named.policy_id {
            named.policy_name = store.get_policy(policy_id).await?.map(|policy| policy.name);
        } else if let Some(person) = run.triggered_by_user_id.filter(|_| named.is_person_page()) {
            let mut people = store.read_people(std::slice::from_ref(&person)).await?;
            // The line is told in the record's channels too.
            named.triggered_by_user_name = people
                .remove(&person.to_lowercase())
                .map(|person| member_name(person.name.as_deref(), person.email.as_deref()));
        }
        let status = if run.status.is_paging() {
            PolicyRunStatus::Executing
        } else {
            PolicyRunStatus::Completed
        };
        Ok(Some((named, status)))
    }
}

/// What tells the kinds of page apart, of a run; without the names that are read apart.
fn describe_run(run: &ExecutionLogRecord) -> OnCallRunDescriptor {
    let policy_id = Some(run.on_call_duty_policy_id.trim()).filter(|id| !id.is_empty());
    OnCallRunDescriptor {
        execution_log_id: run.id.clone(),
        policy_id: policy_id.map(str::to_string),
        policy_name: None,
        page_again_number: u32::try_from(run.page_again_number).unwrap_or_default(),
        triggered_by_user_id: run.triggered_by_user_id.clone(),
        triggered_by_user_name: None,
        triggered_by_workflow_id: run.triggered_by_workflow_id.clone(),
        triggered_by_workflow_name: run.triggered_by_workflow_name.clone(),
        is_observer_page: run.is_observer_page,
        event_type: event_type_of(run),
    }
}

/// What a run tells its people of.
fn event_type_of(run: &ExecutionLogRecord) -> UserNotificationEventType {
    if run.is_test_page {
        return UserNotificationEventType::Test;
    }
    match run.record_kind {
        TriggeredRecordKind::Incident => UserNotificationEventType::IncidentCreated,
        TriggeredRecordKind::Alert => UserNotificationEventType::AlertCreated,
        TriggeredRecordKind::IncidentEpisode => UserNotificationEventType::IncidentEpisodeCreated,
        TriggeredRecordKind::AlertEpisode => UserNotificationEventType::AlertEpisodeCreated,
        TriggeredRecordKind::TestPage => UserNotificationEventType::Test,
    }
}

/// The status of a page that may be open: none for one that is over, or merged itself.
fn open_status_of(page: &UserOnCallLogRecord) -> Option<UserOnCallPageStatus> {
    use UserNotificationExecutionStatus as Status;
    match page.status {
        _ if page.acknowledged_at.is_some() => None,
        Status::Scheduled => Some(UserOnCallPageStatus::Scheduled),
        Status::Started => Some(UserOnCallPageStatus::Started),
        Status::Executing => Some(UserOnCallPageStatus::Executing),
        Status::Completed => Some(UserOnCallPageStatus::Completed),
        Status::Error | Status::PassedOn | Status::AlreadyPaged => None,
    }
}

fn record_key(kind: TriggeredRecordKind, record_id: &str) -> String {
    format!("{} {}", kind.as_slug(), record_id.to_lowercase())
}
