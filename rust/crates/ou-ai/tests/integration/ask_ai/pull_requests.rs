//! Who reads the pull requests that Ask AI opens (#18129). Their titles and descriptions are
//! written from the conversation, so one that is about a private incident or alert, opened one or
//! quotes one is read only by people who may read that record: in the list, in the count and by
//! its id, asked as the Dashboard asks.

use std::sync::atomic::AtomicI64;

use ou_ai::ask_ai::actions::ask_ai_action;
use ou_ai::setup_actions::{ActionFailure, ConversationSoFar, SetupActionContext};
use ou_ai::toolbox::{
    install_code_write_backend, BranchCommitResult, CodeWriteBackend, CommitToBranchRequest,
    OpenPullRequestRequest, OpenedPullRequestResult,
};
use ou_db_pg::InteractionProps;

use super::*;
use crate::ai_run_reads::{api_on, ask, listed, Rows};
use crate::setup_plan_limits::context as setup_context;

const PULL_REQUESTS: &str = "/api/ai-agent-task-pull-request";
/// What settles the rows written before a pull request's record named what it carries.
const MIGRATION: &str = include_str!(
    "../../../../ou-db-pg/migrations/1809358200000-KeepPullRequestsOfConversationsPrivate.sql"
);

/// A code host that opens every pull request it is asked for.
#[derive(Debug, Default)]
struct CodeHost {
    opened: AtomicI64,
}

#[async_trait]
impl CodeWriteBackend for CodeHost {
    async fn open_pull_request(
        &self,
        _request: OpenPullRequestRequest,
    ) -> Result<OpenedPullRequestResult, String> {
        let number = self.opened.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(OpenedPullRequestResult {
            pull_request_number: number,
            pull_request_url: format!("https://code.example.com/acme/shop/pull/{number}"),
            branch_name: format!("oneuptime-ai/change-{number}"),
            commit_sha: format!("c0ffee{number:034}"),
        })
    }

    async fn commit_to_branch(
        &self,
        _request: CommitToBranchRequest,
    ) -> Result<BranchCommitResult, String> {
        Err("Only pull requests are opened here.".to_string())
    }
}

/// The one of this server, which its actions write to.
fn code_host() -> Arc<CodeHost> {
    let host = Arc::new(CodeHost::default());
    install_code_write_backend(Arc::clone(&host) as Arc<dyn CodeWriteBackend>);
    host
}

/// A server whose model answers from `script`, its project with one repository.
async fn server(pool: PgPool, script: Vec<Reply>) -> Result<Fixture, Failure> {
    let f = fixture_with(pool, ScriptedProjectLlm::new(script), None, true).await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "organizationName", "repositoryName", "repositoryHostedAt", "mainBranchName")
           VALUES ($1, 1, $2, 'Shop', 'shop', 'acme', 'shop', 'GitHub', 'main')"#,
    )
    .bind(Uuid::new_v4())
    .bind(f.project)
    .execute(&f.pool)
    .await?;
    Ok(f)
}

fn pull_request(title: &str, description: &str) -> Value {
    json!({
        "title": title,
        "description": description,
        "commitMessage": title,
        "changes": [{ "filePath": "src/pay.ts", "content": "export const tries = 2;\n" }]
    })
}

/// The model opens this pull request, once somebody approved it.
fn opens(title: &str) -> Reply {
    let arguments = pull_request(title, "What the conversation found is fixed here.");
    Reply::Call("open_code_pull_request", arguments.to_string().leak())
}

/// An alert of `project`, private or not, owned by `owner`.
async fn alert(
    pool: &PgPool,
    project: Uuid,
    is_private: bool,
    owner: Uuid,
) -> Result<Uuid, Failure> {
    let (state, severity, id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order")
           VALUES ($1, 1, $2, 'Created', '#ff0000', 1)"#,
    )
    .bind(state)
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', $3, '#ff0000', 1)"#,
    )
    .bind(severity)
    .bind(project)
    .bind(severity.simple().to_string())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
               "alertSeverityId", "isPrivate")
           VALUES ($1, 1, $2, 'The payment queue backs up', $3, $4, $5)"#,
    )
    .bind(id)
    .bind(project)
    .bind(state)
    .bind(severity)
    .bind(is_private)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertOwnerUser" ("_id", "version", "projectId", "alertId", "userId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(id)
    .bind(owner)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Asks on `page`, approves the pull request the answer proposes, and gives its record's id.
