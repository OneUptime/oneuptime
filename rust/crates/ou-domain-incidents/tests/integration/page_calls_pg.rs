//! What a call says to the person it wakes (#17289): what happened to which record and how bad it
//! is, which key does what, and the title or the project's Call Message, in a language that the
//! voice speaks. A local server stands in for Twilio.

use crate::blocked_project_pages_pg::written;
use crate::on_call_world::{
    policies_json, run_sql, signed_in, Kind, OnCallWorld, Severity, State, TestResult, BOB, CAT,
    DAN, PROJECT,
};
use axum::body::{to_bytes, Body};
use axum::extract::{Form, State as Shared};
use axum::http::{Request, StatusCode, Uri};
use axum::{Json, Router};
use ou_domain_incidents::build_router;
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::state::IncidentsDomainState;
use ou_notifications::saved_telephony::save_server_telephony;
use ou_notifications::twilio_requests::{expected_twilio_signature, TWILIO_SIGNATURE_HEADER};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::net::TcpListener;
use tower::ServiceExt as _;
use uuid::Uuid;

pub(crate) const JOANNA: &str = "Polly.Joanna-Neural";
pub(crate) const VICKI: &str = "Polly.Vicki-Neural";
/// Where a call waits before it says things again.
pub(crate) const PAUSE: &str = "(pause)";
pub(crate) const QUESTION: &str = "Press 1 to acknowledge, or 2 to escalate.";
const PHONES: [(Uuid, &str); 3] = [
    (BOB, "+15551230001"),
    (CAT, "+15551230002"),
    (DAN, "+15551230003"),
];

/// A call that Twilio was asked for.
#[derive(Debug)]
pub(crate) struct Asked {
    /// The account that places it.
    pub(crate) account: String,
    to: String,
    pub(crate) script: String,
}

/// The calls Twilio was asked for since it was last looked at.
#[derive(Debug, Clone, Default)]
pub(crate) struct Twilio {
    asked: Arc<Mutex<Vec<Asked>>>,
    /// The voice it does not have.
    lacks: Arc<Mutex<Option<&'static str>>>,
}

async fn take(
    Shared(twilio): Shared<Twilio>,
    uri: Uri,
    Form(call): Form<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let of = |name: &str| call.get(name).cloned().unwrap_or_default();
    // "/2010-04-01/Accounts/AC1/Calls.json"
    let account = uri.path().split('/').nth(3).unwrap_or_default().to_string();
    let (to, script) = (of("To"), of("Twiml"));
    let is_refused = twilio
        .lacks
        .lock()
        .is_some_and(|voice| script.contains(voice));
    twilio.asked.lock().push(Asked {
        account,
        to,
        script,
    });
    if is_refused {
        let refusal = json!({ "code": 13520, "message": "Say: Invalid voice" });
        return (StatusCode::BAD_REQUEST, Json(refusal));
    }
    (StatusCode::CREATED, Json(json!({ "sid": "CA1" })))
}

impl Twilio {
    /// Has Bob, Cat and Dan called five minutes after they are paged, through the server's
    /// account, whose calls speak with `voice`.
    pub(crate) async fn calling(world: &mut OnCallWorld, voice: Option<&str>) -> TestResult<Self> {
        let twilio = Self::default();
        let app = Router::new().fallback(take).with_state(twilio.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move { axum::serve(listener, app).await });
        let live = LiveNotificationDispatcher::clone(&world.live).with_twilio_base_url(address);
        world.live = Arc::new(live);
        speak_with(world, voice).await?;
        let on = r#"UPDATE "Project" SET "enableCallNotifications" = true"#;
        run_sql(&world.pool, on.to_string()).await?;
        for (person, number) in PHONES {
            let phone = json!({
                "projectId": PROJECT, "userId": person, "phone": number, "isVerified": true,
                "verificationCode": "123456",
            });
            let phone = written(&world.pool, "UserCall", phone).await?;
            // About every record that they are emailed about.
            sqlx::query(
                r#"INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType",
                       "incidentSeverityId", "alertSeverityId", "userCallId", "notifyAfterMinutes", "isOptOut")
                   SELECT 1, "projectId", "userId", "ruleType", "incidentSeverityId",
                          "alertSeverityId", $2, 5, false
                   FROM "UserNotificationRule" WHERE "userId" = $1"#,
            )
            .bind(person)
            .bind(phone)
            .execute(&world.pool)
            .await?;
        }
        Ok(twilio)
    }

    /// The calls to `person` that it was asked for since the last look.
    fn asked_to_call(&self, person: Uuid) -> Vec<Asked> {
        let phone = PHONES.iter().find(|(of, _)| *of == person);
        let number = phone.map_or("", |(_, number)| *number);
        let mut asked = self.asked.lock();
        let (theirs, others) = asked.drain(..).partition(|call| call.to == number);
        *asked = others;
        theirs
    }

    /// The same, when that is one call.
    pub(crate) fn the_call_to(&self, person: Uuid) -> TestResult<Asked> {
        let mut calls = self.asked_to_call(person);
        match (calls.pop(), calls.is_empty()) {
            (Some(call), true) => Ok(call),
            (last, _) => Err(format!("not one call: {calls:?}, {last:?}").into()),
        }
    }

    /// What the one call to `person` said.
    fn heard_by(&self, person: Uuid) -> TestResult<Heard> {
        Heard::from_script(&self.the_call_to(person)?.script)
    }
}

