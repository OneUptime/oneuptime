//! An Incoming Call Policy answers Vonage with an NCCO and Plivo with Plivo XML (#15581), as
//! Node's `VonageCallProvider` and `PlivoCallProvider` answered them, through the app's routes
//! against a real PostgreSQL: each provider's signed webhook to `/incoming-call/voice` greets
//! the caller and dials the first responder in the provider's own format, and each provider's
//! report of the dialled call on `/incoming-call/dial-status` moves the policy on - the next
//! responder, the call answered, the caller gone - in its words, written to the call's log.
use crate::router_support::{router, send, BoxError, Reply};
use aws_lc_rs::hmac;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::router::NotificationRouterState;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), BoxError>;

const PUBLIC_BASE: &str = "https://oneuptime.example.com";
const VONAGE_SECRET: &str = "vonage-signature-secret-for-incoming-calls";
const PLIVO_TOKEN: &str = "plivo-auth-token-for-incoming-calls";
const FIRST: &str = "+14155550101";
const SECOND: &str = "+14155550102";
const CALLER: &str = "14155559999";

/// A Vonage webhook's `Authorization`: an HS256 JWT signed with the account's signature secret,
/// naming the hash of the body (`verifyVonageWebhookJwt`).
fn vonage_jwt(body: &[u8]) -> String {
    let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
    let claims = json!({
        "iat": chrono::Utc::now().timestamp(),
        "payload_hash": hex::encode(Sha256::digest(body)),
    });
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
    let input = format!("{header}.{payload}");
    let key = hmac::Key::new(hmac::HMAC_SHA256, VONAGE_SECRET.as_bytes());
    let signature = URL_SAFE_NO_PAD.encode(hmac::sign(&key, input.as_bytes()).as_ref());
    format!("Bearer {input}.{signature}")
}

/// A Plivo webhook's V3 signature of `params` posted to `url` with `nonce`
/// (`verifyPlivoV3Signature`): the URL, the parameters sorted by name, and the nonce. They are
/// the URL's query when it has none.
fn plivo_signature(url: &str, params: &BTreeMap<&str, &str>, nonce: &str) -> String {
    let mut input = url.to_owned();
    let posted: String = params.iter().map(|(k, v)| format!("{k}{v}")).collect();
    if !posted.is_empty() {
        input.push(if url.contains('?') { '.' } else { '?' });
        input.push_str(&posted);
    }
    input.push('.');
    input.push_str(nonce);
    let key = hmac::Key::new(hmac::HMAC_SHA256, PLIVO_TOKEN.as_bytes());
    STANDARD.encode(hmac::sign(&key, input.as_bytes()).as_ref())
}

/// The route a public URL of the app is served at in the test's router.
fn route_of(public_url: &str) -> Result<String, BoxError> {
    Ok(public_url
        .strip_prefix(PUBLIC_BASE)
        .ok_or("the URL is not the app's")?
        .replacen("/notification/", "/api/notification/", 1))
}

/// A Vonage event or answer webhook: `body` as JSON, signed.
fn vonage_request(public_url: &str, body: &Value) -> Result<Request<Body>, BoxError> {
    let raw = body.to_string();
    Ok(Request::builder()
        .method("POST")
        .uri(route_of(public_url)?)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, vonage_jwt(raw.as_bytes()))
        .body(Body::from(raw))?)
}

/// A Plivo webhook: `params` as a form, signed for `public_url`.
fn plivo_request(
    public_url: &str,
    params: &BTreeMap<&str, &str>,
) -> Result<Request<Body>, BoxError> {
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    for (name, value) in params {
        form.append_pair(name, value);
    }
    let nonce = Uuid::new_v4().simple().to_string();
    Ok(Request::builder()
        .method("POST")
        .uri(route_of(public_url)?)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(
            "x-plivo-signature-v3",
            plivo_signature(public_url, params, &nonce),
        )
        .header("x-plivo-signature-v3-nonce", nonce)
        .body(Body::from(form.finish()))?)
}

/// What a project with an Incoming Call Policy on one provider holds.
struct Hotline {
    pool: PgPool,
    app: Router,
    /// The policy's number, with its `+`.
    number: String,
    responders: [Uuid; 2],
}

