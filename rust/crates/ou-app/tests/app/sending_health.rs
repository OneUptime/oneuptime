//! What Twilio says of the server's own SMS and calls after it took them (#17970), and what a mail
//! server says of one address (#17138): what the server's admins read of it, and what a project is
//! told that it can send. What a mail service says became of an email is read by both (#18155),
//! once it is checked with what is saved at that moment (#20646), and what stops a project's own
//! phone account or mail server by its owners (#18118), who hear of a channel each time it is off
//! (#18245).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_app::AppServer;
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::email_log::EMAIL_SENT_STATUS_MESSAGE;
use ou_notifications::provider_webhooks::compute_twilio_signature;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::testing::run_owed_notices;
use ou_workers::{register_executors, ExecutorDeps};
use serde_json::{json, Value};
use sqlx::PgPool;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use url::form_urlencoded;
use uuid::Uuid;

use crate::support::{
    compose, get, image, master_admin_cookie, mounted, on_a_stack_of_its_own, post_json, send,
    signed_in_owner, Services, TestResult, LIMIT,
};

const SECRET: &str = concat!("sending-health-", "encryption-0123456789");
const MESSAGE_TOKEN: &str = "a-token-of-the-message";

/// What the server is started with. The role that answers callbacks and pages alone: the jobs of
/// the others would ask Twilio about the account.
const SETTINGS: [(&str, &str); 4] = [
    ("HOST", "oneuptime.example.com"),
    ("HTTP_PROTOCOL", "https"),
    ("ENCRYPTION_SECRET", SECRET),
    ("APP_ROLE", "api"),
];

/// A Twilio account, and the number it sends from.
struct Account {
    sid: &'static str,
    token: &'static str,
    number: &'static str,
}

const OF_THE_SERVER: Account = Account {
    sid: "AC00000000000000000000000000000001",
    token: "servers-token",
    number: "+14155550100",
};

const OF_THE_PROJECT: Account = Account {
    sid: "AC00000000000000000000000000000002",
    token: "projects-token",
    number: "+14155550200",
};

/// Where a channel stands in the answer.
const EMAIL: usize = 0;
const SMS: usize = 1;
const CALL: usize = 2;

