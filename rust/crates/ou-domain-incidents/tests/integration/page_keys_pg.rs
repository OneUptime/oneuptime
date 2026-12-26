//! A key pressed on a page's call through another provider than Twilio (#17411): from the page
//! over what the provider is told to what the key does, and what the person hears then. A
//! stand-in takes the calls, and what a provider brings is signed as that provider signs it.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::{to_bytes, Bytes};
use axum::http::StatusCode;
use axum::{Json, Router};
use chrono::Utc;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::call_keypad::DomainKeypadAnswers;
use ou_domain_incidents::escalation::{StartExecutionRequest, TriggeredRecordKind};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::paging_feed::PagingFeed;
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::state::{
    EscalationRuleRecord, IncidentsDomainState, IncidentsSharedParts, ManualClock,
    OnCallPolicyRecord, OnCallStore, UnconfiguredAiDraftProvider, UnconfiguredTranscriptProvider,
};
use ou_domain_incidents::twilio::InMemoryTwilioAccounts;
use ou_model_hooks::DashboardUrl;
use ou_notifications::on_call_answers::OnCallKeypadAnswersRelay;
use ou_notifications::provider_webhooks::{
    posts_forms, telnyx_public_key, vonage_private_key, Webhook, PUBLIC_BASE,
};
use ou_notifications::router::{notification_router, NotificationRouterState};
use ou_notifications::voice_sms::AlternativeTelephonyDispatcher;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tower::ServiceExt;
use url::Url;
use uuid::Uuid;

use crate::blocked_project_pages_pg::{written, TestResult};

pub const SIGNING_KEY: &str = "the key page links and keypads are signed with";
pub const ADA: &str = "+15550002221";
pub const GRACE: &str = "+15550002222";
/// What the providers sign with for the project's account, and for the one of another project.
const ITS_SECRET: &str = "dGhlIHByb2plY3QncyBzZWNyZXQ=";
const ANOTHERS_SECRET: &str = "YW5vdGhlciBwcm9qZWN0J3Mgc2VjcmV0";
const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>"#;
/// OneUptime's own gateway, which somebody runs next to their telephone system.
const OWN_GATEWAY: &str = "SIP Voice Gateway";
/// What a call about an incident asks, and says when no key is pressed.
const QUESTION: &str = "Press 1 to acknowledge, or 2 to escalate.";
const QUESTION_OF_OWN_GATEWAY: &str = "Press 1 to acknowledge, 2 to escalate, or 3 to resolve.";
const NO_KEY: &str = "You did not press a key, so this incident is not acknowledged. Good bye.";

/// The settings and the secrets a project saves for its account with `provider`, which signs its
/// webhooks with `secret`.
fn account(provider: &str, secret: &str) -> TestResult<(Value, Value)> {
    let from = "+15550001111";
    Ok(match provider {
        "Plivo" => (
            json!({ "authId": "MA1", "fromNumber": from, "callVoice": "Polly.Vicki" }),
            json!({ "authToken": secret }),
        ),
        "Telnyx" => (
            json!({
                "texmlApplicationId": "app-1", "fromNumber": from, "callVoice": "Polly.Vicki",
                "publicKey": telnyx_public_key(secret)?,
            }),
            json!({ "apiKey": "key-1" }),
        ),
        "Vonage" => (
            json!({ "applicationId": "app-1", "fromNumber": from }),
            json!({ "privateKey": vonage_private_key()?, "signatureSecret": secret }),
        ),
        OWN_GATEWAY => (
            json!({ "gatewayUrl": "https://sip.example.com", "fromNumber": from }),
            json!({ "gatewaySecret": secret }),
        ),
        _ => (
            json!({ "applicationKey": "app-1", "fromNumber": from }),
            json!({ "applicationSecret": secret }),
        ),
    })
}

