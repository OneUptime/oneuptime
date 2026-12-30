//! Approve and Dismiss pressed on the message of a workflow's request in Slack, Microsoft Teams and
//! Mattermost (#18296) decide it as the approval inbox does: for the member the chat account is
//! connected to, with what their teams let them do in the project. Whoever decides nothing is told
//! why, or what became of a request that was decided or ran out of time.

use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_app::approval_inbox::WorkflowApprovals;
use ou_notifications::chat_members::ChatWorkspace;
use ou_notifications::workflow_approval::{
    decide_in_chat, sign_unified_approval_action_payload, WorkflowApprovalAnswer,
    WorkflowApprovalChatPress, WORKFLOW_APPROVAL_ENGINE,
};
use ou_workflow::{ApprovalRecord, ApprovalStatus};
use uuid::Uuid;

use super::{inbox, workflow_request, Inbox};
use crate::support::TestResult;

const KEY: &str = "presses-in-chats-signing-key";

/// What the project is connected to.
const CHATS: [ChatWorkspace<'static>; 3] = [
    ChatWorkspace::Slack("T0ACME"),
    ChatWorkspace::MicrosoftTeams("tenant-acme"),
    ChatWorkspace::Mattermost("team0000000000000000000001"),
];

impl Inbox {
    async fn connect_chats(&self) -> TestResult {
        for chat in CHATS {
            sqlx::query(
                r#"INSERT INTO "WorkspaceProjectAuthToken" ("version", "projectId", "authToken",
                       "workspaceType", "workspaceProjectId", "miscData")
                   VALUES (1, $1, 'the-token', $2, $3, '{}')"#,
            )
            .bind(self.project)
            .bind(chat.workspace_type())
            .bind(chat.connection_ids().concat())
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Somebody on a team that holds `role`, on what carries `label` alone if there is one. Their
    /// account in every chat is their name.
    async fn member(&self, name: &str, role: &str, label: Option<&str>) -> TestResult<Uuid> {
        let [person, team, permission] = [(); 3].map(|()| Uuid::new_v4());
        let project = self.project;
        let mut rows = format!(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ('{person}', 1, '{name}', '{person}@example.test', '{person}');
               INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{team}', 1, '{project}', 'Team of {name}', '{team}');
               INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission",
                   "scope", "isBlockPermission")
               VALUES ('{permission}', 1, '{project}', '{team}', '{role}', 'All', FALSE);
               INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId",
                   "hasAcceptedInvitation")
               VALUES (1, '{project}', '{team}', '{person}', TRUE);"#
        );
        if let Some(label) = label {
            rows.push_str(&format!(
                r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId")
                   VALUES ('{permission}', '{label}');"#
            ));
        }
        for chat in CHATS {
            let chat = chat.workspace_type();
            rows.push_str(&format!(
                r#"INSERT INTO "WorkspaceUserAuthToken" ("version", "projectId", "userId",
                       "authToken", "workspaceType", "workspaceUserId", "miscData")
                   VALUES (1, '{project}', '{person}', 'the-token', '{chat}', '{name}', '{{}}');"#
            ));
        }
        sqlx::raw_sql(sqlx::AssertSqlSafe(rows))
            .execute(&self.pool)
            .await?;
        Ok(person)
    }

    /// What the step `step` of a run of `workflow` asks, as `change` has it.
    async fn asked(
        &self,
        workflow: Uuid,
        step: &str,
        change: impl FnOnce(&mut ApprovalRecord),
    ) -> TestResult<ApprovalRecord> {
        let mut request = workflow_request(self.project, workflow, step)?;
        change(&mut request);
        self.workflow_engine.approval_store.create(&request).await?;
        Ok(request)
    }

    /// What `person` is told who presses Approve, or else Dismiss, on the message in `chat` that
    /// shows `request`.
    async fn told(
        &self,
        chat: ChatWorkspace<'_>,
        person: &str,
        approve: bool,
        request: &ApprovalRecord,
    ) -> String {
        let value = sign_unified_approval_action_payload(
            WORKFLOW_APPROVAL_ENGINE,
            &request.project_id,
            &request.approval_id,
            if approve { "Approve" } else { "Dismiss" },
            &request.plan_fingerprint,
            KEY,
        );
        let service = Arc::clone(&self.service);
        let presses = WorkflowApprovals::new(service, Arc::clone(&self.workflow_engine));
        let press = WorkflowApprovalChatPress {
            workspace: chat,
            chat_user_id: person,
            channel_id: None,
            value: &value,
        };
        match decide_in_chat(&self.pool, None, KEY, Some(&presses), press).await {
            WorkflowApprovalAnswer::Said(answer) => answer.into_string(),
            WorkflowApprovalAnswer::Connect { project_id } => format!("Connect in {project_id}"),
        }
    }
}

