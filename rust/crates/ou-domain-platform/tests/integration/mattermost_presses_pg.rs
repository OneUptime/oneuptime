//! What a press under a message in Mattermost does. A team can be connected to several projects: a
//! button acts in the project of the record it is about, whichever of them was connected last
//! (#16942). The forms that a record's message opens ask, write and say what those of Slack and
//! Microsoft Teams do (#16990). A workflow's request for approval is decided for whoever pressed
//! (#18296).

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_platform::dashboards_integrations::MATTERMOST_UNVERIFIED_PRESS;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryOAuthProvider, PlatformConfig, PlatformDomainState,
};
use ou_markdown::{FeedMarkdown, MarkdownText};
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_notifications::chat_members::{ChatMember, ChatRefusal};
use ou_notifications::public_note_approval::{
    encode_public_note_approval_value, public_note_text_digest, PublicNoteApprovalPresses,
    PublicNoteApprovalValue, PublicNoteKind, PublicNotePress, PublicNotePressed,
};
use ou_notifications::workflow_approval::{
    sign_unified_approval_action_payload, WorkflowApprovalPress, WorkflowApprovalPressed,
    WorkflowApprovalPresses, UNIFIED_APPROVAL_APPROVE_ACTION_ID,
    UNIFIED_APPROVAL_DISMISS_ACTION_ID, WORKFLOW_APPROVAL_ENGINE,
};
use ou_notifications::workspace_bot_posts::{
    sign_mattermost_action_context, MattermostAction, MattermostSignedActions,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::matrix_answers_pg::ChatServer;
use crate::common::{router, send_json, TestResult};

const MATTERMOST_TEAM: &str = "team0000000000000000000001";
const CHANNEL: &str = "channel0000000000000000001";
const ADA: &str = "ada00000000000000000000001";
const BOB: &str = "bob00000000000000000000001";

/// A project the Mattermost team is connected to, which people own, each with their account.
fn project_rows(project: Uuid, name: &str, people: &[(Uuid, &str)]) -> String {
    let team = Uuid::new_v4();
    let mut rows = format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ('{project}', 1, '{name}', '{project}');
           INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{team}', 1, '{project}', 'Owners', 'owners-{project}');
           INSERT INTO "TeamPermission" ("version", "projectId", "teamId", "permission", "isBlockPermission")
           VALUES (1, '{project}', '{team}', 'ProjectOwner', false);
           INSERT INTO "WorkspaceProjectAuthToken" ("version", "projectId", "authToken", "workspaceType", "workspaceProjectId", "miscData")
           VALUES (1, '{project}', 'the-token', 'Mattermost', '{MATTERMOST_TEAM}', '{{}}');"#
    );
    for (person, account) in people {
        rows.push_str(&format!(
            r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES (1, '{project}', '{team}', '{person}', true);
               INSERT INTO "WorkspaceUserAuthToken" ("version", "projectId", "userId", "authToken", "workspaceType", "workspaceUserId", "miscData")
               VALUES (1, '{project}', '{person}', 'the-token', 'Mattermost', '{account}', '{{}}');"#
        ));
    }
    rows
}

