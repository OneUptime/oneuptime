//! Whose requests of workflows the inbox shows, and who decides them (#18295): a person sees the
//! requests of the workflows they may open, and approves or rejects those of the workflows they
//! may run by hand, by labels, by ownership, by blocks, and by what a workflow runs as. The
//! overview of OneUptime AI lists and counts the same requests.

use std::collections::BTreeSet;

use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use ou_base_api::UserSessionClaims;
use ou_db_pg::{
    PermissionScope, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_workflow::ApprovalStatus;
use serde_json::{json, Value};
use uuid::Uuid;

use super::{inbox, item, workflow_request, Inbox};
use crate::support::TestResult;

/// What a request that does not exist, or is of a workflow the caller may not open, answers.
pub(super) const NOT_FOUND: &str = "Approval item not found (or you do not have access to it).";
const RUNS_NO_WORKFLOW: &str =
    "You do not have permission to approve or reject workflow approval steps in this project.";
pub(super) const RUNS_ANOTHER: &str =
    "You do not have permission to run this workflow, so you cannot approve or reject its requests.";
const RUNS_AS_OWNER: &str =
    "This workflow runs as Project Owner, so only Project Owners can approve or reject its requests.";

/// Somebody of the project, signed in.
pub(super) struct Person {
    id: Uuid,
    pub(super) token: String,
}

impl Inbox {
    /// Somebody of the project who holds `rows`.
    pub(super) async fn person(&self, rows: Vec<UserPermission>) -> TestResult<Person> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $2)"#,
        )
        .bind(id)
        .bind(format!("person-{id}@example.test"))
        .execute(&self.pool)
        .await?;
        self.auth.set_user_global_permissions(
            id.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![self.project.to_string()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        self.auth.set_user_tenant_permissions(
            id.to_string(),
            self.project.to_string(),
            UserTenantAccessPermission {
                permissions: rows,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let token = self.auth.sign_user_jwt(&UserSessionClaims {
            user_id: id.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
        })?;
        Ok(Person { id, token })
    }

    pub(super) async fn label(&self, name: &str) -> TestResult<String> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ($1, 1, $2, $3, $4, '#000000')"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(name)
        .bind(format!("{}-{id}", name.to_lowercase()))
        .execute(&self.pool)
        .await?;
        Ok(id.to_string())
    }

    /// A workflow of the project that runs as `run_as`, with `label` on it.
    pub(super) async fn workflow(
        &self,
        name: &str,
        run_as: &str,
        label: Option<&str>,
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled",
                   "runAs")
               VALUES ($1, 1, $2, $3, $4, TRUE, $5)"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(name)
        .bind(format!("workflow-{id}"))
        .bind(run_as)
        .execute(&self.pool)
        .await?;
        if let Some(label) = label {
            sqlx::query(
                r#"INSERT INTO "WorkflowLabel" ("workflowId", "labelId") VALUES ($1, $2::uuid)"#,
            )
            .bind(id)
            .bind(label)
            .execute(&self.pool)
            .await?;
        }
        Ok(id)
    }

    /// What the step `step` of a run of `workflow` asks, which waits: its id.
    pub(super) async fn request(&self, workflow: Uuid, step: &str) -> TestResult<String> {
        let request = workflow_request(self.project, workflow, step)?;
        self.workflow_engine.approval_store.create(&request).await?;
        Ok(request.approval_id)
    }

    /// The inbox's list as `person` is shown it, at most `limit` items.
    async fn list(&self, person: &Person, limit: usize) -> TestResult<Value> {
        let (status, listing) = self
            .post_as(
                &person.token,
                "/api/unified-approval/list",
                json!({ "limit": limit }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{listing}");
        assert_eq!(listing["degradedEngines"], json!([]), "{listing}");
        Ok(listing)
    }

    /// Holds that `person` is shown `requests` and no other: in the inbox, in its numbers, and
    /// in the overview of OneUptime AI and its number.
    async fn assert_shown(&self, person: &Person, requests: &[&String]) -> TestResult {
        let expected: BTreeSet<&str> = requests.iter().map(|id| id.as_str()).collect();
        let listing = self.list(person, 50).await?;
        assert_eq!(ids(&listing["items"]), expected, "{listing}");
        assert_eq!(listing["totalCount"], json!(expected.len()), "{listing}");
        assert_eq!(
            listing["countsByEngine"]["Workflow"],
            json!(expected.len()),
            "{listing}"
        );
        let (status, pending) = self
            .get_as(&person.token, "/api/unified-approval/pending")
            .await?;
        assert_eq!(status, StatusCode::OK, "{pending}");
        assert_eq!(ids(&pending["items"]), expected, "{pending}");
        let (status, summary) = self
            .post_as(
                &person.token,
                "/api/closed-loop-overview/summary",
                json!({}),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{summary}");
        assert_eq!(ids(&summary["pendingApprovals"]), expected, "{summary}");
        assert_eq!(
            summary["pendingApprovalsTotalCount"],
            json!(expected.len()),
            "{summary}"
        );
        Ok(())
    }

    /// Whether the inbox lets `person` decide `request`, and why not.
    pub(super) async fn why_not(
        &self,
        person: &Person,
        request: &str,
    ) -> TestResult<Option<String>> {
        let listing = self.list(person, 50).await?;
        let shown = item(&listing, request).ok_or("the request is listed")?;
        let why = shown["cannotApproveReason"].as_str().map(str::to_string);
        assert_eq!(shown["canCurrentUserApprove"], json!(why.is_none()));
        Ok(why)
    }

    /// `action` on `request` by `person`: what it answers.
    async fn decide(
        &self,
        person: &Person,
        request: &str,
        action: &str,
    ) -> TestResult<(StatusCode, Value)> {
        let body = json!({
            "engine": "Workflow",
            "sourceRecordId": request,
            "action": action,
            "reason": "Reviewed"
        });
        self.call_as(
            Method::POST,
            "/api/unified-approval/decide",
            &person.token,
            Some(body),
        )
        .await
    }

    /// Holds that `person` can neither approve nor reject `request`, which goes on waiting, and
    /// is told `why`.
    async fn assert_refused(
        &self,
        person: &Person,
        request: &str,
        (expected, why): (StatusCode, &str),
    ) -> TestResult {
        for action in ["Approve", "Dismiss"] {
            let (status, answer) = self.decide(person, request, action).await?;
            assert_eq!(
                (status, &answer["message"]),
                (expected, &json!(why)),
                "{action}"
            );
        }
        assert_eq!(self.status_of(request).await?, ApprovalStatus::Pending);
        assert!(self.workflow_queue.queued_jobs().is_empty());
        Ok(())
    }

    pub(super) async fn status_of(&self, request: &str) -> TestResult<ApprovalStatus> {
        let kept = self
            .workflow_engine
            .approval_store
            .get(&self.project.to_string(), request)
            .await?;
        Ok(kept.ok_or("the request is kept")?.status)
    }

    /// Holds that `person` approves `first` and rejects `second`.
    async fn assert_decides(&self, person: &Person, first: &str, second: &str) -> TestResult {
        for request in [first, second] {
            assert_eq!(self.why_not(person, request).await?, None);
        }
        for (request, action, decided) in [
            (first, "Approve", ApprovalStatus::Approved),
            (second, "Dismiss", ApprovalStatus::Dismissed),
        ] {
            let (status, answer) = self.decide(person, request, action).await?;
            assert_eq!(status, StatusCode::OK, "{action}: {answer}");
            assert_eq!(self.status_of(request).await?, decided);
        }
        Ok(())
    }
}

/// The records `items` are of.
fn ids(items: &Value) -> BTreeSet<&str> {
    (items.as_array().into_iter().flatten())
        .filter_map(|item| item["sourceRecordId"].as_str())
        .collect()
}

#[tokio::test]
async fn a_role_limited_to_a_label_decides_the_requests_of_its_workflows() -> TestResult {
    let inbox = ou_testkit::or_skip!(inbox().await?);
    let staging = inbox.label("Staging").await?;
    let production = inbox.label("Production").await?;
    let on_staging = inbox.workflow("Staging", "Default", Some(&staging)).await?;
    let on_production = inbox
        .workflow("Production", "Default", Some(&production))
        .await?;
    let unlabelled = inbox.workflow("Anywhere", "Default", None).await?;
    let first = inbox.request(on_staging, "staging-1").await?;
    let second = inbox.request(on_staging, "staging-2").await?;
    let of_production = inbox.request(on_production, "production").await?;
    let of_unlabelled = inbox.request(unlabelled, "anywhere").await?;

    let person = inbox
        .person(vec![
            UserPermission::allow("WorkflowMember").with_labels([staging.as_str()])
        ])
        .await?;
    inbox.assert_shown(&person, &[&first, &second]).await?;
    // The requests of other workflows, asked later, take no place in a short list.
    let short = inbox.list(&person, 1).await?;
    assert_eq!(
        ids(&short["items"]),
        BTreeSet::from([second.as_str()]),
        "{short}"
    );
    for request in [&of_production, &of_unlabelled] {
        inbox
            .assert_refused(&person, request, (StatusCode::NOT_FOUND, NOT_FOUND))
            .await?;
    }
    let (status, answer) = inbox.decide(&person, "no-such-request", "Approve").await?;
    assert_eq!(
        (status, &answer["message"]),
        (StatusCode::NOT_FOUND, &json!(NOT_FOUND))
    );
    inbox.assert_decides(&person, &first, &second).await?;

    // Who may open every workflow is shown them all.
    let owner = inbox
        .person(vec![UserPermission::allow("ProjectOwner")])
        .await?;
    let waiting = [&of_production, &of_unlabelled];
    inbox.assert_shown(&owner, &waiting).await?;
    Ok(())
}

#[tokio::test]
async fn a_workflows_page_lists_the_requests_of_that_workflow() -> TestResult {
    let inbox = ou_testkit::or_skip!(inbox().await?);
    let deploy = inbox.workflow("Deploy", "Default", None).await?;
    let rotate = inbox.workflow("Rotate keys", "Default", None).await?;
    let quiet = inbox.workflow("Clean up", "Default", None).await?;
    let of_deploy = inbox.request(deploy, "deploy").await?;
    let of_rotate = inbox.request(rotate, "rotate").await?;
    let person = inbox
        .person(vec![UserPermission::allow("WorkflowMember")])
        .await?;

    // A short list: what waits on the other workflows takes no place in it.
    for (workflow, waiting) in [
        (deploy, vec![of_deploy.as_str()]),
        (rotate, vec![of_rotate.as_str()]),
        (quiet, Vec::new()),
    ] {
        let (status, listing) = inbox
            .post_as(
                &person.token,
                "/api/unified-approval/list",
                json!({
                    "engines": ["Workflow"],
                    "subjectId": workflow.to_string().to_uppercase(),
                    "limit": 1
                }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{listing}");
        assert_eq!(listing["totalCount"], json!(waiting.len()), "{listing}");
        assert_eq!(
            ids(&listing["items"]),
            BTreeSet::from_iter(waiting),
            "{listing}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_role_limited_to_owned_workflows_decides_their_requests() -> TestResult {
    let inbox = ou_testkit::or_skip!(inbox().await?);
    let owned = inbox.workflow("Owned", "Default", None).await?;
    let of_others = inbox.workflow("Of others", "Default", None).await?;
    let first = inbox.request(owned, "owned-1").await?;
    let second = inbox.request(owned, "owned-2").await?;
    let theirs = inbox.request(of_others, "others").await?;

    let person = inbox
        .person(vec![
            UserPermission::allow("WorkflowAdmin").with_scope(PermissionScope::Owned)
        ])
        .await?;
    inbox.assert_shown(&person, &[]).await?;
    sqlx::query(
        r#"INSERT INTO "WorkflowOwnerUser" ("_id", "version", "projectId", "workflowId", "userId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(inbox.project)
    .bind(owned)
    .bind(person.id)
    .execute(&inbox.pool)
    .await?;
    inbox.assert_shown(&person, &[&first, &second]).await?;
    inbox
        .assert_refused(&person, &theirs, (StatusCode::NOT_FOUND, NOT_FOUND))
        .await?;
    inbox.assert_decides(&person, &first, &second).await
}

#[tokio::test]
async fn a_block_with_a_label_holds_for_the_requests_of_its_workflows() -> TestResult {
    let inbox = ou_testkit::or_skip!(inbox().await?);
    let production = inbox.label("Production").await?;
    let on_production = inbox
        .workflow("Production", "Default", Some(&production))
        .await?;
    let elsewhere = inbox.workflow("Elsewhere", "Default", None).await?;
    let of_production = inbox.request(on_production, "production").await?;
    let first = inbox.request(elsewhere, "elsewhere-1").await?;
    let second = inbox.request(elsewhere, "elsewhere-2").await?;

    // A block on opening them: they are not shown.
    let kept_out = inbox
        .person(vec![
            UserPermission::allow("WorkflowAdmin"),
            UserPermission::block("ReadWorkflow").with_labels([production.as_str()]),
        ])
        .await?;
    inbox.assert_shown(&kept_out, &[&first, &second]).await?;
    inbox
        .assert_refused(
            &kept_out,
            &of_production,
            (StatusCode::NOT_FOUND, NOT_FOUND),
        )
        .await?;

    // A block on changing them: they are shown, and decided by others.
    let may_look = inbox
        .person(vec![
            UserPermission::allow("WorkflowAdmin"),
            UserPermission::block("EditWorkflow").with_labels([production.as_str()]),
        ])
        .await?;
    inbox
        .assert_shown(&may_look, &[&of_production, &first, &second])
        .await?;
    assert_eq!(
        inbox.why_not(&may_look, &of_production).await?.as_deref(),
        Some(RUNS_ANOTHER)
    );
    inbox
        .assert_refused(
            &may_look,
            &of_production,
            (StatusCode::UNPROCESSABLE_ENTITY, RUNS_ANOTHER),
        )
        .await?;
    inbox.assert_decides(&may_look, &first, &second).await
}

#[tokio::test]
async fn who_opens_a_workflow_and_runs_none_sees_its_requests_and_decides_none() -> TestResult {
    let inbox = ou_testkit::or_skip!(inbox().await?);
    let workflow = inbox.workflow("Deploy", "Default", None).await?;
    let request = inbox.request(workflow, "deploy").await?;

    for role in ["WorkflowViewer", "ProjectMember", "Viewer"] {
        let person = inbox.person(vec![UserPermission::allow(role)]).await?;
        inbox.assert_shown(&person, &[&request]).await?;
        assert_eq!(
            inbox.why_not(&person, &request).await?.as_deref(),
            Some(RUNS_NO_WORKFLOW),
            "{role}"
        );
        inbox
            .assert_refused(
                &person,
                &request,
                (StatusCode::UNPROCESSABLE_ENTITY, RUNS_NO_WORKFLOW),
            )
            .await?;
    }
    // And somebody who opens no workflow is shown nothing.
    let person = inbox
        .person(vec![UserPermission::allow("SecurityViewer")])
        .await?;
    inbox.assert_shown(&person, &[]).await?;
    inbox
        .assert_refused(&person, &request, (StatusCode::NOT_FOUND, NOT_FOUND))
        .await
}

#[tokio::test]
async fn who_holds_what_a_workflow_runs_as_decides_its_requests() -> TestResult {
    let inbox = ou_testkit::or_skip!(inbox().await?);
    let workflow = inbox.workflow("Rotate keys", "ProjectOwner", None).await?;
    let first = inbox.request(workflow, "rotate-1").await?;
    let second = inbox.request(workflow, "rotate-2").await?;

    let admin = inbox
        .person(vec![UserPermission::allow("WorkflowAdmin")])
        .await?;
    inbox.assert_shown(&admin, &[&first, &second]).await?;
    assert_eq!(
        inbox.why_not(&admin, &first).await?.as_deref(),
        Some(RUNS_AS_OWNER)
    );
    inbox
        .assert_refused(
            &admin,
            &first,
            (StatusCode::UNPROCESSABLE_ENTITY, RUNS_AS_OWNER),
        )
        .await?;
    let owner = inbox
        .person(vec![UserPermission::allow("ProjectOwner")])
        .await?;
    inbox.assert_decides(&owner, &first, &second).await
}

#[tokio::test]
async fn the_requests_of_a_deleted_workflow_are_no_longer_shown() -> TestResult {
    let inbox = ou_testkit::or_skip!(inbox().await?);
    let workflow = inbox.workflow("Deploy", "Default", None).await?;
    let request = inbox.request(workflow, "deploy").await?;
    let owner = inbox
        .person(vec![UserPermission::allow("ProjectOwner")])
        .await?;
    inbox.assert_shown(&owner, &[&request]).await?;

    sqlx::query(r#"UPDATE "Workflow" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(workflow)
        .execute(&inbox.pool)
        .await?;
    inbox.assert_shown(&owner, &[]).await?;
    inbox
        .assert_refused(&owner, &request, (StatusCode::NOT_FOUND, NOT_FOUND))
        .await
}
