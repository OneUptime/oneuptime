//! Pages people send from Slack, from the command or the form to whom they reach (#16930): the
//! alert a page opens, the runs it starts, the emails that go out, and what Slack is asked to
//! show and to whom. Slack is a local server that answers as it does.

use std::future::Future;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::{to_bytes, Body, Bytes};
use axum::extract::State as Shared;
use axum::http::{Request, StatusCode, Uri};
use axum::{Json, Router};
use chrono::Utc;
use hmac::{Hmac, Mac};
use ou_cache::CacheBackend;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::InteractionProps;
use ou_domain_incidents::on_call_page::{DomainOnCallPages, OnCallPager};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::chat_ai::ChatAiAnswerer;
use ou_notifications::on_call_pages::OnCallPagesRelay;
use ou_notifications::router::{notification_router, NotificationRouterState};
use ou_notifications::slack::SlackClient;
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha2::Sha256;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

use crate::on_call_world::{
    run_sql, signed_in, Kind, Level, OnCallWorld, Severity, State, TestResult, ADA, BOB, CAT, DAN,
    EVE, FAY, PROJECT, TEAM,
};
use crate::slack_commands_pg::{channel_of_record, WAR_ROOM};
use crate::slack_reaction_notes_pg::messages;

pub(crate) const SERVER: &str = "https://oneuptime.example.com";
const SIGNING_SECRET: &str = "the-signing-secret";
pub(crate) const WORKSPACE: &str = "T0ACME";
pub(crate) const OPS: &str = "C0OPS";
/// A channel OneUptime's bot is not in.
const WITHOUT_THE_BOT: &str = "C0MANAGERS";

/// How long a test waits for what happens behind a request.
const SOON: Duration = Duration::from_secs(20);

/// What stands for a method among what Slack was asked, for a message that somebody wrote.
pub(crate) const WRITTEN: &str = "written";

/// What Slack was asked, in order: the method and what it was sent.
#[derive(Debug, Clone, Default)]
pub(crate) struct Slack(Arc<Mutex<Vec<(String, Value)>>>);

impl Slack {
    /// Somebody writes a message, or another app does. Its `ts`.
    pub(crate) fn shows(&self, message: Value) -> String {
        let mut asked = self.0.lock();
        let ts = moment(asked.len());
        asked.push((WRITTEN.to_string(), message));
        ts
    }

    /// What `method` was sent.
    pub(crate) fn sent(&self, method: &str) -> Vec<Value> {
        let asked = self.0.lock();
        let of_method = asked.iter().filter(|(asked, _)| asked == method);
        of_method.map(|(_, body)| body.clone()).collect()
    }

    /// The messages `channel` shows, as they are after their last change.
    pub(crate) fn shown_in(&self, channel: &str) -> Vec<String> {
        let mut shown: Vec<(String, String)> = Vec::new();
        for (index, (method, body)) in self.0.lock().iter().enumerate() {
            if body["channel"] != channel {
                continue;
            }
            match method.as_str() {
                "chat.postMessage" => shown.push((moment(index), said(body))),
                "chat.update" => {
                    for (ts, text) in &mut shown {
                        if body["ts"] == ts.as_str() {
                            *text = said(body);
                        }
                    }
                }
                _ => {}
            }
        }
        shown.into_iter().map(|(_, text)| text).collect()
    }
}

/// The `ts` of the message the request at `index` posted.
pub(crate) fn moment(index: usize) -> String {
    format!("1700000000.{index:06}")
}

/// The thread that is `asked_for`, the oldest message first and five to a page, each of which
/// starts with the first message of the thread.
fn thread(asked: &[(String, Value)], asked_for: &Value) -> Value {
    const A_PAGE: usize = 5;
    let mut messages: Vec<Value> = Vec::new();
    for (index, (method, message)) in asked.iter().enumerate() {
        let ts = moment(index);
        let (user, bot_id) = match method.as_str() {
            WRITTEN => (message["user"].clone(), message["bot_id"].clone()),
            "chat.postMessage" => (json!("U0BOT"), json!("B0BOT")),
            "chat.delete" => {
                messages.retain(|shown| shown["ts"] != message["ts"]);
                continue;
            }
            _ => continue,
        };
        let is_first = asked_for["ts"] == ts.as_str();
        let is_reply = asked_for["ts"] == message["thread_ts"];
        if message["channel"] == asked_for["channel"] && (is_first || is_reply) {
            messages
                .push(json!({ "user": user, "bot_id": bot_id, "text": message["text"], "ts": ts }));
        }
    }
    let cursor = asked_for["cursor"].as_str();
    let from = cursor.and_then(|cursor| cursor.parse().ok()).unwrap_or(1);
    let next = from + A_PAGE - 1;
    let page: Vec<&Value> = messages
        .iter()
        .take(1)
        .chain(messages.iter().take(next).skip(from))
        .collect();
    let next = (next < messages.len()).then(|| next.to_string());
    json!({
        "ok": true, "messages": page,
        "response_metadata": { "next_cursor": next.unwrap_or_default() },
    })
}

/// Answers as Slack's Web API does, and takes the answers to a command at `/answers`.
async fn answer(Shared(slack): Shared<Slack>, uri: Uri, body: Bytes) -> Json<Value> {
    let method = uri.path().trim_start_matches("/api/").to_string();
    let body: Value = serde_json::from_slice(&body).unwrap_or_else(|_| {
        url::form_urlencoded::parse(&body)
            .map(|(key, value)| (key.to_string(), json!(value)))
            .collect()
    });
    let mut asked = slack.0.lock();
    let ts = moment(asked.len());
    asked.push((method.clone(), body.clone()));
    Json(match method.as_str() {
        "chat.postMessage" | "chat.postEphemeral" if body["channel"] == WITHOUT_THE_BOT => {
            json!({ "ok": false, "error": "not_in_channel" })
        }
        "chat.postMessage" => json!({ "ok": true, "channel": body["channel"], "ts": ts }),
        // One message by its time, not a whole conversation.
        "conversations.history" | "conversations.replies" if body["latest"].is_string() => {
            messages(&asked, &method, &body)
        }
        "conversations.replies" => thread(&asked, &body),
        "conversations.info" if body["channel"] == "C0PAYMENTS" => json!({
            "ok": true, "channel": { "id": "C0PAYMENTS", "name": "payments" },
        }),
        "users.info" if body["user"] == "U0CAT" => json!({ "ok": true, "user": {
            "id": "U0CAT", "name": "cat", "profile": { "email": "Cat@example.com" },
        } }),
        "users.info" => json!({ "ok": false, "error": "user_not_found" }),
        _ => json!({ "ok": true }),
    })
}