impl Hotline {
    /// A policy on `provider` (`providerConfig`, `providerSecrets`) with two rules of 15 and 25
    /// seconds - the first responder by their incoming-call number, the second by their call
    /// number - that does not repeat.
    async fn on(
        provider: &str,
        provider_config: Value,
        provider_secrets: Value,
    ) -> Result<Option<(ou_testkit::TestPgDatabase, Self)>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let (project, team, config, policy) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        let responders = [Uuid::new_v4(), Uuid::new_v4()];
        let digits: String = project
            .simple()
            .to_string()
            .chars()
            .map(|c| if c.is_ascii_digit() { c } else { '3' })
            .take(7)
            .collect();
        let number = format!("+1415{digits}");
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Hotline', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project)
        .bind(format!("hotline-{}", project.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'SRE', $3, NOW(), NOW(), 1)"#,
        )
        .bind(team)
        .bind(project)
        .bind(format!("team-{}", team.simple()))
        .execute(&pool)
        .await?;
        for user in responders {
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, true, NOW(), NOW(), 1)"#,
            )
            .bind(user)
            .bind(format!("responder-{}@example.com", user.simple()))
            .bind(format!("user-{}", user.simple()))
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(team)
            .bind(user)
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "UserIncomingCallNumber" ("_id", "projectId", "userId", "phone", "isVerified", "verificationCode", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, TRUE, '123456', NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(responders[0])
        .bind(FIRST)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserCall" ("_id", "projectId", "userId", "phone", "isVerified", "verificationCode", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, TRUE, '654321', NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(responders[1])
        .bind(SECOND)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ProjectCallSMSConfig" (
                   "_id", "projectId", "name", "slug", "providerType", "usedFor",
                   "providerConfig", "providerSecrets", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, 'Hotline provider', $3, $4, 'Calls and SMS', $5, $6, NOW(), NOW(), 1)"#,
        )
        .bind(config)
        .bind(project)
        .bind(format!("cfg-{}", config.simple()))
        .bind(provider)
        .bind(provider_config)
        .bind(provider_secrets.to_string())
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncomingCallPolicy" (
                   "_id", "projectId", "name", "slug", "isEnabled", "projectCallSMSConfigId",
                   "greetingMessage", "noAnswerMessage", "repeatPolicyIfNoOneAnswers",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, 'Hotline', $3, TRUE, $4, 'Connecting you to SRE & on-call.', 'All engineers busy.', FALSE, NOW(), NOW(), 1)"#,
        )
        .bind(policy)
        .bind(project)
        .bind(format!("icp-{}", policy.simple()))
        .bind(config)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncomingCallPolicyPhoneNumber" (
                   "_id", "projectId", "incomingCallPolicyId", "projectCallSMSConfigId",
                   "phoneNumber", "callProviderPhoneNumberId", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, $4, $5, $6, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(policy)
        .bind(config)
        .bind(&number)
        .bind(format!("PN-{}", policy.simple()))
        .execute(&pool)
        .await?;
        for (order, (user, seconds)) in (1..).zip([(responders[0], 15), (responders[1], 25)]) {
            sqlx::query(
                r#"INSERT INTO "IncomingCallPolicyEscalationRule" (
                       "_id", "projectId", "incomingCallPolicyId", "order", "escalateAfterSeconds", "userId",
                       "createdAt", "updatedAt", "version"
                   ) VALUES ($1, $2, $3, $4, $5, $6, NOW(), NOW(), 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(policy)
            .bind(order)
            .bind(seconds)
            .bind(user)
            .execute(&pool)
            .await?;
        }
        let state = NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), service, None);
        Ok(Some((
            database,
            Self {
                pool,
                app: router(state),
                number,
                responders,
            },
        )))
    }

    /// The call's log: its status, caller, routing number, provider call id and who answered.
    async fn call_log(&self) -> Result<sqlx::postgres::PgRow, BoxError> {
        Ok(sqlx::query(
            r#"SELECT "_id", "status", "callerPhoneNumber", "routingPhoneNumber",
                      "callProviderCallId", "answeredByUserId", "currentEscalationRuleOrder",
                      "endedAt"
               FROM "IncomingCallLog" ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .fetch_one(&self.pool)
        .await?)
    }

    /// The status of the dialled attempt `item`, and how long it rang.
    async fn attempt(&self, item: &str) -> Result<(String, Option<i32>), BoxError> {
        let row = sqlx::query(
            r#"SELECT "status", "dialDurationInSeconds" FROM "IncomingCallLogItem" WHERE "_id" = $1::uuid"#,
        )
        .bind(item)
        .fetch_one(&self.pool)
        .await?;
        Ok((
            row.try_get("status")?,
            row.try_get("dialDurationInSeconds")?,
        ))
    }
}

