//! `MicrosoftTeams:SyncReactionNotes`, run as the worker runs it, on PostgreSQL with the
//! notes' own hooks, against a local fake of Microsoft Graph and the Bot Framework: a 📌 or a
//! 📣 on a message - or on a reply - in the channel of an incident or an alert saves the
//! message as a note by the person who reacted, once, and says so in its thread; somebody who
//! may not add the note, or whose account is not connected, is told there and nothing is
//! saved; a public reaction on a private incident saves a private note; and the channels take
//! turns, so a job without time for all of them leaves none out for good.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::public_note_approvals::PublicNoteAsks;
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_notifications::workspace_user_groups::TeamsAppCredentials;
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::executors::workspace_reaction_notes::sync_reaction_notes;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const TEAM: &str = "11111111-1111-1111-1111-111111111111";
const INCIDENT_CHANNEL: &str = "19:incident@thread.tacv2";
const ALERT_CHANNEL: &str = "19:alert@thread.tacv2";

/// Microsoft Teams: the messages of each channel, and what the bot said.
#[derive(Default)]
struct Teams {
    messages: Vec<(String, Value)>,
    said: Vec<(String, Value)>,
    /// A job's deadline, which passes as the next channel is read.
    deadline: Option<JobDeadline>,
}

type Fake = Arc<Mutex<Teams>>;

async fn graph(
    State(teams): State<Fake>,
    Path(path): Path<String>,
    RawQuery(query): RawQuery,
) -> Json<Value> {
    let mut teams = teams.lock();
    if let Some(deadline) = teams.deadline.take() {
        deadline.end(DeadlineReason::Timeout("The time is up.".to_string()));
    }
    let messages: Vec<&Value> = teams
        .messages
        .iter()
        .filter(|(channel, _)| path == format!("teams/{TEAM}/channels/{channel}/messages"))
        .map(|(_, message)| message)
        .collect();
    // The replies come with their messages only when they are asked for.
    let is_asked = query.as_deref() == Some("$top=50&$expand=replies");
    Json(json!({ "value": if is_asked { messages } else { Vec::new() } }))
}

async fn activity(
    State(teams): State<Fake>,
    Path(conversation): Path<String>,
    body: Bytes,
) -> Json<Value> {
    let said = serde_json::from_slice(&body).unwrap_or_default();
    teams.lock().said.push((conversation, said));
    Json(json!({ "id": "activity-1" }))
}

async fn start(teams: &Fake) -> TestResult<String> {
    let app = Router::new()
        .route(
            "/{tenant}/oauth2/v2.0/token",
            post(|| async { Json(json!({ "access_token": "a.b.c", "expires_in": 3600 })) }),
        )
        .route("/v1.0/{*path}", get(graph))
        .route(
            "/v3/conversations/{conversation}/activities",
            post(activity),
        )
        .with_state(Arc::clone(teams));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(base)
}

#[derive(Clone)]
struct World {
    pool: PgPool,
    service: Arc<PgService>,
    deps: ExecutorDeps,
    teams: Fake,
    /// Where the fake of Microsoft Teams answers.
    base: String,
    project: Uuid,
    incident: Uuid,
    alert: Uuid,
    /// A project member who may add notes, and one who may only read.
    ada: Uuid,
    bob: Uuid,
}

impl World {
    /// The same installation, in another project.
    async fn in_another_project(&self, channel: &str) -> TestResult<Self> {
        let channels = [("Incident", channel)];
        let (project, records) =
            connected_project(&self.pool, &self.service, &self.base, &channels).await?;
        Ok(Self {
            project,
            incident: records[0],
            alert: Uuid::nil(),
            ..self.clone()
        })
    }

