//! What is written of an SMS and of a call from the moment its provider took it until it reports
//! what became of it, and what OneUptime Health says when Twilio never does (#17198, #17303).

use axum::routing::any;
use ou_admin::twilio_callbacks::{read_twilio_callbacks, twilio_callback_findings};
use ou_config::setup::InstallKind;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::provider_webhooks::{telnyx_public_key, Webhook, PUBLIC_BASE};
use ou_notifications::router::{notification_router, NotificationRouterState};
use ou_notifications::saved_telephony::save_server_telephony;
use tower::ServiceExt as _;
use url::form_urlencoded;

use super::secret_messages::{project, serve};
use super::*;

type BoxError = Box<dyn std::error::Error>;

/// What every provider signs its reports with.
const SECRET: &str = "the-secret-of-reports";
const THEIR_NUMBER: &str = "+15552223333";
/// How the providers call every message.
const ITS_ID: &str = "message-1";

/// What a provider reports of a message.
#[derive(Clone, Copy)]
struct Report {
    provider: &'static str,
    /// The field of what it was asked that has the address for the report.
    to: &'static str,
    says: (&'static str, &'static str),
}

impl Report {
    /// Posts it to the address the provider was given when it was `asked` to take the message.
    async fn post(self, app: &Router, asked: &str) -> Result<StatusCode, String> {
        let form: HashMap<_, _> = form_urlencoded::parse(asked.as_bytes()).collect();
        let asked = serde_json::from_str(asked).unwrap_or_else(|_| json!(form));
        let address = asked[self.to].as_str().ok_or("it was given no address")?;
        let path = address.split('#').next().unwrap_or_default();
        let path = path.strip_prefix(PUBLIC_BASE);
        let path = path.and_then(|path| path.strip_prefix("/notification"));
        let path = path.ok_or("the address of another server")?;
        let report = Webhook::by(self.provider, SECRET, path, &[self.says])?;
        let request = report.request().map_err(|error| error.to_string())?;
        let Ok(answer) = app.clone().oneshot(request).await;
        Ok(answer.status())
    }
}

/// The settings of a server whose SMS and calls go out through `provider`, which is asked to
/// report.
fn through(provider: &str) -> Result<Value, String> {
    let (settings, secrets) = match provider {
        "Twilio" => {
            return Ok(json!({
                "twilioAccountSID": "AC1", "twilioAuthToken": SECRET,
                "twilioPrimaryPhoneNumber": "+15550001111",
            }))
        }
        "Telnyx" => (
            json!({
                "fromNumber": "+15550009999", "texmlApplicationId": "app-1",
                "publicKey": telnyx_public_key(SECRET)?,
            }),
            json!({ "apiKey": "key-1" }),
        ),
        "SIP Voice Gateway" => (
            json!({ "gatewayUrl": "https://sip.example.com" }),
            json!({ "gatewaySecret": SECRET }),
        ),
        _ => (
            json!({ "url": "https://gateway.example.com", "enableStatusCallback": true }),
            json!({ "secret": SECRET }),
        ),
    };
    let (settings, secrets) = (json!({ provider: settings }), json!({ provider: secrets }));
    Ok(json!({
        "smsProvider": provider, "smsProviderConfig": settings, "smsProviderSecrets": secrets,
        "callProvider": provider, "callProviderConfig": settings, "callProviderSecrets": secrets,
    }))
}

/// An installation whose providers are one stand-in.
struct World {
    _database: ou_testkit::TestPgDatabase,
    pool: PgPool,
    project: Uuid,
    person: Uuid,
    stand_in: Url,
    /// What the stand-in was asked last, and what it answers.
    asked: Arc<Mutex<String>>,
    answer: Arc<Mutex<Value>>,
    /// What it reports before it answers.
    early: Arc<Mutex<Option<Report>>>,
    /// Where reports are taken.
    app: Router,
}