/// The dial-status URL an answer names, and the call log item it is for.
fn dial_status_url(url: &str) -> Result<(String, String), BoxError> {
    let item = url
        .rsplit('/')
        .next()
        .filter(|item| Uuid::try_parse(item).is_ok())
        .ok_or("the dial-status URL names no call log item")?;
    Ok((url.to_owned(), item.to_owned()))
}

fn content_type(reply: &Reply) -> &str {
    reply.header("content-type").unwrap_or_default()
}

/// Vonage is answered with NCCOs: a `talk` of the greeting and a `connect` to the first
/// responder, both numbers without their `+`, its events posted to the dial-status route; a
/// `timeout` event moves on to the next responder, an event of a call still ringing changes
/// nothing, and an `answered` event completes the call. The number Vonage names without its
/// `+` finds the policy of the number as it was bought, and the log keeps the caller's with
/// its `+`, as Node logged it.
#[tokio::test]
async fn vonage_is_answered_with_nccos_and_its_events_move_the_policy_on() -> TestResult {
    let Some((_database, hotline)) = Hotline::on(
        "Vonage",
        json!({ "applicationId": "vonage-app-1", "fromNumber": "+14150000000" }),
        json!({ "signatureSecret": VONAGE_SECRET }),
    )
    .await?
    else {
        return Ok(());
    };
    let called = hotline.number.trim_start_matches('+').to_owned();
    let voice = format!("{PUBLIC_BASE}/notification/incoming-call/voice");
    let answer = json!({
        "to": called,
        "from": CALLER,
        "uuid": "vonage-call-1",
        "conversation_uuid": "CON-vonage-1"
    });

    // Not signed with the account's secret: refused.
    let forged = send(
        &hotline.app,
        Request::builder()
            .method("POST")
            .uri(route_of(&voice)?)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, "Bearer a.b.c")
            .body(Body::from(answer.to_string()))?,
    )
    .await?;
    assert_eq!(forged.status, StatusCode::FORBIDDEN);

    let greeted = send(&hotline.app, vonage_request(&voice, &answer)?).await?;
    assert_eq!(greeted.status, StatusCode::OK, "{}", greeted.text());
    assert!(content_type(&greeted).starts_with("application/json"));
    let ncco = greeted.json()?;
    let (event_url, first_item) =
        dial_status_url(ncco[1]["eventUrl"][0].as_str().ok_or("no eventUrl")?)?;
    assert_eq!(
        ncco,
        json!([
            {"action": "talk", "text": "Connecting you to SRE & on-call.", "language": "en-US"},
            {
                "action": "connect",
                "from": called,
                "timeout": 15,
                "eventUrl": [event_url],
                "eventMethod": "POST",
                "endpoint": [{"type": "phone", "number": FIRST.trim_start_matches('+')}],
            },
        ])
    );
    let log = hotline.call_log().await?;
    assert_eq!(
        log.try_get::<String, _>("callerPhoneNumber")?,
        format!("+{CALLER}")
    );
    assert_eq!(
        log.try_get::<String, _>("routingPhoneNumber")?,
        hotline.number
    );
    assert_eq!(
        log.try_get::<String, _>("callProviderCallId")?,
        "vonage-call-1"
    );

    // Still ringing: no result, nothing moves.
    let ringing = send(
        &hotline.app,
        vonage_request(&event_url, &json!({"uuid": "leg-1", "status": "ringing"}))?,
    )
    .await?;
    assert_eq!(ringing.status, StatusCode::OK);
    assert_eq!(ringing.json()?, json!([]));
    assert_eq!(hotline.attempt(&first_item).await?.0, "Ringing");

    // Not answered in time: the next responder, after Node's words.
    let timed_out = send(
        &hotline.app,
        vonage_request(
            &event_url,
            &json!({"uuid": "leg-1", "status": "timeout", "duration": "15"}),
        )?,
    )
    .await?;
    assert_eq!(timed_out.status, StatusCode::OK);
    let next = timed_out.json()?;
    let (next_url, second_item) =
        dial_status_url(next[1]["eventUrl"][0].as_str().ok_or("no next eventUrl")?)?;
    assert_eq!(
        next,
        json!([
            {"action": "talk", "text": "Connecting you to the next available engineer.", "language": "en-US"},
            {
                "action": "connect",
                "from": called,
                "timeout": 25,
                "eventUrl": [next_url],
                "eventMethod": "POST",
                "endpoint": [{"type": "phone", "number": SECOND.trim_start_matches('+')}],
            },
        ])
    );
    assert_eq!(
        hotline.attempt(&first_item).await?,
        ("NoAnswer".to_string(), Some(15))
    );
    let escalated = hotline.call_log().await?;
    assert_eq!(escalated.try_get::<String, _>("status")?, "Escalated");
    assert_eq!(
        escalated.try_get::<Option<i32>, _>("currentEscalationRuleOrder")?,
        Some(2)
    );

    // The second responder answers: the call is completed, by them.
    let answered = send(
        &hotline.app,
        vonage_request(&next_url, &json!({"uuid": "leg-2", "status": "answered"}))?,
    )
    .await?;
    assert_eq!(answered.status, StatusCode::OK);
    assert_eq!(answered.json()?, json!([]));
    assert_eq!(hotline.attempt(&second_item).await?.0, "Connected");
    let completed = hotline.call_log().await?;
    assert_eq!(completed.try_get::<String, _>("status")?, "Completed");
    assert_eq!(
        completed.try_get::<Option<Uuid>, _>("answeredByUserId")?,
        Some(hotline.responders[1])
    );
    Ok(())
}

