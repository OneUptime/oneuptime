//! Who decides what waits in the list of approvals (#18831): whoever may decide it on its own page,
//! and nobody else. The list says so beside each, counts what waits for its reader by the same
//! rule, and a decision asks it again.

use std::collections::BTreeSet;

use axum::http::StatusCode;
use ou_db_pg::{PermissionScope, UserPermission};
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

use super::workflow_requests::{Person, NOT_FOUND, RUNS_ANOTHER};
use super::{inbox, seed_waiting_run, Inbox};
use crate::support::TestResult;

/// What the case's page tells somebody who may read a run and not change it.
const MAY_NOT_CHANGE_THE_RUN: &str =
    "You do not have permission to approve, reject or undo the steps of this playbook run.";
const MAY_NOT_CHANGE_RUNBOOK_RUNS: &str =
    "You do not have permission to change runbook executions in this project.";
const NOT_AN_APPROVER: &str = "You are not an approver of the approval step \"Comms Review\", which this public note is waiting for.";

impl Inbox {
    /// A security case about an incident with `label` on it, whose playbook waits before it blocks
    /// an address: the run. The labels of its incident say who reaches a case.
    async fn waiting_playbook_run(&self, label: Option<&str>) -> TestResult<Uuid> {
        let [status, priority, case, run] = [(); 4].map(|()| Uuid::new_v4());
        for (table, name, id) in [
            ("SecurityCaseStatus", "Open", status),
            ("SecurityCasePriority", "High", priority),
        ] {
            sqlx::query(AssertSqlSafe(format!(
                r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "color", "order")
                    VALUES ($1, 1, $2, $3, $4, '#dc2626', 1)"#
            )))
            .bind(id)
            .bind(self.project)
            .bind(name)
            .bind(format!("{}-{id}", name.to_lowercase()))
            .execute(&self.pool)
            .await?;
        }
        let incident = self.incident(false).await?;
        sqlx::query(
            r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title",
                   "securityCaseStatusId", "securityCasePriorityId", "incidentId")
               VALUES ($1, 1, $2, 'Suspicious login burst', $3, $4, $5)"#,
        )
        .bind(case)
        .bind(self.project)
        .bind(status)
        .bind(priority)
        .bind(incident)
        .execute(&self.pool)
        .await?;
        if let Some(label) = label {
            sqlx::query(
                r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId")
                   VALUES ($1, $2::uuid)"#,
            )
            .bind(incident)
            .bind(label)
            .execute(&self.pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "SecurityPlaybookRun" ("_id", "version", "projectId", "securityCaseId",
                   "playbookName", "trigger", "status", "currentStepIndex", "steps", "stepResults",
                   "startedAt")
               VALUES ($1, 1, $2, $3, 'Contain External IP', 'Manual', 'Waiting for Approval', 0,
                   $4, $5, NOW())"#,
        )
        .bind(run)
        .bind(self.project)
        .bind(case)
        .bind(json!([{
            "id": "contain", "action": "Block Address", "requiresApproval": true, "config": {}
        }]))
        .bind(json!([{
            "stepId": "contain", "action": "Block Address", "status": "Waiting for Approval",
            "targets": [{ "type": "ip", "value": "198.51.100.42", "state": "Proposed" }]
        }]))
        .execute(&self.pool)
        .await?;
        Ok(run)
    }

    /// An incident, a private one when asked.
    async fn incident(&self, is_private: bool) -> TestResult<Uuid> {
        let [state, severity, incident] = [(); 3].map(|()| Uuid::new_v4());
        for (table, name, id) in [
            ("IncidentState", "Investigating", state),
            ("IncidentSeverity", "Sev1", severity),
        ] {
            sqlx::query(AssertSqlSafe(format!(
                r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "color", "order")
                    VALUES ($1, 1, $2, $3, $4, '#dc2626', 1)"#
            )))
            .bind(id)
            .bind(self.project)
            .bind(name)
            .bind(format!("{}-{id}", name.to_lowercase()))
            .execute(&self.pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
                   "currentIncidentStateId", "incidentSeverityId", "isPrivate")
               VALUES ($1, 1, $2, 'Checkout is down', $3, $4, $5, $6)"#,
        )
        .bind(incident)
        .bind(self.project)
        .bind(format!("incident-{incident}"))
        .bind(state)
        .bind(severity)
        .bind(is_private)
        .execute(&self.pool)
        .await?;
        Ok(incident)
    }

    /// A public note of an incident that waits for the second owner to approve it.
    async fn waiting_public_note(&self) -> TestResult<Uuid> {
        let [step, note] = [(); 2].map(|()| Uuid::new_v4());
        let incident = self.incident(false).await?;
        sqlx::query(
            r#"INSERT INTO "PublicNoteApprovalStep" ("_id", "version", "projectId", "eventType",
                   "name", "order")
               VALUES ($1, 1, $2, 'Incident', 'Comms Review', 1)"#,
        )
        .bind(step)
        .bind(self.project)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "PublicNoteApprovalStepUser" ("publicNoteApprovalStepId", "userId")
               VALUES ($1, $2)"#,
        )
        .bind(step)
        .bind(self.second_owner)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentPublicNote" ("_id", "version", "projectId", "incidentId",
                   "note", "isPublished", "approvalStatus", "approval", "createdByUserId", "postedAt")
               VALUES ($1, 1, $2, $3, 'We are looking into it.', FALSE, 'WaitingForApproval', $4,
                   $5, NOW())"#,
        )
        .bind(note)
        .bind(self.project)
        .bind(incident)
        .bind(json!({
            "submittedByUserId": self.owner.to_string(), "isEdit": false, "approvals": []
        }))
        .bind(self.owner)
        .execute(&self.pool)
        .await?;
        Ok(note)
    }

    /// A fix OneUptime AI suggests for a private incident.
    async fn waiting_fix_of_a_private_incident(&self) -> TestResult<Uuid> {
        let incident = self.incident(true).await?;
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationSuggestion" ("version", "projectId", "incidentId",
                   "status", "executionMode", "suggestionType", "runbookNameSnapshot",
                   "ruleNameSnapshot")
               VALUES (1, $1, $2, 'Suggested', 'Suggest', 'Runbook', 'Restart checkout',
                   'Restart on 503s')
               RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(incident)
        .fetch_one(&self.pool)
        .await?)
    }

    /// An answer of OneUptime AI in the owner's own chat, which waits for them: its chat and the
    /// answer.
    async fn waiting_answer_of_the_owner(&self) -> TestResult<(Uuid, Uuid)> {
        let [conversation, message] = [(); 2].map(|()| Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "AIConversation" ("_id", "version", "projectId", "title", "createdByUserId")
               VALUES ($1, 1, $2, 'Why is checkout down?', $3)"#,
        )
        .bind(conversation)
        .bind(self.project)
        .bind(self.owner)
        .execute(&self.pool)
        .await?;
        let run: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AIRun" ("version", "projectId", "runType", "status")
               VALUES (1, $1, 'Chat', 'WaitingForApproval') RETURNING "_id""#,
        )
        .bind(self.project)
        .fetch_one(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AIConversationMessage" ("_id", "version", "projectId",
                   "conversationId", "userId", "role", "contentInMarkdown", "status", "aiRunId",
                   "toolActions")
               VALUES ($1, 1, $2, $3, $4, 'Assistant', 'I can restart it.', 'WaitingForApproval',
                   $5, $6)"#,
        )
        .bind(message)
        .bind(self.project)
        .bind(conversation)
        .bind(self.owner)
        .bind(run)
        .bind(json!([{
            "id": "call-1", "toolName": "execute_runbook", "title": "Run the Restart runbook",
            "arguments": {}, "status": "Pending"
        }]))
        .execute(&self.pool)
        .await?;
        Ok((conversation, message))
    }

    /// What the list says waits for `person` to decide, which its numbers agree with.
    async fn waits_for(&self, person: &Person) -> TestResult<BTreeSet<String>> {
        let (status, listing) = self
            .post_as(
                &person.token,
                "/api/unified-approval/list",
                json!({ "onlyActionableByCurrentUser": true }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{listing}");
        assert_eq!(listing["degradedEngines"], json!([]), "{listing}");
        let waiting: BTreeSet<String> = (listing["items"].as_array().into_iter().flatten())
            .filter_map(|item| Some(item["sourceRecordId"].as_str()?.to_string()))
            .collect();
        assert_eq!(listing["totalCount"], json!(waiting.len()), "{listing}");
        Ok(waiting)
    }

    /// `action` by `person` on `request`, a request of the kind `engine`: what it answers.
    async fn decide_on(
        &self,
        person: &Person,
        (engine, request): (&str, &str),
        action: &str,
    ) -> TestResult<(StatusCode, Value)> {
        let body = json!({
            "engine": engine, "sourceRecordId": request, "action": action, "reason": "Reviewed"
        });
        self.post_as(&person.token, "/api/unified-approval/decide", body)
            .await
    }

    /// The `column` of the row `id` of `table`: what the request it is about has come to.
    async fn standing(&self, (table, column, id): (&str, &str, Uuid)) -> TestResult<String> {
        Ok(sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT "{column}" FROM "{table}" WHERE "_id" = $1"#
        )))
        .bind(id)
        .fetch_one(&self.pool)
        .await?)
    }
}