/// What a message says, as whoever reads it sees it: a link by its text, and nothing bold.
pub(crate) fn said(body: &Value) -> String {
    let blocks = body["blocks"].as_array().into_iter().flatten();
    let texts: Vec<&str> = blocks
        .filter_map(|block| block.pointer("/text/text")?.as_str())
        .collect();
    let text = texts.join("\n\n");
    let mut said = String::new();
    let mut rest = text.as_str();
    while let Some((before, link)) = rest.split_once('<') {
        let Some((link, after)) = link.split_once('>') else {
            break;
        };
        said.push_str(before);
        said.push_str(link.split_once('|').map_or(link, |(_, text)| text));
        rest = after;
    }
    (said + rest).replace('*', "")
}

/// Looks again until there is something.
pub(crate) async fn until<T, F>(what: &str, look: impl Fn() -> F) -> TestResult<T>
where
    F: Future<Output = TestResult<Option<T>>>,
{
    let deadline = tokio::time::Instant::now() + SOON;
    loop {
        if let Some(found) = look().await? {
            return Ok(found);
        }
        if tokio::time::Instant::now() > deadline {
            return Err(format!("not yet: {what}").into());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// A form, as Slack was asked to open it.
#[derive(Debug, Clone)]
pub(crate) struct Form(pub(crate) Value);

impl Form {
    pub(crate) fn fields(&self) -> impl Iterator<Item = &Value> {
        let blocks = self.0["blocks"].as_array().into_iter().flatten();
        blocks.filter(|block| block["type"] == "input")
    }

    pub(crate) fn labels(&self) -> Vec<&str> {
        self.fields()
            .filter_map(|field| field.pointer("/label/text")?.as_str())
            .collect()
    }

    /// Whom it offers, under which heading.
    fn offers(&self) -> Vec<(&str, Vec<&str>)> {
        self.fields()
            .filter_map(|field| field.pointer("/element/option_groups")?.as_array())
            .flatten()
            .filter_map(|group| {
                let options = group["options"].as_array()?.iter();
                let options = options.filter_map(|option| option.pointer("/text/text")?.as_str());
                Some((group.pointer("/label/text")?.as_str()?, options.collect()))
            })
            .collect()
    }

    /// The form to page someone as Slack sends it once `account` picked the options with these
    /// labels, wrote `message` and pressed Page.
    fn submitted(&self, account: &str, picked: &[&str], message: &str) -> String {
        let is_picked = |option: &&Value| {
            let label = option.pointer("/text/text").and_then(Value::as_str);
            label.is_some_and(|label| picked.contains(&label))
        };
        let values: Map<String, Value> = self
            .fields()
            .map(|field| {
                let element = &field["element"];
                let groups = element["option_groups"].as_array().into_iter().flatten();
                let grouped = groups
                    .filter_map(|group| group["options"].as_array())
                    .flatten();
                let options = element["options"].as_array().into_iter().flatten();
                let value = match element["type"].as_str() {
                    Some("multi_static_select") => {
                        json!({ "selected_options": grouped.filter(is_picked).collect::<Vec<_>>() })
                    }
                    Some("static_select") => {
                        let option = options.clone().find(is_picked);
                        json!({ "selected_option": option.unwrap_or(&element["initial_option"]) })
                    }
                    _ => json!({ "value": (!message.is_empty()).then_some(message) }),
                };
                let name = |of: &Value| of.as_str().unwrap_or_default().to_string();
                let value = Map::from_iter([(name(&element["action_id"]), value)]);
                (name(&field["block_id"]), Value::Object(value))
            })
            .collect();
        self.sent_with(account, &values).to_string()
    }

    /// The form as Slack sends it from `account`, with `values` in its fields.
    pub(crate) fn sent_with(&self, account: &str, values: &Map<String, Value>) -> Value {
        json!({
            "type": "view_submission",
            "team": { "id": WORKSPACE },
            "user": { "id": account },
            "view": {
                "callback_id": self.0["callback_id"],
                "private_metadata": self.0["private_metadata"],
                "state": { "values": values },
            },
        })
    }
}

/// The project and its Slack workspace. Ada's and Bob's accounts are connected, and everybody
/// in their team owns the project.
pub(crate) struct Chat {
    pub(crate) on_call: OnCallWorld,
    pub(crate) slack: Slack,
    app: Router,
    /// Where Slack takes the answers to a command.
    pub(crate) answers: String,
    /// What Slack sent the server: no two requests are signed at the same second.
    requests: AtomicI64,
}

impl Chat {
    /// `None` when there is no database to test on.
    pub(crate) async fn new() -> TestResult<Option<Self>> {
        Self::on_a_server_with("everything", None).await
    }

    /// The same on a server that has only these products switched on, and answers questions with
    /// `chat_ai`.
    pub(crate) async fn on_a_server_with(
        products: &str,
        chat_ai: Option<Arc<dyn ChatAiAnswerer>>,
    ) -> TestResult<Option<Self>> {
        let Some(on_call) = OnCallWorld::new().await? else {
            return Ok(None);
        };
        let slack = Slack::default();
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = format!("http://{}", listener.local_addr()?);
        let server = Router::new().fallback(answer).with_state(slack.clone());
        tokio::spawn(async move { axum::serve(listener, server).await });
        let client = SlackClient::new(format!("{address}/api"), false);

        let (pool, service) = (on_call.pool.clone(), Arc::clone(&on_call.service));
        let messaging = LiveWorkspaceMessaging::new(pool.clone(), Arc::clone(&service), SERVER)
            .with_slack_client(client.clone())
            .with_ssrf_policy(SsrfPolicy {
                allow_private_networks: true,
                allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
                ..SsrfPolicy::default()
            })
            .with_topic_settle_time(Duration::ZERO);
        on_call.chats.fill(Arc::new(messaging));
        let pager = OnCallPager::new(
            pool.clone(),
            Arc::clone(&service),
            Arc::new(on_call.engine()),
        );
        let on_call_pages = OnCallPagesRelay::default();
        on_call_pages.fill(Arc::new(DomainOnCallPages::new(
            pager,
            on_call.run_messages.clone(),
        )));
        let products = ServerProducts::new(Arc::clone(&service), products, false);
        let shared: Arc<dyn CacheBackend> = on_call.cache.clone();
        let state = NotificationRouterState {
            cache: Some(shared),
            note_claims: Some(on_call.cache.clone()),
            chat_ai,
            public_note_approvals: Some(Arc::new(on_call.public_note_asks())),
            server_products: Some(products),
            slack_client: Some(Arc::new(client)),
            slack_signing_secret: Some(SIGNING_SECRET.to_string()),
            dashboard_url: Some(format!("{SERVER}/dashboard")),
            on_call_pages,
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool, service, None);
        let chat = Self {
            on_call,
            slack,
            app: notification_router(Arc::new(state)),
            answers: format!("{address}/answers"),
            requests: AtomicI64::new(0),
        };
        chat.connect_project(PROJECT).await?;
        chat.connect(ADA, "U0ADA").await?;
        chat.connect(BOB, "U0BOB").await?;
        let owns = json!({
            "projectId": PROJECT, "teamId": TEAM, "permission": "ProjectOwner",
            "isBlockPermission": false,
        });
        chat.on_call.create_row("TeamPermission", owns).await?;
        Ok(Some(chat))
    }

    /// Connects the workspace to a project.
    pub(crate) async fn connect_project(&self, project: Uuid) -> TestResult {
        let connection = json!({
            "projectId": project, "workspaceType": "Slack", "workspaceProjectId": WORKSPACE,
            "authToken": "xoxb-acme", "miscData": { "teamId": WORKSPACE, "botUserId": "U0BOT" },
        });
        self.on_call
            .create_row("WorkspaceProjectAuthToken", connection)
            .await?;
        Ok(())
    }

    pub(crate) async fn connect(&self, person: Uuid, account: &str) -> TestResult {
        self.connect_in(PROJECT, person, account).await
    }

    /// Connects somebody's Slack account in a project.
    pub(crate) async fn connect_in(
        &self,
        project: Uuid,
        person: Uuid,
        account: &str,
    ) -> TestResult {
        let connection = json!({
            "projectId": project, "userId": person, "workspaceType": "Slack",
            "workspaceUserId": account, "authToken": "xoxp", "miscData": {},
        });
        self.on_call
            .create_row("WorkspaceUserAuthToken", connection)
            .await?;
        Ok(())
    }

    /// Sends the server what Slack sends it, signed. What it answers at once.
    pub(crate) async fn sends(
        &self,
        path: &str,
        content_type: &str,
        body: String,
    ) -> TestResult<Value> {
        let at = Utc::now().timestamp() + self.requests.fetch_add(1, Ordering::Relaxed);
        let mut mac = Hmac::<Sha256>::new_from_slice(SIGNING_SECRET.as_bytes())?;
        mac.update(format!("v0:{at}:{body}").as_bytes());
        let signature = format!("v0={}", hex::encode(mac.finalize().into_bytes()));
        let request = Request::post(path)
            .header("content-type", content_type)
            .header("x-slack-request-timestamp", at)
            .header("x-slack-signature", signature)
            .body(Body::from(body))?;
        let response = self.app.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await?;
        Ok(serde_json::from_slice(&body).unwrap_or_default())
    }

    /// Runs `/oneuptime {text}` in `channel` as `account`.
    pub(crate) async fn command(
        &self,
        account: &str,
        channel: &str,
        text: &str,
    ) -> TestResult<Value> {
        let command = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs([
                ("team_id", WORKSPACE),
                ("user_id", account),
                ("channel_id", channel),
                ("channel_name", "ops"),
                ("command", "/oneuptime"),
                ("text", text),
                ("trigger_id", "the-trigger"),
                ("response_url", &self.answers),
            ])
            .finish();
        let form = "application/x-www-form-urlencoded";
        self.sends("/api/slack/command", form, command).await
    }

    /// Submits the form to page someone as Ada, and answers what Slack does with it.
    pub(crate) async fn submit(
        &self,
        form: &Form,
        picked: &[&str],
        message: &str,
    ) -> TestResult<Value> {
        let submission = form.submitted("U0ADA", picked, message);
        self.sends("/api/slack/actions", "application/json", submission)
            .await
    }

    /// What `method` was sent, once it was asked `count` times.
    pub(crate) async fn sent(&self, method: &str, count: usize) -> TestResult<Vec<Value>> {
        until(&format!("{method}, {count} times"), || async {
            let sent = self.slack.sent(method);
            Ok((sent.len() >= count).then_some(sent))
        })
        .await
    }

    /// The form Slack was asked to open as the `count`th.
    pub(crate) async fn form(&self, count: usize) -> TestResult<Form> {
        let opened = self.sent("views.open", count).await?;
        let last = opened.last().ok_or("no form")?;
        assert_eq!(last["trigger_id"], "the-trigger");
        Ok(Form(last["view"].clone()))
    }
}

/// What a test of pages from a chat looks for.
impl OnCallWorld {
    /// The alert called `title`, once it is there.
    pub(crate) async fn alert_called(&self, title: &str) -> TestResult<Uuid> {
        until(&format!("the alert {title}"), || async {
            let id = sqlx::query_scalar(r#"SELECT "_id" FROM "Alert" WHERE "title" = $1"#);
            Ok(id.bind(title).fetch_optional(&self.pool).await?)
        })
        .await
    }

    pub(crate) async fn count(&self, table: &str) -> TestResult<i64> {
        let count = sqlx::AssertSqlSafe(format!(r#"SELECT COUNT(*) FROM "{table}""#));
        Ok(sqlx::query_scalar(count).fetch_one(&self.pool).await?)
    }

    /// Whom a page about the record reached, by name, once it reached as many people.
    pub(crate) async fn paged(
        &self,
        kind: Kind,
        record: Uuid,
        count: usize,
    ) -> TestResult<Vec<String>> {
        let mut people = self.wait_for_people(kind, record, count).await?;
        self.settle().await;
        people.sort();
        Ok(people)
    }

    /// An on-call schedule in which `person` is on call now, as the job that hands over says.
    pub(crate) async fn on_call_now(&self, name: &str, person: Uuid) -> TestResult<Uuid> {
        let schedule = self.schedule(name, &[person]).await?;
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicySchedule" SET "currentUserIdOnRoster" = $2 WHERE "_id" = $1"#,
        )
        .bind(schedule)
        .bind(person)
        .execute(&self.pool)
        .await?;
        Ok(schedule)
    }

    /// The group of people `name` of a chat, which has the ID `id` there and follows `schedules`.
    pub(crate) async fn group_in(
        &self,
        chat: &str,
        (id, name): (&str, &str),
        schedules: &[Uuid],
    ) -> TestResult {
        let group = json!({
            "projectId": PROJECT, "workspaceType": chat, "workspaceGroupId": id, "name": name,
            "onCallDutyPolicySchedules": schedules,
        });
        self.create_row("WorkspaceUserGroup", group).await?;
        Ok(())
    }
}

/// Submitting the form pages about a new alert, with the message as its title: the same as in the
/// Dashboard, and nothing of it says "test".
#[tokio::test]
async fn a_page_from_the_form_opens_an_alert_and_starts_its_policy() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    w.policy("Primary", &[(&[BOB], 5)]).await?;
    w.policy("Retired", &[(&[BOB], 5)]).await?;
    sqlx::query(r#"UPDATE "OnCallDutyPolicy" SET "isArchived" = TRUE WHERE "name" = 'Retired'"#)
        .execute(&w.pool)
        .await?;
    w.on_call_now("Nightly", CAT).await?;
    w.team("Database", &[DAN]).await?;

    // The command is answered at once, and opens the form.
    assert_eq!(chat.command("U0ADA", OPS, "page").await?, Value::Null);
    let form = chat.form(1).await?;
    assert_eq!(form.labels(), ["Who to page", "Message"]);
    assert_eq!(
        form.offers(),
        [
            (
                "On-call schedules",
                vec!["Nightly (Cat Stevens on call now)"]
            ),
            (
                "People",
                vec![
                    "Ada Lovelace (you)",
                    "Bob Kahn",
                    "Cat Stevens",
                    "Dan Rather",
                    "Fay Wray"
                ]
            ),
            ("Teams", vec!["Database", "SRE"]),
            ("On-call policies", vec!["Primary"]),
        ]
    );

    // Nobody picked, nothing written: the form stays open and says so.
    assert_eq!(
        chat.submit(&form, &[], "").await?,
        json!({ "response_action": "errors", "errors": {
            "pageTargets": "Pick who to page.",
            "pageMessage": "Write what the page is about.",
        } })
    );
    assert_eq!(w.count("Alert").await?, 0);

    // The alert is as severe as the project knows: of two at the top of the list, the older one.
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           SELECT $1, 1, "projectId", 'Newer', 'newer', "color", "order" FROM "AlertSeverity"
           WHERE "_id" = $2"#,
    )
    .bind(Uuid::from_u128(1))
    .bind(Kind::Alert.severity(Severity::Critical))
    .execute(&w.pool)
    .await?;
    let title = "Checkout is failing for everybody";
    assert_eq!(
        chat.submit(&form, &["Primary"], title).await?,
        json!({ "response_action": "clear" })
    );
    let alert = w.alert_called(title).await?;
    assert_eq!(w.paged(Kind::Alert, alert, 1).await?, ["Bob"]);
    let (root_cause, severity): (String, Uuid) =
        sqlx::query_as(r#"SELECT "rootCause", "alertSeverityId" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert)
            .fetch_one(&w.pool)
            .await?;
    assert_eq!(
        root_cause,
        "Created by **Ada Lovelace** from Slack to page people."
    );
    assert_eq!(severity, Kind::Alert.severity(Severity::Critical));
    let runs = w.runs(Kind::Alert, alert).await?;
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].policy, "Primary");
    let mails = w.mail.sent();
    let is_bobs = |to: &str, subject: &str| {
        to == "bob" && subject.starts_with("ACTION REQUIRED: Alert #1") && subject.contains(title)
    };
    assert!(
        matches!(mails.as_slice(), [(to, subject)] if is_bobs(to, subject)),
        "{mails:?}"
    );

    // Ada alone is told what was started, and the channel how it goes on.
    let told = chat.sent("chat.postEphemeral", 1).await?;
    assert_eq!(told.len(), 1);
    assert_eq!(
        (&told[0]["channel"], &told[0]["user"]),
        (&json!(OPS), &json!("U0ADA"))
    );
    assert_eq!(
        told[0]["text"],
        "Started on-call policy Primary for Alert #1"
    );
    assert_eq!(
        said(&told[0]),
        format!("📟 Started on-call policy Primary for Alert #1: “{title}”\n\nThe policy's progress follows here as it pages.")
    );
    let address = format!("{SERVER}/dashboard/{PROJECT}/alerts/{alert}");
    assert!(told[0]["blocks"].to_string().contains(&address), "{told:?}");
    let shown = chat.slack.shown_in(OPS);
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!(
        shown[0].starts_with(&format!("📟 Primary is paging for Alert #1\n\n“{title}”")),
        "{shown:?}"
    );
    assert!(
        shown[0].contains("Bob Kahn: paged once · by email"),
        "{shown:?}"
    );
    let everything = format!("{:?}", chat.slack.0.lock());
    assert!(
        !everything.to_lowercase().contains("test page"),
        "{everything}"
    );
    Ok(())
}

/// A form pages people, teams, schedules and policies, one of them or several together.
#[tokio::test]
async fn a_form_pages_whomever_it_offers() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    w.policy("Primary", &[(&[BOB], 5)]).await?;
    w.on_call_now("Nightly", CAT).await?;
    w.team("Database", &[FAY]).await?;
    chat.command("U0ADA", OPS, "page").await?;
    let form = chat.form(1).await?;
    let nightly = "Nightly (Cat Stevens on call now)";
    for (picked, people) in [
        (&["Dan Rather"][..], &["Dan"][..]),
        (&["Database"], &["Fay"]),
        (&[nightly], &["Cat"]),
        (&["Primary"], &["Bob"]),
        (
            &["Dan Rather", "Database", nightly, "Primary"],
            &["Bob", "Cat", "Dan", "Fay"],
        ),
    ] {
        let title = format!("For {}", picked.join(", "));
        chat.submit(&form, picked, &title).await?;
        let alert = w.alert_called(&title).await?;
        assert_eq!(
            w.paged(Kind::Alert, alert, people.len()).await?,
            people,
            "{title}"
        );
    }
    assert_eq!(w.count("Alert").await?, 5);
    // The channel shows whom each page reaches: Ada is told only of the policies.
    let told = chat.slack.sent("chat.postEphemeral");
    let told: Vec<String> = told.iter().map(said).collect();
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(told
        .iter()
        .all(|told| told.starts_with("📟 Started on-call policy Primary for Alert #")));
    // The run of the policy of the last one is a message of its own.
    assert_eq!(chat.slack.shown_in(OPS).len(), 6);
    Ok(())
}

/// The form names whom a page to a schedule goes to now, whatever the roster says: whoever covers
/// for the person on call, there or everywhere, unless they are no member of the project, or cover
/// on another schedule or what one policy pages only. A page from a chat names no policy.
#[tokio::test]
async fn the_form_names_whom_a_page_to_a_schedule_goes_to() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let later = Utc::now() + chrono::Duration::hours(1);
    w.schedule("Holidays", &[]).await?;
    // Dan took over after the roster was worked out.
    w.on_call_now("Nightly", CAT).await?;
    w.away(CAT, Some(DAN), later).await?;
    // Ada covers for Bob in what one policy pages, and the roster names her.
    let office = w.on_call_now("Office", BOB).await?;
    let level = Level {
        schedules: &[office],
        minutes: 5,
        ..Level::default()
    };
    let weekdays = w.policy_of("Weekdays", &[level]).await?;
    w.away_from(Some(weekdays), BOB, Some(ADA), later).await?;
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicySchedule" SET "currentUserIdOnRoster" = $2 WHERE "_id" = $1"#,
    )
    .bind(office)
    .bind(ADA)
    .execute(&w.pool)
    .await?;
    // Ada covers for him on the schedule Secondary, whichever policy pages it.
    let secondary = w.on_call_now("Secondary", BOB).await?;
    w.away_in(secondary, BOB, Some(ADA), later).await?;
    w.on_call_now("Weekend", FAY).await?;
    w.away(FAY, Some(EVE), later).await?;

    chat.command("U0ADA", OPS, "page").await?;
    let form = chat.form(1).await?;
    let schedules = [
        "Holidays (nobody on call now)",
        "Nightly (Dan Rather on call now)",
        "Office (Bob Kahn on call now)",
        "Secondary (Ada Lovelace on call now)",
        "Weekend (Fay Wray on call now)",
    ];
    assert_eq!(form.offers()[0], ("On-call schedules", schedules.to_vec()));
    let paged = ["Dan", "Bob", "Ada", "Fay"];
    for (picked, person) in schedules.into_iter().skip(1).zip(paged) {
        let title = format!("For {person}");
        chat.submit(&form, &[picked], &title).await?;
        let alert = w.alert_called(&title).await?;
        assert_eq!(w.paged(Kind::Alert, alert, 1).await?, [person], "{picked}");
    }
    Ok(())
}