/// A stand-in for every provider, which takes all it is sent: where it is, and what it was asked
/// for. Twilio is sent forms, the others JSON.
async fn stand_in() -> TestResult<(Url, Arc<Mutex<Vec<Value>>>)> {
    let asked: Arc<Mutex<Vec<Value>>> = Arc::default();
    let seen = Arc::clone(&asked);
    let app = Router::new().fallback(move |body: Bytes| {
        let form: HashMap<_, _> = url::form_urlencoded::parse(&body).collect();
        seen.lock()
            .push(serde_json::from_slice(&body).unwrap_or_else(|_| json!(form)));
        async { Json(json!({ "uuid": "call-1", "MessageId": "call-1", "sid": "call-1" })) }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = Url::parse(&format!("http://{}", listener.local_addr()?))?;
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((address, asked))
}

/// A server that pages people: Ada on the first level of the policy, Grace on the second.
pub struct World {
    _database: ou_testkit::TestPgDatabase,
    pub pool: PgPool,
    /// The one that calls them, when they answer by a key.
    provider: &'static str,
    /// What the stand-in was asked for.
    pub asked: Arc<Mutex<Vec<Value>>>,
    pub state: Arc<IncidentsDomainState>,
    /// The routes a provider comes to.
    app: Router,
    pub project: Uuid,
    pub team: Uuid,
    policy: Uuid,
    severity: Uuid,
    created: Uuid,
}

impl World {
    /// Ada and Grace are called through the account their project has with `provider`, and so are
    /// the people of another project.
    async fn new(provider: &'static str) -> TestResult<Option<Self>> {
        let Some(mut world) = Self::paging_by(&["UserCall"]).await? else {
            return Ok(None);
        };
        world.provider = provider;
        let another = json!({ "name": "Another", "slug": "another" });
        let another = written(&world.pool, "Project", another).await?;
        for (project, secret) in [(world.project, ITS_SECRET), (another, ANOTHERS_SECRET)] {
            let (settings, secrets) = account(provider, secret)?;
            world
                .save_account(project, provider, settings, &secrets)
                .await?;
        }
        Ok(Some(world))
    }

    /// Has the SMS and the calls of `project` go out through an account of its own.
    pub async fn save_account(
        &self,
        project: Uuid,
        provider: &str,
        settings: Value,
        secrets: &Value,
    ) -> TestResult {
        let account = json!({
            "projectId": project, "name": provider, "slug": provider, "providerType": provider,
            "usedFor": "Calls and SMS", "isProjectDefaultForSms": true,
            "isProjectDefaultForCalls": true,
            "providerConfig": settings, "providerSecrets": secrets.to_string(),
        });
        written(&self.pool, "ProjectCallSMSConfig", account).await?;
        Ok(())
    }

    /// People are paged on the numbers they have in each of `tables`. Nothing is saved yet of
    /// what that goes out through.
    pub async fn paging_by(tables: &[&str]) -> TestResult<Option<Self>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let project = json!({
            "name": "Acme", "slug": "acme",
            "enableCallNotifications": true, "enableSmsNotifications": true,
        });
        let project = written(&pool, "Project", project).await?;
        let severity = json!({ "projectId": project, "name": "Critical", "slug": "critical", "color": "#dc2626", "order": 1 });
        let severity = written(&pool, "IncidentSeverity", severity).await?;
        let created = json!({ "projectId": project, "name": "Identified", "slug": "identified", "color": "#dc2626", "order": 1, "isCreatedState": true });
        let created = written(&pool, "IncidentState", created).await?;
        let acknowledged = json!({ "projectId": project, "name": "Acknowledged", "slug": "acknowledged", "color": "#ffbf53", "order": 2, "isAcknowledgedState": true });
        written(&pool, "IncidentState", acknowledged).await?;
        let team = json!({ "projectId": project, "name": "Members", "slug": "members" });
        let team = written(&pool, "Team", team).await?;

        // What an answer acknowledges the incident through.
        let mut hooks = PgHookRegistry::new();
        let incidents = IncidentsHookDeps::new(false).with_postgres(pool.clone());
        register_model_hooks(&mut hooks, &incidents)?;
        let records = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let feed = PagingFeed::new(
            pool.clone(),
            Arc::new(records),
            DashboardUrl::new(true, "oneuptime.example.com"),
        );
        let store: Arc<dyn OnCallStore> =
            Arc::new(PgOnCallStore::new(pool.clone(), SIGNING_KEY, None).with_paging_feed(feed));
        let policy = Uuid::new_v4();
        store
            .upsert_policy(OnCallPolicyRecord {
                id: policy.to_string(),
                project_id: project.to_string(),
                name: "Payments".to_owned(),
                repeat_policy_if_no_one_acknowledges: false,
                repeat_policy_if_no_one_acknowledges_no_of_times: 0,
                owner_team_ids: Vec::new(),
            })
            .await?;
        let people = [("Ada", ADA, "First line"), ("Grace", GRACE, "Second line")];
        for (order, (name, phone, level)) in (1..).zip(people) {
            let user =
                json!({ "name": name, "slug": name, "email": format!("{name}@example.com") });
            let user = written(&pool, "User", user).await?;
            let member = json!({ "projectId": project, "teamId": team, "userId": user, "hasAcceptedInvitation": true });
            written(&pool, "TeamMember", member).await?;
            for table in tables {
                let phone = json!({ "projectId": project, "userId": user, "phone": phone, "isVerified": true, "verificationCode": "123456" });
                let phone = written(&pool, table, phone).await?;
                let of_the_rule = if *table == "UserSMS" {
                    "userSmsId"
                } else {
                    "userCallId"
                };
                // Each is told again after ten minutes, so that a page stays open until then.
                for minutes in [0, 10] {
                    let rule = json!({
                        "projectId": project, "userId": user, of_the_rule: phone,
                        "ruleType": "When incident on-call policy is executed",
                        "incidentSeverityId": severity, "notifyAfterMinutes": minutes,
                        "isOptOut": false,
                    });
                    written(&pool, "UserNotificationRule", rule).await?;
                }
            }
            store
                .upsert_escalation_rule(EscalationRuleRecord {
                    id: Uuid::new_v4().to_string(),
                    project_id: project.to_string(),
                    on_call_duty_policy_id: policy.to_string(),
                    name: level.to_owned(),
                    order,
                    escalate_after_in_minutes: 30,
                    user_ids: vec![user.to_string()],
                    team_ids: Vec::new(),
                    schedule_ids: Vec::new(),
                    next_in_rotation_schedule_ids: Vec::new(),
                })
                .await?;
        }

        let (address, asked) = stand_in().await?;
        let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(100));
        let dispatcher = LiveNotificationDispatcher::new(
            pool.clone(),
            None,
            Arc::new(InMemoryTwilioAccounts::new()),
            SIGNING_KEY,
            None,
        )
        .with_public_base_url(PUBLIC_BASE)
        .with_cache(Arc::clone(&cache))
        .with_twilio_base_url(address.as_str().trim_end_matches('/'))
        .with_alternative_dispatcher(AlternativeTelephonyDispatcher::new().asking_instead(address));
        let members = InMemoryAuthResolver::new("page-keys");
        members.add_project(ProjectAuthState {
            project_id: project.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let state = IncidentsDomainState::new(
            Arc::new(members),
            Arc::new(PgIncidentsStore::new(pool.clone())),
            store,
            Arc::new(UnconfiguredAiDraftProvider),
            Arc::new(UnconfiguredTranscriptProvider),
            Arc::new(dispatcher),
            SIGNING_KEY,
            Arc::new(ManualClock::new(Utc::now())),
            IncidentsSharedParts::in_process(),
        );
        let keypad_answers = OnCallKeypadAnswersRelay::default();
        assert!(keypad_answers.fill(Arc::new(DomainKeypadAnswers::new(Arc::clone(&state)))));
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let routes = NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            keypad_answers,
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), service, Some(cache));
        Ok(Some(Self {
            _database: database,
            pool,
            provider: "",
            asked,
            state,
            app: notification_router(Arc::new(routes)),
            project,
            team,
            policy,
            severity,
            created,
        }))
    }

    /// Pages for a new incident called `title`: the run.
    pub async fn page_for(&self, title: &str) -> TestResult<String> {
        let incident = json!({
            "projectId": self.project, "title": title, "slug": title,
            "currentIncidentStateId": self.created, "incidentSeverityId": self.severity,
        });
        let incident = written(&self.pool, "Incident", incident).await?;
        let (run, _) = self
            .state
            .escalation_engine
            .start_execution(StartExecutionRequest {
                project_id: self.project.to_string(),
                on_call_duty_policy_id: self.policy.to_string(),
                record_kind: TriggeredRecordKind::Incident,
                record_id: incident.to_string(),
                trigger_title: title.to_owned(),
                is_test_page: false,
            })
            .await?;
        on_their_way::finish().await;
        Ok(run.id)
    }

    /// Pages for a new incident called `title`: the run, and the call the provider was asked for.
    pub async fn page(&self, title: &str) -> TestResult<(String, Value)> {
        let run = self.page_for(title).await?;
        Ok((run, self.last_call(ADA)?))
    }

    /// The last call the provider was asked for, which is one to `phone`.
    fn last_call(&self, phone: &str) -> TestResult<Value> {
        let call = self
            .asked
            .lock()
            .last()
            .cloned()
            .ok_or("nobody is called")?;
        assert!(call.to_string().contains(&phone[1..]), "{phone}: {call}");
        Ok(call)
    }

    /// What the provider is told when it brings `fields` to `path`, signed with `secret`.
    async fn answer(&self, webhook: &Webhook) -> TestResult<(StatusCode, String)> {
        let answer = self.app.clone().oneshot(webhook.request()?).await?;
        let status = answer.status();
        let body = to_bytes(answer.into_body(), usize::MAX).await?;
        on_their_way::finish().await;
        Ok((status, String::from_utf8(body.to_vec())?))
    }

    /// What the call says, and asks: Plivo is told only once somebody answers.
    async fn script(&self, call: &Value) -> TestResult<String> {
        let Some(address) = call["answer_url"].as_str() else {
            return Ok(call.to_string());
        };
        let path = address
            .strip_prefix(&format!("{PUBLIC_BASE}/notification"))
            .ok_or("Plivo is sent to another server")?;
        let asks = Webhook::by(self.provider, ITS_SECRET, path, &[("CallUUID", "call-1")])?;
        let (status, script) = self.answer(&asks).await?;
        assert_eq!(status, StatusCode::OK, "{script}");
        Ok(script)
    }

    /// `key`, pressed on a call that sends its keys to `path`, as the provider brings it. Nothing
    /// pressed is an empty key.
    fn key(&self, secret: &str, path: &str, key: &str) -> Result<Webhook, String> {
        let provider = self.provider;
        if posts_forms(provider) {
            let mut fields = vec![("CallUUID", "call-1")];
            fields.extend((!key.is_empty()).then_some(("Digits", key)));
            return Webhook::by(provider, secret, path, &fields);
        }
        let event = if provider == OWN_GATEWAY {
            json!({ "callId": "call-1", "digit": key })
        } else if provider == "Vonage" {
            json!({ "uuid": "call-1", "dtmf": { "digits": key, "timed_out": key.is_empty() } })
        } else {
            let kind = if key.is_empty() { "timeout" } else { "return" };
            json!({
                "event": "pie", "callid": "call-1", "version": 1,
                "menuResult": { "type": kind, "value": key, "menuId": "main", "inputMethod": "dtmf" },
            })
        };
        let application = format!("app-1:{secret}");
        let secret = if provider == "Sinch" {
            &application
        } else {
            secret
        };
        Webhook::with_json(provider, secret, path, &event)
    }

    /// What the provider is told to do after `key`.
    async fn hears(&self, path: &str, key: &str) -> TestResult<Value> {
        let (status, told) = self.answer(&self.key(ITS_SECRET, path, key)?).await?;
        assert_eq!(status, StatusCode::OK, "{told}");
        Ok(serde_json::from_str(&told).unwrap_or(Value::String(told)))
    }

    /// The status of the first page of the run, who acknowledged the run, and whether the
    /// incident is acknowledged.
    pub async fn became(&self, run: &str) -> TestResult<(String, Option<String>, bool)> {
        Ok(sqlx::query_as(
            r#"SELECT page."status", person."name", state."isAcknowledgedState"
               FROM "OnCallDutyPolicyExecutionLog" run
               JOIN "UserOnCallLogTimeline" page ON page."onCallDutyPolicyExecutionLogId" = run."_id"
               JOIN "Incident" incident ON incident."_id" = run."triggeredByIncidentId"
               JOIN "IncidentState" state ON state."_id" = incident."currentIncidentStateId"
               LEFT JOIN "User" person ON person."_id" = run."acknowledgedByUserId"
               WHERE run."_id" = $1::uuid ORDER BY page."createdAt" LIMIT 1"#,
        )
        .bind(run)
        .fetch_one(&self.pool)
        .await?)
    }
}