/// What `server` answers Twilio, which reports that `key` was pressed on the call of `script`.
/// Twilio asks at the address in the script, for its account `sid`, and signs with `token`.
pub(crate) async fn press(
    server: &Arc<IncidentsDomainState>,
    script: &str,
    key: &str,
    (sid, token): (&str, &str),
) -> TestResult<(StatusCode, String)> {
    let (_, rest) = script
        .split_once(r#"action=""#)
        .ok_or("nobody takes the keys")?;
    let (address, _) = rest.split_once('"').ok_or("an address without end")?;
    let address = address.replace("&amp;", "&");
    let path = address
        .strip_prefix("https://oneuptime.example.com")
        .ok_or("another server takes the keys")?;
    let form = [("AccountSid", sid), ("Digits", key)]
        .map(|(name, value)| (name.to_string(), value.to_string()));
    let signature = expected_twilio_signature(token, &address, &form);
    let form = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(&form)
        .finish();
    let request = Request::post(path)
        .header("host", "oneuptime.example.com")
        .header("x-forwarded-proto", "https")
        .header("content-type", "application/x-www-form-urlencoded")
        .header(TWILIO_SIGNATURE_HEADER, signature)
        .body(Body::from(form))?;
    let router = Router::new().nest("/api", build_router(Arc::clone(server)));
    let answer = router.oneshot(request).await?;
    let status = answer.status();
    let said = to_bytes(answer.into_body(), usize::MAX).await?;
    Ok((status, String::from_utf8(said.to_vec())?))
}

pub(crate) async fn speak_with(world: &OnCallWorld, voice: Option<&str>) -> TestResult {
    let account = json!({
        "twilioAccountSID": "AC1", "twilioAuthToken": "token",
        "twilioPrimaryPhoneNumber": "+15550007777", "twilioCallVoice": voice,
    });
    save_server_telephony(&world.pool, &account).await?;
    Ok(())
}

/// What a call says, sentence by sentence.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Heard {
    /// The voice of all of it. None is the account's own.
    voice: Option<String>,
    sentences: Vec<String>,
}