#[tokio::test]
async fn a_press_in_a_chat_decides_a_request_as_the_inbox_does() -> TestResult {
    let inbox = ou_testkit::or_skip!(inbox().await?);
    inbox.connect_chats().await?;
    let staging = inbox.label("Staging").await?;
    let workflow = inbox.workflow("Deploy", "Default", None).await?;
    let ada = inbox.member("Ada", "WorkflowAdmin", None).await?;
    inbox.member("Bo", "WorkflowAdmin", None).await?;
    inbox.member("Cy", "WorkflowViewer", None).await?;
    inbox.member("Di", "WorkflowAdmin", Some(&staging)).await?;
    let connect = format!("Connect in {}", inbox.project);

    for chat in CHATS {
        let step = |name: &str| format!("{name}-{}", chat.workspace_type());
        let of_two = inbox
            .asked(workflow, &step("two"), |request| {
                request.required_approvals = 2;
            })
            .await?;
        let of_ada = inbox
            .asked(workflow, &step("own"), |request| {
                request.requested_by_user_id = Some(ada.to_string());
                request.enforce_separation_of_duties = true;
            })
            .await?;
        let late = inbox
            .asked(workflow, &step("late"), |request| {
                request.created_at = Utc::now() - Duration::hours(2);
                request.expires_at = Utc::now() - Duration::hours(1);
            })
            .await?;
        let changed = inbox.asked(workflow, &step("changed"), |_| {}).await?;
        let shown_before = ApprovalRecord {
            plan_fingerprint: "0f0f0f0f0f0f0f0f".to_string(),
            ..changed.clone()
        };
        let gone = workflow_request(inbox.project, workflow, &step("gone"))?;
        let resumed_before = inbox.workflow_queue.queued_jobs().len();

        let (approve, dismiss) = (true, false);
        for (person, press, request, told) in [
            ("Eve", approve, &of_two, connect.as_str()),
            // Who opens the workflow and runs none, and who may not open it.
            ("Cy", approve, &of_two, "You do not have permission to approve or reject workflow approval steps in this project."),
            ("Di", approve, &of_two, "You do not have permission to approve this workflow's request."),
            ("Ada", approve, &of_two, "✅ You approved **Deploy 1.5 to production**: 1 of 2 approvals. Somebody else has to approve it too before the workflow goes on."),
            ("Ada", approve, &of_two, "You already approved this item. A different approver must provide the remaining approval."),
            ("Bo", approve, &of_two, "✅ You approved **Deploy 1.5 to production**. The workflow goes on."),
            ("Cy", dismiss, &of_two, "**Deploy 1.5 to production** was already approved by Ada and Bo."),
            ("Di", dismiss, &of_two, "You do not have permission to dismiss this workflow's request."),
            ("Ada", approve, &of_ada, "You initiated this request, so someone else must approve it."),
            ("Bo", dismiss, &of_ada, "↩️ You dismissed **Deploy 1.5 to production**. The workflow goes on at its **Rejected** output."),
            ("Ada", approve, &of_ada, "**Deploy 1.5 to production** was already dismissed by Bo."),
            ("Ada", approve, &late, "**Deploy 1.5 to production** ran out of time before enough people approved it, so nothing was decided."),
            ("Ada", approve, &shown_before, "The underlying action changed since this approval was shown. Refresh and review the latest version before deciding."),
            ("Ada", approve, &gone, "This request was decided or ran out of time more than a day ago, so it can no longer be decided."),
        ] {
            let answer = inbox.told(chat, person, press, request).await;
            assert_eq!(answer, told, "{person} in {chat:?}");
        }

        for (request, status) in [
            (&of_two, ApprovalStatus::Approved),
            (&of_ada, ApprovalStatus::Dismissed),
            (&late, ApprovalStatus::Expired),
            (&changed, ApprovalStatus::Pending),
        ] {
            let kept = inbox.status_of(&request.approval_id).await?;
            assert_eq!(kept, status, "{} in {chat:?}", request.node_id);
        }
        // The run of each request that was decided goes on, once.
        let resumed = inbox.workflow_queue.queued_jobs().len();
        assert_eq!(resumed, resumed_before + 2, "{chat:?}");
    }
    Ok(())
}