impl World {
    async fn new() -> Result<Option<Self>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let project = project(&pool, json!({})).await?;
        let person = json!({ "email": "ada@example.com", "name": "Ada" });
        let person = Uuid::parse_str(&seed_row(&pool, "", "User", person).await?)?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let state = NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            ..NotificationRouterState::default()
        };
        let state = state.with_pg_stores(pool.clone(), Arc::new(service), None);
        let app = notification_router(Arc::new(state));

        let asked: Arc<Mutex<String>> = Arc::default();
        let answer = Arc::new(Mutex::new(
            json!({ "sid": ITS_ID, "data": { "id": ITS_ID } }),
        ));
        let early: Arc<Mutex<Option<Report>>> = Arc::default();
        let of_provider = (
            Arc::clone(&asked),
            Arc::clone(&answer),
            Arc::clone(&early),
            app.clone(),
        );
        let provider = Router::new().fallback(any(move |body: String| {
            let (asked, answer, early, app) = of_provider.clone();
            async move {
                let report = early.lock().take();
                if let Some(report) = report {
                    let taken = report.post(&app, &body).await;
                    if taken != Ok(StatusCode::OK) {
                        return Err((StatusCode::BAD_REQUEST, format!("not taken: {taken:?}")));
                    }
                }
                *asked.lock() = body;
                Ok(Json(answer.lock().clone()))
            }
        }));
        let stand_in = Url::parse(&format!("http://{}", serve(provider).await?))?;
        Ok(Some(Self {
            _database: database,
            pool,
            project,
            person,
            stand_in,
            asked,
            answer,
            early,
            app,
        }))
    }

    /// Whoever sends the pages and codes of a server with this address for the outside.
    fn sender(&self, public_base: &str) -> ChannelDispatcher {
        let (pool, env) = (self.pool.clone(), EnvSource::new());
        let mut sender = ChannelDispatcher::new(pool, None, &env, false, public_base)
            .with_twilio_base_url(self.stand_in.as_str().trim_end_matches('/'));
        sender.alternative_dispatcher = std::mem::take(&mut sender.alternative_dispatcher)
            .asking_instead(self.stand_in.clone());
        sender
    }

    /// Pages the person by SMS, or by a call.
    async fn page(&self, sender: &ChannelDispatcher, is_call: bool) -> Result<Page<'_>, BoxError> {
        let (pool, project) = (&self.pool, self.project);
        let id = seed_timeline(pool, project, self.person, "Sending", "Sending").await?;
        let about = NotificationAbout {
            project_id: Some(project),
            user_on_call_log_timeline_id: Some(id),
            ..NotificationAbout::default()
        };
        let text = "Disk full";
        let outcome = if is_call {
            let message = text.to_owned();
            let steps = [TwimlStep::Say { message }];
            sender.make_call(THEIR_NUMBER, text, &steps, &about).await
        } else {
            sender.send_sms(THEIR_NUMBER, text, &about).await
        };
        assert!(outcome.sent, "{}", outcome.status_message);
        Ok(Page { pool, id, is_call })
    }

    /// Posts what the provider reports of the message it was asked to take last.
    async fn reports(&self, report: Report) -> Result<(), BoxError> {
        let asked = self.asked.lock().clone();
        assert_eq!(report.post(&self.app, &asked).await?, StatusCode::OK);
        Ok(())
    }
}

/// A page that went out by SMS, or by a call.
struct Page<'a> {
    pool: &'a PgPool,
    id: Uuid,
    is_call: bool,
}