impl Heard {
    pub(crate) fn from_script(script: &str) -> TestResult<Self> {
        let mut voices = Vec::new();
        let mut sentences = Vec::new();
        for said in script.split("<Say").skip(1) {
            let (marks, rest) = said.split_once('>').ok_or("a sentence without words")?;
            let (sentence, after) = rest.split_once("</Say>").ok_or("a sentence without end")?;
            let voice = marks.split_once(r#"voice=""#);
            voices.push(voice.and_then(|(_, voice)| voice.split('"').next()));
            sentences.push(sentence.to_string());
            if after.starts_with("<Pause") {
                sentences.push(PAUSE.to_string());
            }
        }
        voices.dedup();
        match voices[..] {
            [voice] => Ok(Self {
                voice: voice.map(str::to_string),
                sentences,
            }),
            _ => Err(format!("{} voices: {script}", voices.len()).into()),
        }
    }

    pub(crate) fn by<S: AsRef<str>>(voice: Option<&str>, sentences: &[S]) -> Self {
        let sentences = sentences
            .iter()
            .map(|sentence| sentence.as_ref().to_string());
        Self {
            voice: voice.map(str::to_string),
            sentences: sentences.collect(),
        }
    }
}

/// A call of the page of a record called "Checkout down": what happened, then `question`, and
/// what it says to nobody's key.
fn a_call(
    voice: Option<&str>,
    who: &str,
    happened: &[&str],
    question: &str,
    no_key: &str,
) -> Heard {
    let mut sentences = vec![who];
    sentences.extend(happened);
    sentences.extend([question, "Checkout down.", PAUSE]);
    sentences.extend(happened);
    sentences.extend(["Checkout down.", question, no_key]);
    Heard::by(voice, &sentences)
}

/// Bob reads OneUptime in German, Cat picked no language, and Dan reads it in Persian, which no
/// voice speaks.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_is_in_the_language_of_the_person_that_its_voice_speaks() -> TestResult {
    let mut world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let twilio = Twilio::calling(&mut world, Some(JOANNA)).await?;
    let languages = format!(
        r#"UPDATE "User" SET "language" = 'de' WHERE "_id" = '{BOB}';
           UPDATE "User" SET "language" = 'fa' WHERE "_id" = '{DAN}';"#
    );
    run_sql(&world.pool, languages).await?;
    let policy = world.policy("Primary", &[(&[BOB, CAT, DAN], 30)]).await?;
    for (kind, noun, [created, record, this]) in [
        (
            Kind::Incident,
            "incident",
            [
                "Ein neuer Vorfall wurde erstellt.",
                "Vorfall Nummer 1 (Critical).",
                "dieser Vorfall",
            ],
        ),
        (
            Kind::Alert,
            "alert",
            [
                "Eine neue Warnung wurde erstellt.",
                "Warnung Nummer 1 (Critical).",
                "diese Warnung",
            ],
        ),
        (
            Kind::IncidentEpisode,
            "incident episode",
            [
                "Eine neue Vorfallsepisode wurde erstellt.",
                "Vorfallsepisode Nummer 1 (Critical).",
                "diese Vorfallsepisode",
            ],
        ),
        (
            Kind::AlertEpisode,
            "alert episode",
            [
                "Eine neue Warnungsepisode wurde erstellt.",
                "Warnungsepisode Nummer 1 (Critical).",
                "diese Warnungsepisode",
            ],
        ),
    ] {
        let record_id = world.open(kind, Severity::Critical, &[policy]).await?;
        world.wait_for_people(kind, record_id, 3).await?;
        world.person_page_job(5).await?;

        let in_english = a_call(
            Some(JOANNA),
            "This is a call from Acme.",
            &[&format!(
                "A new Critical {noun} has been created: number 1."
            )],
            QUESTION,
            &format!("You did not press a key, so this {noun} is not acknowledged. Good bye."),
        );
        assert_eq!(twilio.heard_by(CAT)?, in_english);
        assert_eq!(twilio.heard_by(DAN)?, in_english);
        let in_german = a_call(
            Some(VICKI),
            "Dies ist ein Anruf von Acme.",
            &[created, record],
            "Drücken Sie 1, um zu bestätigen, oder 2, um zu eskalieren.",
            &format!("Sie haben keine Taste gedrückt, daher ist {this} nicht bestätigt. Auf Wiederhören."),
        );
        assert_eq!(twilio.heard_by(BOB)?, in_german);

        // Voicemail that answers hears the same but for the question, by the same voice.
        let kept: (String, String) = sqlx::query_as(
            r#"SELECT "callData"->>'voicemailMessage', "callData"->>'voicemailVoice'
               FROM "CallLog" WHERE "toNumber" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .bind(PHONES[0].1)
        .fetch_one(&world.pool)
        .await?;
        let for_voicemail = format!(
            "Dies ist ein Anruf von Acme. {created} {record} Checkout down. Öffnen Sie OneUptime, um zu reagieren. Auf Wiederhören."
        );
        assert_eq!(kept, (for_voicemail, VICKI.to_string()));
    }
    Ok(())
}

/// Twilio may not have the voice that speaks a person's language, and an account may have no
/// voice chosen: then the call is in English, and so is what the log says of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_is_in_english_where_no_voice_speaks_the_language_of_the_person() -> TestResult {
    let mut world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let twilio = Twilio::calling(&mut world, Some(JOANNA)).await?;
    let german = format!(r#"UPDATE "User" SET "language" = 'de' WHERE "_id" = '{BOB}'"#);
    run_sql(&world.pool, german).await?;
    let policy = world.policy("Primary", &[(&[BOB], 30)]).await?;
    // The voice that is chosen, the one Twilio lacks, and the one of each call it is asked for.
    for (chosen, lacks, asked_for) in [
        (
            Some(JOANNA),
            Some(VICKI),
            // With marks for what is spelled first, then without.
            vec![Some(VICKI), Some(VICKI), Some(JOANNA)],
        ),
        (
            Some(JOANNA),
            Some("voice="),
            vec![Some(VICKI), Some(VICKI), Some(JOANNA), Some(JOANNA), None],
        ),
        (None, None, vec![None]),
    ] {
        speak_with(&world, chosen).await?;
        *twilio.lacks.lock() = lacks;
        let incident = world
            .open(Kind::Incident, Severity::Critical, &[policy])
            .await?;
        world.wait_for_people(Kind::Incident, incident, 1).await?;
        world.person_page_job(5).await?;

        let mut heard = Vec::new();
        for call in twilio.asked_to_call(BOB) {
            heard.push(Heard::from_script(&call.script)?);
        }
        let voices: Vec<Option<&str>> = heard.iter().map(|heard| heard.voice.as_deref()).collect();
        assert_eq!(voices, asked_for);
        for heard in heard {
            let who = if heard.voice.as_deref() == Some(VICKI) {
                "Dies ist ein Anruf von Acme."
            } else {
                "This is a call from Acme."
            };
            assert_eq!(heard.sentences[0], who, "{heard:?}");
        }
        let logged: [Option<String>; 4] = sqlx::query_scalar(
            r#"SELECT ARRAY["callData"->>'message', "callData"->>'language',
                            "callData"->>'voicemailMessage', "callData"->>'voicemailVoice']
               FROM "CallLog" ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .fetch_one(&world.pool)
        .await?;
        let number: String = sqlx::query_scalar(
            r#"SELECT '#' || "incidentNumber"::text FROM "Incident" WHERE "_id" = $1"#,
        )
        .bind(incident)
        .fetch_one(&world.pool)
        .await?;
        let said = format!("This is a call from Acme. A new Critical incident has been created: {number}. Checkout down.");
        // The same is kept for voicemail, by the voice that Twilio took in the end.
        let for_voicemail = format!(
            "{} Open OneUptime to respond. Good bye.",
            said.replace('#', "number ")
        );
        let voice = asked_for.last().copied().flatten();
        let expected = [
            Some(said.as_str()),
            Some("en"),
            Some(for_voicemail.as_str()),
            voice,
        ];
        assert_eq!(logged.each_ref().map(Option::as_deref), expected);
    }
    Ok(())
}

/// A project may have something else said than a record's title. A sentence that names what the
/// record does not have is left out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_says_what_the_project_wants_said_of_a_record() -> TestResult {
    let mut world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let twilio = Twilio::calling(&mut world, Some(JOANNA)).await?;
    let settings = r#"
        UPDATE "Project" SET "incidentNumberPrefix" = 'INC-', "callMessageTemplate" =
            '{{severity}} on {{resourcesAffected}}. {{ number }} is {{state}}: {{title}}. {{description}}';"#;
    run_sql(&world.pool, settings.to_string()).await?;
    let host = json!({
        "projectId": PROJECT, "name": "web-1", "slug": "web-1", "hostIdentifier": "web-1",
    });
    let host = written(&world.pool, "Host", host).await?;
    let status = json!({
        "projectId": PROJECT, "name": "Operational", "slug": "operational", "color": "#16a34a",
        "priority": 1, "isOperationalState": true,
    });
    let status = written(&world.pool, "MonitorStatus", status).await?;
    let monitor = json!({
        "projectId": PROJECT, "name": "Checkout API", "slug": "checkout-api",
        "monitorType": "Manual", "currentMonitorStatusId": status,
    });
    let monitor = written(&world.pool, "Monitor", monitor).await?;
    let policy = world.policy("Primary", &[(&[CAT], 30)]).await?;
    let incident = json!({
        "projectId": PROJECT,
        "title": "Checkout down",
        "description": "**Card payments** fail, see https://runbooks.example.com/checkout",
        "incidentSeverityId": Kind::Incident.severity(Severity::Critical),
        "monitors": [{ "_id": monitor }],
        "hosts": [{ "_id": host }],
        "onCallDutyPolicies": policies_json(&[policy]),
    });
    let incident = world.create_row("Incident", incident).await?;
    world.wait_for_people(Kind::Incident, incident, 1).await?;
    world.person_page_job(5).await?;
    let spelled = r#"<say-as interpret-as="characters">INC</say-as> 1"#;
    let message = format!(
        "Critical on Checkout API, web-1. {spelled} is Created: Checkout down. Card payments fail, see."
    );
    let heard = twilio.heard_by(CAT)?;
    let created = format!("A new Critical incident has been created: {spelled}.");
    assert_eq!(
        heard.sentences[1..4],
        [created.as_str(), QUESTION, &message]
    );
    assert_eq!(
        heard.sentences[5..8],
        [created.as_str(), &message, QUESTION]
    );