/// Where a call that is told `script` has its keys sent, below the notification routes.
fn keys_go_to(script: &str) -> TestResult<String> {
    let before = format!("{PUBLIC_BASE}/notification/call/pressed-key/");
    let (_, rest) = script
        .split_once(&before)
        .ok_or_else(|| format!("no address for the keys: {script}"))?;
    let end = rest.find(['"', '\\']).ok_or("an address without an end")?;
    let address = rest[..end].replace("&amp;", "&");
    Ok(format!("/call/pressed-key/{address}"))
}

/// What `provider` is told when the person is to hear `words` before the call ends.
fn last_words(provider: &str, words: &str) -> Value {
    match provider {
        "Plivo" => json!(format!(
            r#"{XML}<Response><Speak voice="Polly.Vicki" language="en-US">{words}</Speak><Hangup/></Response>"#
        )),
        "Telnyx" => json!(format!(
            r#"{XML}<Response><Say voice="Polly.Vicki" language="en-US">{words}</Say><Hangup/></Response>"#
        )),
        "Vonage" => {
            json!([{ "action": "talk", "text": words, "language": "en-US", "bargeIn": false }])
        }
        OWN_GATEWAY => json!({ "say": words }),
        _ => json!({
            "instructions": [{ "name": "say", "text": words, "locale": "en-US" }],
            "action": { "name": "hangup" },
        }),
    }
}