/// People outside the project may read a channel, so what it is told of a page gives nobody's
/// address, and calls somebody who has not joined yet what their invitation does. So do the
/// alert and its feed.
#[tokio::test]
async fn a_page_tells_a_channel_nobodys_address() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    // Neither Ada nor Bob has given a name, and Eve was invited as Evelyn.
    for (sql, person) in [
        (r#"UPDATE "User" SET "name" = '' WHERE "_id" = $1"#, ADA),
        (r#"UPDATE "User" SET "name" = '' WHERE "_id" = $1"#, BOB),
        (
            r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "inviteeName")
               SELECT 1, "projectId", "_id", $1, FALSE, 'Evelyn' FROM "Team" LIMIT 1"#,
            EVE,
        ),
    ] {
        sqlx::query(sql).bind(person).execute(&w.pool).await?;
    }
    let policy = w.policy("Primary", &[(&[BOB, EVE], 5)]).await?;

    // Ada pages Bob, and then a policy that would page him too.
    chat.command("U0ADA", OPS, "page <@U0BOB|bob> Checkout is slow")
        .await?;
    let alert = w.alert_called("Checkout is slow").await?;
    w.wait_for_people(Kind::Alert, alert, 1).await?;
    w.start_policy(Kind::Alert, alert, policy, &InteractionProps::root())
        .await?;
    w.settle().await;

    let root_cause: String =
        sqlx::query_scalar(r#"SELECT "rootCause" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert)
            .fetch_one(&w.pool)
            .await?;
    assert_eq!(root_cause, "Created by **ada** from Slack to page people.");
    let shown = until("what became of the policy", || async {
        let shown = chat.slack.shown_in(OPS).join("\n\n");
        Ok(shown.contains("Evelyn").then_some(shown))
    })
    .await?;
    for line in [
        "📟 ada is paging for Alert #1",
        "bob: paged once · by email",
        "bob: already paged by ada",
        "Evelyn: not paged",
    ] {
        assert!(shown.contains(line), "{line}\nis not in\n{shown}");
    }
    let feed = w.feed(Kind::Alert, alert).await?.join("\n\n");
    assert!(feed.contains("**ada**"), "{feed}");
    for told in [shown, feed] {
        assert!(!told.contains('@') && !told.contains("Eve Curie"), "{told}");
    }
    Ok(())
}

/// An on-call rule starts a policy as soon as the new alert is there, and the policy may have
/// paged before the channel is kept for the alert: the channel shows it all the same.
#[tokio::test]
async fn a_channel_shows_a_policy_that_paged_before_it_was_kept() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let kept_slowly = r#"CREATE FUNCTION slowly() RETURNS trigger LANGUAGE plpgsql AS
            $$ BEGIN PERFORM pg_sleep(2); RETURN NEW; END $$;
        CREATE TRIGGER slowly BEFORE INSERT ON "WorkspaceLiveMessage"
            FOR EACH ROW WHEN (NEW."messageId" = '') EXECUTE FUNCTION slowly();"#;
    run_sql(&w.pool, kept_slowly.to_string()).await?;
    let policy = w.policy("Primary", &[(&[BOB], 5)]).await?;

    chat.command("U0ADA", OPS, "page <@U0BOB|bob> Checkout is slow")
        .await?;
    let alert = w.alert_called("Checkout is slow").await?;
    w.wait_for_people(Kind::Alert, alert, 1).await?;
    w.start_policy(Kind::Alert, alert, policy, &InteractionProps::root())
        .await?;
    // Nothing more happens to the policy's run that would show it: Bob is paged already.
    w.settle().await;

    let shown = until("both runs", || async {
        let shown = chat.slack.shown_in(OPS);
        Ok((shown.len() == 2).then(|| shown.join("\n\n")))
    })
    .await?;
    assert!(shown.contains("Bob Kahn: paged once · by email"), "{shown}");
    assert!(
        shown.contains("Bob Kahn: already paged by Ada Lovelace"),
        "{shown}"
    );
    Ok(())
}