    let alert = world
        .open(Kind::Alert, Severity::Critical, &[policy])
        .await?;
    world.wait_for_people(Kind::Alert, alert, 1).await?;
    world.person_page_job(5).await?;
    let heard = twilio.heard_by(CAT)?;
    assert_eq!(heard.sentences[3], "number 1 is Created: Checkout down.");
    Ok(())
}

/// Cat acknowledged an incident that is not resolved, and a rule of the project keeps Bob
/// informed of others.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_says_why_it_comes_and_what_its_key_does() -> TestResult {
    let mut world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let twilio = Twilio::calling(&mut world, Some(JOANNA)).await?;
    let who = "This is a call from Acme.";
    let again = world
        .policy("Until it is resolved", &[(&[DAN], 30)])
        .await?;
    world.page_again_after(again, 5).await?;
    let incident = world
        .open(Kind::Incident, Severity::Critical, &[again])
        .await?;
    world.wait_for_people(Kind::Incident, incident, 1).await?;
    world.settle().await;
    world
        .move_to(
            Kind::Incident,
            incident,
            State::Acknowledged,
            &signed_in(CAT),
        )
        .await?;
    world.page_again_job(6).await?;
    world.settle().await;
    // She is called five minutes after the page again.
    world.person_page_job(11).await?;
    let still_open = a_call(
        Some(JOANNA),
        who,
        &["An incident is still not resolved 5 minutes after it was acknowledged: Critical incident number 1."],
        QUESTION,
        "You did not press a key, so this incident is not acknowledged. Good bye.",
    );
    assert_eq!(twilio.heard_by(CAT)?, still_open);

    let informed = world.policy("Keep informed", &[(&[BOB], 30)]).await?;
    let rule = world
        .on_call_rule(
            Kind::Alert,
            "Keep informed",
            "Right Away",
            Severity::Critical,
            &[informed],
        )
        .await?;
    let as_observers =
        format!(r#"UPDATE "AlertOnCallRule" SET "pageAs" = 'Observers' WHERE "_id" = '{rule}'"#);
    run_sql(&world.pool, as_observers).await?;
    let alert = world.open(Kind::Alert, Severity::Critical, &[]).await?;
    world.wait_for_people(Kind::Alert, alert, 1).await?;
    world.person_page_job(5).await?;
    let paged = "You are paged as an observer about an alert: Critical alert number 1.";
    let question = "To say you have heard this, press 1. This does not acknowledge the alert.";
    let to_an_observer = Heard::by(
        Some(JOANNA),
        &[
            who,
            paged,
            "You are kept informed: the people responding stay on this alert.",
            question,
            "Checkout down.",
            PAUSE,
            paged,
            "Checkout down.",
            question,
            "You did not press a key, so this page is not marked as heard. Good bye.",
        ],
    );
    assert_eq!(twilio.heard_by(BOB)?, to_an_observer);
    Ok(())
}