impl Page<'_> {
    /// The status and the words of the message's log, and those of the page.
    async fn says(&self) -> Result<[(String, String); 2], sqlx::Error> {
        let logs = if self.is_call { "CallLog" } else { "SmsLog" };
        let log = format!(r#""{logs}" WHERE "userOnCallLogTimelineId" = $1"#);
        let page = r#""UserOnCallLogTimeline" WHERE "_id" = $1"#;
        let read = |place: &str| {
            let query = format!(r#"SELECT "status", "statusMessage" FROM {place}"#);
            sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(self.id)
        };
        Ok([
            read(&log).fetch_one(self.pool).await?,
            read(page).fetch_one(self.pool).await?,
        ])
    }
}

/// `[(status, words); 2]` of a log and of a page, to compare with.
fn said(log: (&str, &str), page: (&str, &str)) -> [(String, String); 2] {
    [log, page].map(|(status, words)| (status.to_owned(), words.to_owned()))
}

/// Which providers place the calls here, whom the page of one that was just placed names, and how
/// each reports that nobody answered it.
const CALLED_THROUGH: [(&str, &str, Report); 3] = [
    (
        "Twilio",
        "Twilio",
        Report {
            provider: "Twilio",
            to: "StatusCallback",
            says: ("CallStatus", "no-answer"),
        },
    ),
    (
        "Gateway",
        "The SMS and call gateway",
        Report {
            provider: "Gateway",
            to: "statusCallbackUrl",
            says: ("status", "no-answer"),
        },
    ),
    (
        "Telnyx",
        "Telnyx",
        Report {
            provider: "Telnyx",
            to: "StatusCallback",
            says: ("CallStatus", "no-answer"),
        },
    ),
];

#[tokio::test]
async fn a_call_rings_until_its_provider_says_how_it_ended() -> Result<(), BoxError> {
    let world = ou_testkit::or_skip!(World::new().await?);
    let rang_out = "The call was not answered: it rang out.";
    let missed = said(("Missed Call", rang_out), ("Not Answered", rang_out));
    for (provider, name, report) in CALLED_THROUGH {
        save_server_telephony(&world.pool, &through(provider)?).await?;
        let sender = world.sender(PUBLIC_BASE);
        let page = world.page(&sender, true).await?;
        // A gateway gives no ID of its own: it is told the log's.
        let (id, on_log) = if provider == "Gateway" {
            let log = r#"SELECT "_id"::text FROM "CallLog" WHERE "userOnCallLogTimelineId" = $1"#;
            let log = sqlx::query_scalar(log).bind(page.id);
            let log: String = log.fetch_one(&world.pool).await?;
            let sent = "Sent to the SMS and call gateway (HTTP 200).";
            (log, sent.to_owned())
        } else {
            (ITS_ID.to_owned(), format!("Call ID: {ITS_ID}"))
        };
        let on_page = format!("Call ID: {id}. {name} placed the call, and will say how it ended.");
        let ringing = said(("Calling", &on_log), ("Sent", &on_page));
        assert_eq!(page.says().await?, ringing, "{provider}");
        world.reports(report).await?;
        assert_eq!(page.says().await?, missed, "{provider}");

        // The report comes before the provider has answered that it takes the call.
        *world.early.lock() = Some(report);
        let page = world.page(&sender, true).await?;
        assert_eq!(page.says().await?, missed, "{provider}, early");
    }
    Ok(())
}

/// How Twilio says that a call ended is kept whether it says so after it took the call or before.
#[tokio::test]
async fn how_a_call_ended_is_kept_however_early_it_is_reported() -> Result<(), BoxError> {
    let world = ou_testkit::or_skip!(World::new().await?);
    save_server_telephony(&world.pool, &through("Twilio")?).await?;
    let sender = world.sender(PUBLIC_BASE);
    let voicemail = "The call was not answered: it went to voicemail, and no message was left.";
    let busy = "The call was not answered: the line was busy, or the call was declined.";
    let not_connected = "The call could not be connected.";
    for (to, says, log, page, words) in [
        (
            "StatusCallback",
            ("CallStatus", "busy"),
            "Busy",
            "Not Answered",
            busy,
        ),
        (
            "StatusCallback",
            ("CallStatus", "failed"),
            "Error",
            "Error",
            not_connected,
        ),
        (
            "AsyncAmdStatusCallback",
            ("AnsweredBy", "machine_end_beep"),
            "Voicemail",
            "Not Answered",
            voicemail,
        ),
    ] {
        let report = Report {
            provider: "Twilio",
            to,
            says,
        };
        let ended = said((log, words), (page, words));
        for is_early in [false, true] {
            *world.early.lock() = is_early.then_some(report);
            let paged = world.page(&sender, true).await?;
            if !is_early {
                world.reports(report).await?;
            }
            assert_eq!(paged.says().await?, ended, "{says:?}, early: {is_early}");
        }
    }
    Ok(())
}

/// A SIP gateway that waits for the end of the call says it in its answer.
#[tokio::test]
async fn a_sip_gateway_that_says_nobody_answered_ends_the_page() -> Result<(), BoxError> {
    let world = ou_testkit::or_skip!(World::new().await?);
    save_server_telephony(&world.pool, &through("SIP Voice Gateway")?).await?;
    let sender = world.sender(PUBLIC_BASE);
    for (outcome, log, sentence) in [
        (
            "busy",
            "Busy",
            "The call was not answered: the line was busy, or the call was declined.",
        ),
        (
            "no-answer",
            "Missed Call",
            "The call was not answered: it rang out.",
        ),
    ] {
        *world.answer.lock() = json!({ "sid": ITS_ID, "outcome": outcome });
        let page = world.page(&sender, true).await?;
        let words = format!("Call ID: {ITS_ID}. {sentence}");
        let ended = said((log, &words), ("Not Answered", &words));
        assert_eq!(page.says().await?, ended);
    }
    Ok(())
}

/// Whether the logs of `table` that belong to no page have a token, and what they say, the newest
/// first.
async fn logs_of_no_page(pool: &PgPool, table: &str) -> Result<Vec<(String, bool)>, sqlx::Error> {
    let query = format!(
        r#"SELECT "status", "statusCallbackToken" IS NOT NULL FROM "{table}"
           WHERE "userOnCallLogTimelineId" IS NULL ORDER BY "createdAt" DESC"#
    );
    sqlx::query_as(sqlx::AssertSqlSafe(query))
        .fetch_all(pool)
        .await
}

/// Twilio reports each step of an SMS that asks for it. Where nobody will report, a message
/// counts as sent once it was taken.
#[tokio::test]
async fn a_message_is_on_its_way_only_while_somebody_will_report_on_it() -> Result<(), BoxError> {
    let world = ou_testkit::or_skip!(World::new().await?);
    let quiet_gateway = {
        let mut settings = through("Gateway")?;
        for config in ["smsProviderConfig", "callProviderConfig"] {
            settings[config]["Gateway"]["enableStatusCallback"] = json!(false);
        }
        settings
    };
    let (sms_id, call_id) = ("Message ID: message-1", "Call ID: message-1");
    let gateway = "Sent to the SMS and call gateway (HTTP 200).";
    let (person, project) = (Some(world.person), Some(world.project));
    for (name, settings, public_base, sms, sms_words, call, call_words) in [
        (
            "Twilio",
            through("Twilio")?,
            PUBLIC_BASE,
            "Sending",
            sms_id,
            "Calling",
            call_id,
        ),
        (
            "Twilio, and no address for its reports",
            through("Twilio")?,
            "",
            "Sent",
            sms_id,
            "Success",
            call_id,
        ),
        (
            "a gateway that reports nothing",
            quiet_gateway,
            PUBLIC_BASE,
            "Sent",
            gateway,
            "Success",
            gateway,
        ),
    ] {
        save_server_telephony(&world.pool, &settings).await?;
        let sender = world.sender(public_base);
        let page = world.page(&sender, false).await?;
        let stands = said((sms, sms_words), ("Sent", sms_words));
        assert_eq!(page.says().await?, stands, "{name}, a page");
        if call == "Success" {
            let page = world.page(&sender, true).await?;
            let stands = said((call, call_words), ("Sent", call_words));
            assert_eq!(page.says().await?, stands, "{name}, a call");
        }

        for (method, table, status) in [
            (VerifiedMethod::Sms, "SmsLog", sms),
            (VerifiedMethod::Call, "CallLog", call),
        ] {
            let code =
                sender.send_verification_code(method, THEIR_NUMBER, "048213", project, person);
            code.await?;
            let newest = logs_of_no_page(&world.pool, table).await?;
            let newest = newest.first().ok_or("the code has no log")?;
            let has_token = !public_base.is_empty();
            assert_eq!(
                *newest,
                (status.to_owned(), has_token),
                "{name}, {method:?}"
            );
        }
    }

    save_server_telephony(&world.pool, &through("Twilio")?).await?;
    let page = world.page(&world.sender(PUBLIC_BASE), false).await?;
    let twilio = |status| Report {
        provider: "Twilio",
        to: "StatusCallback",
        says: ("MessageStatus", status),
    };
    world.reports(twilio("sent")).await?;
    let [(status, _), _] = page.says().await?;
    assert_eq!(status, "Sent");
    world.reports(twilio("delivered")).await?;
    let delivered = "Delivery status: Delivered.";
    let arrived = said(("Delivered", delivered), ("Sent", delivered));
    assert_eq!(page.says().await?, arrived);
    Ok(())
}

#[tokio::test]
async fn health_says_when_twilio_reports_on_nothing_and_no_more_once_it_does(
) -> Result<(), BoxError> {
    let world = ou_testkit::or_skip!(World::new().await?);
    let cache = LocalCacheBackend::new(100);
    let found = |minutes: i64| {
        let (pool, cache) = (&world.pool, &cache);
        async move {
            let now = Utc::now() + chrono::TimeDelta::minutes(minutes);
            let read = read_twilio_callbacks(pool, cache, now).await?;
            let found = twilio_callback_findings(&read, InstallKind::Unknown);
            Ok::<_, String>(found.into_iter().map(|found| found.id).collect::<Vec<_>>())
        }
    };
    let sender = world.sender(PUBLIC_BASE);
    for (provider, findings) in [
        // Whose reports are not Twilio's.
        ("Telnyx", Vec::<&str>::new()),
        ("Twilio", vec!["twilio-callbacks-not-reaching"]),
    ] {
        save_server_telephony(&world.pool, &through(provider)?).await?;
        for _ in 0..6 {
            world.page(&sender, false).await?;
            world.page(&sender, true).await?;
        }
        assert_eq!(found(29).await?, Vec::<String>::new(), "{provider}");
        assert_eq!(found(31).await?, findings, "{provider}");
    }
    let report = Report {
        provider: "Twilio",
        to: "StatusCallback",
        says: ("CallStatus", "completed"),
    };
    world.reports(report).await?;
    assert_eq!(found(31).await?, Vec::<String>::new());
    Ok(())
}
