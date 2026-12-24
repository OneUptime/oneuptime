//! By which voice a call speaks, and in which language a code comes (#17546, #17467).

use axum::routing::any;
use ou_notifications::saved_telephony::save_server_telephony;
use url::form_urlencoded;

use super::secret_messages::{project, serve};
use super::*;

type BoxError = Box<dyn std::error::Error>;

const NUMBER: &str = "+15552223333";
const CODE: &str = "048213";
const JOANNA: &str = "Polly.Joanna-Neural";
const MATTHEW: &str = "Polly.Matthew-Neural";
const AMY: &str = "Polly.Amy-Neural";
const LET_PROJECTS_CHOOSE: &str = "GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE";

/// A stand-in for Twilio and for a gateway, which takes everything: its address, and what it was
/// told.
async fn stand_in() -> Result<(String, Arc<Mutex<Vec<Value>>>), BoxError> {
    let told: Arc<Mutex<Vec<Value>>> = Arc::default();
    let taken = Arc::clone(&told);
    let app = Router::new().fallback(any(move |body: String| {
        // A gateway is told in JSON, Twilio in a form.
        let form: HashMap<_, _> = form_urlencoded::parse(body.as_bytes()).collect();
        let body = serde_json::from_str(&body).unwrap_or_else(|_| json!(form));
        taken.lock().push(body);
        async { Json(json!({ "sid": "message-1" })) }
    }));
    Ok((format!("http://{}", serve(app).await?), told))
}

fn dispatcher(pool: &PgPool, address: &str, env: &EnvSource, is_billed: bool) -> ChannelDispatcher {
    let base = "https://oneuptime.example.com";
    ChannelDispatcher::new(pool.clone(), None, env, is_billed, base)
        .with_twilio_base_url(address)
        .with_ssrf_policy(local_ssrf_policy())
}