    async fn person(&self, name: &str, permission: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified", "version")
               VALUES ($1, $2, $3, $4, TRUE, 1)"#,
        )
        .bind(id)
        .bind(format!("{}@acme.test", id.simple()))
        .bind(name)
        .bind(id.simple().to_string())
        .execute(&self.pool)
        .await?;
        self.join(id, permission).await?;
        Ok(id)
    }

    /// Makes a person a member of the project, in a team of their own.
    async fn join(&self, user: Uuid, permission: &str) -> TestResult {
        let team = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, $3, $4, 1)"#,
        )
        .bind(team)
        .bind(self.project)
        .bind(format!("Team {}", team.simple()))
        .bind(team.simple().to_string())
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
               VALUES ($1, $2, $3, $4, TRUE, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project)
        .bind(team)
        .bind(user)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "version")
               VALUES ($1, $2, $3, $4, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project)
        .bind(team)
        .bind(permission)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Connects a person's Microsoft Teams account, `aad`.
    async fn link(&self, user: Uuid, aad: &str) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "WorkspaceUserAuthToken" ("_id", "projectId", "userId", "workspaceType",
                   "workspaceUserId", "authToken", "miscData", "version")
               VALUES ($1, $2, $3, 'MicrosoftTeams', $4, 'token', '{}', 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project)
        .bind(user)
        .bind(aad)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    fn post(&self, channel: &str, message: Value) {
        self.teams
            .lock()
            .messages
            .push((channel.to_string(), message));
    }

    async fn run(&self) -> TestResult<u64> {
        Ok(sync_reaction_notes(&self.deps, &JobDeadline::none()).await?)
    }

    /// The notes of a table: the note, who wrote it, its message, and when it was posted.
    async fn notes(&self, table: &str) -> TestResult<Vec<(String, Option<Uuid>, Value, Value)>> {
        let sql = format!(
            r#"SELECT "note", "createdByUserId", "postedFromSlackMessageId", "savedFromChatMessage"
               FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt""#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(self.project)
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|row| {
                Ok((
                    row.try_get("note")?,
                    row.try_get("createdByUserId")?,
                    json!(row.try_get::<Option<String>, _>("postedFromSlackMessageId")?),
                    row.try_get::<Option<Value>, _>("savedFromChatMessage")?
                        .unwrap_or_default(),
                ))
            })
            .collect()
    }

    /// When the one entry `event` of a record's feed says that it happened.
    async fn filed_at(&self, kind: &str, record: Uuid, event: &str) -> TestResult<DateTime<Utc>> {
        let sql = format!(
            r#"SELECT "postedAt" FROM "{kind}Feed" WHERE "{of}Id" = $1 AND "{of}FeedEventType" = $2"#,
            of = kind.to_lowercase(),
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(record)
            .bind(event)
            .fetch_one(&self.pool)
            .await?)
    }

    /// What the bot said, with the conversation it said it in.
    fn said(&self) -> Vec<(String, String)> {
        self.teams
            .lock()
            .said
            .iter()
            .map(|(conversation, said)| {
                let card = said.pointer("/attachments/0/content/body/0/text");
                let text = card.or_else(|| said.get("text")).and_then(Value::as_str);
                (conversation.clone(), text.unwrap_or_default().to_string())
            })
            .collect()
    }
}

