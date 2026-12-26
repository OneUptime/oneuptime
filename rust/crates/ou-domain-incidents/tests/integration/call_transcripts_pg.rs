//! Incidents' call transcripts on PostgreSQL, against a local fake of Zoom and Slack: a call
//! started for a project that records its calls has its transcript got once it is over, read by
//! OneUptime AI, and posted; it is asked about on Node's schedule until the answer is final; and
//! all of it is taken back when a person asks, or when the sign-in it was read through is
//! removed.

use std::collections::VecDeque;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{Method, Request, StatusCode};
use axum::routing::{any, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceChannelNameSource, WorkspaceChannelsCreated,
    WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessagesOfMany, WorkspaceMessaging,
    WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel, WorkspaceType,
    WorkspaceUpdateKind,
};
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::call_transcripts::fetch::FetchOutcome;
use ou_domain_incidents::call_transcripts::providers::TranscriptProviders;
use ou_domain_incidents::call_transcripts::{
    text, CallTranscriptParts, CallTranscripts, ConnectionToken, ConnectionTokens, TokenError,
    TranscriptToSave, UPLOAD_SOURCE,
};
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::postmortem_drafts::PostmortemDrafter;
use ou_domain_incidents::state::{
    AiDraftProvider, CallSummaryOutput, DomainError, DraftRequest, IncidentsDomainState,
    IncidentsSharedParts, ReferenceAiDraftProvider, ReferenceTranscriptProvider, SystemClock,
    UndeliveredNotificationDispatcher,
};
use ou_domain_incidents::{build_router, LiveAiDraftProvider};
use ou_notifications::slack::SlackClient;
use ou_notifications::video_calls::{
    VideoCallCreateHooks, VideoCallProviderEndpoints, INCIDENT_VIDEO_CALL_TABLE,
};
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ACCOUNT: &str = "zoom-account-1";
const VTT: &str = "WEBVTT\n\n1\n00:00:05.000 --> 00:00:09.000\nPriya Shah: The database pool is full.\n\n2\n00:01:10.000 --> 00:01:14.000\nSam Lee: Raising it.\n";
/// [`VTT`] as `IncidentVideoCall.transcript` keeps it.
const KEPT: &str =
    "00:00:05\tPriya Shah\tThe database pool is full.\n00:01:10\tSam Lee\tRaising it.";

/// Zoom's answer about the meeting's recording, the Google Meet spaces asked for, and what
/// Slack was asked to delete.
struct Outside {
    recording: (u16, Value),
    spaces: Vec<Value>,
    slack_answer: Value,
    deleted: Vec<Value>,
}

type Fake = Arc<Mutex<Outside>>;

async fn recording(State(outside): State<Fake>) -> (StatusCode, Json<Value>) {
    let (status, body) = outside.lock().recording.clone();
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::IM_A_TEAPOT),
        Json(body),
    )
}

async fn space(State(outside): State<Fake>, body: Json<Value>) -> Json<Value> {
    outside.lock().spaces.push(body.0);
    Json(json!({ "name": "spaces/abc", "meetingUri": "https://meet.google.com/abc" }))
}

async fn slack(
    State(outside): State<Fake>,
    Path(method): Path<String>,
    body: Json<Value>,
) -> Json<Value> {
    let mut outside = outside.lock();
    if method == "chat.delete" {
        outside.deleted.push(body.0);
    }
    Json(outside.slack_answer.clone())
}

async fn start(outside: &Fake) -> TestResult<String> {
    let app = Router::new()
        // Where a call is started, and where its transcript is asked for.
        .route(
            "/api/users/{user}/meetings",
            post(|| async { Json(json!({ "id": 812, "join_url": "https://zoom.us/j/812" })) }),
        )
        .route("/api/spaces", post(space))
        .route("/zoom/v2/meetings/812/recordings", any(recording))
        .route(
            "/zoom/v2/meetings/812/transcript",
            any(|| async { (StatusCode::NOT_FOUND, Json(json!({}))) }),
        )
        .route("/zoom/files/1.vtt", any(|| async { VTT }))
        .route("/slack/{method}", post(slack))
        .with_state(Arc::clone(outside));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(origin)
}

/// The incident's channels: one in Slack.
#[derive(Debug, Default)]
struct Channels {
    posted: Mutex<Vec<WorkspaceMessage>>,
    /// The calls whose transcript is removed while a message is posted.
    removes: Mutex<Option<(PgPool, Uuid)>>,
}

#[async_trait]
impl WorkspaceMessaging for Channels {
    async fn open_record_channels(
        &self,
        _record: &WorkspaceRecord,
        _name: &WorkspaceChannelNameSource,
        _is_private: bool,
    ) -> WorkspaceChannelsCreated {
        WorkspaceChannelsCreated::default()
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        _record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        Vec::new()
    }

    async fn note_members_not_added(
        &self,
        _record: &WorkspaceRecord,
        _members: &[ChannelMembersNotAdded],
    ) {
    }

    async fn post_message(&self, message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        self.posted.lock().push(message.clone());
        let removes = self.removes.lock().clone();
        if let Some((pool, call_id)) = removes {
            let removed = sqlx::query(
                r#"UPDATE "IncidentVideoCall" SET "transcript" = NULL, "transcriptAddedAt" = NULL
                   WHERE "_id" = $1"#,
            )
            .bind(call_id)
            .execute(&pool);
            assert!(removed.await.is_ok());
        }
        let mut posted = WorkspacePostedMessage::new(WorkspaceType::Slack, "C0INC42", "171.5");
        posted.channel_name = Some("inc-42".to_string());
        vec![posted]
    }

    async fn post_messages_together(&self, _messages: &WorkspaceMessagesOfMany) {}

    async fn invite_users(
        &self,
        _record: &WorkspaceRecord,
        _user_ids: &[String],
        _reason: WorkspaceInviteReason,
    ) {
    }

    async fn invite_teams(&self, _record: &WorkspaceRecord, _team_ids: &[String]) {}

    async fn archive_record_channels(&self, _record: &WorkspaceRecord, _markdown: &str) {}

    async fn refresh_channel_topic(&self, _record: &WorkspaceRecord) {}

    async fn refresh_announcement_card(&self, _record: &WorkspaceRecord) {}

    fn refresh_on_call_policy_run_message(&self, _execution_log_id: &str) {}

    async fn post_playbook_approval(&self, _approval: &PlaybookApproval) -> usize {
        0
    }

    async fn refresh_playbook_approvals(&self, _project_id: &str, _run_id: &str) {}
}

/// The sign-in's token, or why there is none.
#[derive(Default)]
struct Tokens(Mutex<Option<TokenError>>);