struct World {
    services: Services,
    files: TempDir,
    pool: PgPool,
    project: Uuid,
    owner: String,
    admin: String,
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
        let Some(services) = Services::start().await? else {
            return Ok(None);
        };
        let pool = services.db.connect().await?;
        let env = services.env(&SETTINGS);
        let project = Uuid::new_v4();
        let owner = signed_in_owner(&pool, &env, Uuid::new_v4(), project).await?;
        let admin = master_admin_cookie(&pool, &env).await?;
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "twilioAccountSID", "twilioAuthToken",
                   "twilioPrimaryPhoneNumber", "emailServerType", "resendApiKey", "resendFromEmail")
               VALUES ($1, 1, $2, $3, $4, 'Resend', $5, 'ops@example.com')
               ON CONFLICT ("_id") DO UPDATE SET "twilioAccountSID" = $2, "twilioAuthToken" = $3,
                   "twilioPrimaryPhoneNumber" = $4, "emailServerType" = 'Resend',
                   "resendApiKey" = $5, "resendFromEmail" = 'ops@example.com'"#,
        )
        .bind(Uuid::nil())
        .bind(OF_THE_SERVER.sid)
        .bind(ou_crypto::encrypt(OF_THE_SERVER.token, SECRET))
        .bind(OF_THE_SERVER.number)
        .bind(ou_crypto::encrypt("saved-key", SECRET))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ProjectCallSMSConfig" ("version", "projectId", "name", "slug",
                   "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber")
               VALUES (1, $1, 'Of the project', 'of-the-project', $2, $3, $4)"#,
        )
        .bind(project)
        .bind(OF_THE_PROJECT.sid)
        .bind(ou_crypto::encrypt(OF_THE_PROJECT.token, SECRET))
        .bind(OF_THE_PROJECT.number)
        .execute(&pool)
        .await?;
        Ok(Some(Self {
            services,
            files: image()?,
            pool,
            project,
            owner,
            admin,
        }))
    }

    /// The server as it starts with `more` in its environment.
    async fn starts(&self, more: &[(&str, &str)]) -> TestResult<AppServer> {
        let settings: Vec<(&str, &str)> = SETTINGS.iter().chain(more).copied().collect();
        let env = self.services.env(&settings);
        let server = compose(&env, self.files.path(), Vec::new()).await?;
        mounted(&server).await?;
        Ok(server)
    }

    /// Tells people what they are owed, as the jobs of a server with `more` in its environment do.
    async fn tells(&self, more: &[(&str, &str)]) -> TestResult {
        let settings: Vec<(&str, &str)> = SETTINGS.iter().chain(more).copied().collect();
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: SECRET.to_owned(),
                ..PgServiceConfig::default()
            },
        ));
        let cache = Arc::new(LocalCacheBackend::new(64));
        let deps = ExecutorDeps::new(self.pool.clone(), service, cache)
            .with_env(self.services.env(&settings));
        let mut registry = DomainExecutorRegistry::ported_only();
        register_executors(&mut registry, &deps);
        let not_told = run_owed_notices(&registry, &self.pool).await?;
        assert!(not_told.is_empty(), "{not_told:?}");
        Ok(())
    }

    async fn learned(&self, health: Value) -> TestResult {
        sqlx::query(r#"UPDATE "GlobalConfig" SET "serverSendingHealth" = $1"#)
            .bind(health)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// What the server's admins read of the channel at `place`.
    async fn channel(&self, server: &AppServer, place: usize) -> TestResult<Value> {
        let path = "/api/global-config/sending-status";
        let answer = get(&server.router, path, &[("cookie", &self.admin)]).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        Ok(answer.json()?["channels"][place].clone())
    }

    /// What the pages of the project are told that goes out.
    async fn goes_out(&self, server: &AppServer) -> TestResult<Value> {
        let project = self.project.to_string();
        let headers = [("cookie", self.owner.as_str()), ("tenantid", &project)];
        let answer = get(&server.router, "/api/project-can-send", &headers).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        answer.json()
    }

    /// Whether the pages of the project say that SMS go out, and calls.
    async fn can_send(&self, server: &AppServer) -> TestResult<[Value; 2]> {
        let answer = self.goes_out(server).await?;
        Ok([answer["sms"].clone(), answer["call"].clone()])
    }

    /// Twilio reports `said` of an SMS, or of a call, that went out to `to` on `account`.
    async fn hears(
        &self,
        server: &AppServer,
        account: &Account,
        place: usize,
        to: &str,
        said: &[(&str, &str)],
    ) -> TestResult {
        let id = Uuid::new_v4();
        let (kind, sent) = if place == CALL {
            let sent = r#"INSERT INTO "CallLog" ("_id", "projectId", "toNumber", "fromNumber",
                    "callData", "status", "statusCallbackToken", "version")
                VALUES ($1, $2, $3, $4, '{}', 'Calling', $5, 1)"#;
            ("call", sent)
        } else {
            let sent = r#"INSERT INTO "SmsLog" ("_id", "projectId", "toNumber", "fromNumber",
                    "status", "statusCallbackToken", "version")
                VALUES ($1, $2, $3, $4, 'Sent', $5, 1)"#;
            ("sms", sent)
        };
        sqlx::query(sent)
            .bind(id)
            .bind(self.project)
            .bind(to)
            .bind(account.number)
            .bind(MESSAGE_TOKEN)
            .execute(&self.pool)
            .await?;

        let whose = if account.sid == OF_THE_PROJECT.sid {
            "?providerConfig=project"
        } else {
            ""
        };
        let path = format!("/notification/{kind}/status-callback/{id}/{MESSAGE_TOKEN}{whose}");
        let posted = [
            ("AccountSid", account.sid),
            ("From", account.number),
            ("To", to),
        ];
        let posted = || posted.iter().chain(said);
        let signed: BTreeMap<String, Vec<String>> = posted()
            .map(|(name, value)| ((*name).to_owned(), vec![(*value).to_owned()]))
            .collect();
        let url = format!("https://oneuptime.example.com{path}");
        let body = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(posted())
            .finish();
        let request = Request::builder()
            .method(Method::POST)
            // Where the proxy in front of the server passes it on to.
            .uri(format!("/api{path}"))
            .header("host", "oneuptime.example.com")
            .header("content-type", "application/x-www-form-urlencoded")
            .header(
                "x-twilio-signature",
                compute_twilio_signature(account.token, &url, &signed),
            )
            .body(Body::from(body))?;
        let answer = send(&server.router, request).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        Ok(())
    }
}