/// With somebody mentioned and a message the page goes out at once.
#[tokio::test]
async fn a_command_that_says_it_all_pages_at_once() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    // Cat's Slack account is not connected: her email address says who she is.
    let command = "page <@U0BOB|bob> <@U0CAT> Checkout is slow";
    assert_eq!(chat.command("U0ADA", OPS, command).await?, Value::Null);
    let alert = w.alert_called("Checkout is slow").await?;
    assert_eq!(w.paged(Kind::Alert, alert, 2).await?, ["Bob", "Cat"]);
    let shown = chat.slack.shown_in(OPS);
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!(
        shown[0].starts_with("📟 Ada Lovelace is paging for Alert #1\n\n“Checkout is slow”"),
        "{shown:?}"
    );
    // The channel shows the page, so Ada is told nothing more.
    let told: Vec<String> = chat.slack.sent("/answers").iter().map(said).collect();
    assert_eq!(
        told,
        ["📟 Paging Bob Kahn and Cat Stevens about a new alert…"]
    );
    assert!(chat.slack.sent("chat.postEphemeral").is_empty());
    assert!(chat.slack.sent("views.open").is_empty());

    // Somebody OneUptime cannot tell is picked in the form, which keeps the rest.
    chat.command(
        "U0ADA",
        OPS,
        "page <@U0BOB|bob> <@U0ZED|zed> Search is slow",
    )
    .await?;
    let form = chat.form(1).await?;
    assert_eq!(
        said(&form.0),
        "⚠️ OneUptime can't tell who @zed is: their Slack account isn't connected to OneUptime. Pick them below."
    );
    let element = |label: &str| {
        let mut fields = form.fields();
        fields.find(|field| field.pointer("/label/text") == Some(&json!(label)))
    };
    let who = element("Who to page").ok_or("nobody to pick")?;
    assert_eq!(
        who["element"]["initial_options"],
        json!([{ "text": { "type": "plain_text", "text": "Bob Kahn" }, "value": format!("user:{BOB}") }])
    );
    let message = element("Message").ok_or("no message")?;
    assert_eq!(message["element"]["initial_value"], "Search is slow");
    assert_eq!(w.count("Alert").await?, 1);
    Ok(())
}