#[tokio::test]
async fn a_press_in_mattermost_acts_in_the_project_of_its_record() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let [ada, bob, acme, staging] = [(); 4].map(|()| Uuid::new_v4());
    let [severity, created, acknowledged, incident] = [(); 4].map(|()| Uuid::new_v4());
    let people = format!(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ('{ada}', 1, 'Ada Lovelace', 'ada@example.com', 'ada'),
                  ('{bob}', 1, 'Bob Kahn', 'bob@example.com', 'bob');"#
    );
    let incident_of_acme = format!(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('{severity}', 1, '{acme}', 'Critical', 'critical', '#dc2626', 1);
           INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState")
           VALUES ('{created}', 1, '{acme}', 'Created', 'created', '#dc2626', 1, true, false),
                  ('{acknowledged}', 1, '{acme}', 'Acknowledged', 'acknowledged', '#f59e0b', 2, false, true);
           INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "incidentNumber", "incidentNumberWithPrefix", "currentIncidentStateId", "incidentSeverityId")
           VALUES ('{incident}', 1, '{acme}', 'Checkout is down', 'checkout-is-down', 7, 'INC-7', '{created}', '{severity}');"#
    );
    // Staging was connected last.
    for rows in [
        people,
        project_rows(acme, "Acme", &[(ada, ADA)]),
        incident_of_acme,
        project_rows(staging, "Staging", &[(ada, ADA), (bob, BOB)]),
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(rows))
            .execute(&pool)
            .await?;
    }

    let config = PlatformConfig::default();
    let context = sign_mattermost_action_context(
        &config.token_signing_key,
        &MattermostSignedActions {
            team_id: MATTERMOST_TEAM.to_string(),
            channel_id: None,
            actions: vec![MattermostAction {
                action_id: "AcknowledgeIncident".to_string(),
                value: incident.to_string(),
            }],
        },
    )?;
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let app = router(Arc::new(PlatformDomainState::with_components(
        config,
        store,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    )));
    let link = format!("https://oneuptime.com/dashboard/{acme}/incidents/{incident}");
    for (account, answer) in [
        // Bob is in the other project alone.
        (
            BOB,
            format!("🔗 **Connect your Mattermost account in Acme to acknowledge this incident.** Once you're connected, press the button again.\n\n[Connect Mattermost account](https://oneuptime.com/dashboard/{acme}/user-settings/mattermost-integration)"),
        ),
        (
            ADA,
            format!("✅ You acknowledged **[Incident INC-7]({link})**."),
        ),
    ] {
        let press = json!({
            "user_id": account, "team_id": MATTERMOST_TEAM, "channel_id": CHANNEL,
            "context": context,
        });
        let uri = "/api/mattermost/interactive";
        let answered = send_json(&app, Method::POST, uri, &[], &press).await?;
        assert_eq!(answered.status, StatusCode::OK);
        assert_eq!(answered.json()?["ephemeral_text"], answer);
    }
    let moved: Vec<(Uuid, Uuid, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "projectId", "incidentStateId", "createdByUserId" FROM "IncidentStateTimeline""#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(moved, [(acme, acknowledged, Some(ada))]);
    Ok(())
}

/// Stands in for what asks people to approve public notes: Carol approves those of incidents.
#[derive(Debug)]
struct CarolApproves;

#[async_trait::async_trait]
impl PublicNoteApprovalPresses for CarolApproves {
    async fn press(
        &self,
        _member: &ChatMember,
        _value: &PublicNoteApprovalValue,
        _press: PublicNotePress<'_>,
    ) -> Result<PublicNotePressed, ChatRefusal> {
        Err(ChatRefusal::Said("Nobody presses it here.".to_string()))
    }

    async fn is_approval_required(&self, _project_id: Uuid, kind: PublicNoteKind) -> bool {
        kind == PublicNoteKind::Incident
    }

    async fn waits_for(&self, _kind: PublicNoteKind, _note_id: Uuid) -> Option<MarkdownText> {
        let waits_for = "It waits for Legal: Carol.";
        Some(FeedMarkdown::template(&[waits_for], &[]))
    }
}

/// Stands in for what decides the requests of workflows: it keeps who pressed what.
#[derive(Debug, Default)]
struct RecordedRequests(Mutex<Vec<(Uuid, WorkflowApprovalPress)>>);

#[async_trait::async_trait]
impl WorkflowApprovalPresses for RecordedRequests {
    async fn press(
        &self,
        member: &ChatMember,
        press: &WorkflowApprovalPress,
    ) -> Result<WorkflowApprovalPressed, ChatRefusal> {
        self.0.lock().push((member.user_id, press.clone()));
        let title = "Deploy 1.5".to_string();
        Ok(if press.approve {
            WorkflowApprovalPressed::Approved {
                title,
                received: 1,
                required: 2,
            }
        } else {
            WorkflowApprovalPressed::Dismissed { title }
        })
    }
}

/// A record that has a message.
#[derive(Debug, Clone, Copy)]
struct Record {
    /// How the message's buttons name its kind: `ViewAdd{name}Note` asks for a note on it.
    name: &'static str,
    /// What its notes, its timeline and the runs of on-call policies name it by.
    column: &'static str,
    id: Uuid,
}