const NOT_REGISTERED: &str = "Twilio error 30034: The sending number is not registered for A2P \
     10DLC, which US carriers require.";

const NOT_REGISTERED_SAID: [(&str, &str); 2] =
    [("MessageStatus", "undelivered"), ("ErrorCode", "30034")];

/// The mark of the server's account, made as Node makes it.
fn nodes_mark() -> String {
    let Account { sid, token, number } = OF_THE_SERVER;
    let parts = ["twilio", sid, token, "Calls and SMS", number, "", ""];
    let message: String = std::iter::once("server-sending-settings:v1")
        .chain(parts)
        .map(|part| format!("{}:{part}", part.len()))
        .collect();
    ou_crypto::hmac_sha256_hex(SECRET.as_bytes(), message.as_bytes())
}

#[test]
fn what_twilio_says_of_the_servers_messages_reaches_its_admins_and_the_projects() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        // Node found before the update that the carriers of the US refuse the server's SMS.
        let since = "2026-12-20T09:00:00.000Z";
        let failures: Vec<Value> = (0..5)
            .map(|minute| {
                json!({
                    "at": format!("2026-12-20T09:0{minute}:00.000Z"), "kind": "sender",
                    "path": OF_THE_SERVER.number, "destination": "+1",
                    "recipientKey": format!("{minute:016x}"),
                })
            })
            .rev()
            .collect();
        world
            .learned(json!({ "sms": {
                "lastSucceededAt": "2026-12-20T10:00:00.000Z",
                "lastFailedAt": null, "failingSince": null, "lastFailure": null,
                "deliveryFailures": failures, "deliveryFailingSince": since,
                "lastDeliveryFailure": NOT_REGISTERED,
                "lastDeliveryFailedAt": "2026-12-20T09:04:00.000Z",
                "settingsFingerprint": nodes_mark(),
            } }))
            .await?;
        let server = world.starts(&[]).await?;
        let sms = world.channel(&server, SMS).await?;
        assert_eq!(sms["state"], "failing", "{sms}");
        assert_eq!(sms["isUndelivered"], true, "{sms}");
        assert_eq!(sms["failingSince"], since, "{sms}");
        assert_eq!(sms["lastFailure"], NOT_REGISTERED, "{sms}");
        assert_eq!(world.can_send(&server).await?, [false, true]);

        // One that is delivered in the UK says nothing of the carriers of the US.
        let delivered = [("MessageStatus", "delivered")];
        for (to, state) in [("+447700900100", "failing"), ("+12125550100", "working")] {
            world
                .hears(&server, &OF_THE_SERVER, SMS, to, &delivered)
                .await?;
            let sms = world.channel(&server, SMS).await?;
            assert_eq!(sms["state"], state, "{to}: {sms}");
        }
        assert_eq!(world.can_send(&server).await?, [true, true]);

        // What happens on a project's own account says nothing of the server's.
        let people: Vec<String> = (0..5).map(|n| format!("+1212555011{n}")).collect();
        for to in &people {
            world
                .hears(&server, &OF_THE_PROJECT, SMS, to, &NOT_REGISTERED_SAID)
                .await?;
        }
        assert_eq!(world.channel(&server, SMS).await?["state"], "working");

        // A phone that is off is that phone's: the admins read which it was, and why.
        let is_off = [("MessageStatus", "undelivered"), ("ErrorCode", "30003")];
        world
            .hears(&server, &OF_THE_SERVER, SMS, "+12125550199", &is_off)
            .await?;
        let sms = world.channel(&server, SMS).await?;
        assert_eq!(sms["state"], "working", "{sms}");
        let not_reached = &sms["recipientRefusals"];
        assert_eq!(not_reached.as_array().map(Vec::len), Some(1), "{sms}");
        assert_eq!(not_reached[0]["recipient"], "+12125550199");
        assert_eq!(
            not_reached[0]["reason"],
            "Twilio error 30003: The phone is off or out of reach."
        );

        // The carriers refuse the number again: the fifth within the hour says so.
        for (told, to) in people.iter().enumerate() {
            let sms = world.channel(&server, SMS).await?;
            assert_eq!(sms["state"], "working", "after {told}: {sms}");
            world
                .hears(&server, &OF_THE_SERVER, SMS, to, &NOT_REGISTERED_SAID)
                .await?;
        }
        let sms = world.channel(&server, SMS).await?;
        assert_eq!(sms["state"], "failing", "{sms}");
        assert_eq!(sms["isUndelivered"], true, "{sms}");
        assert_eq!(sms["lastFailure"], NOT_REGISTERED, "{sms}");
        assert_eq!(world.can_send(&server).await?, [false, true]);

        // Calls that cannot be connected, to several people.
        for to in &people {
            let failed = [("CallStatus", "failed")];
            world
                .hears(&server, &OF_THE_SERVER, CALL, to, &failed)
                .await?;
        }
        let call = world.channel(&server, CALL).await?;
        assert_eq!(call["state"], "failing", "{call}");
        assert_eq!(
            call["lastFailure"],
            "The call could not be connected, and Twilio gave no error code."
        );
        assert_eq!(world.can_send(&server).await?, [false, false]);
        // One that nobody answers did reach a phone.
        let rang_out = [("CallStatus", "no-answer")];
        world
            .hears(&server, &OF_THE_SERVER, CALL, &people[0], &rang_out)
            .await?;
        assert_eq!(world.can_send(&server).await?, [false, true]);

        // Nobody but the phone that was off is named in what is kept.
        let kept: Value = sqlx::query_scalar(r#"SELECT "serverSendingHealth" FROM "GlobalConfig""#)
            .fetch_one(&world.pool)
            .await?;
        let kept = kept.to_string();
        for to in &people {
            assert!(!kept.contains(to), "{kept}");
        }
        Ok(())
    })
}