/// In the channel of an incident the page is about the incident, and says who sent it and what
/// they wrote.
#[tokio::test]
async fn a_page_in_an_incidents_channel_is_about_the_incident() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let incident = w.open(Kind::Incident, Severity::Low, &[]).await?;
    w.give_channel(Kind::Incident, incident, &channel_of_record(WAR_ROOM))
        .await?;

    chat.command("U0ADA", WAR_ROOM, "page <@U0BOB> please look at the queue")
        .await?;
    assert_eq!(w.paged(Kind::Incident, incident, 1).await?, ["Bob"]);
    let run: (Option<Uuid>, Option<String>, bool) = sqlx::query_as(
        r#"SELECT "triggeredByUserId", "pageMessage", "isObserverPage"
           FROM "OnCallDutyPolicyExecutionLog" WHERE "triggeredByIncidentId" = $1"#,
    )
    .bind(incident)
    .fetch_one(&w.pool)
    .await?;
    let message = Some("please look at the queue".to_string());
    assert_eq!(run, (Some(ADA), message, false));
    let letters = w.mail.texts_for("bob");
    assert_eq!(letters.len(), 1);
    assert!(letters[0].contains("Ada Lovelace paged you"), "{letters:?}");
    assert!(
        letters[0].contains("please look at the queue"),
        "{letters:?}"
    );

    // The form keeps people informed too, who need no message.
    chat.command("U0ADA", WAR_ROOM, "page").await?;
    let form = chat.form(1).await?;
    assert_eq!(said(&form.0), "🚨 #1 Checkout down");
    assert_eq!(form.labels(), ["Who to page", "Page them as", "Message"]);
    let observers = "Observers: keep them informed";
    chat.submit(&form, &["Cat Stevens", observers], "").await?;
    assert_eq!(w.paged(Kind::Incident, incident, 2).await?, ["Bob", "Cat"]);
    let observed: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog" WHERE "isObserverPage""#,
    )
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(observed, 1);
    assert_eq!(w.count("Alert").await?, 0);

    // Resolved while the form was open: nobody is paged about it, nor about something new.
    let resolved = State::Resolved;
    w.move_to(
        Kind::Incident,
        incident,
        resolved,
        &InteractionProps::root(),
    )
    .await?;
    chat.submit(&form, &["Dan Rather"], "").await?;
    let told = chat.sent("chat.postEphemeral", 1).await?;
    assert_eq!(
        said(&told[0]),
        "Incident #1 was resolved after the form opened, so nobody was paged."
    );
    w.settle().await;
    assert_eq!(w.runs(Kind::Incident, incident).await?.len(), 2);
    assert_eq!(w.count("Alert").await?, 0);
    Ok(())
}