async fn keys_answer_a_page(provider: &'static str) -> TestResult {
    let world = ou_testkit::or_skip!(World::new(provider).await?);
    let (run, call) = world.page("API outage").await?;
    let keys = keys_go_to(&world.script(&call).await?)?;
    let before = world.became(&run).await?;
    assert_eq!((before.1.as_deref(), before.2), (None, false), "{before:?}");

    // Nobody but the provider brings a key, and only for the account that places the call.
    let mut unsigned = world.key(ITS_SECRET, &keys, "1")?;
    unsigned.signed.clear();
    let mut changed = world.key(ITS_SECRET, &keys, "2")?;
    changed.body = world.key(ITS_SECRET, &keys, "1")?.body;
    for refused in [
        unsigned,
        changed,
        world.key(ANOTHERS_SECRET, &keys, "1")?,
        world.key(ANOTHERS_SECRET, &keys, "2")?,
    ] {
        let (status, told) = world.answer(&refused).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{told}");
    }
    assert_eq!(world.became(&run).await?, before);
    assert_eq!(world.asked.lock().len(), 1, "nobody else was called");

    let last_words = |words: &str| last_words(provider, words);
    let nothing_pressed = world.hears(&keys, "").await?;
    assert_eq!(nothing_pressed, last_words(NO_KEY));
    // A key that does nothing: the call asks again, twice.
    let mut asked_at = keys.clone();
    if provider != "Sinch" {
        for _ in 0..2 {
            let asked_again = world.hears(&asked_at, "7").await?.to_string();
            let question = if provider == OWN_GATEWAY {
                QUESTION_OF_OWN_GATEWAY
            } else {
                QUESTION
            };
            for words in ["That key does nothing.", question] {
                assert!(asked_again.contains(words), "{asked_again}");
            }
            asked_at = keys_go_to(&asked_again)?;
        }
    }
    let wrong_again = world.hears(&asked_at, "7").await?;
    assert_eq!(
        wrong_again,
        last_words("That key does nothing, so this incident is not acknowledged. Good bye.")
    );
    assert_eq!(world.became(&run).await?, before);

    for _ in 0..2 {
        assert_eq!(
            world.hears(&asked_at, "1").await?,
            last_words("You have acknowledged this incident. Good bye")
        );
    }
    assert_eq!(
        world.became(&run).await?,
        ("Acknowledged".to_owned(), Some("Ada".to_owned()), true)
    );
    assert_eq!(world.asked.lock().len(), 1, "Grace is not called");

    let (run, call) = world.page("Checkout is slow").await?;
    let keys = keys_go_to(&world.script(&call).await?)?;
    assert_eq!(
        world.hears(&keys, "2").await?,
        last_words("You escalated this incident. The policy is now paging Second line (Level 2 of 2): Grace. Good bye.")
    );
    world.last_call(GRACE)?;
    assert_eq!(world.became(&run).await?.1, None);
    Ok(())
}

