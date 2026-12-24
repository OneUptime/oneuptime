//! What a page by SMS, or by call, goes out through: the account or the gateway that was chosen
//! for it, from a number the account may use for it, or nothing, and why (#17416, #17458).

use axum::http::Uri;
use axum::routing::any;
use ou_notifications::saved_telephony::save_server_telephony;
use url::form_urlencoded;

use super::*;

type BoxError = Box<dyn std::error::Error>;

const PAGED: &str = "+15552223333";
const PAGED_IN_THE_UK: &str = "+447911123456";
const NO_SMS_ACCOUNT: &str = "No Twilio account is set up to send SMS. …";
const NO_CALL_ACCOUNT: &str = "No Twilio account is set up to make phone calls. …";

/// The server's own Twilio account, and an account of a project.
const SERVERS: &str = "AC1";
const PROJECTS: &str = "AC2";

/// An installation whose Twilio and gateways are one stand-in, which takes everything.
struct World {
    _database: ou_testkit::TestPgDatabase,
    pool: PgPool,
    person: Uuid,
    stand_in: Url,
    /// What the stand-in was asked for: by which account and from which number, or at which
    /// address.
    asked: Arc<Mutex<Vec<String>>>,
}

fn as_asked(path: &str, body: &str) -> String {
    if let ["", "2010-04-01", "Accounts", account, _] =
        path.split('/').collect::<Vec<_>>().as_slice()
    {
        let form: HashMap<_, _> = form_urlencoded::parse(body.as_bytes()).collect();
        let from = form.get("From").cloned().unwrap_or_default();
        return format!("{account} from {from}");
    }
    let told: Value = serde_json::from_str(body).unwrap_or_default();
    if told["statusCallbackUrl"].is_string() {
        format!("{path}, asked to report")
    } else {
        path.to_owned()
    }
}

/// Whether it `went` as `expected`, which may end before the end: "…".
fn is_as_expected(went: &str, expected: &str) -> bool {
    match expected.strip_suffix('…') {
        Some(beginning) => went.starts_with(beginning),
        None => went == expected,
    }
}