/// Acme, whose Mattermost server runs on this machine. Ada and Bob own it.
struct Mattermost {
    pool: PgPool,
    service: Arc<PgService>,
    server: ChatServer,
    app: Router,
    /// What its buttons are signed with.
    key: String,
    project: Uuid,
    ada: Uuid,
    bob: Uuid,
    /// What people pressed on the requests of workflows.
    requests: Arc<RecordedRequests>,
}

impl Mattermost {
    async fn over(pool: &PgPool) -> TestResult<Self> {
        Self::on_a_server_with(pool, "everything").await
    }

    /// The same on a server that has only these products switched on.
    async fn on_a_server_with(pool: &PgPool, products: &str) -> TestResult<Self> {
        let [project, ada, bob] = [(); 3].map(|()| Uuid::new_v4());
        let server = ChatServer::start().await?;
        let connection = json!({ "serverUrl": server.address, "accessToken": "the-bot" });
        for rows in [
            format!(
                r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
                   VALUES ('{ada}', 1, 'Ada Lovelace', 'ada@example.com', 'ada'),
                          ('{bob}', 1, 'Bob Kahn', 'bob@example.com', 'bob');"#
            ),
            project_rows(project, "Acme", &[(ada, ADA), (bob, BOB)]),
            format!(
                r#"UPDATE "WorkspaceProjectAuthToken" SET "authToken" = '{connection}',
                       "miscData" = '{{"teamId": "{MATTERMOST_TEAM}"}}';"#
            ),
        ] {
            sqlx::raw_sql(sqlx::AssertSqlSafe(rows))
                .execute(pool)
                .await?;
        }
        let mut hooks = PgHookRegistry::new();
        let base = ModelHookDeps::default().with_postgres(pool.clone());
        register_base_model_hooks(&mut hooks, &base)?;
        let incidents = IncidentsHookDeps::new(false).with_postgres(pool.clone());
        register_model_hooks(&mut hooks, &incidents)?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        ));
        let config = PlatformConfig::default();
        let key = config.token_signing_key.clone();
        let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
        let requests = Arc::new(RecordedRequests::default());
        let state = PlatformDomainState::with_components(
            config,
            store,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
        )
        .with_hooked_service(Arc::clone(&service))
        .with_server_products(ServerProducts::new(Arc::clone(&service), products, false))
        .with_public_note_approvals(Arc::new(CarolApproves))
        .with_workflow_approvals(Arc::clone(&requests) as _);
        let mattermost = Self {
            pool: pool.clone(),
            service,
            server,
            app: router(Arc::new(state)),
            key,
            project,
            ada,
            bob,
            requests,
        };
        for (table, order, name, is) in [
            ("IncidentState", 1, "Created", "isCreatedState"),
            ("IncidentState", 2, "Acknowledged", "isAcknowledgedState"),
            ("IncidentState", 3, "Resolved", "isResolvedState"),
            ("AlertState", 1, "Created", "isCreatedState"),
            ("AlertState", 2, "Acknowledged", "isAcknowledgedState"),
            ("AlertState", 3, "Resolved", "isResolvedState"),
            (
                "ScheduledMaintenanceState",
                1,
                "Scheduled",
                "isScheduledState",
            ),
            ("ScheduledMaintenanceState", 2, "Ongoing", "isOngoingState"),
            ("ScheduledMaintenanceState", 3, "Ended", "isEndedState"),
        ] {
            let state = json!({ "name": name, "order": order, "color": "#dc2626", is: true });
            mattermost.create(table, state).await?;
        }
        Ok(mattermost)
    }

    /// A row of the project's.
    async fn create(&self, table: &str, mut row: Value) -> TestResult<Uuid> {
        row["projectId"] = json!(self.project);
        let row = serde_json::from_value(row)?;
        let table = find_table(table).ok_or("no such table")?;
        let root = InteractionProps::root();
        let created = self.service.create(table, row, &root, Vec::new()).await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        Ok(Uuid::parse_str(id.ok_or("a row without an id")?)?)
    }

    /// An open record of each kind that has a message.
    async fn one_of_each(&self) -> TestResult<[Record; 5]> {
        let severity = |name: &str| json!({ "name": name, "order": 1, "color": "#dc2626" });
        let of_incidents = self
            .create("IncidentSeverity", severity("Critical"))
            .await?;
        let of_alerts = self.create("AlertSeverity", severity("High")).await?;
        let incident = json!({ "title": "Checkout down", "incidentSeverityId": of_incidents });
        let alert = json!({ "title": "Checkout down", "alertSeverityId": of_alerts });
        let in_days = |days: i64| (Utc::now() + Duration::days(days)).to_rfc3339();
        let event = json!({
            "title": "Upgrade", "startsAt": in_days(1), "endsAt": in_days(2),
        });
        Ok([
            Record {
                name: "Incident",
                column: "incidentId",
                id: self.create("Incident", incident.clone()).await?,
            },
            Record {
                name: "Alert",
                column: "alertId",
                id: self.create("Alert", alert.clone()).await?,
            },
            Record {
                name: "IncidentEpisode",
                column: "incidentEpisodeId",
                id: self.create("IncidentEpisode", incident).await?,
            },
            Record {
                name: "AlertEpisode",
                column: "alertEpisodeId",
                id: self.create("AlertEpisode", alert).await?,
            },
            Record {
                name: "ScheduledMaintenance",
                column: "scheduledMaintenanceId",
                id: self.create("ScheduledMaintenance", event).await?,
            },
        ])
    }

    async fn post(&self, path: &str, sent: &Value) -> TestResult<Value> {
        let answered = send_json(&self.app, Method::POST, path, &[], sent).await?;
        assert_eq!(answered.status, StatusCode::OK, "{sent}");
        answered.json()
    }

    /// The form that opens for Ada once she presses `action_id` under a record's message, in a
    /// channel or, with `channel`, in a direct message.
    async fn opens(
        &self,
        action_id: &str,
        record: Uuid,
        channel: Option<&str>,
    ) -> TestResult<Value> {
        let context = sign_mattermost_action_context(
            &self.key,
            &MattermostSignedActions {
                team_id: MATTERMOST_TEAM.to_string(),
                channel_id: channel.map(str::to_string),
                actions: vec![MattermostAction {
                    action_id: action_id.to_string(),
                    value: record.to_string(),
                }],
            },
        )?;
        let press = json!({
            "user_id": ADA, "team_id": MATTERMOST_TEAM, "channel_id": CHANNEL,
            "trigger_id": "the-press", "context": context,
        });
        let answered = self.post("/api/mattermost/interactive", &press).await?;
        assert_eq!(answered, json!({}), "{action_id}");
        let mut asked = self.server.asked_at("/api/v4/actions/dialogs/open");
        assert_eq!(asked.len(), 1, "{action_id}: {asked:?}");
        let mut asked = asked.remove(0);
        assert_eq!(asked["trigger_id"], "the-press");
        Ok(asked["dialog"].take())
    }

    /// What whoever has `account` is told, and nobody else, once they pressed `action_id`, a
    /// button that carries `value`.
    async fn told(&self, account: &str, action_id: &str, value: &str) -> TestResult<Value> {
        let context = sign_mattermost_action_context(
            &self.key,
            &MattermostSignedActions {
                team_id: MATTERMOST_TEAM.to_string(),
                channel_id: None,
                actions: vec![MattermostAction {
                    action_id: action_id.to_string(),
                    value: value.to_string(),
                }],
            },
        )?;
        let press = json!({
            "user_id": account, "team_id": MATTERMOST_TEAM, "channel_id": CHANNEL,
            "context": context,
        });
        let mut answered = self.post("/api/mattermost/interactive", &press).await?;
        Ok(answered["ephemeral_text"].take())
    }

    /// What Mattermost is answered when Ada sends a form with these fields.
    async fn sends(&self, form: &Value, submission: &Value) -> TestResult<Value> {
        let sent = json!({
            "type": "dialog_submission", "callback_id": form["callback_id"],
            "state": form["state"], "user_id": ADA, "team_id": MATTERMOST_TEAM,
            "channel_id": CHANNEL, "submission": submission, "cancelled": false,
        });
        self.post("/api/mattermost/dialog", &sent).await
    }

    /// What Ada alone was shown in the channel since the last look.
    fn whispered(&self) -> Vec<String> {
        let posts = self.server.asked_at("/api/v4/posts/ephemeral");
        let posts = posts.iter().map(|post| {
            assert_eq!(post["user_id"], ADA);
            assert_eq!(post["post"]["channel_id"], CHANNEL);
            post["post"]["message"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        });
        posts.collect()
    }

    /// The rows of `table` about a record: `column`, and who made each.
    async fn made(
        &self,
        table: &str,
        column: &str,
        record: Record,
    ) -> TestResult<Vec<(String, Option<Uuid>)>> {
        let about = record.column;
        let rows = format!(
            r#"SELECT "{column}"::text, "createdByUserId" FROM "{table}"
               WHERE "{about}" = $1 ORDER BY "createdAt""#
        );
        let rows = sqlx::query_as(sqlx::AssertSqlSafe(rows)).bind(record.id);
        Ok(rows.fetch_all(&self.pool).await?)
    }
}