/// The voice a call of Twilio's speaks with, and nothing for the account's own.
fn voice_in(told: &Value) -> Option<&str> {
    let (_, rest) = told["Twiml"].as_str()?.split_once(r#"voice=""#)?;
    rest.split('"').next()
}

/// The server's account speaks with the voice that was chosen for it, or with the one the project
/// chose, where projects may.
#[tokio::test]
async fn a_project_s_voice_is_heard_only_where_projects_may_choose_one() -> Result<(), BoxError> {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (address, told) = stand_in().await?;
    let voice = json!({ "callVoice": MATTHEW, "smsOrCallCurrentBalanceInUSDCents": 5_000 });
    let project = project(&pool, voice).await?;
    let about = NotificationAbout {
        project_id: Some(project),
        ..NotificationAbout::default()
    };
    let steps = [TwimlStep::Say {
        message: "Disk full".to_owned(),
    }];
    type Environment = &'static [(&'static str, &'static str)];
    let of_the_environment: Environment = &[
        ("GLOBAL_TWILIO_ACCOUNT_SID", "AC2"),
        ("GLOBAL_TWILIO_AUTH_TOKEN", "token-2"),
        ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15550002222"),
        ("GLOBAL_TWILIO_CALL_VOICE", AMY),
    ];
    let cases: [(&str, Value, Environment, bool, Option<&str>); 9] = [
        ("they may", json!(true), &[], false, Some(MATTHEW)),
        ("they may not", json!(false), &[], false, Some(JOANNA)),
        ("nobody said", Value::Null, &[], false, Some(JOANNA)),
        (
            "the server pays for the voice",
            json!(true),
            &[],
            true,
            Some(JOANNA),
        ),
        (
            "the environment lets them",
            json!(false),
            &[(LET_PROJECTS_CHOOSE, "TRUE")],
            false,
            Some(MATTHEW),
        ),
        (
            "the environment says neither yes nor no",
            json!(true),
            &[(LET_PROJECTS_CHOOSE, "yes")],
            false,
            Some(JOANNA),
        ),
        (
            "the environment names a voice for the saved account",
            json!(false),
            &[("GLOBAL_TWILIO_CALL_VOICE", AMY)],
            false,
            Some(AMY),
        ),
        (
            "the environment names one that nobody has",
            json!(false),
            &[("GLOBAL_TWILIO_CALL_VOICE", "Polly.Nobody")],
            false,
            None,
        ),
        (
            "the account is the environment's",
            json!(false),
            of_the_environment,
            false,
            Some(AMY),
        ),
    ];
    for (name, may_choose, environment, is_billed, expected) in cases {
        let settings = json!({
            "twilioAccountSID": "AC1", "twilioAuthToken": "token-1",
            "twilioPrimaryPhoneNumber": "+15550001111",
            "twilioCallVoice": JOANNA, "letProjectsChooseCallVoice": may_choose,
        });
        save_server_telephony(&pool, &settings).await?;
        let env = EnvSource::from_pairs(environment.iter().copied());
        let outcome = dispatcher(&pool, &address, &env, is_billed)
            .make_call(NUMBER, "Disk full", &steps, &about)
            .await;
        assert!(outcome.sent, "{name}: {}", outcome.status_message);
        let call = told.lock().pop().ok_or("nobody was called")?;
        assert_eq!(voice_in(&call), expected, "{name}: {call}");
    }
    Ok(())
}

/// Somebody who reads `language`.
async fn reads(pool: &PgPool, language: Value) -> Result<Uuid, BoxError> {
    let email = format!("{}@example.com", Uuid::new_v4());
    let user = json!({ "name": "Maya", "email": email, "language": language });
    Ok(Uuid::parse_str(&seed_row(pool, "", "User", user).await?)?)
}

#[tokio::test]
async fn a_code_comes_in_the_language_of_whoever_asked_for_it() -> Result<(), BoxError> {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (address, told) = stand_in().await?;
    let project = Some(project(&pool, json!({})).await?);
    let twilio = |voice: Option<&str>| {
        json!({
            "twilioAccountSID": "AC1", "twilioAuthToken": "token-1",
            "twilioPrimaryPhoneNumber": "+15550001111", "twilioCallVoice": voice,
        })
    };
    save_server_telephony(&pool, &twilio(Some(JOANNA))).await?;
    let dispatcher = dispatcher(&pool, &address, &EnvSource::new(), false);
    let german = Some(reads(&pool, json!("de")).await?);
    let arabic = Some(reads(&pool, json!("ar")).await?);
    let nobody_said = Some(reads(&pool, Value::Null).await?);
    let nobody = Some(Uuid::new_v4());

    // The code is the digits it was drawn as, in a script with digits of its own too.
    for (person, method, expected) in [
        (
            german,
            VerifiedMethod::Sms,
            "Diese Nachricht ist von OneUptime. Ihr Bestätigungscode lautet 048213",
        ),
        (
            german,
            VerifiedMethod::IncomingCallNumber,
            "Diese Nachricht ist von OneUptime. Ihr Bestätigungscode für die eingehende Anrufweiterleitung lautet 048213",
        ),
        (
            arabic,
            VerifiedMethod::Sms,
            "رسالة من OneUptime. رمز التحقق الخاص بك: 048213",
        ),
        (
            nobody_said,
            VerifiedMethod::Sms,
            "This message is from OneUptime. Your verification code is 048213",
        ),
        (
            nobody,
            VerifiedMethod::IncomingCallNumber,
            "This message is from OneUptime. Your verification code for incoming call routing is 048213",
        ),
    ] {
        dispatcher
            .send_verification_code(method, NUMBER, CODE, project, person)
            .await?;
        let sms = told.lock().pop().ok_or("no SMS was sent")?;
        assert_eq!(sms["Body"], expected);
    }

    // The account's own voice speaks English alone, and none is asked for then.
    for (person, voice, expected, words) in [
        (
            german,
            Some(JOANNA),
            Some("Polly.Vicki-Neural"),
            "Ihr Bestätigungscode lautet",
        ),
        (german, None, None, "Your verification code is"),
        (
            nobody_said,
            Some(JOANNA),
            Some(JOANNA),
            "Your verification code is",
        ),
    ] {
        save_server_telephony(&pool, &twilio(voice)).await?;
        dispatcher
            .send_verification_code(VerifiedMethod::Call, NUMBER, CODE, project, person)
            .await?;
        let call = told.lock().pop().ok_or("nobody was called")?;
        assert_eq!(voice_in(&call), expected, "{call}");
        let twiml = call["Twiml"].as_str().ok_or("the call says nothing")?;
        assert_eq!(twiml.matches(words).count(), 3, "{twiml}");
    }

    // A gateway is told both: it alone knows which languages it speaks.
    let gateway = json!({
        "callAndSmsProvider": "Gateway", "callAndSmsGatewaySecret": "secret-1",
        "callAndSmsGatewayUrl": address,
    });
    save_server_telephony(&pool, &gateway).await?;
    let english = "Your verification code is 0  4  8  2  1  3.";
    for (person, theirs) in [
        (
            german,
            Some("Ihr Bestätigungscode lautet 0  4  8  2  1  3."),
        ),
        (nobody_said, None),
    ] {
        dispatcher
            .send_verification_code(VerifiedMethod::Call, NUMBER, CODE, project, person)
            .await?;
        let call = told.lock().pop().ok_or("the gateway was told nothing")?;
        let said = call["message"].as_str().unwrap_or_default();
        assert_eq!(said.matches(english).count(), 3, "{call}");
        let told = &call["inLanguage"];
        match theirs {
            Some(theirs) => {
                assert_eq!(told["language"], "de");
                let said = told["message"].as_str().unwrap_or_default();
                assert_eq!(said.matches(theirs).count(), 3, "{call}");
            }
            None => assert_eq!(told, &Value::Null),
        }
    }
    Ok(())
}
