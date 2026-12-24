//! `DataSecurityIssueService`'s hooks (Node's `DataSecurityIssueService.ts` at `9d77202ce4e`).
//!
//! Issues are opened, updated and resolved by OneUptime as checks run. What a person does to
//! one is decide what happens next: accept the risk - a reason and an expiry date, at most a
//! year away; mark it resolved - the store is checked again at once, and the issue opens again
//! if its check still fails; say it is not an issue; open it again; or assign it, to a person or
//! a team. Every change is written to the issue's timeline, and an issue no longer open ends its
//! alert, and what OneUptime AI proposed for it.

use super::common::{
    date_of, date_text, id_of, is_another, now, select, text_of, SecurityDataHookDeps,
};
use super::data_security_jobs::queue_data_security_evaluations;
use crate::data_security::feed::{
    friendly_time, write_issue_line, IssueLine, BLUE_500, GRAY_500, GREEN_500, YELLOW_500,
};
use crate::data_security::issue_alerts::{settle_proposals, EndsItsAlert};
use crate::data_security::opened_issues::OpenedByPerson;
use crate::data_security::reconciler::status;
use crate::data_security::resolution::{resolved, ResolutionDetails};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_database_agent::js::js_trim;
use ou_db_pg::{
    relation_id, CarryForward, DbError, HookContext, ModelHooks, OnUpdate, PgRow, UpdateBy,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// The longest a risk can be accepted for before someone looks again
/// (`MAX_ACCEPTANCE_IN_DAYS`).
pub const MAX_ACCEPTANCE_IN_DAYS: i64 = 366;

/// Who works on an issue: a person or a team, never both.
const ASSIGNEES: [(&[&str], &str); 2] = [
    (&["assignedToUserId", "assignedToUser"], "Assigned To User"),
    (&["assignedToTeamId", "assignedToTeam"], "Assigned To Team"),
];

fn refuse<T>(message: &str) -> Result<T, DbError> {
    Err(DbError::BadData(message.to_string()))
}

/// Why an issue a person changed is no longer open, for its alert's resolution
/// (`CLOSED_BY_PERSON_WHY`).
fn closed_by_person_why(to: &str) -> Option<&'static str> {
    match to {
        status::RESOLVED => Some("it was marked resolved"),
        status::ACCEPTED => Some("its risk was accepted"),
        status::NOT_AN_ISSUE => Some("it was marked not an issue"),
        _ => None,
    }
}

fn status_color(to: &str) -> &'static str {
    match to {
        status::RESOLVED => GREEN_500,
        status::ACCEPTED => YELLOW_500,
        status::NOT_AN_ISSUE => GRAY_500,
        _ => BLUE_500,
    }
}

/// `readAcceptedUntil`.
fn read_accepted_until(
    value: Option<&Value>,
    now: DateTime<Utc>,
) -> Result<DateTime<Utc>, DbError> {
    let Some(until) = value.and_then(date_of) else {
        return refuse("Choose the date the accepted risk expires on.");
    };
    if until <= now {
        return refuse("An accepted risk expires in the future.");
    }
    if until > now + Duration::days(MAX_ACCEPTANCE_IN_DAYS) {
        return refuse(
            "A risk can be accepted for at most a year; accept it again when it expires.",
        );
    }
    Ok(until)
}