#[test]
fn a_channel_is_untested_again_when_the_server_starts_with_other_settings() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        let refused = json!({
            "failingSince": "2026-12-20T09:00:00.000Z", "lastFailure": "HTTP 401: Authenticate",
            "lastFailedAt": "2026-12-20T09:00:00.000Z",
        });
        world
            .learned(json!({ "email": refused, "sms": refused, "call": refused }))
            .await?;
        let states = |server: AppServer| {
            let world = &world;
            async move {
                let mut states = Vec::new();
                for place in [EMAIL, SMS, CALL] {
                    let channel = world.channel(&server, place).await?;
                    states.push(channel["state"].as_str().unwrap_or_default().to_owned());
                }
                TestResult::Ok(states)
            }
        };
        // It starts with the settings that are saved, as after an update.
        let as_before = states(world.starts(&[]).await?).await?;
        assert_eq!(as_before, ["failing"; 3]);

        let another_account = [
            ("GLOBAL_TWILIO_ACCOUNT_SID", OF_THE_PROJECT.sid),
            ("GLOBAL_TWILIO_AUTH_TOKEN", "a-token-that-works"),
            ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+14155550300"),
        ];
        let now = states(world.starts(&another_account).await?).await?;
        assert_eq!(now, ["failing", "untested", "untested"]);

        let another_key = [
            ("GLOBAL_EMAIL_SERVER_TYPE", "resend"),
            ("GLOBAL_EMAIL_RESEND_API_KEY", "a-key-that-works"),
            ("GLOBAL_EMAIL_FROM_EMAIL", "ops@example.com"),
        ];
        let now = states(world.starts(&another_key).await?).await?;
        assert_eq!(now, ["untested"; 3]);
        Ok(())
    })
}

/// A mail server that knows nobody called `gone`: where it listens.
pub(super) async fn mail_server() -> TestResult<String> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port().to_string();
    tokio::spawn(async move {
        while let Ok((mut connection, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (commands, mut answers) = connection.split();
                let mut commands = BufReader::new(commands).lines();
                let mut is_in_an_email = false;
                let mut answer = "220 mail.example.com ESMTP\r\n";
                while answers.write_all(answer.as_bytes()).await.is_ok() {
                    let command = loop {
                        match commands.next_line().await {
                            Ok(Some(line)) if is_in_an_email && line != "." => {}
                            Ok(Some(line)) => break line,
                            _ => return,
                        }
                    };
                    is_in_an_email = command == "DATA";
                    answer = match command.get(..4) {
                        Some("DATA") => "354 Go on\r\n",
                        Some("RCPT") if command.contains("gone@") => "550 5.1.1 User unknown\r\n",
                        Some("QUIT") => "221 Bye\r\n",
                        _ => "250 Ok\r\n",
                    };
                }
            });
        }
    });
    Ok(port)
}