impl World {
    async fn new() -> Result<Option<Self>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let asked = Arc::new(Mutex::new(Vec::new()));
        let taken = Arc::clone(&asked);
        let app = Router::new().fallback(any(move |uri: Uri, body: String| {
            taken.lock().push(as_asked(uri.path(), &body));
            async { Json(json!({ "sid": "message-1", "data": { "id": "message-1" } })) }
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let stand_in = Url::parse(&format!("http://{}", listener.local_addr()?))?;
        tokio::spawn(async move { axum::serve(listener, app).await });
        let person = json!({ "email": "on-call@example.com", "name": "On Call" });
        let person = Uuid::parse_str(&seed_row(&pool, "", "User", person).await?)?;
        Ok(Some(Self {
            _database: database,
            pool,
            person,
            stand_in,
            asked,
        }))
    }

    /// A new project with these accounts of its own.
    async fn project(&self, accounts: &[Value]) -> Result<(Uuid, Vec<Uuid>), BoxError> {
        let project = json!({
            "name": "Acme", "enableSmsNotifications": true, "enableCallNotifications": true,
        });
        let project = seed_row(&self.pool, "", "Project", project).await?;
        let mut ids = Vec::new();
        for account in accounts {
            let id = seed_row(
                &self.pool,
                &project,
                "ProjectCallSMSConfig",
                account.clone(),
            );
            ids.push(Uuid::parse_str(&id.await?)?);
        }
        Ok((Uuid::parse_str(&project)?, ids))
    }

    /// Sends a message of `about` by SMS, or as a call, on a server with this `environment`:
    /// what it went out through, or why nothing took it.
    async fn send(
        &self,
        environment: &[(&str, &str)],
        to: &str,
        is_call: bool,
        about: NotificationAbout,
    ) -> Result<String, BoxError> {
        let mut dispatcher = ChannelDispatcher::new(
            self.pool.clone(),
            None,
            &EnvSource::from_pairs(environment.iter().copied()),
            false,
            "https://oneuptime.example.com",
        )
        .with_twilio_base_url(self.stand_in.as_str().trim_end_matches('/'));
        dispatcher.alternative_dispatcher = std::mem::take(&mut dispatcher.alternative_dispatcher)
            .asking_instead(self.stand_in.clone());
        let project = about.project_id.ok_or("no project")?;
        let timeline = seed_timeline(&self.pool, project, self.person, "Sending", "Sending");
        let timeline = timeline.await?;
        let about = NotificationAbout {
            user_on_call_log_timeline_id: Some(timeline),
            ..about
        };
        let steps = [TwimlStep::Say {
            message: "Disk full".to_owned(),
        }];
        let outcome = if is_call {
            let call = dispatcher.make_call(to, "Disk full", &steps, "en", None, &about);
            call.await
        } else {
            dispatcher.send_sms(to, "Disk full", &about).await
        };
        let mut asked: Vec<String> = self.asked.lock().drain(..).collect();
        if outcome.sent {
            let once = asked.pop().filter(|_| asked.is_empty());
            return Ok(once.ok_or("the stand-in was not asked once")?);
        }
        // Nothing was asked, and the message's log and the page both say why.
        assert_eq!(asked, Vec::<String>::new(), "{}", outcome.status_message);
        let logs = if is_call { "CallLog" } else { "SmsLog" };
        let written = format!(
            r#"SELECT "status", "statusMessage" FROM "{logs}" WHERE "userOnCallLogTimelineId" = $1
               UNION ALL
               SELECT "status", "statusMessage" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#
        );
        let written: Vec<(String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(written.as_str()))
            .bind(timeline)
            .fetch_all(&self.pool)
            .await?;
        let why = clip_text(&outcome.status_message, MAX_STATUS_MSG_LEN);
        let failed = ("Error".to_owned(), why);
        assert_eq!(written, [failed.clone(), failed]);
        Ok(outcome.status_message)
    }

    /// Checks what a page of `project` goes out through by SMS, and by call.
    async fn check_page(
        &self,
        name: &str,
        project: Uuid,
        environment: &[(&str, &str)],
        to: &str,
        [sms, call]: [&str; 2],
    ) -> Result<(), BoxError> {
        for (is_call, expected) in [(false, sms), (true, call)] {
            let about = NotificationAbout {
                project_id: Some(project),
                ..NotificationAbout::default()
            };
            let went = self.send(environment, to, is_call, about).await?;
            assert!(is_as_expected(&went, expected), "{name}: {went}");
        }
        Ok(())
    }
}

/// `settings`, and the server's own Twilio account.
fn with_the_servers_account(settings: Value) -> Value {
    let mut saved = json!({ "twilioAccountSID": SERVERS, "twilioAuthToken": "token-1" });
    if let (Some(saved), Value::Object(settings)) = (saved.as_object_mut(), settings) {
        saved.extend(settings);
    }
    saved
}

#[tokio::test]
async fn a_page_goes_out_through_what_was_chosen_for_it() -> Result<(), BoxError> {
    const ACCOUNT: &str = "AC1 from +15550001111";
    const GATEWAY: &str = r#"{"url":"https://gateway.example.com/pages"}"#;
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let (project, _) = world.project(&[]).await?;
    let saved = |more: Value| {
        let mut saved = with_the_servers_account(more);
        saved["twilioPrimaryPhoneNumber"] = json!("+15550001111");
        saved
    };
    let old_gateway = json!({
        "callAndSmsGatewayUrl": "https://gateway.example.com/old",
        "callAndSmsGatewaySecret": "secret-1",
    });
    let telnyx = json!({
        "smsProvider": "Telnyx", "callProvider": "Telnyx",
        "smsProviderConfig": {
            "Telnyx": { "fromNumber": "+15550009999", "texmlApplicationId": "app-1" },
        },
        "smsProviderSecrets": { "Telnyx": { "apiKey": "key-1" } },
    });
    let gateway = |reports: Value| {
        json!({
            "smsProvider": "Gateway", "callProvider": "Gateway",
            "smsProviderConfig": {
                "Gateway": {
                    "url": "https://gateway.example.com/pages", "enableStatusCallback": reports,
                },
            },
            "smsProviderSecrets": { "Gateway": { "secret": "secret-2" } },
        })
    };
    type Environment = &'static [(&'static str, &'static str)];
    let cases: Vec<(&str, Value, Environment, [&str; 2])> = vec![
        (
            "Twilio, and the gateway that was used before is still saved",
            saved(old_gateway),
            &[],
            [ACCOUNT, ACCOUNT],
        ),
        (
            "the environment has a gateway for SMS",
            saved(json!({})),
            &[
                ("GLOBAL_SMS_PROVIDER", "gateway"),
                ("GLOBAL_SMS_PROVIDER_CONFIG_JSON", GATEWAY),
            ],
            ["/pages", ACCOUNT],
        ),
        (
            "the environment has a gateway for calls",
            saved(json!({})),
            &[
                ("GLOBAL_CALL_PROVIDER", "gateway"),
                ("GLOBAL_CALL_PROVIDER_CONFIG_JSON", GATEWAY),
            ],
            [ACCOUNT, "/pages"],
        ),
        (
            "the environment names Twilio, and another provider is saved",
            saved(telnyx.clone()),
            &[
                ("GLOBAL_SMS_PROVIDER", "twilio"),
                ("GLOBAL_CALL_PROVIDER", "twilio"),
            ],
            [ACCOUNT, ACCOUNT],
        ),
        (
            "the environment names one that nobody knows, and one that makes no calls",
            saved(telnyx.clone()),
            &[
                ("GLOBAL_SMS_PROVIDER", "telnix"),
                ("GLOBAL_CALL_PROVIDER", "aws-sns"),
            ],
            [
                r#"GLOBAL_SMS_PROVIDER is set to an unknown provider "telnix"."#,
                "GLOBAL_CALL_PROVIDER is set to Amazon SNS, which does not support Call.",
            ],
        ),
        (
            "the environment has settings that cannot be read, and lacks a key",
            saved(telnyx),
            &[
                ("GLOBAL_SMS_PROVIDER", "Telnyx"),
                ("GLOBAL_SMS_PROVIDER_CONFIG_JSON", "{fromNumber"),
                ("GLOBAL_CALL_PROVIDER", "Telnyx"),
                (
                    "GLOBAL_CALL_PROVIDER_CONFIG_JSON",
                    r#"{"fromNumber":"+15550009999","texmlApplicationId":"app-1"}"#,
                ),
            ],
            [
                "GLOBAL_SMS_PROVIDER_CONFIG_JSON must be valid JSON.",
                "GLOBAL_CALL_PROVIDER (Telnyx): Telnyx: API Key is required.",
            ],
        ),
        (
            "a gateway that does not report back",
            saved(gateway(json!(false))),
            &[],
            ["/pages", "/pages"],
        ),
        (
            "a gateway that reports back",
            saved(gateway(json!(true))),
            &[],
            ["/pages, asked to report", "/pages, asked to report"],
        ),
    ];
    for (name, saved, environment, expected) in cases {
        save_server_telephony(&world.pool, &saved).await?;
        world
            .check_page(name, project, environment, PAGED, expected)
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_page_goes_out_from_a_number_the_servers_account_has_for_it() -> Result<(), BoxError> {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let (project, _) = world.project(&[]).await?;
    let saved = with_the_servers_account(json!({
        "twilioUsedFor": "SMS only",
        "twilioSmsPhoneNumbers": "+447700900999;\n+15550002222",
    }));
    save_server_telephony(&world.pool, &saved).await?;
    // The dashboard asks for no primary number then.
    let from = ["AC1 from +15550002222", NO_CALL_ACCOUNT];
    world
        .check_page("SMS only", project, &[], PAGED, from)
        .await?;
    let from = ["AC1 from +447700900999", NO_CALL_ACCOUNT];
    world
        .check_page("SMS only", project, &[], PAGED_IN_THE_UK, from)
        .await?;

    let saved = with_the_servers_account(json!({
        "twilioPrimaryPhoneNumber": "+15550001111",
        "twilioSecondaryPhoneNumbers": "+4915112345678\n+447700900123",
    }));
    save_server_telephony(&world.pool, &saved).await?;
    for (to, from) in [
        (PAGED, "AC1 from +15550001111"),
        (PAGED_IN_THE_UK, "AC1 from +447700900123"),
        ("+33612345678", "AC1 from +15550001111"),
    ] {
        world.check_page(to, project, &[], to, [from, from]).await?;
    }

    // The account of the variables is used whatever is saved, and sends nothing while something
    // is wrong with them.
    let variables = |used_for| {
        [
            ("GLOBAL_TWILIO_ACCOUNT_SID", "AC3"),
            ("GLOBAL_TWILIO_AUTH_TOKEN", "token-3"),
            ("GLOBAL_TWILIO_USED_FOR", used_for),
            ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15550003333"),
            ("GLOBAL_TWILIO_SMS_PHONE_NUMBERS", "+15550004444"),
        ]
    };
    let sms = "AC3 from +15550004444";
    let call = "AC3 from +15550003333";
    for (used_for, expected) in [
        ("calls-and-sms", [sms, call]),
        ("sms-only", [sms, NO_CALL_ACCOUNT]),
        ("calls-only", [NO_SMS_ACCOUNT, call]),
        (
            "pagers",
            ["The Twilio account set by environment variables cannot send: GLOBAL_TWILIO_USED_FOR must be calls-and-sms, sms-only or calls-only, not \"pagers\"."; 2],
        ),
    ] {
        world
            .check_page(used_for, project, &variables(used_for), PAGED, expected)
            .await?;
    }
    // One that sends SMS only needs no primary number.
    let without_primary = [
        ("GLOBAL_TWILIO_ACCOUNT_SID", "AC3"),
        ("GLOBAL_TWILIO_AUTH_TOKEN", "token-3"),
        ("GLOBAL_TWILIO_USED_FOR", "sms-only"),
        ("GLOBAL_TWILIO_SMS_PHONE_NUMBERS", "+15550004444"),
    ];
    world
        .check_page(
            "no primary number",
            project,
            &without_primary,
            PAGED,
            [sms, NO_CALL_ACCOUNT],
        )
        .await
}

#[tokio::test]
async fn a_page_goes_out_through_the_projects_account_that_has_what_it_needs(
) -> Result<(), BoxError> {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let saved = with_the_servers_account(json!({ "twilioPrimaryPhoneNumber": "+15550001111" }));
    save_server_telephony(&world.pool, &saved).await?;
    let own = |more: Value| {
        let mut account = json!({
            "name": "Our own", "providerType": "Twilio", "isProjectDefault": true,
            "twilioAccountSID": PROJECTS, "twilioAuthToken": "token-2",
        });
        if let (Some(account), Value::Object(more)) = (account.as_object_mut(), more) {
            account.extend(more);
        }
        account
    };
    let the_servers = "AC1 from +15550001111";
    let own_gateway = |reports: bool| {
        own(json!({
            "providerType": "Gateway",
            "providerConfig": {
                "url": "https://gateway.example.com/own", "enableStatusCallback": reports,
            },
            "providerSecrets": "{\"secret\":\"secret-2\"}",
        }))
    };
    for (name, accounts, to, expected) in [
        (
            "for both, by country",
            vec![own(json!({
                "twilioPrimaryPhoneNumber": "+15550005555",
                "twilioSecondaryPhoneNumbers": "+447700900123; +4915112345678",
            }))],
            PAGED_IN_THE_UK,
            ["AC2 from +447700900123"; 2],
        ),
        (
            "for SMS only, without a primary number",
            vec![own(json!({
                "usedFor": "SMS only", "twilioSmsPhoneNumbers": "+15550006666",
            }))],
            PAGED,
            ["AC2 from +15550006666", the_servers],
        ),
        (
            "one for each",
            vec![
                own(json!({
                    "isProjectDefault": false, "isProjectDefaultForSms": true,
                    "usedFor": "SMS only", "twilioSmsPhoneNumbers": "+15550006666",
                })),
                own(json!({
                    "isProjectDefault": false, "isProjectDefaultForCalls": true,
                    "usedFor": "Calls only", "twilioPrimaryPhoneNumber": "+15550007777",
                })),
            ],
            PAGED,
            ["AC2 from +15550006666", "AC2 from +15550007777"],
        ),
        (
            "without a number: the server's",
            vec![own(json!({ "twilioSmsPhoneNumbers": "+15550006666" }))],
            PAGED,
            [the_servers; 2],
        ),
        (
            "for SMS only, without a number for them: the server's",
            vec![own(json!({
                "usedFor": "SMS only", "twilioPrimaryPhoneNumber": "+15550005555",
            }))],
            PAGED,
            [the_servers; 2],
        ),
        (
            "a gateway that does not report back",
            vec![own_gateway(false)],
            PAGED,
            ["/own"; 2],
        ),
        (
            "a gateway that reports back",
            vec![own_gateway(true)],
            PAGED,
            ["/own, asked to report"; 2],
        ),
    ] {
        let (project, _) = world.project(&accounts).await?;
        world.check_page(name, project, &[], to, expected).await?;
    }

    // When the server has none for calls, the one that was not used for them is named.
    let saved = with_the_servers_account(json!({
        "twilioUsedFor": "SMS only", "twilioSmsPhoneNumbers": "+15550002222",
    }));
    save_server_telephony(&world.pool, &saved).await?;
    let sms_only = own(json!({
        "usedFor": "SMS only", "twilioSmsPhoneNumbers": "+15550006666",
    }));
    let (project, _) = world.project(&[sms_only]).await?;
    let expected = [
        "AC2 from +15550006666",
        "This project's default Twilio config is used for SMS only, and no other Twilio account is set up to make phone calls. …",
    ];
    world
        .check_page("none for calls", project, &[], PAGED, expected)
        .await?;

    // One that a status page names is not passed over for what it lacks, but says it.
    let lacks_a_number = own(json!({ "isProjectDefault": false, "usedFor": "SMS only" }));
    let (project, accounts) = world.project(&[lacks_a_number]).await?;
    let subscriber = NotificationAbout {
        project_id: Some(project),
        project_call_sms_config_id: accounts.first().copied(),
        is_to_status_page_subscriber: true,
        ..NotificationAbout::default()
    };
    assert_eq!(
        world.send(&[], PAGED, false, subscriber).await?,
        "Project Call and SMS Config is used for SMS only and has no SMS phone numbers"
    );
    Ok(())
}