/// The names of a form's fields, and what each is called.
fn fields(form: &Value) -> Vec<(&str, &str)> {
    let fields = form["elements"].as_array().into_iter().flatten();
    fields
        .filter_map(|field| Some((field["name"].as_str()?, field["display_name"].as_str()?)))
        .collect()
}

/// The options of a form's menu, each by what it says and what it is sent as.
fn options<'a>(form: &'a Value, name: &str) -> Vec<(&'a str, &'a str)> {
    let mut fields = form["elements"].as_array().into_iter().flatten();
    let menu = fields.find(|field| field["name"] == name);
    let options = menu.and_then(|menu| menu["options"].as_array());
    let options = options.into_iter().flatten();
    options
        .filter_map(|option| Some((option["text"].as_str()?, option["value"].as_str()?)))
        .collect()
}

/// Approve and Dismiss on the message of a workflow's request decide it for whoever pressed, who
/// is told what came of it. An account that is not connected decides nothing, nor does a value
/// that this installation did not sign.
#[tokio::test]
async fn a_workflows_request_is_decided_for_whoever_pressed_in_mattermost() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mattermost = Mattermost::over(&pool).await?;
    let project = mattermost.project;
    let signed = |action: &str, key: &str| {
        let (project, fingerprint) = (project.to_string(), "f234cfcaec21f161");
        let engine = WORKFLOW_APPROVAL_ENGINE;
        let request = "the-run:ask";
        sign_unified_approval_action_payload(engine, &project, request, action, fingerprint, key)
    };
    let (approve, dismiss) = (
        UNIFIED_APPROVAL_APPROVE_ACTION_ID,
        UNIFIED_APPROVAL_DISMISS_ACTION_ID,
    );
    let key = mattermost.key.as_str();
    let connect = format!("🔗 **Connect your Mattermost account to approve this workflow's request.** Once you're connected, press **Approve** again.\n\n[Connect Mattermost account](https://oneuptime.com/dashboard/{project}/user-settings/mattermost-integration)");
    for (account, action_id, value, told) in [
        (
            "eve00000000000000000000001",
            approve,
            signed("Approve", key),
            connect.as_str(),
        ),
        (
            ADA,
            approve,
            signed("Approve", "the key of another installation"),
            "This button could not be verified, so nothing was decided. Open the workflow in OneUptime instead.",
        ),
        (
            ADA,
            approve,
            signed("Approve", key),
            "✅ You approved **Deploy 1.5**: 1 of 2 approvals. Somebody else has to approve it too before the workflow goes on.",
        ),
        (
            BOB,
            dismiss,
            signed("Dismiss", key),
            "↩️ You dismissed **Deploy 1.5**. The workflow goes on at its **Rejected** output.",
        ),
    ] {
        let answered = mattermost.told(account, action_id, &value).await?;
        assert_eq!(answered, told, "{account}");
    }
    let press = |approve| WorkflowApprovalPress {
        project_id: project,
        approval_id: "the-run:ask".to_string(),
        approve,
        plan_fingerprint: Some("f234cfcaec21f161".to_string()),
    };
    assert_eq!(
        *mattermost.requests.0.lock(),
        [
            (mattermost.ada, press(true)),
            (mattermost.bob, press(false))
        ]
    );
    Ok(())
}