fn trimmed(data: &PgRow, column: &str) -> Option<String> {
    text_of(data, column)
        .map(js_trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// What a person's write says of an issue's status, checked and made whole: the reason and the
/// expiry with an accepted risk, the reason with what is not an issue, and neither otherwise.
fn read_status_change(data: &mut PgRow, now: DateTime<Utc>) -> Result<(), DbError> {
    let Some(written) = data.get("status") else {
        if data.contains_key("acceptedReason") || data.contains_key("acceptedUntil") {
            return refuse("Accept the risk by setting the issue's status to Accepted, with a reason and an expiry date.");
        }
        if data.contains_key("notAnIssueReason") {
            return refuse("Say an issue is not an issue by setting its status to Not an issue, with the reason.");
        }
        return Ok(());
    };
    let to = match written.as_str() {
        Some(to) if status::ALL.contains(&to) => to.to_string(),
        _ => return refuse("An issue is Open, Accepted, Resolved or Not an issue."),
    };
    let (mut reason, mut until) = (Value::Null, Value::Null);
    if to == status::ACCEPTED {
        let Some(why) = trimmed(data, "acceptedReason") else {
            return refuse("Say why the risk is accepted.");
        };
        reason = json!(why);
        until = json!(date_text(read_accepted_until(
            data.get("acceptedUntil"),
            now
        )?));
    }
    let not_an_issue = trimmed(data, "notAnIssueReason").filter(|_| to == status::NOT_AN_ISSUE);
    data.insert("acceptedReason".to_string(), reason);
    data.insert("acceptedUntil".to_string(), until);
    data.insert("notAnIssueReason".to_string(), json!(not_an_issue));
    Ok(())
}

/// What the timeline says of a person's change of an issue's status.
fn status_line(to: &str, from: &str, data: &PgRow) -> MarkdownText {
    match to {
        status::ACCEPTED => {
            let until = data
                .get("acceptedUntil")
                .and_then(date_of)
                .map(friendly_time)
                .unwrap_or_default();
            FeedMarkdown::template(
                &["The risk was accepted until **", "**: ", ""],
                &[
                    MarkdownArg::Text(&until),
                    MarkdownArg::Text(text_of(data, "acceptedReason").unwrap_or_default()),
                ],
            )
        }
        status::RESOLVED => FeedMarkdown::template(
            &["Marked resolved. The store is being checked again; the issue opens again if its check still fails."],
            &[],
        ),
        _ => match trimmed(data, "notAnIssueReason").filter(|_| to == status::NOT_AN_ISSUE) {
            Some(why) => FeedMarkdown::template(
                &["Marked not an issue: ", ""],
                &[MarkdownArg::Text(&why)],
            ),
            None => FeedMarkdown::template(
                &["Status changed from **", "** to **", "**."],
                &[MarkdownArg::Text(from), MarkdownArg::Text(to)],
            ),
        },
    }
}

/// An issue a person changes, as it was, and what the timeline says where the write gives it to
/// somebody else.
#[derive(Debug, Clone, PartialEq, Eq)]
struct IssueChange {
    id: Uuid,
    project_id: Uuid,
    from_status: Option<String>,
    assignment: Option<&'static str>,
}

impl IssueChange {
    fn of(row: &PgRow, written: &PgRow) -> Option<Self> {
        let uuid_of = |column| Uuid::parse_str(&id_of(row, column)?).ok();
        Some(Self {
            id: uuid_of("_id")?,
            project_id: uuid_of("projectId")?,
            from_status: text_of(row, "status").map(str::to_string),
            assignment: assignment_line(row, written),
        })
    }
}

/// What the timeline says of a write that changes who works on the issue `row`.
fn assignment_line(row: &PgRow, written: &PgRow) -> Option<&'static str> {
    let after = ["assignedToUserId", "assignedToTeamId"].map(|column| {
        let is_written = written.contains_key(column);
        (
            column,
            id_of(if is_written { written } else { row }, column),
        )
    });
    let is_changed = after
        .iter()
        .any(|(column, id)| is_another(id.as_deref(), row, column));
    let is_somebodys = after.iter().any(|(_, id)| id.is_some());
    is_changed.then_some(if is_somebodys {
        "The issue was assigned."
    } else {
        "The issue was unassigned."
    })
}

/// `DataSecurityIssueService`'s hooks.
#[derive(Debug, Clone)]
pub struct DataSecurityIssueHooks {
    deps: SecurityDataHookDeps,
}

impl DataSecurityIssueHooks {
    /// The hooks, resolving alerts and queueing evaluations in `deps`'s database.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl ModelHooks for DataSecurityIssueHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        relation_id::hold_to_one_owner(&mut update_by.data, ASSIGNEES)?;
        if update_by.props.is_root {
            return Ok(OnUpdate::new(update_by));
        }
        read_status_change(&mut update_by.data, now())?;
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &select(&[
                    "_id",
                    "projectId",
                    "status",
                    "assignedToUserId",
                    "assignedToTeamId",
                ]),
            )
            .await?;
        let changes: Vec<IssueChange> = rows
            .iter()
            .filter_map(|row| IssueChange::of(row, &update_by.data))
            .collect();
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(changes),
        ))
    }

    /// What OneUptime records of a person's change itself - who accepted the risk, how the issue
    /// resolved, when it was marked resolved and asked to be checked again - once every check
    /// of the caller's own columns has passed: these columns are OneUptime's.
    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by.props.is_root {
            return Ok(());
        }
        let Some(to) = text_of(&update_by.data, "status").map(str::to_string) else {
            return Ok(());
        };
        let user_id = update_by.props.user_id.clone();
        let data = &mut update_by.data;
        // Who accepted a risk that is no longer accepted is nobody's to keep.
        relation_id::stamp(
            data,
            &["acceptedByUserId", "acceptedByUser"],
            user_id.as_deref().filter(|_| to == status::ACCEPTED),
        );
        let (mut how, mut details) = (Value::Null, Value::Null);
        if to == status::RESOLVED {
            let at = now();
            data.insert("resolvedAt".to_string(), json!(date_text(at)));
            data.insert("recheckRequestedAt".to_string(), json!(date_text(at)));
            how = json!(resolved::RESOLVED_BY_PERSON);
            details = ResolutionDetails::at(at)
                .by_person(user_id.as_deref())
                .to_json();
        }
        data.insert("resolution".to_string(), how);
        data.insert("resolutionDetails".to_string(), details);
        // What a change waited on is no longer waited on.
        data.insert("pendingResolution".to_string(), Value::Null);
        // An issue no longer open ends its alert: nobody is paged for it.
        if let Some(why) = closed_by_person_why(&to) {
            update_by.writes.push(Arc::new(EndsItsAlert { why }));
        } else {
            update_by.writes.push(Arc::new(OpenedByPerson));
        }
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let changes: Vec<IssueChange> = on_update.carry_forward.take().unwrap_or_default();
        let data = &on_update.update_by.data;
        let user_id = on_update.update_by.props.user_id.as_deref();
        let to = text_of(data, "status").filter(|to| !to.is_empty());
        let mut moved: Vec<Uuid> = Vec::new();
        for change in &changes {
            let from = change.from_status.as_deref();
            if let Some(to) = to.filter(|to| from != Some(*to)) {
                moved.push(change.id);
                let event_type = match to {
                    status::ACCEPTED => "Accepted",
                    status::RESOLVED => "RecheckRequested",
                    _ => "StatusChanged",
                };
                let from = from.filter(|from| !from.is_empty()).unwrap_or(status::OPEN);
                let line = status_line(to, from, data);
                write_issue_line(
                    ctx.service,
                    change.project_id,
                    change.id,
                    IssueLine {
                        event_type,
                        color: status_color(to),
                        markdown: line.as_str(),
                    },
                    user_id,
                )
                .await;
            }
            if let Some(markdown) = change.assignment {
                write_issue_line(
                    ctx.service,
                    change.project_id,
                    change.id,
                    IssueLine {
                        event_type: "AssigneeChanged",
                        color: BLUE_500,
                        markdown,
                    },
                    user_id,
                )
                .await;
            }
        }
        let (Some(to), Some(pool)) = (to, self.deps.postgres.as_ref()) else {
            return Ok(());
        };
        // One no longer open does not need what OneUptime AI proposed for it: a person's word is
        // no check passing, so nothing is proven by it.
        if to != status::OPEN {
            settle_proposals(pool, &moved, false, now()).await;
        }
        // A resolve or a re-open asks for the store to be checked again.
        if matches!(to, status::RESOLVED | status::OPEN) {
            let projects: Vec<String> = changes
                .iter()
                .map(|change| change.project_id.to_string())
                .collect();
            queue_data_security_evaluations(Some(pool), projects.iter().map(String::as_str)).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(data: Value) -> Result<Value, String> {
        let mut data = data.as_object().cloned().unwrap_or_default();
        let now = DateTime::from_timestamp(1_767_225_600, 0).unwrap_or_default();
        match read_status_change(&mut data, now) {
            Ok(()) => Ok(Value::Object(data)),
            Err(DbError::BadData(message)) => Err(message),
            Err(other) => Err(other.to_string()),
        }
    }

    #[test]
    fn a_risk_is_accepted_with_a_reason_and_for_a_year_at_most() {
        assert_eq!(
            read(json!({
                "status": "Accepted",
                "acceptedReason": " Public docs ",
                "acceptedUntil": "2026-06-01",
                "notAnIssueReason": "x",
            })),
            Ok(json!({
                "status": "Accepted",
                "acceptedReason": "Public docs",
                "acceptedUntil": "2026-06-01T00:00:00.000Z",
                "notAnIssueReason": null,
            }))
        );
        for (until, refusal) in [
            (json!(null), "Choose the date the accepted risk expires on."),
            (
                json!("soon"),
                "Choose the date the accepted risk expires on.",
            ),
            (
                json!("2025-12-01"),
                "An accepted risk expires in the future.",
            ),
            (
                json!("2027-01-03"),
                "A risk can be accepted for at most a year; accept it again when it expires.",
            ),
        ] {
            assert_eq!(
                read(
                    json!({ "status": "Accepted", "acceptedReason": "x", "acceptedUntil": until })
                ),
                Err(refusal.to_string())
            );
        }
        assert_eq!(
            read(json!({ "status": "Accepted", "acceptedReason": " " })),
            Err("Say why the risk is accepted.".to_string())
        );
    }

    #[test]
    fn a_reason_goes_with_its_status_alone() {
        assert_eq!(
            read(json!({ "status": "Not an issue", "notAnIssueReason": " Test data " })),
            Ok(json!({
                "status": "Not an issue",
                "acceptedReason": null,
                "acceptedUntil": null,
                "notAnIssueReason": "Test data",
            }))
        );
        assert_eq!(
            read(json!({ "status": "accepted" })),
            Err("An issue is Open, Accepted, Resolved or Not an issue.".to_string())
        );
        assert!(read(json!({ "acceptedUntil": "2026-06-01" }))
            .is_err_and(|message| message.starts_with("Accept the risk by setting")));
        assert!(read(json!({ "notAnIssueReason": "x" }))
            .is_err_and(|message| message.starts_with("Say an issue is not an issue")));
        assert_eq!(
            read(json!({ "assignedToUserId": "u" })),
            Ok(json!({ "assignedToUserId": "u" }))
        );
    }

    #[test]
    fn the_timeline_says_what_became_of_it() {
        let data = json!({
            "acceptedReason": "Public docs",
            "acceptedUntil": "2026-06-01T09:05:00.000Z",
            "notAnIssueReason": null,
        });
        let data = data.as_object().cloned().unwrap_or_default();
        let line = |to: &str| status_line(to, "Open", &data).as_str().to_string();
        assert_eq!(
            line(status::ACCEPTED),
            "The risk was accepted until **Jun 1, 2026, 9:05 AM UTC**: Public docs"
        );
        assert_eq!(
            line(status::NOT_AN_ISSUE),
            "Status changed from **Open** to **Not an issue**."
        );
    }
}