/// Plivo is answered with Plivo XML: a `<Speak>` of the greeting in the configuration's voice
/// and a `<Dial>` of the first responder whose outcome Plivo posts to the dial-status route; a
/// `busy` responder moves on to the next, and a caller who hangs up while the next one rings
/// (`CallStatus` `completed`) ends the call.
#[tokio::test]
async fn plivo_is_answered_with_plivo_xml_and_its_dial_reports_move_the_policy_on() -> TestResult {
    let Some((_database, hotline)) = Hotline::on(
        "Plivo",
        json!({ "authId": "MAPLIVO0000000000000", "callVoice": "WOMAN" }),
        json!({ "authToken": PLIVO_TOKEN }),
    )
    .await?
    else {
        return Ok(());
    };
    let called = hotline.number.trim_start_matches('+').to_owned();
    let voice = format!("{PUBLIC_BASE}/notification/incoming-call/voice");
    let answer = BTreeMap::from([
        ("CallUUID", "plivo-call-1"),
        ("From", CALLER),
        ("To", called.as_str()),
    ]);

    let greeted = send(&hotline.app, plivo_request(&voice, &answer)?).await?;
    assert_eq!(greeted.status, StatusCode::OK, "{}", greeted.text());
    assert!(content_type(&greeted).starts_with("text/xml"));
    let xml = greeted.text();
    let action = xml
        .split("action=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .ok_or("no Dial action")?
        .to_owned();
    let (dial_url, first_item) = dial_status_url(&action)?;
    assert_eq!(
        xml,
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Response>\
             <Speak voice=\"WOMAN\" language=\"en-US\">Connecting you to SRE &amp; on-call.</Speak>\
             <Dial timeout=\"15\" callerId=\"{}\" action=\"{dial_url}\" method=\"POST\">\
             <Number>{FIRST}</Number></Dial></Response>",
            hotline.number
        )
    );
    let log = hotline.call_log().await?;
    assert_eq!(
        log.try_get::<String, _>("callerPhoneNumber")?,
        format!("+{CALLER}")
    );
    assert_eq!(
        log.try_get::<String, _>("callProviderCallId")?,
        "plivo-call-1"
    );

    // Busy: the next responder.
    let busy = BTreeMap::from([
        ("CallStatus", "in-progress"),
        ("CallUUID", "plivo-call-1"),
        ("DialBLegDuration", "0"),
        ("DialStatus", "busy"),
    ]);
    let moved = send(&hotline.app, plivo_request(&dial_url, &busy)?).await?;
    assert_eq!(moved.status, StatusCode::OK);
    let next = moved.text();
    let next_action = next
        .split("action=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .ok_or("no next Dial action")?
        .to_owned();
    let (next_url, second_item) = dial_status_url(&next_action)?;
    assert_eq!(
        next,
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Response>\
             <Speak voice=\"WOMAN\" language=\"en-US\">Connecting you to the next available engineer.</Speak>\
             <Dial timeout=\"25\" callerId=\"{}\" action=\"{next_url}\" method=\"POST\">\
             <Number>{SECOND}</Number></Dial></Response>",
            hotline.number
        )
    );
    assert_eq!(
        hotline.attempt(&first_item).await?,
        ("Busy".to_string(), Some(0))
    );

    // The caller hangs up while the second rings: the call is over, nobody else is rung.
    let gone = BTreeMap::from([
        ("CallStatus", "completed"),
        ("CallUUID", "plivo-call-1"),
        ("DialStatus", "no-answer"),
        ("Duration", "7"),
    ]);
    let ended = send(&hotline.app, plivo_request(&next_url, &gone)?).await?;
    assert_eq!(ended.status, StatusCode::OK);
    assert_eq!(
        ended.text(),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Response><Hangup/></Response>"
    );
    assert_eq!(
        hotline.attempt(&second_item).await?,
        ("CallerHungUp".to_string(), Some(7))
    );
    let log = hotline.call_log().await?;
    assert_eq!(log.try_get::<String, _>("status")?, "CallerHungUp");
    assert!(log
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("endedAt")?
        .is_some());
    Ok(())
}