/// Add Note asks which kind of note it is where a record can be on a status page, and adds the
/// one picked for whoever sent the form. The channel shows it: nobody is told it a second time.
#[tokio::test]
async fn a_note_is_added_from_mattermost_to_every_kind_of_record() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mattermost = Mattermost::over(&pool).await?;
    for record in mattermost.one_of_each().await? {
        let opens = format!("ViewAdd{}Note", record.name);
        let form = mattermost.opens(&opens, record.id, None).await?;
        let has_public_notes = !record.name.starts_with("Alert");
        let note = ("note", "Note");
        let (title, asks) = if has_public_notes {
            ("Add Note", vec![("noteType", "Note Type"), note])
        } else {
            ("Add Private Note", vec![note])
        };
        assert_eq!(form["title"], title, "{record:?}");
        assert_eq!(fields(&form), asks, "{record:?}");
        let mut empty = json!({ "note": "  " });
        let mut errors = json!({ "note": "Type a note." });
        if has_public_notes {
            empty["noteType"] = json!(null);
            errors["noteType"] = json!("Pick a note type.");
        }
        assert_eq!(
            mattermost.sends(&form, &empty).await?,
            json!({ "errors": errors })
        );
        let kinds = [("private", "Internal"), ("public", "Public")];
        // A public note of an incident waits for somebody here.
        let kinds = match (has_public_notes, record.name) {
            (false, _) | (_, "Incident") => &kinds[..1],
            _ => &kinds[..],
        };
        for (sent_as, table) in kinds {
            let mut note = json!({ "note": "Rolled **back**" });
            if has_public_notes {
                note["noteType"] = json!(sent_as);
            }
            let form = mattermost.opens(&opens, record.id, None).await?;
            assert_eq!(mattermost.sends(&form, &note).await?, json!({}));
            // What a form did is not done twice.
            let again = json!({ "error": MATTERMOST_UNVERIFIED_PRESS });
            assert_eq!(mattermost.sends(&form, &note).await?, again);
            let table = format!("{}{table}Note", record.name);
            let whose = ("Rolled **back**".to_string(), Some(mattermost.ada));
            assert_eq!(mattermost.made(&table, "note", record).await?, [whose]);
        }
        assert_eq!(mattermost.whispered(), Vec::<String>::new(), "{record:?}");
    }
    Ok(())
}