#[tokio::test]
async fn a_key_pressed_on_a_call_through_plivo_answers_the_page() -> TestResult {
    keys_answer_a_page("Plivo").await
}

#[tokio::test]
async fn a_key_pressed_on_a_call_through_telnyx_answers_the_page() -> TestResult {
    keys_answer_a_page("Telnyx").await
}

#[tokio::test]
async fn a_key_pressed_on_a_call_through_vonage_answers_the_page() -> TestResult {
    keys_answer_a_page("Vonage").await
}

#[tokio::test]
async fn a_key_pressed_on_a_call_through_sinch_answers_the_page() -> TestResult {
    keys_answer_a_page("Sinch").await
}

#[tokio::test]
async fn a_key_pressed_on_a_call_through_the_sip_voice_gateway_answers_the_page() -> TestResult {
    keys_answer_a_page(OWN_GATEWAY).await
}

/// A call through the SIP voice gateway takes 3 too, from whoever may resolve the incident.
#[tokio::test]
async fn a_three_resolves_the_incident_that_a_call_is_about() -> TestResult {
    let world = ou_testkit::or_skip!(World::new(OWN_GATEWAY).await?);
    let state = json!({ "projectId": world.project, "name": "Resolved", "slug": "resolved", "color": "#16a34a", "order": 3, "isResolvedState": true });
    let resolved = written(&world.pool, "IncidentState", state).await?;
    // With what follows a move: the incident is in the state it was moved to.
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false).with_postgres(world.pool.clone()),
    )?;
    let records = SqlxPgExecutor::new(world.pool.clone(), None);
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let records = PgService::new(Arc::new(records), config);
    world.state.set_record_service(Arc::new(records));
    let (_, call) = world.page("API outage").await?;
    let keys = keys_go_to(&call.to_string())?;
    let is_resolved = async || -> TestResult<bool> {
        let sql = r#"SELECT count(*) FROM "Incident" WHERE "currentIncidentStateId" = $1"#;
        let count: i64 = sqlx::query_scalar(sql)
            .bind(resolved)
            .fetch_one(&world.pool)
            .await?;
        Ok(count == 1)
    };

    let not_allowed = "You are not allowed to resolve it, so it is still open. Good bye.";
    let told = world.hears(&keys, "3").await?;
    assert_eq!(told, last_words(OWN_GATEWAY, not_allowed));
    assert!(!is_resolved().await?);

    let owner =
        json!({ "projectId": world.project, "teamId": world.team, "permission": "ProjectOwner" });
    written(&world.pool, "TeamPermission", owner).await?;
    // The gateway brings a key again whose answer it did not get.
    for _ in 0..2 {
        let told = world.hears(&keys, "3").await?;
        assert_eq!(told, last_words(OWN_GATEWAY, "It is resolved. Good bye."));
        assert!(is_resolved().await?);
    }
    assert_eq!(world.asked.lock().len(), 1, "Grace is not called");
    Ok(())
}

/// Plivo is told the page and what the keys do, twice, in the voice the project chose.
#[tokio::test]
async fn plivo_reads_a_page_out_twice_and_waits_for_a_key() -> TestResult {
    let world = ou_testkit::or_skip!(World::new("Plivo").await?);
    let (_, call) = world.page("API outage").await?;
    let script = world.script(&call).await?;
    let keys = keys_go_to(&script)?.replace('&', "&amp;");
    let say =
        |words: &str| format!(r#"<Speak voice="Polly.Vicki" language="en-US">{words}</Speak>"#);
    let page = say(&format!(
        "This is a call from Acme. A new Critical incident has been created. API outage. {QUESTION}"
    ));
    let nobody = say(NO_KEY);
    assert_eq!(
        script,
        format!(
            r#"{XML}<Response><GetInput inputType="dtmf" numDigits="1" executionTimeout="10" method="POST" redirect="true" action="{PUBLIC_BASE}/notification{keys}">{page}<Wait length="5"/>{page}</GetInput>{nobody}<Hangup/></Response>"#
        )
    );
    Ok(())
}