#[async_trait]
impl ConnectionTokens for Tokens {
    async fn token(&self, _connection_id: Uuid) -> Result<ConnectionToken, TokenError> {
        match self.0.lock().clone() {
            Some(error) => Err(error),
            None => Ok(ConnectionToken {
                access_token: "the-token".to_string(),
                api_base_url: None,
            }),
        }
    }
}

/// OneUptime AI out of tokens for the day.
#[derive(Debug)]
struct Refusing;

#[async_trait]
impl AiDraftProvider for Refusing {
    async fn generate_draft(&self, _request: &DraftRequest) -> Result<String, DomainError> {
        Err(DomainError::BadData("Not asked.".to_string()))
    }

    async fn summarize_call_transcript(
        &self,
        _project_id: &str,
        _call_id: &str,
        _transcript: &str,
        _user_id: Option<&str>,
    ) -> Result<CallSummaryOutput, DomainError> {
        Err(DomainError::BadData(
            "This project reached its daily AI token limit.".to_string(),
        ))
    }

    async fn start_code_task(
        &self,
        _project_id: &str,
        _action_item_id: &str,
        _kind: &str,
        _repository_id: &str,
        _instructions: Option<&str>,
    ) -> Result<String, DomainError> {
        Err(DomainError::BadData("Not asked.".to_string()))
    }
}

/// The project's model, which answers every request with [`DRAFT`].
#[derive(Debug, Default)]
struct Drafting {
    asked: Mutex<usize>,
}

/// What [`Drafting`] answers.
const DRAFT: &str = "The checkout's database pool filled up; it was raised.";

#[async_trait]
impl ProjectLlm for Drafting {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        *self.asked.lock() += 1;
        Ok(answered(request.project_id, DRAFT.to_string()))
    }
}

fn answered(project_id: Uuid, content: String) -> AiLogResponse {
    AiLogResponse {
        content,
        tool_calls: None,
        stop_reason: None,
        reasoning: None,
        llm_log_id: Uuid::new_v4(),
        llm_log: LlmLogRecord::new(project_id, LlmLogStatus::Success),
    }
}

/// A model that keeps what it was sent, and answers with the next of its `answers`; an error is
/// what its provider says instead of answering.
#[derive(Debug, Default)]
struct Reader {
    answers: Mutex<VecDeque<Result<String, String>>>,
    sent: Mutex<Vec<AiLogRequest>>,
}

#[async_trait]
impl ProjectLlm for Reader {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let project_id = request.project_id;
        self.sent.lock().push(request);
        let answer = self.answers.lock().pop_front();
        let content = answer
            .unwrap_or_else(|| Err("Asked once too often.".to_string()))
            .map_err(DbError::BadData)?;
        Ok(answered(project_id, content))
    }
}

struct World {
    pool: PgPool,
    service: Arc<PgService>,
    outside: Fake,
    origin: String,
    channels: Arc<Channels>,
    tokens: Arc<Tokens>,
    project: Uuid,
    incident: Uuid,
    connection: Uuid,
    meet: Uuid,
    ana: Uuid,
}

/// A project that records and transcribes its incidents' calls, with a Zoom sign-in, a Slack
/// connection and an incident.
async fn world() -> TestResult<Option<(ou_testkit::TestPgDatabase, World)>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let outside: Fake = Arc::new(Mutex::new(Outside {
        recording: (404, json!({ "code": 3301 })),
        spaces: Vec::new(),
        slack_answer: json!({ "ok": true }),
        deleted: Vec::new(),
    }));
    let origin = start(&outside).await?;
    let mut hooks = PgHookRegistry::new();
    let endpoints = VideoCallProviderEndpoints {
        zoom_api_base_url: format!("{origin}/api"),
        google_meet_api_base_url: format!("{origin}/api"),
        ..VideoCallProviderEndpoints::default()
    };
    hooks.register(
        INCIDENT_VIDEO_CALL_TABLE,
        Arc::new(VideoCallCreateHooks::with_endpoints(endpoints, true)),
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let (project, incident, ana) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (state, severity) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "recordAndTranscribeIncidentCalls", "version")
           VALUES ($1, 'Acme', $2, TRUE, 1)"#,
    )
    .bind(project)
    .bind(project.simple().to_string())
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified", "version")
           VALUES ($1, 'ana@acme.test', 'Ana', $2, TRUE, 1)"#,
    )
    .bind(ana)
    .bind(ana.simple().to_string())
    .execute(&pool)
    .await?;
    for (table, id) in [("IncidentState", state), ("IncidentSeverity", severity)] {
        let sql = format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "name", "slug", "color", "order", "version")
               VALUES ($1, $2, 'Open', $3, '#000000', 1, 1)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(project)
            .bind(id.simple().to_string())
            .execute(&pool)
            .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "incidentNumber",
               "incidentSeverityId", "currentIncidentStateId", "version")
           VALUES ($1, $2, 'Checkout is down', 'checkout', 42, $3, $4, 1)"#,
    )
    .bind(incident)
    .bind(project)
    .bind(severity)
    .bind(state)
    .execute(&pool)
    .await?;
    let secrets = json!({
        "accessToken": "the-token", "refreshToken": "refresh",
        "accessTokenExpiresAt": (Utc::now() + Duration::hours(1)).to_rfc3339(),
        "scope": "meeting:write:meeting cloud_recording:read:list_recording_files"
    });
    let connection = row(json!({
        "projectId": project.to_string(), "name": "Zoom", "provider": "Zoom",
        "authMethod": "OAuth", "connectedAccount": "ana@acme.test",
        "connectedAccountId": ACCOUNT, "config": {}, "secrets": secrets.to_string()
    }));
    let connection = create(&service, "VideoCallConnection", connection).await?;
    let meet = row(json!({
        "projectId": project.to_string(), "name": "Meet", "provider": "GoogleMeet",
        "authMethod": "OAuth", "connectedAccount": "ana@acme.test",
        "connectedAccountId": "google-1", "config": { "accessType": "OPEN" },
        "secrets": secrets.to_string()
    }));
    let meet = create(&service, "VideoCallConnection", meet).await?;
    let slack = row(json!({
        "projectId": project.to_string(), "workspaceType": "Slack",
        "workspaceProjectId": "T1", "authToken": "xoxb-1",
        "miscData": { "teamId": "T1", "botUserId": "B1" }
    }));
    create(&service, "WorkspaceProjectAuthToken", slack).await?;
    let world = World {
        pool,
        service,
        outside,
        origin,
        channels: Arc::new(Channels::default()),
        tokens: Arc::new(Tokens::default()),
        project,
        incident,
        connection,
        meet,
        ana,
    };
    Ok(Some((db, world)))
}

fn row(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(row) => row,
        _ => Map::new(),
    }
}