/// Whoever pages is told who was left out, also when somebody else was paged: the message of the
/// page knows nothing of a policy that could not be started, or of somebody who is gone.
#[tokio::test]
async fn who_was_left_out_of_a_page_is_told_though_others_were_paged() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let primary = w.policy("Primary", &[(&[DAN], 5)]).await?;
    let incident = w.open(Kind::Incident, Severity::Low, &[]).await?;
    w.give_channel(Kind::Incident, incident, &channel_of_record(WAR_ROOM))
        .await?;
    chat.command("U0ADA", WAR_ROOM, "page").await?;
    let form = chat.form(1).await?;

    // While the form is open Cat leaves, and no run of the policy can be written.
    w.leave_project(CAT).await?;
    let refuse = format!(
        r#"CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
               $$ BEGIN RAISE EXCEPTION 'refused'; END $$;
           CREATE TRIGGER refuse BEFORE INSERT ON "OnCallDutyPolicyExecutionLog" FOR EACH ROW
               WHEN (NEW."onCallDutyPolicyId" = '{primary}') EXECUTE FUNCTION refuse();"#
    );
    run_sql(&w.pool, refuse).await?;
    let picked = ["Bob Kahn", "Cat Stevens", "Primary"];
    chat.submit(&form, &picked, "Please look").await?;
    assert_eq!(w.paged(Kind::Incident, incident, 1).await?, ["Bob"]);
    let left_out = format!(
        "⚠️ Not everyone you picked was paged about Incident #1: “Please look”\n\n• No member of this project has the ID {CAT}.\n• On-call policy Primary could not be started: an error occurred."
    );
    assert_eq!(chat.whispered(1).await?, [left_out]);

    // Whole, a page is followed in the channel alone.
    chat.submit(&form, &["Dan Rather"], "").await?;
    assert_eq!(w.paged(Kind::Incident, incident, 2).await?, ["Bob", "Dan"]);
    chat.whispered(1).await?;
    Ok(())
}