/// Somebody who reads what the role `reads` reads, and holds `role` besides.
fn reader_with(reads: &str, role: UserPermission) -> Vec<UserPermission> {
    vec![UserPermission::allow(reads), role]
}

#[tokio::test]
async fn a_playbook_step_is_decided_by_whoever_may_change_its_run() -> TestResult {
    let inbox = ou_testkit::or_skip!(inbox().await?);
    let payments = inbox.label("Payments").await?;
    let search = inbox.label("Search").await?;
    let member = || UserPermission::allow("SecurityMember");
    let no_changes_for =
        |label: &str| UserPermission::block("EditSecurityCase").with_labels([label.to_string()]);
    // The roles of somebody who reads every case, and whether they decide on the runs of Payments.
    // A case has no owners of its own, so a role limited to Owned decides on none.
    let people = [
        (
            "a role limited to Owned",
            reader_with(
                "SecurityViewer",
                member().with_scope(PermissionScope::Owned),
            ),
            false,
        ),
        (
            "a role limited to a label",
            reader_with("SecurityViewer", member().with_labels([payments.clone()])),
            true,
        ),
        (
            "a block with a label",
            vec![member(), no_changes_for(&search)],
            true,
        ),
    ];
    for (who, rows, decides_on_payments) in people {
        // The runs of the one before wait no longer.
        sqlx::query(r#"UPDATE "SecurityPlaybookRun" SET "status" = 'Cancelled'"#)
            .execute(&inbox.pool)
            .await?;
        let mut of_payments = Vec::new();
        for _ in 0..2 {
            of_payments.push(inbox.waiting_playbook_run(Some(&payments)).await?);
        }
        let of_search = inbox.waiting_playbook_run(Some(&search)).await?;
        let person = inbox.person(rows).await?;

        let mut refused = vec![of_search];
        if decides_on_payments {
            for run in &of_payments {
                assert_eq!(
                    inbox.why_not(&person, &run.to_string()).await?,
                    None,
                    "{who}"
                );
            }
        } else {
            refused.extend(&of_payments);
        }
        for run in &refused {
            let request = run.to_string();
            assert_eq!(
                inbox.why_not(&person, &request).await?.as_deref(),
                Some(MAY_NOT_CHANGE_THE_RUN),
                "{who}"
            );
            for action in ["Approve", "Dismiss"] {
                let (status, answer) = inbox
                    .decide_on(&person, ("SecurityPlaybook", &request), action)
                    .await?;
                assert_eq!(
                    (status, &answer["message"]),
                    (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        &json!(MAY_NOT_CHANGE_THE_RUN)
                    ),
                    "{who}: {action}"
                );
            }
            let run = ("SecurityPlaybookRun", "status", *run);
            assert_eq!(inbox.standing(run).await?, "Waiting for Approval", "{who}");
        }

        let expected: BTreeSet<String> = if decides_on_payments {
            of_payments.iter().map(ToString::to_string).collect()
        } else {
            BTreeSet::new()
        };
        assert_eq!(inbox.waits_for(&person).await?, expected, "{who}");
        if !decides_on_payments {
            continue;
        }
        for (run, action, comes_to) in [
            (of_payments[0], "Approve", "Queued"),
            (of_payments[1], "Dismiss", "Cancelled"),
        ] {
            let request = run.to_string();
            let (status, answer) = inbox
                .decide_on(&person, ("SecurityPlaybook", &request), action)
                .await?;
            assert_eq!(status, StatusCode::OK, "{who}: {answer}");
            let run = ("SecurityPlaybookRun", "status", run);
            assert_eq!(inbox.standing(run).await?, comes_to, "{who}");
        }
    }
    Ok(())
}

/// One request of each kind, and somebody whose role decides on requests of that kind, and not on
/// this one: its own page refuses them, so the list offers it to them no more than that.
#[tokio::test]
async fn a_request_of_any_kind_is_refused_as_on_its_own_page() -> TestResult {
    let inbox = ou_testkit::or_skip!(inbox().await?);
    let elsewhere = inbox.label("Elsewhere").await?;
    let limited = |role: &str| UserPermission::allow(role).with_labels([elsewhere.clone()]);

    let playbook = inbox.waiting_playbook_run(None).await?;
    let runbook = seed_waiting_run(&inbox.pool, inbox.project).await?;
    let workflow = inbox.workflow("Deploy", "Default", None).await?;
    let request = inbox.request(workflow, "deploy").await?;
    let note = inbox.waiting_public_note().await?;
    let fix = inbox.waiting_fix_of_a_private_incident().await?;
    let (chat, answer) = inbox.waiting_answer_of_the_owner().await?;

    // The kind, the request, who asks, what they are told (nothing of a request they may not
    // read), and where to see that it goes on waiting.
    let cases = [
        (
            "SecurityPlaybook",
            playbook.to_string(),
            reader_with("SecurityViewer", limited("SecurityMember")),
            Some(MAY_NOT_CHANGE_THE_RUN),
            Some(("SecurityPlaybookRun", "status", playbook)),
        ),
        (
            "RunbookStep",
            format!("{runbook}:scale"),
            reader_with("Viewer", limited("RunbookMember")),
            Some(MAY_NOT_CHANGE_RUNBOOK_RUNS),
            Some(("RunbookExecution", "status", runbook)),
        ),
        (
            "Workflow",
            request,
            reader_with("Viewer", limited("WorkflowMember")),
            Some(RUNS_ANOTHER),
            None,
        ),
        (
            "PublicNote",
            format!("Incident:{note}"),
            vec![UserPermission::allow("IncidentMember")],
            Some(NOT_AN_APPROVER),
            Some(("IncidentPublicNote", "approvalStatus", note)),
        ),
        (
            "AutoRemediation",
            fix.to_string(),
            vec![UserPermission::allow("ProjectMember")],
            None,
            Some(("AutoRemediationSuggestion", "status", fix)),
        ),
        (
            "AskAi",
            format!("{chat}:{answer}"),
            vec![UserPermission::allow("ProjectMember")],
            None,
            Some(("AIConversationMessage", "status", answer)),
        ),
    ];
    for (engine, request, rows, told, row) in cases {
        let person = inbox.person(rows).await?;
        let before = match row {
            Some(row) => Some(inbox.standing(row).await?),
            None => None,
        };
        let (status, listing) = inbox
            .post_as(
                &person.token,
                "/api/unified-approval/list",
                json!({ "engines": [engine] }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{engine}: {listing}");
        let listed = super::item(&listing, &request);
        assert_eq!(listed.is_some(), told.is_some(), "{engine}: {listing}");
        if let Some(listed) = listed {
            assert_eq!(listed["canCurrentUserApprove"], json!(false), "{engine}");
            assert_eq!(listed["cannotApproveReason"], json!(told), "{engine}");
        }
        assert!(
            !inbox.waits_for(&person).await?.contains(&request),
            "{engine}"
        );
        for action in ["Approve", "Dismiss"] {
            let (status, answer) = inbox.decide_on(&person, (engine, &request), action).await?;
            assert!(status.is_client_error(), "{engine}: {action}: {answer}");
            assert_eq!(
                answer["message"],
                json!(told.unwrap_or(NOT_FOUND)),
                "{engine}: {action}"
            );
        }
        if let Some(row) = row {
            assert_eq!(Some(inbox.standing(row).await?), before, "{engine}");
        }
    }
    Ok(())
}
