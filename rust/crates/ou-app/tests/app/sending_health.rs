//! What Twilio says of the server's own SMS and calls after it took them (#17970): from its signed
//! callbacks to what the server's admins read, and what a project is told that it can send.

use std::collections::BTreeMap;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use ou_app::AppServer;
use ou_notifications::voice_sms::compute_twilio_signature;
use serde_json::{json, Value};
use sqlx::PgPool;
use tempfile::TempDir;
use url::form_urlencoded;
use uuid::Uuid;

use crate::support::{
    compose, get, image, master_admin_cookie, mounted, on_a_stack_of_its_own, send,
    signed_in_owner, Services, TestResult,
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

    /// Whether the pages of the project say that SMS go out, and calls.
    async fn can_send(&self, server: &AppServer) -> TestResult<[Value; 2]> {
        let project = self.project.to_string();
        let headers = [("cookie", self.owner.as_str()), ("tenantid", &project)];
        let answer = get(&server.router, "/api/project-can-send", &headers).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        let answer = answer.json()?;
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