/// The settings of a server that sends its email through the mail server at `port` here.
fn emails_through(port: &str) -> [(&str, &str); 5] {
    [
        ("GLOBAL_EMAIL_SERVER_TYPE", "custom-smtp"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "ops@example.com"),
        ("GLOBAL_EMAIL_FROM_NAME", "OneUptime"),
        ("GLOBAL_EMAIL_SMTP_HOST", "127.0.0.1"),
        ("GLOBAL_EMAIL_SMTP_PORT", port),
    ]
}

#[test]
fn an_address_that_is_refused_says_nothing_of_the_other_emails() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        let port = mail_server().await?;
        let server = world.starts(&emails_through(&port)).await?;
        let test_to = |to: &'static str| {
            let headers = [("cookie", world.admin.as_str())];
            let (server, to) = (&server, json!({ "toEmail": to }));
            async move {
                let path = "/api/notification/server-test/email";
                let answer = post_json(&server.router, path, &to, &headers).await?;
                assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
                TestResult::Ok(answer.json()?["result"].clone())
            }
        };

        assert_eq!(test_to("ada@example.com").await?, "accepted");
        assert_eq!(world.channel(&server, EMAIL).await?["state"], "working");
        assert_eq!(test_to("gone@example.com").await?, "refused");
        let email = world.channel(&server, EMAIL).await?;
        assert_eq!(email["state"], "working", "{email}");
        assert_eq!(email["lastFailure"], Value::Null, "{email}");
        let refused = &email["recipientRefusals"];
        assert_eq!(refused.as_array().map(Vec::len), Some(1), "{email}");
        assert_eq!(refused[0]["recipient"], "gone@example.com");
        let why = refused[0]["reason"].as_str().unwrap_or_default();
        assert!(why.contains("550 5.1.1 User unknown"), "{email}");
        assert_eq!(world.goes_out(&server).await?["email"], true);
        Ok(())
    })
}