fn at(when: DateTime<Utc>) -> String {
    when.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn reaction(emoji: &str, aad: &str, name: &str, when: DateTime<Utc>) -> Value {
    json!({
        "reactionType": emoji, "createdDateTime": at(when),
        "user": { "user": { "id": aad, "displayName": name } }
    })
}

fn message(id: &str, html: &str, posted: DateTime<Utc>, reactions: &[Value]) -> Value {
    json!({
        "id": id, "messageType": "message", "createdDateTime": at(posted),
        "from": { "user": { "id": "aad-carol", "displayName": "Carol (Vendor)" } },
        "body": { "contentType": "html", "content": html },
        "reactions": reactions, "replies": []
    })
}

/// A project connected to Microsoft Teams, with an open record of each kind in its channel.
async fn connected_project(
    pool: &PgPool,
    service: &PgService,
    base: &str,
    channels: &[(&str, &str)],
) -> TestResult<(Uuid, Vec<Uuid>)> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Acme', $2, 1)"#,
    )
    .bind(project)
    .bind(project.simple().to_string())
    .execute(pool)
    .await?;
    let mut records = Vec::new();
    for &(kind, channel) in channels {
        let lower = kind.to_lowercase();
        let (state, severity, record) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        for (table, id) in [("State", state), ("Severity", severity)] {
            // An alert's state has no slug.
            let slug = if (kind, table) == ("Alert", "State") {
                ""
            } else {
                r#", "slug""#
            };
            let sql = format!(
                r#"INSERT INTO "{kind}{table}" ("_id", "projectId", "name", "color", "order", "version"{slug})
                   VALUES ($1, $2, 'Open', '#000000', 1, 1{value})"#,
                value = if slug.is_empty() { "" } else { ", $3" },
            );
            let mut insert = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(id).bind(project);
            if !slug.is_empty() {
                insert = insert.bind(id.simple().to_string());
            }
            insert.execute(pool).await?;
        }
        let sql = format!(
            r#"INSERT INTO "{kind}" ("_id", "projectId", "title", "description", "{lower}Number",
                   "{lower}NumberWithPrefix", "{lower}SeverityId", "current{kind}StateId",
                   "postUpdatesToWorkspaceChannels", "createdAt", "updatedAt", "version"{slug})
               VALUES ($1, $2, 'Checkout is down', '', 7, '{prefix}-7', $3, $4, $5, NOW(), NOW(), 1{own})"#,
            prefix = if kind == "Incident" { "INC" } else { "ALT" },
            // Only an incident has a slug.
            slug = if kind == "Incident" {
                r#", "slug""#
            } else {
                ""
            },
            own = if kind == "Incident" {
                format!(", 'checkout-{}'", record.simple())
            } else {
                String::new()
            },
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(record)
            .bind(project)
            .bind(severity)
            .bind(state)
            .bind(json!([{
                "id": channel, "name": lower, "workspaceType": "MicrosoftTeams", "teamId": TEAM,
                "notificationRuleId": Uuid::new_v4().to_string()
            }]))
            .execute(pool)
            .await?;
        records.push(record);
    }
    let mut connection = Map::new();
    connection.insert("projectId".into(), json!(project.to_string()));
    connection.insert("workspaceType".into(), json!("MicrosoftTeams"));
    connection.insert("workspaceProjectId".into(), json!("acme-tenant"));
    connection.insert("authToken".into(), json!("old.graph.token"));
    connection.insert(
        "miscData".into(),
        json!({ "botId": "app-1", "installedTeams": { "t": {
            "graphTeamId": TEAM, "teamsThreadId": "19:team", "name": "Ops", "serviceUrl": base
        }}}),
    );
    service
        .create(
            find_table("WorkspaceProjectAuthToken").ok_or("the table")?,
            connection,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    Ok((project, records))
}

/// A project connected to Microsoft Teams, with an open incident and an open alert, each with
/// its own channel.
async fn world() -> TestResult<Option<(ou_testkit::TestPgDatabase, World)>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let teams = Fake::default();
    let base = start(&teams).await?;
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let channels = [("Incident", INCIDENT_CHANNEL), ("Alert", ALERT_CHANNEL)];
    let (project, records) = connected_project(&pool, &service, &base, &channels).await?;
    let mut client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    client.sign_in_origin_override = Some(base.clone());
    client.graph_origin_override = Some(base.clone());
    let posts = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&service))
        .with_teams_client(client)
        .with_teams_app(TeamsAppCredentials {
            client_id: Some("app-1".to_string()),
            client_secret: Some("secret".to_string()),
            tenant_id: Some("bot-tenant".to_string()),
        });
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let deps = ExecutorDeps::new(pool.clone(), Arc::clone(&service), cache.clone())
        .with_workspace_bot_posts(posts)
        .with_claims(cache);
    let mut world = World {
        pool,
        service,
        deps,
        teams,
        base,
        project,
        incident: records[0],
        alert: records[1],
        ada: Uuid::nil(),
        bob: Uuid::nil(),
    };
    world.ada = world.person("Ada Lovelace", "ProjectMember").await?;
    world.bob = world.person("Bob", "Viewer").await?;
    world.link(world.ada, "aad-ada").await?;
    world.link(world.bob, "aad-bob").await?;
    Ok(Some((db, world)))
}