/// Change State moves a record to a later state, and Execute On-Call Policy starts a policy
/// about it, both for whoever sent the form.
#[tokio::test]
async fn a_record_is_moved_and_paged_about_from_mattermost() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mattermost = Mattermost::over(&pool).await?;
    let policy = mattermost.create("OnCallDutyPolicy", json!({ "name": "Primary" }));
    let policy = policy.await?;
    for record in mattermost.one_of_each().await? {
        let name = record.name;
        if name != "ScheduledMaintenance" {
            let opens = format!("ViewExecute{name}OnCallPolicy");
            let form = mattermost.opens(&opens, record.id, None).await?;
            assert_eq!(form["title"], "Execute On-Call Policy");
            assert_eq!(fields(&form), [("onCallPolicy", "On-Call Policy")]);
            let policies = options(&form, "onCallPolicy");
            let id = policy.to_string();
            assert_eq!(policies, [("Primary", id.as_str())]);
            assert_eq!(
                mattermost
                    .sends(&form, &json!({ "onCallPolicy": "" }))
                    .await?,
                json!({ "errors": { "onCallPolicy": "Pick at least one on-call policy." } })
            );
            let picked = json!({ "onCallPolicy": policy });
            assert_eq!(mattermost.sends(&form, &picked).await?, json!({}));
            let runs = format!(
                r#"SELECT "onCallDutyPolicyId", "triggeredByUserId"
                   FROM "OnCallDutyPolicyExecutionLog" WHERE "triggeredBy{name}Id" = $1"#
            );
            let runs = sqlx::query_as(sqlx::AssertSqlSafe(runs)).bind(record.id);
            let runs: Vec<(Uuid, Option<Uuid>)> = runs.fetch_all(&pool).await?;
            assert_eq!(runs, [(policy, Some(mattermost.ada))], "{name}");
        }

        let opens = format!("ViewChange{name}State");
        let form = mattermost.opens(&opens, record.id, None).await?;
        let asks = fields(&form);
        assert_eq!(asks.len(), 1, "{form}");
        let (field, label) = asks[0];
        assert_eq!(label, "State");
        let later = options(&form, field);
        let names: Vec<&str> = later.iter().map(|(name, _)| *name).collect();
        let expected = match name {
            "ScheduledMaintenance" => ["Ongoing", "Ended"],
            _ => ["Acknowledged", "Resolved"],
        };
        assert_eq!(names, expected);
        assert_eq!(
            mattermost.sends(&form, &json!({ field: null })).await?,
            json!({ "errors": { field: "Pick a state." } })
        );
        let picked = json!({ field: later[1].1 });
        assert_eq!(mattermost.sends(&form, &picked).await?, json!({}));
        let state = match name {
            "Incident" | "IncidentEpisode" => "incidentStateId",
            "ScheduledMaintenance" => "scheduledMaintenanceStateId",
            _ => "alertStateId",
        };
        let timeline = format!("{name}StateTimeline");
        let moved = mattermost.made(&timeline, state, record).await?;
        let there = (later[1].1.to_string(), Some(mattermost.ada));
        assert!(moved.contains(&there), "{name}: {moved:?}");
        assert_eq!(mattermost.whispered(), Vec::<String>::new(), "{name}");
    }
    Ok(())
}