/// From a channel the bot is not in, a page goes out all the same. Whoever sent it is told in
/// their direct messages whom it reached and where to follow it.
#[tokio::test]
async fn a_page_from_a_channel_without_the_bot_is_told_to_whoever_sent_it() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    w.policy("Primary", &[(&[FAY], 5)]).await?;
    w.team("Database", &[BOB, CAT]).await?;
    chat.command("U0ADA", WITHOUT_THE_BOT, "page").await?;
    let form = chat.form(1).await?;
    let title = "Checkout is slow";
    let picked = ["Dan Rather", "Database", "Primary"];
    chat.submit(&form, &picked, title).await?;
    let alert = w.alert_called(title).await?;
    let paged = w.paged(Kind::Alert, alert, 4).await?;
    assert_eq!(paged, ["Bob", "Cat", "Dan", "Fay"]);
    let told = until("an answer in her direct messages", || async {
        Ok(chat.slack.shown_in("U0ADA").pop())
    });
    assert_eq!(
        told.await?,
        "📟 Paged Database (Bob Kahn and Cat Stevens) and Dan Rather about Alert #1: “Checkout is slow”\n\nStarted on-call policy Primary too.\n\nOneUptime can't post in this conversation, so the page's progress isn't shown here. Follow it on the alert."
    );
    Ok(())
}

/// A user group pages whoever is on call in the schedules it follows. One that follows none the
/// person may see pages nobody, and neither does @here: the form says so, and asks.
#[tokio::test]
async fn a_user_group_pages_the_schedules_it_follows() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let nightly = w.on_call_now("Nightly", CAT).await?;
    let office = w.on_call_now("Office", DAN).await?;
    w.group_in("Slack", ("S0PAY", "payments"), &[nightly, office])
        .await?;
    w.group_in("Slack", ("S0SALES", "sales"), &[]).await?;

    let twice = "<!subteam^S0PAY|@payments> <!subteam^S0PAY|@payments>";
    chat.command("U0ADA", OPS, &format!("page {twice} Checkout is slow"))
        .await?;
    let alert = w.alert_called("Checkout is slow").await?;
    assert_eq!(w.paged(Kind::Alert, alert, 2).await?, ["Cat", "Dan"]);
    let told: Vec<String> = chat.slack.sent("/answers").iter().map(said).collect();
    assert_eq!(told, ["📟 Paging @payments about a new alert…"]);

    let nobody = "page <!subteam^S0SALES|@sales> <!here> Search is slow";
    chat.command("U0ADA", OPS, nobody).await?;
    let not_paged = |group: &str| {
        format!("⚠️ OneUptime can't page {group} Pick the on-call schedule, the team or the people below.")
    };
    let follows_none = |group: &str| {
        not_paged(&format!(
            "{group}: it isn't connected to an on-call schedule you can see."
        ))
    };
    assert_eq!(
        said(&chat.form(1).await?.0),
        [follows_none("@sales"), not_paged("@here.")].join("\n")
    );

    // Eve may page people, and see no schedule: she is not told that the group follows some.
    let guests = w.team("Guests", &[EVE]).await?;
    for permission in [
        "CreateProjectOnCallDutyPolicyExecutionLog",
        "CreateAlert",
        "ReadProjectTeam",
    ] {
        let may = json!({
            "projectId": PROJECT, "teamId": guests, "permission": permission,
            "isBlockPermission": false,
        });
        w.create_row("TeamPermission", may).await?;
    }
    chat.connect(EVE, "U0EVE").await?;
    let command = "page <!subteam^S0PAY|@payments> Login is slow";
    chat.command("U0EVE", OPS, command).await?;
    let form = chat.form(2).await?;
    assert_eq!(said(&form.0), follows_none("@payments"));
    let headings: Vec<&str> = form.offers().iter().map(|(heading, _)| *heading).collect();
    assert_eq!(headings, ["People", "Teams"]);
    assert_eq!(w.count("Alert").await?, 1);
    Ok(())
}