async fn opened_on(f: &Fixture, page: Value) -> Result<Uuid, Failure> {
    let mut question = the_question("Open a pull request that fixes this.");
    question["pageContext"] = page;
    let asked = f.ask(question).await?;
    assert_eq!(
        f.settled_as(asked.run, "WaitingForApproval").await?,
        "WaitingForApproval"
    );
    let approved = json!({
        "conversationId": asked.conversation.to_string(),
        "assistantMessageId": asked.assistant_message.to_string(),
        "approved": true,
        "language": "en"
    });
    let (status, reply) = f.post("respond-to-approval", approved).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(f.settled_as(asked.run, "Completed").await?, "Completed");
    let (_, actions, _) = f.answer_of(asked.assistant_message).await?;
    assert_eq!(actions[0]["status"], "Executed", "{actions}");
    Ok(sqlx::query_scalar(
        r#"SELECT "_id" FROM "AIAgentTaskPullRequest"
           WHERE "projectId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(f.project)
    .fetch_one(&f.pool)
    .await?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pull_request_is_read_by_those_who_may_read_what_its_conversation_is_about() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    code_host();
    let answered = || Reply::Answer("The pull request is open [C1].");
    let f = server(pool.clone(), Vec::new()).await?;
    let rows = Rows { pool: &pool };
    let (owner, viewer) = (rows.person(false).await?, rows.person(false).await?);
    rows.member(f.project, owner, "ProjectMember").await?;
    rows.member(f.project, viewer, "Viewer").await?;
    let private_incident = rows.incident(f.project, true, Some(owner)).await?;
    let public_incident = rows.incident(f.project, false, None).await?;
    let private_alert = alert(&pool, f.project, true, owner).await?;
    let timeline = json!({ "incidentId": private_incident.to_string() });
    let read_it = Reply::Call("get_incident_timeline", timeline.to_string().leak());
    f.llm.script.lock().extend([
        opens("Retry the charge once"),
        answered(),
        opens("Drain it with two workers"),
        answered(),
        read_it,
        opens("Close idle connections"),
        answered(),
        opens("Fix what broke when Checkout  is DOWN"),
        answered(),
        opens("Log the card's country"),
        answered(),
        opens("Rename a variable"),
        answered(),
    ]);

    let page = |kind: &str, id: Uuid| json!({ "type": kind, "entityId": id.to_string() });
    let private = [
        opened_on(&f, page("Incident", private_incident)).await?,
        opened_on(&f, page("Alert", private_alert)).await?,
        // The conversation only opened the incident on its way.
        opened_on(&f, Value::Null).await?,
        // The pull request quotes the incident's title.
        opened_on(&f, Value::Null).await?,
    ];
    let public = [
        opened_on(&f, page("Incident", public_incident)).await?,
        opened_on(&f, Value::Null).await?,
    ];

    let api = api_on(&pool)?;
    let of = |shown: &[Uuid]| {
        let mut ids: Vec<String> = shown.iter().map(Uuid::to_string).collect();
        ids.sort();
        ids
    };
    let everything = of(&[&private[..], &public[..]].concat());
    for (person, shown) in [(owner, everything), (viewer, of(&public))] {
        let token = rows.signed_in(person, false).await?;
        let asking = |route: String, body: Value| {
            let (api, token) = (&api, &token);
            let project = Some(f.project);
            async move { ask(api, Method::POST, &route, token, project, body).await }
        };
        let body = json!({ "query": {}, "select": { "title": true, "description": true } });
        let (status, list) = asking(format!("{PULL_REQUESTS}/get-list"), body).await?;
        assert_eq!(status, StatusCode::OK, "{list}");
        assert_eq!(listed(&list), shown, "{list}");
        let (status, count) =
            asking(format!("{PULL_REQUESTS}/count"), json!({ "query": {} })).await?;
        assert_eq!(status, StatusCode::OK, "{count}");
        assert_eq!(count["count"], json!(shown.len()), "{count}");
        for id in private.iter().chain(&public) {
            let route = format!("{PULL_REQUESTS}/{id}/get-item");
            let (status, item) = asking(route, json!({ "select": { "title": true } })).await?;
            if shown.contains(&id.to_string()) {
                assert_eq!(status, StatusCode::OK, "{item}");
                assert_eq!(item["_id"], id.to_string(), "{item}");
            } else {
                assert!(item["title"].is_null(), "{status} {item}");
            }
        }
    }
    Ok(())
}

/// What `person`, a member of `f`'s project, acts with in `conversation`.
fn acting(f: &Fixture, person: Uuid, conversation: Option<Uuid>) -> SetupActionContext {
    let mut props = InteractionProps::for_user(person.to_string(), Some(f.project.to_string()));
    props.user_tenant_access_permission.insert(
        f.project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectMember")],
            is_sso_sign_in_awaited: false,
        },
    );
    let pool = &f.pool;
    SetupActionContext {
        conversation: conversation.map(|id| ConversationSoFar {
            id,
            citations: Vec::new(),
            widgets: Vec::new(),
        }),
        service: Arc::clone(&f.service),
        ..setup_context(pool, f.project, props, false, true, Vec::new())
    }
}

/// The incidents and alerts the pull request `ctx` opens under this title carries.
async fn carried(ctx: &SetupActionContext, title: &str) -> Result<(Value, Value), Failure> {
    let arguments = pull_request(title, "")
        .as_object()
        .cloned()
        .unwrap_or_default();
    let action = ask_ai_action("open_code_pull_request").ok_or("the action")?;
    action
        .execute(&arguments, ctx)
        .await
        .map_err(|failure| format!("{failure:?}"))?;
    let (incidents, alerts): (Option<Value>, Option<Value>) = sqlx::query_as(
        r#"SELECT "carriedIncidentIds", "carriedAlertIds" FROM "AIAgentTaskPullRequest"
           WHERE "projectId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(ctx.project_id)
    .fetch_one(&ctx.pool)
    .await?;
    Ok((
        incidents.unwrap_or(Value::Null),
        alerts.unwrap_or(Value::Null),
    ))
}

#[tokio::test]
async fn what_a_conversation_is_asked_under_and_what_its_lists_showed_is_carried() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let host = code_host();
    let f = server(pool.clone(), Vec::new()).await?;
    let rows = Rows { pool: &pool };
    let (person, colleague) = (rows.person(false).await?, rows.person(false).await?);
    let theirs = rows.incident(f.project, true, Some(person)).await?;
    let colleagues = rows.incident(f.project, true, Some(colleague)).await?;
    let private_alert = alert(&pool, f.project, true, colleague).await?;
    let conversation = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIConversation" ("_id", "version", "projectId", "title", "incidentId")
           VALUES ($1, 1, $2, 'Checkout', $3)"#,
    )
    .bind(conversation)
    .bind(f.project)
    .bind(theirs)
    .execute(&pool)
    .await?;
    let shown = json!([{ "id": "W1", "type": "AlertList", "data": { "items": [
        { "id": private_alert.to_string(), "title": "The payment queue backs up" },
        { "id": Uuid::new_v4().to_string(), "title": "Disk is full on db-1" }
    ] } }]);
    sqlx::query(
        r#"INSERT INTO "AIConversationMessage" ("_id", "version", "projectId", "conversationId",
               "role", "status", "widgets")
           VALUES ($1, 1, $2, $3, 'Assistant', 'Completed', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(f.project)
    .bind(conversation)
    .bind(shown)
    .execute(&pool)
    .await?;

    // The thread under an incident's investigation, and the row of a list that is quoted.
    let in_thread = acting(&f, person, Some(conversation));
    assert_eq!(
        carried(&in_thread, "The payment queue backs up no more").await?,
        (
            json!([theirs.to_string()]),
            json!([private_alert.to_string()])
        )
    );
    assert_eq!(
        carried(&in_thread, "Retry the charge once").await?,
        (json!([theirs.to_string()]), Value::Null)
    );
    // Outside it, the private incident whose title it quotes: the person's own. The one they may
    // not read, of the same title, is not told of.
    let elsewhere = acting(&f, person, None);
    assert_eq!(
        carried(&elsewhere, "Fix: checkout is down").await?,
        (json!([theirs.to_string()]), Value::Null)
    );
    assert_eq!(
        carried(&acting(&f, colleague, None), "Fix: checkout is down").await?,
        (json!([colleagues.to_string()]), Value::Null)
    );
    assert_eq!(
        carried(&elsewhere, "Retry the charge once").await?,
        (Value::Null, Value::Null)
    );

    // A conversation that cannot be read opens none, and nothing is written to the code host.
    let opened = host.opened.load(Ordering::SeqCst);
    let unread = acting(&f, person, Some(Uuid::new_v4()));
    let arguments = pull_request("Retry the charge once", "")
        .as_object()
        .cloned()
        .unwrap_or_default();
    let action = ask_ai_action("open_code_pull_request").ok_or("the action")?;
    let refused = action.execute(&arguments, &unread).await.err();
    assert!(
        matches!(&refused, Some(ActionFailure::Failed(told)) if told.contains("no pull request was opened")),
        "{refused:?}"
    );
    assert_eq!(host.opened.load(Ordering::SeqCst), opened);
    Ok(())
}

#[tokio::test]
async fn pull_requests_opened_before_are_read_by_those_who_see_every_private_record() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let rows = Rows { pool: &pool };
    let project = rows.project().await?;
    let (admin, viewer) = (rows.person(false).await?, rows.person(false).await?);
    rows.member(project, admin, "ProjectAdmin").await?;
    rows.member(project, viewer, "Viewer").await?;
    let kept = |branch: &'static str, id_at_host: Option<i64>, actor: Option<&'static str>| {
        let pool = pool.clone();
        async move {
            let id: Uuid = sqlx::query_scalar(
                r#"INSERT INTO "AIAgentTaskPullRequest" ("version", "projectId", "title",
                       "pullRequestState", "headRefName", "pullRequestId", "createdByActorType")
                   VALUES (1, $1, 'Retry the charge once', 'open', $2, $3, $4) RETURNING "_id""#,
            )
            .bind(project)
            .bind(branch)
            .bind(id_at_host)
            .bind(actor)
            .fetch_one(&pool)
            .await?;
            Ok::<_, Failure>(id)
        }
    };
    let of_a_conversation = kept("oneuptime-ai/retry-0a1b2c3d", None, None).await?;
    let mut others = [
        // One the Node server recorded, which read what it carries.
        kept("oneuptime-ai/retry-4e5f6a7b", Some(42), None).await?,
        // One that somebody registered to be watched.
        kept("oneuptime-ai/retry-8c9d0e1f", None, Some("User")).await?,
        kept("fix/retry", None, None).await?,
    ];

    sqlx::raw_sql(MIGRATION).execute(&pool).await?;
    let api = api_on(&pool)?;
    let mut shown = Vec::new();
    for person in [viewer, admin] {
        let token = rows.signed_in(person, false).await?;
        let body = json!({ "query": {}, "select": { "title": true } });
        let route = format!("{PULL_REQUESTS}/get-list");
        let (status, list) = ask(&api, Method::POST, &route, &token, Some(project), body).await?;
        assert_eq!(status, StatusCode::OK, "{list}");
        shown.push(listed(&list));
    }
    others.sort_by_key(Uuid::to_string);
    let others: Vec<String> = others.iter().map(Uuid::to_string).collect();
    assert_eq!(shown[0], others);
    assert_eq!(shown[1].len(), others.len() + 1);
    assert!(shown[1].contains(&of_a_conversation.to_string()));
    Ok(())
}