/// A project's own SMS and call gateway that lets it in no more, and a mail server of its own that
/// cannot be reached: Setup Health names both, and the project's owner gets an email about each,
/// through the server's own mail server. The next SMS that goes out ends the first.
#[test]
fn what_stops_a_projects_own_senders_is_told_to_its_owner() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        let answers = Arc::new(AtomicU16::new(401));
        let gateway = {
            let answers = Arc::clone(&answers);
            let app = Router::new().fallback(move || {
                let status = StatusCode::from_u16(answers.load(Ordering::SeqCst));
                async move { status.unwrap_or_default() }
            });
            let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
            let url = format!("http://{}/pages", listener.local_addr()?);
            tokio::spawn(async move { axum::serve(listener, app).await });
            url
        };
        // Its test runs in a process of its own.
        std::env::set_var("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1");
        sqlx::query(r#"UPDATE "Project" SET "enableSmsNotifications" = TRUE"#)
            .execute(&world.pool)
            .await?;
        let account: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "ProjectCallSMSConfig" ("version", "projectId", "name", "slug",
                   "providerType", "providerConfig", "providerSecrets")
               VALUES (1, $1, 'Pages', 'pages', 'Gateway', $2, $3) RETURNING "_id""#,
        )
        .bind(world.project)
        .bind(json!({ "url": gateway }))
        .bind(ou_crypto::encrypt(
            r#"{"secret":"a-gateway-secret"}"#,
            SECRET,
        ))
        .fetch_one(&world.pool)
        .await?;
        let own_mail_server: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "ProjectSMTPConfig" ("version", "projectId", "name", "slug",
                   "hostname", "port", "secure", "authType", "fromEmail", "fromName")
               VALUES (1, $1, 'Subscribers', 'subscribers', '127.0.0.1', 25, FALSE, 'None',
                   'status@example.com', 'Acme') RETURNING "_id""#,
        )
        .bind(world.project)
        .fetch_one(&world.pool)
        .await?;
        let port = mail_server().await?;
        let settings = emails_through(&port);
        let server = world.starts(&settings).await?;

        let project = world.project.to_string();
        let as_owner = [("cookie", world.owner.as_str()), ("tenantid", &project)];
        let sends = |kind: &'static str, asked: Value| {
            let (server, as_owner) = (&server, &as_owner);
            async move {
                let path = format!("/api/notification/{kind}/test");
                let answer = post_json(&server.router, &path, &asked, as_owner).await?;
                TestResult::Ok((answer.status, answer.body))
            }
        };
        let an_sms = json!({ "callSMSConfigId": account, "toPhone": "+14155550101" });
        let an_email = json!({ "smtpConfigId": own_mail_server, "toEmail": "ada@example.com" });
        // What Setup Health says will not arrive: through which sender, and why.
        let named = || async {
            let path = "/api/setup-health?refresh=true";
            let answer = get(&server.router, path, &as_owner).await?;
            assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
            let health = answer.json()?;
            let findings = health["findings"].as_array().ok_or("no findings")?;
            let of_senders = findings.iter().filter(|finding| {
                let check = finding["check"].as_str().unwrap_or_default();
                check.starts_with("project_twilio") || check.starts_with("project_smtp")
            });
            let of_senders = of_senders.map(|finding| {
                let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
                [
                    text(&finding["level"]),
                    text(&finding["values"]["config"]),
                    text(&finding["details"]),
                ]
            });
            TestResult::Ok(of_senders.collect::<Vec<_>>())
        };
        assert_eq!(named().await?, Vec::<[String; 3]>::new());

        let mut expected = Vec::new();
        for (kind, asked, config, why) in [
            (
                "sms",
                &an_sms,
                "Pages",
                "Not delivered: the SMS and call gateway answered HTTP 401.",
            ),
            (
                "smtp-config",
                &an_email,
                "Subscribers",
                "SMTP server host 127.0.0.1 is not allowed: loopback address.",
            ),
        ] {
            // Twice, and told of once.
            for _ in 0..2 {
                let (status, body) = sends(kind, asked.clone()).await?;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{kind}: {body}");
            }
            expected.push(["pages_will_not_arrive", config, why].map(str::to_owned));
            assert_eq!(named().await?, expected);
        }
        // The emails that the server's own mail server took.
        let emails = || async {
            let taken: Vec<(String, String)> = sqlx::query_as(
                r#"SELECT "toEmail", "subject" FROM "EmailLog"
                   WHERE "projectSmtpConfigId" IS NULL AND "status" = 'Success'
                   ORDER BY "createdAt""#,
            )
            .fetch_all(&world.pool)
            .await?;
            TestResult::Ok(taken)
        };
        world.tells(&settings).await?;
        let (told, subjects): (Vec<_>, Vec<_>) = emails().await?.into_iter().unzip();
        assert!(
            told.iter().all(|email| email.starts_with("owner-")),
            "{told:?}"
        );
        assert_eq!(
            subjects,
            [
                "Gateway config Pages isn't sending for Acme",
                "SMTP config Subscribers isn't sending for Acme",
            ]
        );

        answers.store(200, Ordering::SeqCst);
        let (status, body) = sends("sms", an_sms).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(named().await?, expected.split_off(1));
        world.tells(&settings).await?;
        assert_eq!(emails().await?.len(), 2);
        Ok(())
    })
}