#[tokio::test]
async fn a_pin_and_a_megaphone_save_the_message_once_by_whoever_reacted() -> TestResult {
    let (_db, w) = ou_testkit::or_skip!(world().await?);
    let now = Utc::now();
    let posted = now - Duration::minutes(30);
    let pin = |minutes: i64| reaction("📌", "aad-ada", "Ada", now - Duration::minutes(minutes));
    let mut thread = message(
        "100",
        "<p>Rolling <b>back</b></p>",
        posted,
        &[pin(2), pin(1)],
    );
    thread["replies"] = json!([message(
        "101",
        "<p>Fixed for everyone</p>",
        posted,
        &[reaction("📣", "aad-ada", "Ada", now - Duration::minutes(1))]
    )]);
    thread["replies"][0]["replyToId"] = json!("100");
    w.post(INCIDENT_CHANNEL, thread);
    w.post(
        ALERT_CHANNEL,
        message("200", "<p>CPU is fine</p>", posted, &[pin(1)]),
    );

    assert_eq!(w.run().await?, 3);

    // As Ada, from the message, naming who wrote it as Microsoft Teams does.
    let from = json!({
        "workspaceType": "MicrosoftTeams", "authorName": "Carol (Vendor)", "postedAt": at(posted)
    });
    let key = |channel: &str, id: &str| json!(format!("{channel}:{id}"));
    assert_eq!(
        w.notes("IncidentInternalNote").await?,
        [(
            "Rolling **back**".to_string(),
            Some(w.ada),
            key(INCIDENT_CHANNEL, "100"),
            from.clone()
        )]
    );
    assert_eq!(
        w.notes("IncidentPublicNote").await?,
        [(
            "Fixed for everyone".to_string(),
            Some(w.ada),
            key(INCIDENT_CHANNEL, "101"),
            from.clone()
        )]
    );
    assert_eq!(
        w.notes("AlertInternalNote").await?,
        [(
            "CPU is fine".to_string(),
            Some(w.ada),
            key(ALERT_CHANNEL, "200"),
            from
        )]
    );
    // A private note stands in the timeline where its message was posted, the public one where it
    // was saved.
    for (kind, record) in [("Incident", w.incident), ("Alert", w.alert)] {
        let filed_at = w.filed_at(kind, record, "PrivateNote").await?;
        assert_eq!(at(filed_at), at(posted), "{kind}");
    }
    let filed_at = w.filed_at("Incident", w.incident, "PublicNote").await?;
    assert!(filed_at > now - Duration::minutes(1), "{filed_at}");
    // Each is confirmed in the thread of its message.
    let said = w.said();
    let thread = format!("{INCIDENT_CHANNEL};messageid=100");
    assert!(
        said.contains(&(
            thread.clone(),
            format!(
                "✅ Saved as a **private note** on [Incident INC-7](http://localhost/dashboard/{}/incidents/{}).",
                w.project, w.incident
            )
        )),
        "{said:?}"
    );
    assert!(
        said.iter()
            .any(|(conversation, text)| *conversation == thread
                && text.contains("**public note**")
                && text.ends_with("It is shown on the status page.")),
        "{said:?}"
    );
    assert_eq!(said.len(), 3);

    // Read again a minute later: nothing more is saved or said.
    assert_eq!(w.run().await?, 0);
    assert_eq!(w.said().len(), 3);
    // Somebody else pins the same message: it is a note already.
    w.teams.lock().messages[0].1["reactions"] = json!([reaction("📌", "aad-ada", "Ada", now)]);
    assert_eq!(w.run().await?, 0);
    assert_eq!(w.notes("IncidentInternalNote").await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn whoever_may_not_add_the_note_is_told_and_nothing_is_saved() -> TestResult {
    let (_db, w) = ou_testkit::or_skip!(world().await?);
    let now = Utc::now();
    let by = |aad: &str, name: &str, minutes: i64| {
        reaction("📌", aad, name, now - Duration::minutes(minutes))
    };
    w.post(
        INCIDENT_CHANNEL,
        message(
            "100",
            "<p>Rolling back</p>",
            now - Duration::hours(1),
            &[
                by("aad-bob", "Bob", 1),
                by("aad-dan", "Dan <at>", 1),
                // An hour ago: nobody is told anything about it any more.
                by("aad-eve", "Eve", 60),
            ],
        ),
    );

    assert_eq!(w.run().await?, 0);

    assert!(w.notes("IncidentInternalNote").await?.is_empty());
    let said = w.said();
    assert_eq!(said.len(), 2, "{said:?}");
    let told = |name: &str| {
        said.iter()
            .map(|(_, text)| text.as_str())
            .find(|text| text.starts_with(&format!("<at>{name}</at>")))
            .unwrap_or_default()
    };
    assert!(
        told("Bob").contains("You do not have permission to add a private note to this incident."),
        "{said:?}"
    );
    assert!(
        told("Dan at").contains(
            "**Connect your Microsoft Teams account to save the message you reacted to as a private note on this incident.**"
        ),
        "{said:?}"
    );
    let card = w.teams.lock().said.last().map(|(_, said)| said.clone());
    let connect = card
        .as_ref()
        .and_then(|card| card.pointer("/attachments/0/content/actions/0/url"))
        .and_then(Value::as_str);
    assert_eq!(
        connect,
        Some(
            format!(
                "http://localhost/dashboard/{}/user-settings/microsoft-teams-integration?connectAccount=true",
                w.project
            )
            .as_str()
        )
    );

    // Asked once. Once Dan's account is connected, the next look saves his message.
    assert_eq!(w.run().await?, 0);
    assert_eq!(w.said().len(), 2);
    let dan = w.person("Dan", "ProjectMember").await?;
    w.link(dan, "aad-dan").await?;
    assert_eq!(w.run().await?, 1);
    let notes = w.notes("IncidentInternalNote").await?;
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].1, Some(dan));
    Ok(())
}