/// The form lists a hundred of each kind. Whom it leaves out it names, and says how to page them.
#[tokio::test]
async fn the_form_says_whom_its_lists_leave_out() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let nightly = w.on_call_now("Nightly", CAT).await?;
    w.group_in("Slack", ("S0PAY", "payments"), &[nightly])
        .await?;
    // By name they come before everybody else.
    let a_hundred_more = format!(
        r#"WITH "people" AS (
               INSERT INTO "User" ("version", "name", "email", "slug")
               SELECT 1, 'Aaron ' || n, 'aaron' || n || '@example.com', 'aaron-' || n
               FROM generate_series(1, 100) n RETURNING "_id"
           )
           INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "invitationAcceptedAt")
           SELECT 1, '{PROJECT}', '{TEAM}', "_id", TRUE, now() FROM "people";
           INSERT INTO "OnCallDutyPolicySchedule" ("version", "projectId", "name", "slug")
           SELECT 1, '{PROJECT}', 'A schedule ' || n, 'a-schedule-' || n
           FROM generate_series(1, 100) n;"#
    );
    run_sql(&w.pool, a_hundred_more).await?;

    let command = "page <@U0BOB|bob> <!subteam^S0PAY|@payments>";
    chat.command("U0ADA", OPS, command).await?;
    let form = chat.form(1).await?;
    assert_eq!(
        said(&form.0),
        "⚠️ Bob Kahn isn't in the list below. To page them, run /oneuptime page again with them @mentioned and a message.\n⚠️ The on-call schedules @payments follows aren't in the list below. To page them, run /oneuptime page again with @payments and a message."
    );
    let who = form.fields().next().ok_or("nobody to pick")?;
    let hint = who.pointer("/hint/text").and_then(Value::as_str);
    let hint = hint.unwrap_or_default();
    assert!(
        hint.ends_with("5 more people aren't listed. @mention anyone to page them at once."),
        "{hint}"
    );
    assert_eq!(who["element"]["initial_options"], Value::Null);
    Ok(())
}

/// Of two policies with one name nobody guesses which is meant: the form asks, and keeps the
/// message.
#[tokio::test]
async fn of_two_policies_with_one_name_the_form_asks_which() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    // Names were not unique in every version.
    for _ in 0..2 {
        w.policy("Primary", &[(&[BOB], 5)]).await?;
    }
    chat.command("U0ADA", OPS, "page primary: checkout is slow")
        .await?;
    let form = chat.form(1).await?;
    assert_eq!(
        said(&form.0),
        "⚠️ More than one on-call policy is called Primary. Pick the one you mean below."
    );
    let fields: Vec<&Value> = form.fields().collect();
    assert_eq!(fields[0]["element"]["initial_options"], Value::Null);
    assert_eq!(fields[1]["element"]["initial_value"], "checkout is slow");
    assert_eq!(w.count("Alert").await?, 0);
    Ok(())
}

/// Who may not page is told, and nothing is written.
#[tokio::test]
async fn who_may_not_page_is_told() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let page = "page <@U0BOB> Checkout is slow";
    chat.command("U0FAY", OPS, page).await?;
    let told = chat.sent("/answers", 1).await?;
    assert!(
        said(&told[0]).starts_with("🔗 Connect your Slack account to page someone. "),
        "{told:?}"
    );

    // Eve is in the project, and may do nothing there.
    w.team("Guests", &[EVE]).await?;
    chat.connect(EVE, "U0EVE").await?;
    chat.command("U0EVE", OPS, page).await?;
    let told = chat.sent("/answers", 2).await?;
    assert!(
        said(&told[1]).starts_with("You do not have permission to page people."),
        "{told:?}"
    );
    w.settle().await;
    assert_eq!(w.count("Alert").await?, 0);
    assert_eq!(w.count("OnCallDutyPolicyExecutionLog").await?, 0);
    assert_eq!(chat.slack.sent("/answers").len(), 2);
    assert!(chat.slack.sent("views.open").is_empty());
    Ok(())
}

/// A run somebody starts with no record to page about, as the older form did, pages nobody and
/// says why. It is no test page.
#[tokio::test]
async fn a_run_about_nothing_pages_nobody_and_says_why() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let policy = w.policy("Primary", &[(&[BOB], 5)]).await?;
    let run = json!({
        "projectId": PROJECT, "onCallDutyPolicyId": policy,
        "userNotificationEventType": "Alert Created",
    });
    let run = w
        .create_row_as("OnCallDutyPolicyExecutionLog", run, &signed_in(DAN))
        .await?;
    w.settle().await;
    w.run_job(1).await?;
    let (status, message): (String, String) = sqlx::query_as(
        r#"SELECT "status", "statusMessage" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(run)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(status, "Execution Completed - No One Notified");
    assert_eq!(
        message,
        "Execution completed because this page names no incident, alert or episode."
    );
    assert!(w.mail.sent().is_empty(), "{:?}", w.mail.sent());
    Ok(())
}