/// On a server of one's own, too, the owner of a project gets an email each time a channel is off
/// and a message was held back for it, once until somebody switches it on again.
#[test]
fn a_channel_that_is_off_again_is_told_of_again() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        let port = mail_server().await?;
        let cluster_key = concat!("sending-health-", "cluster-key");
        let settings: Vec<(&str, &str)> = [("ONEUPTIME_SECRET", cluster_key)]
            .into_iter()
            .chain(emails_through(&port))
            .collect();
        let server = world.starts(&settings).await?;
        let project = world.project.to_string();
        let switches = |is_on: bool| {
            let request = Request::builder()
                .method(Method::PUT)
                .uri(format!("/api/project/{project}"))
                .header("content-type", "application/json")
                .header("cookie", &world.owner)
                .header("tenantid", &project)
                .body(Body::from(
                    json!({ "data": { "enableSmsNotifications": is_on } }).to_string(),
                ));
            let server = &server;
            async move {
                let answer = send(&server.router, request?).await?;
                assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
                TestResult::Ok(())
            }
        };
        // An SMS of the project that is held back, and the emails about it that its owner has now.
        let sends = || async {
            let sms = json!({
                "to": "+14155550101",
                "message": "Checkout is down",
                "projectId": project,
            });
            let as_a_service = [("clusterkey", cluster_key)];
            let path = "/api/notification/sms/send";
            let answer = post_json(&server.router, path, &sms, &as_a_service).await?;
            assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{}", answer.body);
            let told: Vec<String> = sqlx::query_scalar(
                r#"SELECT "toEmail" FROM "EmailLog"
                   WHERE "subject" = 'SMS notifications not enabled for Acme'
                     AND "status" = 'Success'"#,
            )
            .fetch_all(&world.pool)
            .await?;
            assert!(
                told.iter().all(|email| email.starts_with("owner-")),
                "{told:?}"
            );
            TestResult::Ok(told.len())
        };

        for times in 1..=2 {
            switches(true).await?;
            switches(false).await?;
            assert_eq!([sends().await?, sends().await?], [times; 2]);
        }
        // Saved once more, and off as it was.
        switches(false).await?;
        assert_eq!(sends().await?, 2);
        Ok(())
    })
}

/// What Postmark says of the server's emails: a project reads in its Email Log which of its own
/// arrived, and the server's admins in OneUptime Health > Delivery how many did not. An
/// out-of-office answer is no news.
#[test]
fn what_postmark_says_of_an_email_is_read_by_its_project_and_the_admins() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET "postmarkWebhookUsername" = 'postmark',
                   "postmarkWebhookPassword" = $1"#,
        )
        .bind(ou_crypto::encrypt("of-the-events", SECRET))
        .execute(&world.pool)
        .await?;
        for to in ["ada", "gone"] {
            sqlx::query(
                r#"INSERT INTO "EmailLog" ("version", "projectId", "toEmail", "subject", "status",
                       "statusMessage", "providerMessageId")
                   VALUES (1, $1, $2 || '@example.com', 'To ' || $2, 'Success', $3, $2)"#,
            )
            .bind(world.project)
            .bind(to)
            .bind(EMAIL_SENT_STATUS_MESSAGE)
            .execute(&world.pool)
            .await?;
        }
        // It counts, as a server does, and where no other test does: they share the Valkey.
        ou_app::record_this_process();
        let server = world.starts(&[("VALKEY_HOST", "")]).await?;

        let as_postmark = format!("Basic {}", STANDARD.encode("postmark:of-the-events"));
        let hears = |to: &'static str, mut said: Value| {
            said["MessageID"] = json!(to);
            said["Email"] = json!(format!("{to}@example.com"));
            let (server, as_postmark) = (&server, &as_postmark);
            async move {
                let path = "/api/notification/email/events/postmark";
                let headers = [("authorization", as_postmark.as_str())];
                let answer = post_json(&server.router, path, &said, &headers).await?;
                assert_eq!(answer.status, StatusCode::OK, "{said}: {}", answer.body);
                TestResult::Ok(())
            }
        };
        let project = world.project.to_string();
        let as_owner = [("cookie", world.owner.as_str()), ("tenantid", &project)];
        let log = || async {
            let asked = json!({
                "query": {}, "sort": { "subject": "ASC" },
                "select": { "subject": true, "status": true, "statusMessage": true },
            });
            let path = "/api/email-log/get-list?skip=0&limit=10";
            let answer = post_json(&server.router, path, &asked, &as_owner).await?;
            assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
            let list = answer.json()?;
            let emails = list["data"].as_array().ok_or("no list")?.iter();
            let each = emails.map(|email| {
                let text = |column: &str| email[column].as_str().unwrap_or_default().to_owned();
                [text("subject"), text("status"), text("statusMessage")]
            });
            TestResult::Ok(each.collect::<Vec<_>>())
        };

        let is_away = json!({ "RecordType": "Bounce", "Type": "AutoResponder" });
        hears("ada", is_away).await?;
        let went_out = ["To ada", "To gone"]
            .map(|subject| [subject, "Success", EMAIL_SENT_STATUS_MESSAGE].map(str::to_owned));
        assert_eq!(log().await?, went_out);

        hears("ada", json!({ "RecordType": "Delivery" })).await?;
        let refused = json!({
            "RecordType": "Bounce", "Type": "HardBounce", "Details": "550 5.1.1 User unknown",
        });
        // An invitation is in no project's log.
        for to in ["gone", "invited"] {
            hears(to, refused.clone()).await?;
        }
        let arrived = "Email sent successfully. Postmark reported that the recipient's mail \
                       server accepted the email.";
        let bounced = "The recipient's mail server refused the email for good: 550 5.1.1 User \
                       unknown";
        let now = [
            ["To ada", "Delivered", arrived],
            ["To gone", "Bounced", bounced],
        ];
        assert_eq!(log().await?, now.map(|email| email.map(str::to_owned)));

        let started = Instant::now();
        let delivery = loop {
            let path = "/api/admin/health/delivery";
            let answer = get(&server.router, path, &[("cookie", &world.admin)]).await?;
            assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
            let delivery = answer.json()?;
            let counts = &delivery["channels"][0]["lastDay"]["counts"];
            let counted = ["delivered", "undelivered"].map(|kind| counts[kind].as_u64());
            // A count is written behind what is answered.
            if counted.iter().flatten().sum::<u64>() >= 3 {
                break delivery;
            }
            assert!(started.elapsed() < LIMIT, "{delivery}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        let email = &delivery["channels"][0];
        assert_eq!(email["channel"], "email", "{delivery}");
        assert_eq!(email["lastDay"]["counts"]["delivered"], 1, "{delivery}");
        assert_eq!(email["lastDay"]["counts"]["undelivered"], 2, "{delivery}");
        let reputation = json!({ "sent": 0, "bounced": 2, "complained": 0 });
        assert_eq!(delivery["emailReputation"], reputation, "{delivery}");
        assert_eq!(delivery["reasons"][0]["label"], "SMTP 550", "{delivery}");
        Ok(())
    })
}