/// While a product is switched off on the server, each button of its records' messages says so to
/// whoever presses it, connected or not, and does nothing else.
#[tokio::test]
async fn a_message_of_a_product_that_is_switched_off_says_so_in_mattermost() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mattermost = Mattermost::on_a_server_with(&pool, "monitors").await?;
    let [incident, alert, ..] = mattermost.one_of_each().await?;
    let states = mattermost.made("IncidentStateTimeline", "incidentStateId", incident);
    let states = states.await?;
    let note = PublicNoteApprovalValue {
        kind: PublicNoteKind::Incident,
        project_id: mattermost.project,
        record_id: incident.id,
        note_id: Uuid::new_v4(),
        submitted_at: "2026-10-03T09:20:00.000Z".to_string(),
        step_id: Uuid::new_v4().to_string(),
        is_final: true,
        is_edit: false,
        text_digest: public_note_text_digest("We are on it."),
    };
    let note = encode_public_note_approval_value(&note, &mattermost.key);
    let (the_incident, the_alert) = (incident.id.to_string(), alert.id.to_string());
    for (action_id, value, product) in [
        ("AcknowledgeIncident", &the_incident, "Incidents"),
        ("ResolveIncident", &the_incident, "Incidents"),
        ("ViewAddIncidentNote", &the_incident, "Incidents"),
        ("ApprovePublicNote", &note, "Incidents"),
        ("AcknowledgeAlert", &the_alert, "Alerts"),
    ] {
        let off = format!("{product} is switched off on this server. A server admin can switch it on in Admin Dashboard > Settings > Products. Nothing was deleted.");
        for account in [ADA, "fay00000000000000000000001"] {
            let told = mattermost.told(account, action_id, value).await?;
            assert_eq!(told, off, "{action_id} by {account}");
        }
    }
    let still = mattermost.made("IncidentStateTimeline", "incidentStateId", incident);
    assert_eq!(still.await?, states);
    Ok(())
}