/// A connected account acts as the member it belongs to in the project now, as in every chat
/// action: somebody whose invitation is not accepted, or who is blocked, saves nothing and is
/// told why.
#[tokio::test]
async fn somebody_who_may_not_act_in_the_project_now_saves_nothing_and_is_told_why() -> TestResult {
    let (_db, w) = ou_testkit::or_skip!(world().await?);
    let now = Utc::now();
    let eve = w.person("Eve", "ProjectMember").await?;
    w.link(eve, "aad-eve").await?;
    sqlx::query(r#"UPDATE "TeamMember" SET "hasAcceptedInvitation" = FALSE WHERE "userId" = $1"#)
        .bind(eve)
        .execute(&w.pool)
        .await?;
    let frank = w.person("Frank", "ProjectMember").await?;
    w.link(frank, "aad-frank").await?;
    sqlx::query(r#"UPDATE "User" SET "isBlocked" = TRUE WHERE "_id" = $1"#)
        .bind(frank)
        .execute(&w.pool)
        .await?;
    w.post(
        INCIDENT_CHANNEL,
        message(
            "100",
            "<p>Rolling back</p>",
            now - Duration::minutes(5),
            &[
                reaction("📌", "aad-eve", "Eve", now - Duration::minutes(2)),
                reaction("📌", "aad-frank", "Frank", now - Duration::minutes(1)),
            ],
        ),
    );

    assert_eq!(w.run().await?, 0);

    assert!(w.notes("IncidentInternalNote").await?.is_empty());
    let said = w.said();
    assert_eq!(said.len(), 2, "{said:?}");
    let told = |name: &str| {
        said.iter()
            .map(|(_, text)| text.as_str())
            .find(|text| text.starts_with(&format!("<at>{name}</at>")))
            .unwrap_or_default()
    };
    assert!(
        told("Eve").contains("Your OneUptime account is not a member of this project. Ask a Project Admin to invite you, then try again."),
        "{said:?}"
    );
    assert!(
        told("Frank").contains("Your account has been blocked. Please contact your administrator."),
        "{said:?}"
    );
    // Told once: the next look leaves them be.
    assert_eq!(w.run().await?, 0);
    assert_eq!(w.said().len(), 2);
    Ok(())
}

/// While Incidents is switched off on the server, a message that is pinned in an incident's
/// channel is not saved: whoever pinned it is told so, connected or not.
#[tokio::test]
async fn a_pin_about_a_product_that_is_switched_off_saves_nothing_in_microsoft_teams() -> TestResult
{
    let (_db, mut w) = ou_testkit::or_skip!(world().await?);
    let products = ServerProducts::new(Arc::clone(&w.service), "monitors", false);
    let service = (*w.service).clone().with_server_products(products);
    w.deps.service = Arc::new(service);
    let now = Utc::now();
    w.post(
        INCIDENT_CHANNEL,
        message(
            "100",
            "<p>Rolling back</p>",
            now - Duration::minutes(5),
            &[
                reaction("📌", "aad-ada", "Ada", now - Duration::minutes(2)),
                reaction("📌", "aad-zoe", "Zoe", now - Duration::minutes(1)),
            ],
        ),
    );

    assert_eq!(w.run().await?, 0);

    assert!(w.notes("IncidentInternalNote").await?.is_empty());
    let said = w.said();
    assert_eq!(said.len(), 2, "{said:?}");
    for (_, text) in &said {
        let off = "Incidents is switched off on this server. A server admin can switch";
        assert!(text.contains(off), "{said:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_megaphone_on_a_private_incident_saves_a_private_note_and_says_so() -> TestResult {
    let (_db, w) = ou_testkit::or_skip!(world().await?);
    let now = Utc::now();
    sqlx::query(r#"UPDATE "Incident" SET "isPrivate" = TRUE WHERE "_id" = $1"#)
        .bind(w.incident)
        .execute(&w.pool)
        .await?;
    // Ada owns it, so she may read it and add to it.
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerUser" ("_id", "projectId", "incidentId", "userId", "isOwnerNotified", "version")
           VALUES ($1, $2, $3, $4, TRUE, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .bind(w.incident)
    .bind(w.ada)
    .execute(&w.pool)
    .await?;
    w.post(
        INCIDENT_CHANNEL,
        message(
            "100",
            "<p>The breach is contained</p>",
            now,
            &[reaction("📣", "aad-ada", "Ada", now)],
        ),
    );
    // An alert has no public notes: a 📣 there means nothing.
    w.post(
        ALERT_CHANNEL,
        message(
            "200",
            "<p>hi</p>",
            now,
            &[reaction("📣", "aad-ada", "Ada", now)],
        ),
    );

    assert_eq!(w.run().await?, 1);

    assert!(w.notes("IncidentPublicNote").await?.is_empty());
    assert_eq!(w.notes("IncidentInternalNote").await?.len(), 1);
    assert!(w.notes("AlertInternalNote").await?.is_empty());
    let said = w.said();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0]
            .1
            .ends_with("The incident is private, so public notes cannot be added to it."),
        "{said:?}"
    );
    assert_ne!(w.alert, w.incident);
    Ok(())
}

/// A public note that has to be approved is not on the status page yet: the thread is told so,
/// and whom it waits for.
#[tokio::test]
async fn a_public_note_that_waits_for_approval_says_for_whom_in_microsoft_teams() -> TestResult {
    let (_db, mut w) = ou_testkit::or_skip!(world().await?);
    let asks = PublicNoteAsks::from_executor_deps(&w.deps);
    w.deps = w.deps.with_public_note_approvals(Arc::new(asks));
    let is_asked = r#"UPDATE "Project" SET "requireApprovalForIncidentPublicNotes" = TRUE"#;
    sqlx::query(is_asked).execute(&w.pool).await?;
    let mut step = Map::new();
    step.insert("projectId".into(), json!(w.project));
    step.insert("eventType".into(), json!("Incident"));
    step.insert("name".into(), json!("Legal"));
    step.insert("approverUsers".into(), json!([{ "_id": w.bob }]));
    let steps = find_table("PublicNoteApprovalStep").ok_or("the table")?;
    w.service
        .create(steps, step, &InteractionProps::root(), Vec::new())
        .await?;
    let now = Utc::now();
    let announced = [reaction("📣", "aad-ada", "Ada", now)];
    let said = message("100", "<p>We are on it</p>", now, &announced);
    w.post(INCIDENT_CHANNEL, said);

    assert_eq!(w.run().await?, 1);

    let said = w.said();
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(
        said[0].1,
        format!(
            "⏳ Saved as a **public note** on [Incident INC-7](http://localhost/dashboard/{}/incidents/{}) and sent for approval: it is shown on the status page once it is approved. It waits for Legal: Bob.",
            w.project, w.incident
        )
    );
    Ok(())
}

/// A run that is out of time leaves the channels it did not read to the next, of the project it
/// stopped in and of all the others.
#[tokio::test]
async fn the_channels_of_every_project_have_their_turn() -> TestResult {
    let (_db, w) = ou_testkit::or_skip!(world().await?);
    let mut worlds = vec![w.clone()];
    let mut channels = vec![INCIDENT_CHANNEL, ALERT_CHANNEL];
    for channel in ["19:second@thread.tacv2", "19:third@thread.tacv2"] {
        let other = w.in_another_project(channel).await?;
        other.join(w.ada, "ProjectMember").await?;
        other.link(w.ada, "aad-ada").await?;
        worlds.push(other);
        channels.push(channel);
    }
    let now = Utc::now();
    let pin = |channel: &str, id: &str| {
        let pinned = [reaction("📌", "aad-ada", "Ada", now)];
        w.post(channel, message(id, "<p>Rolling back</p>", now, &pinned));
    };
    for channel in &channels {
        pin(channel, "100");
    }

    // Each run has time for one of the four channels.
    for run in 1..=channels.len() {
        let deadline = JobDeadline::none();
        w.teams.lock().deadline = Some(deadline.clone());
        let saved = sync_reaction_notes(&w.deps, &deadline).await?;
        assert_eq!(saved, 1, "run {run}");
    }
    for world in &worlds {
        assert_eq!(world.notes("IncidentInternalNote").await?.len(), 1);
    }
    assert_eq!(w.notes("AlertInternalNote").await?.len(), 1);

    // One with time for all of them reads each once.
    for channel in &channels {
        pin(channel, "101");
    }
    assert_eq!(w.run().await?, 4);
    Ok(())
}

/// What somebody writes themselves cannot say it came from a chat message: only the notes
/// OneUptime saves from one do.
#[tokio::test]
async fn a_note_written_by_hand_cannot_claim_a_chat_message() -> TestResult {
    let (_db, w) = ou_testkit::or_skip!(world().await?);
    let props = ou_base_api::pg_auth::props_of_person_in_project(
        &w.pool,
        &w.ada.to_string(),
        &w.project.to_string(),
    )
    .await?;
    let table = find_table("IncidentInternalNote").ok_or("the table")?;
    let by_hand = |extra: &[(&str, Value)]| {
        let mut note = Map::new();
        note.insert("projectId".into(), json!(w.project.to_string()));
        note.insert("incidentId".into(), json!(w.incident.to_string()));
        note.insert("note".into(), json!("By hand"));
        for (column, value) in extra {
            note.insert((*column).into(), value.clone());
        }
        ou_db_pg::CreateBy::new(note, props.clone())
    };
    let claimed = json!({ "workspaceType": "MicrosoftTeams", "authorName": "The CEO" });

    // What a create carries beside the note is not taken for it.
    let mut create = by_hand(&[]);
    create
        .misc_data_props
        .insert("savedFromChatMessage".into(), claimed.clone());
    w.service.create_with(table, create).await?;
    // Nor is the message a note was saved from, named by the note itself.
    w.service
        .create_with(
            table,
            by_hand(&[(
                "postedFromSlackMessageId",
                json!(format!("{INCIDENT_CHANNEL}:100")),
            )]),
        )
        .await?;
    // And who wrote that message is refused outright: only OneUptime writes it.
    assert!(w
        .service
        .create_with(table, by_hand(&[("savedFromChatMessage", claimed)]))
        .await
        .is_err());

    let notes = w.notes("IncidentInternalNote").await?;
    assert_eq!(notes.len(), 2);
    for note in &notes {
        assert_eq!((&note.2, &note.3), (&Value::Null, &Value::Null));
    }
    Ok(())
}