async fn create(service: &PgService, table: &str, data: Map<String, Value>) -> TestResult<Uuid> {
    let table = find_table(table).ok_or("the table")?;
    let created = service
        .create(table, data, &InteractionProps::root(), Vec::new())
        .await?;
    let id = created.record.get("_id").and_then(Value::as_str);
    Ok(Uuid::parse_str(id.ok_or("an id")?)?)
}

impl World {
    fn transcripts_read_by(&self, ai: Arc<dyn AiDraftProvider>) -> CallTranscripts {
        let slack = SlackClient::new(format!("{}/slack", self.origin), false);
        let posts = WorkspaceBotPosts::new(self.pool.clone(), Arc::clone(&self.service))
            .with_slack_client(slack);
        let parts = CallTranscriptParts {
            ai,
            tokens: self.tokens.clone(),
            providers: TranscriptProviders::at(&self.origin),
            messaging: self.channels.clone(),
            posts,
        };
        CallTranscripts::new(self.pool.clone(), Arc::clone(&self.service), parts)
    }

    fn transcripts(&self) -> CallTranscripts {
        self.transcripts_read_by(Arc::new(ReferenceAiDraftProvider))
    }

    /// Starts a Zoom call on the incident, as the Dashboard does.
    async fn call(&self) -> TestResult<Uuid> {
        self.call_on(self.connection).await
    }

    async fn call_on(&self, connection: Uuid) -> TestResult<Uuid> {
        let call = row(json!({
            "projectId": self.project.to_string(), "incidentId": self.incident.to_string(),
            "videoCallConnectionId": connection.to_string()
        }));
        create(&self.service, "IncidentVideoCall", call).await
    }

    fn recorded(&self) {
        let file = json!({
            "file_type": "TRANSCRIPT", "status": "completed",
            "download_url": format!("{}/zoom/files/1.vtt", self.origin)
        });
        self.outside.lock().recording = (200, json!({ "recording_files": [file] }));
    }

    async fn read(&self, call_id: Uuid) -> TestResult<Value> {
        let sql = r#"SELECT to_jsonb(c) FROM "IncidentVideoCall" c WHERE "_id" = $1"#;
        Ok(sqlx::query_scalar(sql)
            .bind(call_id)
            .fetch_one(&self.pool)
            .await?)
    }

    /// The call once its first reading has ended and what it read is posted.
    async fn once_read(&self, call_id: Uuid) -> TestResult<Value> {
        self.once_posted(call_id, 1).await
    }

    /// The call once a reading has failed, or once `posts` of them have been posted.
    async fn once_posted(&self, call_id: Uuid, posts: usize) -> TestResult<Value> {
        for _ in 0..200 {
            let call = self.read(call_id).await?;
            let kept = call["callSummaryPosts"]["posts"].as_array().map(Vec::len);
            let is_over = call["callSummaryStatus"] == "Failed"
                || (call["callSummaryStatus"] == "Ready" && kept == Some(posts));
            if is_over {
                return Ok(call);
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        Err("the reading did not end".into())
    }

    /// The incident's postmortem.
    async fn postmortem(&self) -> TestResult<String> {
        let note: Option<String> =
            sqlx::query_scalar(r#"SELECT "postmortemNote" FROM "Incident" WHERE "_id" = $1"#)
                .bind(self.incident)
                .fetch_one(&self.pool)
                .await?;
        Ok(note.unwrap_or_default())
    }

    /// The incident's feed: what each entry is, what it says and who did it.
    async fn feed(&self) -> TestResult<Vec<(String, String, Option<Uuid>)>> {
        Ok(sqlx::query_as(
            r#"SELECT "incidentFeedEventType", "feedInfoInMarkdown", "userId" FROM "IncidentFeed"
               WHERE "incidentId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt""#,
        )
        .bind(self.incident)
        .fetch_all(&self.pool)
        .await?)
    }
}

fn minutes(minutes: i64) -> Duration {
    Duration::minutes(minutes)
}

#[tokio::test]
async fn a_recorded_call_has_its_transcript_got_read_and_posted_by_itself() -> TestResult {
    let (_db, w) = ou_testkit::or_skip!(world().await?);
    let call_id = w.call().await?;
    let transcripts = w.transcripts();
    let always = || true;
    w.recorded();

    // Ten minutes after it started, and not before.
    let now = Utc::now();
    let call = w.read(call_id).await?;
    assert_eq!(call["transcriptFetchStatus"], "Waiting", "{call}");
    assert!(transcripts
        .fetch_due(now + minutes(9), always)
        .await?
        .is_empty());
    let outcomes = transcripts.fetch_due(now + minutes(11), always).await?;
    assert_eq!(outcomes, [FetchOutcome::Found]);

    let call = w.once_read(call_id).await?;
    assert_eq!(call["transcript"], KEPT);
    assert_eq!(call["transcriptSource"], "Provider");
    assert_eq!(
        call["transcriptInfo"],
        json!({ "lineCount": 2, "speakerCount": 2, "characterCount": 37, "durationInSeconds": 65 })
    );
    assert_eq!(call["transcriptSignInAccountId"], ACCOUNT);
    assert_eq!(call["transcriptAddedByUserId"], Value::Null);
    assert_eq!(call["transcriptFetchStatus"], Value::Null);
    assert_eq!(call["transcriptFetchNextAttemptAt"], Value::Null);
    assert_eq!(call["callSummaryStatus"], "Ready");
    assert_eq!(call["rootCauseSuggestionStatus"], "Suggested");
    assert_eq!(call["callSummary"]["rootCause"]["outcome"], "Suggested");

    // The feed says it was added, then what was read in it.
    let feed = w.feed().await?;
    assert_eq!(feed.len(), 2, "{feed:?}");
    assert_eq!(
        feed[0],
        (
            "VideoCallTranscriptAdded".to_string(),
            "📝 OneUptime added the call's transcript from **Zoom** once the call was over: 1 minute, 2 speakers, 2 remarks.".to_string(),
            None
        )
    );
    assert_eq!(feed[1].0, "VideoCallSummary");
    assert!(
        feed[1].1.starts_with("✨ OneUptime AI read the transcript of the **Zoom meeting** (1 minute, 2 speakers, 2 remarks).\n\n**Suggested root cause** (not confirmed): "),
        "{}",
        feed[1].1
    );
    // So do the incident's channels, as an update of OneUptime AI's.
    let posted = w.channels.posted.lock().clone();
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0].markdown, feed[1].1);
    assert_eq!(posted[0].record.id, w.incident.to_string());
    assert_eq!(posted[0].update_kinds, Some(vec![WorkspaceUpdateKind::Ai]));
    // Where it was posted is kept, with the account it was read through.
    let post = &call["callSummaryPosts"]["posts"][0];
    assert_eq!(post["signInAccountId"], ACCOUNT);
    assert_eq!(
        post["messages"],
        json!([{ "workspaceType": "Slack", "channelId": "C0INC42", "channelName": "inc-42", "messageId": "171.5" }])
    );

    // It is not asked about again.
    assert!(transcripts
        .fetch_due(now + minutes(60), always)
        .await?
        .is_empty());
    Ok(())
}

/// A resolved incident's postmortem draft waits while its call's transcript may still come, and
/// is written once the job got the transcript and OneUptime AI read it. (Node's job wrote the
/// drafts that waited after asking about the calls; here the AI queue's drafter writes them
/// on its next run, from what the job keeps on the call.)
#[tokio::test]
async fn a_postmortem_draft_waits_for_the_calls_transcript_and_is_written_once_it_is_read(
) -> TestResult {
    let (_db, w) = ou_testkit::or_skip!(world().await?);
    let call_id = w.call().await?;
    let transcripts = w.transcripts();
    let llm = Arc::new(Drafting::default());
    let drafter = PostmortemDrafter::new(
        w.pool.clone(),
        Arc::clone(&w.service),
        Arc::clone(&llm) as Arc<dyn ProjectLlm>,
        "test-secret",
    );
    // The incident is resolved, in a project that drafts its postmortems.
    let resolved = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order",
               "isResolvedState", "version")
           VALUES ($1, $2, 'Resolved', $3, '#000000', 3, TRUE, 1)"#,
    )
    .bind(resolved)
    .bind(w.project)
    .bind(resolved.simple().to_string())
    .execute(&w.pool)
    .await?;
    sqlx::query(r#"UPDATE "Project" SET "enableAutomaticPostmortemDraft" = TRUE WHERE "_id" = $1"#)
        .bind(w.project)
        .execute(&w.pool)
        .await?;
    sqlx::query(
        r#"UPDATE "Incident" SET "currentIncidentStateId" = $2, "postmortemDraftWaitingSince" = now()
           WHERE "_id" = $1"#,
    )
    .bind(w.incident)
    .bind(resolved)
    .execute(&w.pool)
    .await?;
    // The call waits for its transcript: so does the draft.
    assert_eq!(w.read(call_id).await?["transcriptFetchStatus"], "Waiting");
    assert_eq!(drafter.write_wanted().await?, 0);
    assert_eq!(w.postmortem().await?, "");
    assert_eq!(*llm.asked.lock(), 0);

    // The job gets the transcript, and OneUptime AI reads it: the draft is written.
    w.recorded();
    let outcomes = transcripts
        .fetch_due(Utc::now() + minutes(11), || true)
        .await?;
    assert_eq!(outcomes, [FetchOutcome::Found]);
    assert_eq!(w.once_read(call_id).await?["callSummaryStatus"], "Ready");
    assert_eq!(drafter.write_wanted().await?, 1);
    let written = w.postmortem().await?;
    assert!(written.contains(DRAFT), "{written}");
    assert_eq!(*llm.asked.lock(), 1);
    // Once.
    assert_eq!(drafter.write_wanted().await?, 0);
    Ok(())
}