/// What whoever sent a form has to know, and the channel does not show, is a post that only they
/// see: a public note that waits, one that became private, and that nothing changed. In a direct
/// message, which no channel follows, it is all told.
#[tokio::test]
async fn what_a_form_in_mattermost_did_is_told_where_nothing_shows_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mattermost = Mattermost::over(&pool).await?;
    let [incident, alert, ..] = mattermost.one_of_each().await?;
    let step = json!({
        "eventType": "Incident", "name": "Legal", "approverUsers": [{ "_id": mattermost.bob }],
        "approverTeams": [],
    });
    mattermost.create("PublicNoteApprovalStep", step).await?;
    sqlx::query(r#"UPDATE "Project" SET "requireApprovalForIncidentPublicNotes" = TRUE"#)
        .execute(&pool)
        .await?;
    let link = |path: &str, record: Record| {
        let project = mattermost.project;
        format!(
            "https://oneuptime.com/dashboard/{project}/{path}/{}",
            record.id
        )
    };
    let the_incident = format!("**[Incident #1]({})**", link("incidents", incident));

    let opens = "ViewAddIncidentNote";
    let form = mattermost.opens(opens, incident.id, None).await?;
    let form_from_before = mattermost.opens(opens, incident.id, None).await?;
    let kinds = options(&form, "noteType");
    assert_eq!(
        kinds[0],
        (
            "Public Note (Posted on Status Page once approved)",
            "public"
        )
    );
    let note = json!({ "noteType": "public", "note": "We are on it." });
    assert_eq!(mattermost.sends(&form, &note).await?, json!({}));
    assert_eq!(
        mattermost.whispered(),
        [format!("⏳ Sent for approval: your public note on {the_incident} is published on status pages once it is approved. It waits for Legal: Carol.")]
    );
    let is_published = mattermost.made("IncidentPublicNote", "isPublished", incident);
    assert_eq!(
        is_published.await?,
        [("false".to_string(), Some(mattermost.ada))]
    );

    let owns = json!({ "incidentId": incident.id, "userId": mattermost.ada });
    mattermost.create("IncidentOwnerUser", owns).await?;
    sqlx::query(r#"UPDATE "Incident" SET "isPrivate" = TRUE"#)
        .execute(&pool)
        .await?;
    // The form from before still offers a public note.
    let sent = mattermost.sends(&form_from_before, &note).await?;
    assert_eq!(sent, json!({}));
    assert_eq!(
        mattermost.whispered(),
        [format!("📄 You added a private note to {the_incident}. The incident is private, so public notes cannot be added to it.")]
    );
    let form = mattermost.opens(opens, incident.id, None).await?;
    assert_eq!(form["title"], "Add Private Note");
    assert_eq!(fields(&form), [("note", "Note")]);
    assert_eq!(
        form["introduction_text"],
        "🔒 This incident is private, so this note is private too: only the people who can see the incident can read it."
    );

    let opens = "ViewChangeIncidentSeverity";
    let form = mattermost.opens(opens, incident.id, None).await?;
    assert_eq!(fields(&form), [("incidentSeverity", "Incident Severity")]);
    let has = form["elements"][0]["default"].clone();
    let as_it_is = json!({ "incidentSeverity": has });
    assert_eq!(mattermost.sends(&form, &as_it_is).await?, json!({}));
    assert_eq!(
        mattermost.whispered(),
        [format!(
            "{the_incident} is already **Critical**. Nothing changed."
        )]
    );

    let form = mattermost.opens("ViewAddAlertNote", alert.id, Some(CHANNEL));
    let form = form.await?;
    let note = json!({ "note": "Looking." });
    // It stays open where nothing came of it, and is sent once more.
    sqlx::query(r#"UPDATE "Alert" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(alert.id)
        .execute(&pool)
        .await?;
    let refused = mattermost.sends(&form, &note).await?;
    let is_said = refused["error"].is_string() && refused["error"] != MATTERMOST_UNVERIFIED_PRESS;
    assert!(is_said, "{refused}");
    sqlx::query(r#"UPDATE "Alert" SET "deletedAt" = NULL WHERE "_id" = $1"#)
        .bind(alert.id)
        .execute(&pool)
        .await?;
    assert_eq!(mattermost.sends(&form, &note).await?, json!({}));
    assert_eq!(
        mattermost.whispered(),
        [format!(
            "📄 You added a private note to **[Alert #1]({})**.",
            link("alerts", alert)
        )]
    );
    Ok(())
}