/// What the server's admins change while it runs is what the next event of their mail service is
/// checked with, and once the boxes are empty its events are refused.
#[test]
fn an_email_event_is_checked_with_what_the_admins_saved_last() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET "postmarkWebhookUsername" = 'postmark',
                   "postmarkWebhookPassword" = $1"#,
        )
        .bind(ou_crypto::encrypt("at-the-start", SECRET))
        .execute(&world.pool)
        .await?;
        let server = world.starts(&[]).await?;

        let arrives = |login: &'static str| {
            let server = &server;
            async move {
                let path = "/api/notification/email/events/postmark";
                let event = json!({ "RecordType": "Delivery", "MessageID": "m-1" });
                let login = format!("Basic {}", STANDARD.encode(login));
                let headers = [("authorization", login.as_str())];
                let answer = post_json(&server.router, path, &event, &headers).await?;
                TestResult::Ok(answer.status)
            }
        };
        let saves = |settings: Value| {
            let request = Request::builder()
                .method(Method::PUT)
                .uri(format!("/api/global-config/{}", Uuid::nil()))
                .header("content-type", "application/json")
                .header("cookie", &world.admin)
                .body(Body::from(json!({ "data": settings }).to_string()));
            let server = &server;
            async move {
                let answer = send(&server.router, request?).await?;
                assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
                TestResult::Ok(())
            }
        };
        assert_eq!(arrives("postmark:at-the-start").await?, StatusCode::OK);
        assert_eq!(arrives("postmark:later").await?, StatusCode::UNAUTHORIZED);

        saves(json!({ "postmarkWebhookPassword": "later" })).await?;
        let refused = arrives("postmark:at-the-start").await?;
        assert_eq!(refused, StatusCode::UNAUTHORIZED);
        assert_eq!(arrives("postmark:later").await?, StatusCode::OK);

        saves(json!({ "postmarkWebhookUsername": "", "postmarkWebhookPassword": null })).await?;
        assert_eq!(arrives("postmark:later").await?, StatusCode::FORBIDDEN);
        Ok(())
    })
}