/// A policy whose greetings are in German says OneUptime's own messages in German, worded
/// from the server's locales as Node's `getSpokenMessage` worded them: an emptied greeting
/// through Vonage, and the message before the next responder through Plivo. The team's own
/// words are said as written.
#[tokio::test]
async fn a_german_policy_says_oneuptimes_words_in_german_and_its_own_as_written() -> TestResult {
    const GERMAN_GREETING: &str =
        "Bitte warten Sie, während wir Sie mit dem Bereitschaftsingenieur verbinden.";
    const GERMAN_NEXT_ENGINEER: &str =
        "Sie werden mit dem nächsten verfügbaren Ingenieur verbunden.";
    let voice = format!("{PUBLIC_BASE}/notification/incoming-call/voice");

    let Some((_vonage_database, vonage)) = Hotline::on(
        "Vonage",
        json!({ "applicationId": "vonage-app-1", "fromNumber": "+14150000000" }),
        json!({ "signatureSecret": VONAGE_SECRET }),
    )
    .await?
    else {
        return Ok(());
    };
    sqlx::query(
        r#"UPDATE "IncomingCallPolicy" SET "greetingLanguage" = 'de', "greetingMessage" = NULL"#,
    )
    .execute(&vonage.pool)
    .await?;
    let called = vonage.number.trim_start_matches('+').to_owned();
    let greeted = send(
        &vonage.app,
        vonage_request(
            &voice,
            &json!({
                "to": called,
                "from": CALLER,
                "uuid": "vonage-call-de",
                "conversation_uuid": "CON-vonage-de"
            }),
        )?,
    )
    .await?;
    assert_eq!(greeted.status, StatusCode::OK, "{}", greeted.text());
    let ncco = greeted.json()?;
    assert_eq!(
        ncco[0],
        json!({"action": "talk", "text": GERMAN_GREETING, "language": "de"})
    );

    let Some((_plivo_database, plivo)) = Hotline::on(
        "Plivo",
        json!({ "authId": "MAPLIVO0000000000000", "callVoice": "WOMAN" }),
        json!({ "authToken": PLIVO_TOKEN }),
    )
    .await?
    else {
        return Ok(());
    };
    sqlx::query(
        r#"UPDATE "IncomingCallPolicy" SET "greetingLanguage" = 'de', "greetingMessage" = 'Hallo, hier ist das SRE-Team.'"#,
    )
    .execute(&plivo.pool)
    .await?;
    let called = plivo.number.trim_start_matches('+').to_owned();
    let answer = BTreeMap::from([
        ("CallUUID", "plivo-call-de"),
        ("From", CALLER),
        ("To", called.as_str()),
    ]);
    let greeted = send(&plivo.app, plivo_request(&voice, &answer)?).await?;
    assert_eq!(greeted.status, StatusCode::OK, "{}", greeted.text());
    let xml = greeted.text();
    assert!(
        xml.contains(
            "<Speak voice=\"WOMAN\" language=\"de\">Hallo, hier ist das SRE-Team.</Speak>"
        ),
        "{xml}"
    );
    let action = xml
        .split("action=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .ok_or("no Dial action")?
        .to_owned();
    let (dial_url, _) = dial_status_url(&action)?;
    let busy = BTreeMap::from([
        ("CallStatus", "in-progress"),
        ("CallUUID", "plivo-call-de"),
        ("DialBLegDuration", "0"),
        ("DialStatus", "busy"),
    ]);
    let moved = send(&plivo.app, plivo_request(&dial_url, &busy)?).await?;
    assert_eq!(moved.status, StatusCode::OK);
    let next = moved.text();
    assert!(
        next.contains(&format!(
            "<Speak voice=\"WOMAN\" language=\"de\">{GERMAN_NEXT_ENGINEER}</Speak>"
        )),
        "{next}"
    );
    Ok(())
}