#[tokio::test]
async fn a_call_waits_for_a_transcript_only_where_the_project_records_its_calls() -> TestResult {
    let (_db, w) = ou_testkit::or_skip!(world().await?);
    let meet = w.read(w.call_on(w.meet).await?).await?;
    assert_eq!(meet["transcriptFetchStatus"], "Waiting");
    assert_eq!(meet["externalMeetingId"], "spaces/abc");
    sqlx::query(r#"UPDATE "Project" SET "recordAndTranscribeIncidentCalls" = FALSE"#)
        .execute(&w.pool)
        .await?;
    for connection in [w.meet, w.connection] {
        let call = w.read(w.call_on(connection).await?).await?;
        assert_eq!(call["transcriptFetchStatus"], Value::Null);
        assert_eq!(call["transcriptFetchNextAttemptAt"], Value::Null);
    }
    // Google transcribes a space only when it is asked to as it is made.
    let space = json!({ "accessType": "OPEN", "entryPointAccess": "ALL" });
    let mut recorded = space.clone();
    recorded["artifactConfig"] =
        json!({ "transcriptionConfig": { "autoTranscriptionGeneration": "ON" } });
    assert_eq!(
        w.outside.lock().spaces,
        [json!({ "config": recorded }), json!({ "config": space })]
    );
    Ok(())
}

#[tokio::test]
async fn a_call_is_asked_about_until_the_answer_is_final_or_three_days_have_passed() -> TestResult {
    let (_db, w) = ou_testkit::or_skip!(world().await?);
    let transcripts = w.transcripts();
    let always = || true;
    let call_id = w.call().await?;
    let started: DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "createdAt" FROM "IncidentVideoCall" WHERE "_id" = $1"#)
            .bind(call_id)
            .fetch_one(&w.pool)
            .await?;
    // What the call says after it is asked about, `after` it started.
    let ask = |after: Duration| {
        let (transcripts, pool) = (transcripts.clone(), w.pool.clone());
        async move {
            let now = started + after;
            sqlx::query(
                r#"UPDATE "IncidentVideoCall" SET "transcriptFetchStatus" = 'Waiting',
                       "transcriptFetchNextAttemptAt" = $2 WHERE "_id" = $1"#,
            )
            .bind(call_id)
            .bind(now)
            .execute(&pool)
            .await?;
            let outcomes = transcripts.fetch_due(now, || true).await?;
            let (status, reason, next): (Option<String>, Option<String>, Option<DateTime<Utc>>) =
                sqlx::query_as(
                    r#"SELECT "transcriptFetchStatus", "transcriptFetchReason",
                              "transcriptFetchNextAttemptAt"
                       FROM "IncidentVideoCall" WHERE "_id" = $1"#,
                )
                .bind(call_id)
                .fetch_one(&pool)
                .await?;
            TestResult::Ok((outcomes, status, reason, next.map(|next| next - now)))
        }
    };
    let text = |text: &str| Some(text.to_string());

    // Nothing there yet: asked again, less and less often.
    let (outcomes, status, reason, wait) = ask(minutes(10)).await?;
    assert_eq!(outcomes, [FetchOutcome::Waiting]);
    assert_eq!((status, reason), (text("Waiting"), text("NotTranscribed")));
    assert_eq!(wait, Some(minutes(5)));
    w.outside.lock().recording = (
        200,
        json!({ "recording_files": [{ "status": "processing" }] }),
    );
    let (_, _, reason, wait) = ask(Duration::hours(3)).await?;
    assert_eq!((reason, wait), (text("NotReady"), Some(minutes(15))));
    // Zoom is down: that is no answer, and the last one stays.
    w.outside.lock().recording = (503, json!({}));
    let (outcomes, _, reason, wait) = ask(Duration::hours(13)).await?;
    assert_eq!(outcomes, [FetchOutcome::Waiting]);
    assert_eq!((reason, wait), (text("NotReady"), Some(minutes(60))));
    // So is a sign-in that cannot be renewed just now.
    *w.tokens.0.lock() = Some(TokenError::NoAnswer("timed out".to_string()));
    let (outcomes, ..) = ask(Duration::hours(14)).await?;
    assert_eq!(outcomes, [FetchOutcome::Waiting]);
    let (outcomes, status, _, wait) = ask(Duration::hours(72)).await?;
    assert_eq!(outcomes, [FetchOutcome::Stopped]);
    assert_eq!((status, wait), (text("Stopped"), None));
    // One that was refused is not asked with again.
    *w.tokens.0.lock() = Some(TokenError::Refused("Reconnect Zoom.".to_string()));
    let (outcomes, status, reason, _) = ask(minutes(10)).await?;
    assert_eq!(outcomes, [FetchOutcome::Stopped]);
    assert_eq!(
        (status, reason),
        (text("Stopped"), text("ConnectionProblem"))
    );
    *w.tokens.0.lock() = None;

    // The project stopped recording its calls.
    sqlx::query(r#"UPDATE "Project" SET "recordAndTranscribeIncidentCalls" = FALSE"#)
        .execute(&w.pool)
        .await?;
    w.recorded();
    let (outcomes, status, reason, wait) = ask(minutes(10)).await?;
    assert_eq!(outcomes, [FetchOutcome::TurnedOff]);
    assert_eq!((status, reason, wait), (None, None, None));
    assert!(w.feed().await?.is_empty());

    // Two servers: one asks.
    sqlx::query(r#"UPDATE "Project" SET "recordAndTranscribeIncidentCalls" = TRUE"#)
        .execute(&w.pool)
        .await?;
    let due = started + minutes(10);
    sqlx::query(
        r#"UPDATE "IncidentVideoCall" SET "transcriptFetchStatus" = 'Waiting',
               "transcriptFetchNextAttemptAt" = $1"#,
    )
    .bind(due)
    .execute(&w.pool)
    .await?;
    let (one, other) = tokio::join!(
        transcripts.fetch_due(due, always),
        transcripts.fetch_due(due, always)
    );
    let mut found = [one?, other?].concat();
    found.retain(|outcome| *outcome == FetchOutcome::Found);
    assert_eq!(found.len(), 1);
    let added = w.feed().await?;
    let added = added
        .iter()
        .filter(|(event, ..)| event == "VideoCallTranscriptAdded");
    assert_eq!(added.count(), 1);
    Ok(())
}

#[tokio::test]
async fn what_the_ai_refuses_is_said_on_the_call_and_posted_nowhere() -> TestResult {
    let (_db, w) = ou_testkit::or_skip!(world().await?);
    let call_id = w.call().await?;
    let ana = w.ana.to_string();
    let prepared = text::prepare(VTT, Some("call.vtt"))?;
    let save = TranscriptToSave {
        prepared: &prepared,
        source: UPLOAD_SOURCE,
        user_id: Some(&ana),
        sign_in_account_id: None,
    };
    let refused = w.transcripts_read_by(Arc::new(Refusing));
    assert_eq!(refused.save(call_id, &save).await?.status, "Pending");
    let call = w.once_read(call_id).await?;
    assert_eq!(call["callSummaryStatus"], "Failed");
    assert_eq!(
        call["callSummaryStatusMessage"],
        "This project reached its daily AI token limit."
    );
    assert_eq!(call["transcript"], KEPT);
    assert_eq!(
        w.feed().await?,
        [(
            "VideoCallTranscriptAdded".to_string(),
            "📝 added a transcript of the **Zoom meeting**: 1 minute, 2 speakers, 2 remarks."
                .to_string(),
            Some(w.ana)
        )]
    );
    assert!(w.channels.posted.lock().is_empty());
    // A person's transcript is the call's: its provider is asked no more.
    assert_eq!(call["transcriptFetchStatus"], Value::Null);

    // With AI off for the project, nothing is read, and the call says where to turn it on.
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE"#)
        .execute(&w.pool)
        .await?;
    let skipped = w.transcripts().start_reading(call_id, Some(&ana)).await?;
    assert_eq!(skipped.status, "Skipped");
    assert!(skipped.reading.is_none());
    let call = w.read(call_id).await?;
    assert_eq!(call["callSummaryStatus"], "Skipped");
    assert_eq!(
        call["callSummaryStatusMessage"],
        "AI features are disabled for this project. Enable them in Project Settings → AI → AI Features."
    );
    Ok(())
}

/// What a model answers about a part of a call: its cause with the line it rests on, its
/// findings, each with a line, and what was decided.
fn answer(cause: &str, line: &str, findings: &[(&str, &str)]) -> String {
    let findings: Vec<Value> = findings
        .iter()
        .map(|(text, line)| json!({ "text": text, "kind": "confirmed", "lines": [line] }))
        .collect();
    json!({
        "rootCause": {
            "outcome": "suggested", "summary": cause, "basis": "stated_on_call", "lines": [line]
        },
        "findings": findings,
        "decisions": [{ "text": "Raise the pool.", "lines": [line] }]
    })
    .to_string()
}

/// A long call is read in parts, and the causes that two of them name are compared. None of what
/// the model is sent for it holds the token that was read out, which the call's card quotes. What
/// the parts found is kept whatever comes of the comparison, and named once; the later part's
/// cause stays where it names none. A model that does not answer is asked again as for any other
/// work that nobody waits for.
#[tokio::test]
async fn a_long_call_is_read_in_parts_without_its_secrets() -> TestResult {
    const TOKEN: &str = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N";
    let (_db, w) = ou_testkit::or_skip!(world().await?);
    let call_id = w.call().await?;
    // Two parts: a hundred remarks of about nine hundred characters.
    let mut said: Vec<String> = (0..100)
        .map(|remark| {
            let speaker = ["Priya Shah", "Sam Lee"][remark % 2];
            format!("{speaker}: {}", "The pool is full. ".repeat(50).trim_end())
        })
        .collect();
    said[0] = format!("Priya Shah: Sign in with {TOKEN}, the pool is full.");
    let reader = Arc::new(Reader::default());
    let provider =
        LiveAiDraftProvider::new(Arc::clone(&reader) as Arc<dyn ProjectLlm>, w.pool.clone());
    let transcripts = w.transcripts_read_by(Arc::new(provider));
    let prepared = text::prepare(&said.join("\n"), Some("call.txt"))?;
    assert_eq!(prepared.lines.len(), 100);
    let first = answer(
        "The pool is too small.",
        "L1",
        &[("The pool is full.", "L1")],
    );
    let second = answer(
        "A report keeps its connections.",
        "L100",
        &[
            ("the pool is FULL.", "L100"),
            ("A report runs at noon.", "L100"),
        ],
    );
    let save = TranscriptToSave {
        prepared: &prepared,
        source: UPLOAD_SOURCE,
        user_id: None,
        sign_in_account_id: None,
    };
    let failed = "401 from the provider: Authorization: Bearer sk-live-abcdefghijklmnopqrstuvwxyz";
    reader.answers.lock().push_back(Err(failed.to_string()));
    transcripts.save(call_id, &save).await?;
    let call = w.once_read(call_id).await?;
    assert_eq!(call["callSummaryStatus"], "Failed");
    let reason = call["callSummaryStatusMessage"]
        .as_str()
        .unwrap_or_default();
    assert!(reason.contains("401 from the provider"), "{reason}");
    assert!(!reason.contains("abcdefghijklmnopqrstuvwxyz"), "{reason}");

    let none = json!({ "rootCause": { "outcome": "not_enough_discussion", "lines": [] } });
    let not_named_by_a_part = answer("It is always DNS.", "L50", &[]);
    for (weighed, cause, line) in [
        (
            "I cannot say which it was.".to_string(),
            "A report keeps its connections.",
            100,
        ),
        (none.to_string(), "A report keeps its connections.", 100),
        (not_named_by_a_part, "A report keeps its connections.", 100),
        (first.clone(), "The pool is too small.", 1),
    ] {
        reader.sent.lock().clear();
        *reader.answers.lock() = [first.clone(), second.clone(), weighed.clone()]
            .map(Ok::<String, String>)
            .into();
        let started = transcripts.start_reading(call_id, None).await?;
        started.reading.ok_or("it is not read")?.await?;
        let call = w.read(call_id).await?;
        assert_eq!(call["callSummaryStatus"], "Ready", "{weighed}: {call}");
        let read = &call["callSummary"];
        assert_eq!(read["partsRead"], 2, "{weighed}");
        assert_eq!(read["linesRead"], 100, "{weighed}");
        assert_eq!(read["rootCause"]["summary"], cause, "{weighed}");
        let quoted = &read["rootCause"]["citations"][0];
        assert_eq!(quoted["line"], line, "{weighed}");
        // The findings and the decisions of both parts, each once.
        let texts = |points: &Value| -> Vec<Value> {
            let points = points.as_array().cloned().unwrap_or_default();
            points.iter().map(|point| point["text"].clone()).collect()
        };
        assert_eq!(
            texts(&read["findings"]),
            ["The pool is full.", "A report runs at noon."],
            "{weighed}"
        );
        assert_eq!(texts(&read["decisions"]), ["Raise the pool."], "{weighed}");
        // Whoever may read the incident reads what was said.
        let quoted = &read["findings"][0]["citations"][0]["text"];
        assert_eq!(*quoted, format!("Sign in with {TOKEN}, the pool is full."));

        let sent = reader.sent.lock().clone();
        assert_eq!(sent.len(), 3, "{weighed}");
        for request in &sent {
            assert_eq!(request.request_retries, None);
            assert_eq!(request.request_timeout_in_ms, None);
            assert!(!request.messages.iter().any(|m| m.content.contains(TOKEN)));
        }
        let asked = |request: usize| sent[request].messages[1].content.clone();
        assert!(asked(0).contains("\nL1 Priya Shah: Sign in with "));
        assert!(asked(1).contains("\nL100 Sam Lee: The pool is full."));
        for of_both in ["\nL1 Priya Shah: Sign in with ", "\nL100 Sam Lee: "] {
            assert!(asked(2).contains(of_both), "{}", asked(2));
        }
    }

    // A comparison that the provider refuses fails the reading, as any other request does.
    *reader.answers.lock() = [Ok(first), Ok(second), Err(failed.to_string())].into();
    let started = transcripts.start_reading(call_id, None).await?;
    started.reading.ok_or("it is not read")?.await?;
    assert_eq!(w.read(call_id).await?["callSummaryStatus"], "Failed");
    Ok(())
}

#[tokio::test]
async fn removing_the_sign_in_takes_back_all_that_was_read_through_it() -> TestResult {
    let (_db, w) = ou_testkit::or_skip!(world().await?);
    let transcripts = w.transcripts();
    let call_id = w.call().await?;
    w.recorded();
    let now = Utc::now() + minutes(11);
    transcripts.fetch_due(now, || true).await?;
    w.once_read(call_id).await?;
    // The log of posts has what the message said.
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationLog" ("_id", "projectId", "incidentId",
               "workspaceType", "channelId", "threadId", "actionType", "status", "message", "version")
           VALUES ($1, $2, $3, 'Slack', 'C0INC42', '171.5', 'SendMessage', 'Success', 'The pool is full', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .bind(w.incident)
    .execute(&w.pool)
    .await?;
    // Nothing is marked yet.
    assert_eq!(transcripts.remove_for_removed_sign_ins(|| true).await?, 0);
    // Zoom says the account removed OneUptime: its calls are marked.
    sqlx::query(
        r#"UPDATE "IncidentVideoCall" SET "transcriptSignInRemovedAt" = now()
           WHERE "provider" = 'Zoom' AND "transcriptSignInAccountId" = $1"#,
    )
    .bind(ACCOUNT)
    .execute(&w.pool)
    .await?;

    assert_eq!(transcripts.remove_for_removed_sign_ins(|| true).await?, 1);

    let call = w.read(call_id).await?;
    for column in [
        "transcript",
        "transcriptSource",
        "transcriptInfo",
        "transcriptAddedAt",
        "callSummary",
        "callSummaryStatus",
        "rootCauseSuggestionStatus",
        "callSummaryPosts",
        "transcriptSignInAccountId",
        "transcriptSignInRemovedAt",
    ] {
        assert_eq!(call[column], Value::Null, "{column}");
    }
    assert_eq!(
        w.outside.lock().deleted,
        [json!({ "channel": "C0INC42", "ts": "171.5" })]
    );
    let feed = w.feed().await?;
    let events: Vec<&str> = feed.iter().map(|(event, ..)| event.as_str()).collect();
    assert_eq!(
        events,
        ["VideoCallTranscriptAdded", "VideoCallTranscriptRemoved"]
    );
    assert_eq!(
        feed[1].1,
        "🗑️ OneUptime deleted the transcript of the **Zoom meeting**, and what OneUptime AI read in it, because OneUptime was removed from the Zoom account it was read through."
    );
    let (said, status): (String, String) =
        sqlx::query_as(r#"SELECT "message", "statusMessage" FROM "WorkspaceNotificationLog""#)
            .fetch_one(&w.pool)
            .await?;
    assert_eq!(
        said,
        "What OneUptime AI read in a call's transcript. Removed with the transcript."
    );
    assert_eq!(status, "Message posted to workspace channel, then deleted.");
    // Done once.
    assert_eq!(transcripts.remove_for_removed_sign_ins(|| true).await?, 0);
    assert_eq!(w.feed().await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_transcript_a_person_added_since_stays_when_the_sign_in_is_removed() -> TestResult {
    let (_db, w) = ou_testkit::or_skip!(world().await?);
    let transcripts = w.transcripts();
    let call_id = w.call().await?;
    w.recorded();
    transcripts
        .fetch_due(Utc::now() + minutes(11), || true)
        .await?;
    w.once_read(call_id).await?;
    let ana = w.ana.to_string();
    let prepared = text::prepare("Priya Shah: Use this one.", None)?;
    let save = TranscriptToSave {
        prepared: &prepared,
        source: UPLOAD_SOURCE,
        user_id: Some(&ana),
        sign_in_account_id: None,
    };
    let reading = transcripts.save(call_id, &save).await?.reading;
    reading.ok_or("a reading")?.await?;
    sqlx::query(r#"UPDATE "IncidentVideoCall" SET "transcriptSignInRemovedAt" = now()"#)
        .execute(&w.pool)
        .await?;

    assert_eq!(transcripts.remove_for_removed_sign_ins(|| true).await?, 1);

    let call = w.read(call_id).await?;
    assert_eq!(call["transcript"], "\tPriya Shah\tUse this one.");
    assert_eq!(call["callSummaryStatus"], "Ready");
    let posts = call["callSummaryPosts"]["posts"].as_array().cloned();
    let posts = posts.unwrap_or_default();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0].get("signInAccountId"), None);
    assert_eq!(w.outside.lock().deleted.len(), 1);
    let feed = w.feed().await?;
    let said = feed.last().map(|(_, said, _)| said.as_str());
    assert_eq!(
        said,
        Some("🗑️ OneUptime deleted what OneUptime AI read in the transcript of the **Zoom meeting** it read from Zoom, because OneUptime was removed from the Zoom account it was read through. The transcript added since stays.")
    );
    Ok(())
}

#[tokio::test]
async fn a_person_is_told_where_a_message_could_not_be_deleted() -> TestResult {
    let (_db, w) = ou_testkit::or_skip!(world().await?);
    let transcripts = w.transcripts();
    let call_id = w.call().await?;
    let ana = w.ana.to_string();
    // Nothing there: nothing done, and nothing said.
    let nothing = transcripts.remove_by_person(call_id, Some(&ana)).await?;
    assert!(!nothing.removed);
    assert!(w.feed().await?.is_empty());

    w.recorded();
    transcripts
        .fetch_due(Utc::now() + minutes(11), || true)
        .await?;
    w.once_read(call_id).await?;
    w.outside.lock().slack_answer = json!({ "ok": false, "error": "cant_delete_message" });
    let outcome = transcripts.remove_by_person(call_id, Some(&ana)).await?;
    assert!(outcome.removed);
    assert_eq!(outcome.messages_left_in, ["#inc-42 (Slack)"]);
    assert!(!outcome.may_have_messages_left);
    let feed = w.feed().await?;
    assert_eq!(
        feed.last(),
        Some(&(
            "VideoCallTranscriptRemoved".to_string(),
            "🗑️ removed the transcript of the **Zoom meeting** and what OneUptime AI read in it."
                .to_string(),
            Some(w.ana)
        ))
    );
    assert_eq!(w.read(call_id).await?["transcript"], Value::Null);
    Ok(())
}

/// The transcript is removed while what was read in it is being posted: the post goes too.
#[tokio::test]
async fn a_post_made_while_its_transcript_was_removed_is_taken_back_at_once() -> TestResult {
    let (_db, w) = ou_testkit::or_skip!(world().await?);
    let transcripts = w.transcripts();
    let call_id = w.call().await?;
    let prepared = text::prepare(VTT, None)?;
    let save = TranscriptToSave {
        prepared: &prepared,
        source: UPLOAD_SOURCE,
        user_id: None,
        sign_in_account_id: None,
    };
    *w.channels.removes.lock() = Some((w.pool.clone(), call_id));
    let reading = transcripts.save(call_id, &save).await?.reading;
    reading.ok_or("a reading")?.await?;
    assert_eq!(w.channels.posted.lock().len(), 1);
    assert_eq!(w.outside.lock().deleted.len(), 1);
    let feed = w.feed().await?;
    assert!(
        feed.iter().all(|(event, ..)| event != "VideoCallSummary"),
        "{feed:?}"
    );
    assert_eq!(w.read(call_id).await?["callSummaryPosts"], Value::Null);
    Ok(())
}

/// The incident's page of Ana, a member of the project.
struct Page {
    router: Router,
    token: String,
    project: Uuid,
}

impl Page {
    fn of(w: &World) -> TestResult<Self> {
        const SECRET: &str = "call-transcripts-test";
        let resolver = Arc::new(InMemoryAuthResolver::new(SECRET));
        resolver.add_project(ProjectAuthState {
            project_id: w.project.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        resolver.set_user_global_permissions(
            w.ana.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![w.project.to_string()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        resolver.set_user_tenant_permissions(
            w.ana.to_string(),
            w.project.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectMember")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let token = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: w.ana.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        let state = IncidentsDomainState::new(
            resolver,
            Arc::new(PgIncidentsStore::new(w.pool.clone())),
            Arc::new(PgOnCallStore::new(w.pool.clone(), SECRET, None)),
            Arc::new(ReferenceAiDraftProvider),
            Arc::new(ReferenceTranscriptProvider::default()),
            Arc::new(UndeliveredNotificationDispatcher),
            SECRET,
            Arc::new(SystemClock),
            IncidentsSharedParts::in_process(),
        );
        state.set_call_transcripts(w.transcripts());
        Ok(Self {
            router: build_router(state),
            token,
            project: w.project,
        })
    }

    /// Asks `path` of a call: the status, and what the answer says.
    async fn send(
        &self,
        method: Method,
        call_id: Uuid,
        path: &str,
        body: Value,
    ) -> TestResult<(u16, Value)> {
        let request = Request::builder()
            .method(method)
            .uri(format!("/incident-video-call/{call_id}/{path}"))
            .header("authorization", format!("Bearer {}", self.token))
            .header(ou_wire::HEADER_TENANT_ID, self.project.to_string())
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?;
        let response = self.router.clone().oneshot(request).await?;
        let status = response.status().as_u16();
        let body = response.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&body).unwrap_or_default()))
    }
}

/// Dismissing a call's suggested root cause, undoing that and using it each keep the decision, who
/// made it and when, and leave the rest of the call as it is: a title of 500 characters, and a
/// transcript that is removed between the read and the write.
#[tokio::test]
async fn a_review_keeps_its_decision_and_changes_nothing_else_of_the_call() -> TestResult {
    let (_db, w) = ou_testkit::or_skip!(world().await?);
    let page = Page::of(&w)?;
    let title = "Checkout ".repeat(56)[..500].to_string();
    let call_id = w.call().await?;
    sqlx::query(
        r#"UPDATE "IncidentVideoCall" SET "title" = $2, "transcript" = $3,
               "transcriptSource" = 'Upload', "transcriptAddedAt" = now(), "callSummary" = $4,
               "callSummaryStatus" = 'Ready', "callSummaryUpdatedAt" = now(),
               "rootCauseSuggestionStatus" = 'Suggested'
           WHERE "_id" = $1"#,
    )
    .bind(call_id)
    .bind(&title)
    .bind(KEPT)
    .bind(json!({ "findings": [], "rootCause": { "outcome": "Suggested", "summary": "The deploy." } }))
    .execute(&w.pool)
    .await?;
    let without_review = |mut call: Value| {
        for column in [
            "rootCauseSuggestionStatus",
            "rootCauseSuggestionReviewedAt",
            "rootCauseSuggestionReviewedByUserId",
            "updatedAt",
            "version",
        ] {
            call[column] = Value::Null;
        }
        call
    };
    let review = |decision: &str| {
        page.send(
            Method::POST,
            call_id,
            "root-cause-suggestion",
            json!({ "decision": decision, "rootCause": "The deploy of 10:30." }),
        )
    };

    let before = w.read(call_id).await?;
    assert_eq!(before["title"], title);
    for decision in ["Dismissed", "Suggested", "Accepted"] {
        let answer = json!({ "rootCauseSuggestionStatus": decision });
        assert_eq!(review(decision).await?, (200, answer));
        let call = w.read(call_id).await?;
        assert_eq!(call["rootCauseSuggestionStatus"], decision);
        let is_reviewed = decision != "Suggested";
        let by = is_reviewed.then(|| w.ana.to_string());
        assert_eq!(call["rootCauseSuggestionReviewedByUserId"], json!(by));
        assert_eq!(
            call["rootCauseSuggestionReviewedAt"].is_string(),
            is_reviewed
        );
        assert_eq!(without_review(call), without_review(before.clone()));
    }

    // Somebody removes the transcript while the root cause is saved.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"CREATE FUNCTION remove_transcript() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
               UPDATE "IncidentVideoCall" SET "transcript" = NULL, "callSummary" = NULL,
                   "callSummaryStatus" = NULL, "rootCauseSuggestionStatus" = NULL,
                   "rootCauseSuggestionReviewedAt" = NULL,
                   "rootCauseSuggestionReviewedByUserId" = NULL
               WHERE "_id" = '{call_id}';
               RETURN NEW;
           END $$;
           CREATE TRIGGER remove_transcript AFTER UPDATE ON "Incident" FOR EACH ROW
           EXECUTE FUNCTION remove_transcript();"#
    )))
    .execute(&w.pool)
    .await?;
    let (status, _) = review("Accepted").await?;
    assert_eq!(status, 200);
    let call = w.read(call_id).await?;
    assert_eq!(call["transcript"], Value::Null);
    assert_eq!(call["rootCauseSuggestionStatus"], Value::Null);
    let (status, _) = review("Dismissed").await?;
    assert_eq!(status, 400);
    Ok(())
}

/// What an incident's page asks of a call's transcript, as a member of the project: each answer
/// it reads, and what it did.
#[tokio::test]
async fn the_incidents_page_adds_gets_reads_again_and_removes_a_transcript() -> TestResult {
    let (_db, w) = ou_testkit::or_skip!(world().await?);
    let page = Page::of(&w)?;
    let call_id = w.call().await?;
    let send =
        |method: Method, path: &'static str, body: Value| page.send(method, call_id, path, body);

    let empty = json!({ "text": "WEBVTT\n\n" });
    let (status, answer) = send(Method::POST, "transcript", empty).await?;
    assert_eq!(status, 400);
    let said = answer.to_string();
    assert!(
        said.contains("This transcript has no words in it."),
        "{said}"
    );
    let file = json!({ "text": VTT, "fileName": "C:\\calls\\bridge.vtt" });
    let info = json!({
        "lineCount": 2, "speakerCount": 2, "characterCount": 37, "durationInSeconds": 65,
        "fileName": "bridge.vtt"
    });
    assert_eq!(
        send(Method::POST, "transcript", file).await?,
        (
            200,
            json!({
                "transcriptSource": "Upload", "transcriptInfo": info,
                "callSummaryStatus": "Pending"
            })
        )
    );
    let call = w.once_read(call_id).await?;
    assert_eq!(call["transcript"], KEPT);
    assert_eq!(call["transcriptAddedByUserId"], w.ana.to_string());
    assert_eq!(call["callSummaryStatus"], "Ready");

    // Its provider has none yet, then one that takes its place.
    let (status, answer) = send(Method::POST, "transcript/from-provider", json!({})).await?;
    assert_eq!(status, 200);
    assert_eq!(answer["added"], false);
    assert_eq!(answer["reason"], "NotTranscribed");
    let message = answer["message"].as_str().unwrap_or_default();
    assert!(message.starts_with("Zoom has no transcript of this meeting."));
    w.recorded();
    let (status, answer) = send(Method::POST, "transcript/from-provider", json!({})).await?;
    assert_eq!((status, &answer["added"]), (200, &json!(true)));
    assert_eq!(answer["transcriptSource"], "Provider");
    w.once_posted(call_id, 2).await?;
    let (status, answer) = send(Method::POST, "call-summary", json!({})).await?;
    assert_eq!(
        (status, answer),
        (200, json!({ "callSummaryStatus": "Pending" }))
    );
    w.once_posted(call_id, 3).await?;

    let (status, answer) = send(Method::DELETE, "transcript", Value::Null).await?;
    assert_eq!(
        (status, answer),
        (
            200,
            json!({ "removed": true, "messagesLeftIn": [], "mayHaveMessagesLeft": false })
        )
    );
    assert_eq!(w.read(call_id).await?["transcript"], Value::Null);
    // Every reading's post is taken back.
    assert_eq!(w.outside.lock().deleted.len(), 3);
    let added = w.feed().await?;
    let said: Vec<&str> = added.iter().map(|(_, said, _)| said.as_str()).collect();
    assert!(
        said.contains(
            &"📝 added the call's transcript from **Zoom**: 1 minute, 2 speakers, 2 remarks."
        ),
        "{said:?}"
    );
    assert!(
        added.iter().all(|(_, _, user)| *user == Some(w.ana)),
        "{added:?}"
    );
    Ok(())
}
