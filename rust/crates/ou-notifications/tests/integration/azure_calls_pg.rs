//! A call through Azure Communication Services, over PostgreSQL and with a stand-in for Azure
//! (#17194). Azure only makes the phone ring. When it is answered Azure says so, and is asked to
//! read the page out, to listen for a key and to hang up at the end, by whichever server of the
//! installation it told.

use std::sync::Arc;

use axum::http::StatusCode;
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::voice_sms::OutgoingMessage;
use ou_notifications::{
    project_call_sms_config_to_alternative_config, AlternativeTelephonyDispatcher, TwimlStep,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::router_support::{post_json, router, BoxError};
use crate::support::{Answer, FakeServer};
use crate::telephony_support::{
    call_status, dispatcher_asking, page_status, project_config, save_account, seed_page,
    PUBLIC_URL,
};

type TestResult = Result<(), BoxError>;

const AZURE: &str = "Azure Communication Services";
const TO: &str = "+15551112222";
const TOKEN: &str = "token-of-the-call";
const CALLS: &str = "/calling/callConnections";

/// A call that pages somebody, through the resource of Azure the project has.
struct PagedCall {
    _database: ou_testkit::TestPgDatabase,
    pool: PgPool,
    app: Router,
    dispatcher: Arc<AlternativeTelephonyDispatcher>,
    /// What the servers of the installation share.
    shared: Arc<dyn CacheBackend>,
    azure: FakeServer,
    log: Uuid,
    page: Uuid,
}

fn placed() -> Answer {
    Answer::json(201, &json!({ "callConnectionId": "connection-1" }))
}

fn done() -> Answer {
    Answer::new(202, "")
}

impl PagedCall {
    /// The call, of a project whose Azure answers `answers`.
    async fn with(answers: Vec<Answer>) -> Result<Option<Self>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let (project, user, page, log) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        seed_page(&pool, project, user, page).await?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let (settings, secrets) = account();
        save_account(&service, &project.to_string(), AZURE, settings, &secrets).await?;
        sqlx::query(
            r#"INSERT INTO "CallLog" (
                   "_id", "projectId", "toNumber", "callData", "status", "statusCallbackToken",
                   "userOnCallLogTimelineId", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, '{}', 'Calling', $4, $5, NOW(), NOW(), 1)"#,
        )
        .bind(log)
        .bind(project)
        .bind(TO)
        .bind(TOKEN)
        .bind(page)
        .execute(&pool)
        .await?;

        let azure = FakeServer::start(answers).await?;
        let shared: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(16));
        let state = NotificationRouterState {
            alternative_dispatcher: Arc::new(dispatcher_asking(&azure.base)?),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), service, Some(Arc::clone(&shared)));
        Ok(Some(Self {
            _database: database,
            pool,
            dispatcher: Arc::clone(&state.alternative_dispatcher),
            app: router(state),
            shared,
            azure,
            log,
            page,
        }))
    }

    /// Has Azure call the person on call, for a page of these `steps`.
    async fn place(&self, steps: &[TwimlStep], language: &str) -> TestResult {
        let (settings, secrets) = account();
        let saved = project_config(AZURE, settings, &secrets);
        let config = project_call_sms_config_to_alternative_config(&saved)
            .ok_or("no provider")?
            .for_message(OutgoingMessage {
                is_call: true,
                public_url: PUBLIC_URL,
                log: Some((self.log.to_string(), TOKEN)),
                steps,
                language,
                ..OutgoingMessage::default()
            });
        self.dispatcher
            .dispatch(&config, TO, "Disk full on db-1.", true)
            .await?;
        Ok(())
    }

    /// Azure's event about the call, at the address it was given.
    async fn hears(&self, event: &str, mut data: Value) -> TestResult {
        data["callConnectionId"] = json!("connection-1");
        let path = format!(
            "/call/azure-acs-events/{}/{TOKEN}?providerConfig=project",
            self.log
        );
        let events = json!([{ "type": format!("Microsoft.Communication.{event}"), "data": data }]);
        let reply = post_json(&self.app, &path, &events).await?;
        assert_eq!(reply.status, StatusCode::OK, "{event}: {}", reply.text());
        Ok(())
    }

    /// What Azure was asked for, in turn.
    fn asked(&self) -> Vec<String> {
        let requests = self.azure.requests();
        requests.into_iter().map(|request| request.path).collect()
    }

    async fn log_says(&self) -> Result<(Option<String>, Option<String>), sqlx::Error> {
        call_status(&self.pool, self.log).await
    }

    async fn page_says(&self) -> Result<Option<String>, sqlx::Error> {
        page_status(&self.pool, self.page).await
    }
}

/// The project's settings of its resource, and their secrets.
fn account() -> (Value, Value) {
    (
        json!({
            "endpoint": "https://acme.communication.azure.com/",
            "cognitiveServicesEndpoint": "https://acme-speech.cognitiveservices.azure.com/",
            "fromNumber": "+15550001111",
        }),
        json!({ "accessKey": STANDARD.encode("an access key of Azure") }),
    )
}

/// A page that asks for a key.
fn with_a_question() -> [TwimlStep; 2] {
    [
        TwimlStep::Say {
            message: "Disk full on db-1.".to_owned(),
        },
        TwimlStep::Gather {
            action_url: format!("{PUBLIC_URL}/notification/call/gather"),
            num_digits: 1,
            timeout_seconds: 7,
            intro_message: "Press 1 to acknowledge.".to_owned(),
            no_input_message: None,
        },
    ]
}

fn action(name: &str) -> String {
    format!("{CALLS}/connection-1:{name}")
}

#[tokio::test]
async fn a_page_is_read_out_and_a_key_acknowledges_it() -> TestResult {
    let Some(call) = PagedCall::with(vec![placed(), done()]).await? else {
        return Ok(());
    };
    call.place(&with_a_question(), "de").await?;
    let request = call.azure.request(0)?;
    assert_eq!(request.path, CALLS);
    assert_eq!(request.header("host"), "acme.communication.azure.com");
    let body = request.json()?;
    assert_eq!(
        body["callIntelligenceOptions"]["cognitiveServicesEndpoint"],
        "https://acme-speech.cognitiveservices.azure.com"
    );
    assert_eq!(
        body["callbackUri"],
        format!(
            "{PUBLIC_URL}/notification/call/azure-acs-events/{}/{TOKEN}?providerConfig=project",
            call.log
        )
    );

    // Azure says twice that the call was answered: the page is read out once.
    call.hears("CallConnected", json!({})).await?;
    call.hears("CallConnected", json!({})).await?;
    assert_eq!(call.asked(), [CALLS.to_owned(), action("recognize")]);
    let body = call.azure.request(1)?.json()?;
    assert_eq!(
        body["playPrompt"]["text"],
        json!({ "text": "Disk full on db-1. Press 1 to acknowledge.", "voiceName": "de-DE-KatjaNeural" })
    );
    assert_eq!(
        body["recognizeOptions"]["initialSilenceTimeoutInSeconds"],
        7
    );
    assert_eq!(
        body["recognizeOptions"]["dtmfOptions"]["maxTonesToCollect"],
        1
    );
    assert_eq!(call.log_says().await?.0.as_deref(), Some("Success"));
    assert_eq!(call.page_says().await?.as_deref(), Some("Sent"));

    let pressed = json!({ "recognitionType": "dtmf", "dtmfResult": { "tones": ["one"] } });
    call.hears("RecognizeCompleted", pressed).await?;
    assert_eq!(call.page_says().await?.as_deref(), Some("Acknowledged"));
    assert_eq!(call.asked()[2..], [action("terminate")]);
    Ok(())
}

#[tokio::test]
async fn a_call_that_asks_nothing_is_hung_up_once_it_was_read_out() -> TestResult {
    let Some(call) = PagedCall::with(vec![placed(), done()]).await? else {
        return Ok(());
    };
    call.place(&with_a_question()[..1], "en").await?;
    call.hears("CallConnected", json!({})).await?;
    let body = call.azure.request(1)?.json()?;
    assert_eq!(
        body["playSources"],
        json!([{ "kind": "text", "text": { "text": "Disk full on db-1.", "voiceName": "en-US-JennyNeural" } }])
    );
    assert_eq!(body["playTo"][0]["phoneNumber"]["value"], TO);
    call.hears("PlayCompleted", json!({})).await?;
    assert_eq!(
        call.asked(),
        [CALLS.to_owned(), action("play"), action("terminate")]
    );
    assert_eq!(call.log_says().await?.0.as_deref(), Some("Success"));
    Ok(())
}

/// Azure tells whichever server its address leads to, which may be another than the one that
/// placed the call, as a server of the last version did (Node's `azure-acs-call-state`).
#[tokio::test]
async fn any_server_of_the_installation_answers_for_the_call() -> TestResult {
    let Some(call) = PagedCall::with(vec![done()]).await? else {
        return Ok(());
    };
    let kept = json!({
        "callLogId": call.log.to_string(),
        "endpoint": "https://acme.communication.azure.com",
        "targetPhone": TO,
        "spokenText": "Disk full on db-1. Press 1 to acknowledge.",
        "voiceName": "en-US-JennyNeural",
        "gatherNumDigits": 1,
        "gatherTimeoutSeconds": 10,
        "gatherResponseUrl": format!("{PUBLIC_URL}/notification/call/gather"),
    });
    call.shared
        .set(
            &format!("azure-acs-call-state-{}", call.log),
            kept.to_string(),
            std::time::Duration::from_secs(900),
        )
        .await?;
    call.hears("CallConnected", json!({})).await?;
    assert_eq!(call.asked(), [action("recognize")]);
    // Nobody presses a key.
    let silence = json!({ "resultInformation": { "code": 400, "subCode": 8510 } });
    call.hears("RecognizeFailed", silence).await?;
    assert_eq!(call.asked()[1..], [action("terminate")]);
    assert_eq!(call.log_says().await?.0.as_deref(), Some("Success"));
    Ok(())
}

/// The person who answered heard nothing: the call is no page, and the log says why.
#[tokio::test]
async fn a_call_azure_could_not_speak_on_is_a_failed_page() -> TestResult {
    // Azure refuses to speak when it is asked to.
    let why =
        json!({ "error": { "code": "Forbidden", "message": "No access to the speech resource." } });
    let Some(call) = PagedCall::with(vec![placed(), Answer::json(403, &why), done()]).await? else {
        return Ok(());
    };
    call.place(&with_a_question(), "en").await?;
    call.hears("CallConnected", json!({})).await?;
    let (status, message) = call.log_says().await?;
    assert_eq!(status.as_deref(), Some("Error"));
    let message = message.unwrap_or_default();
    assert!(
        message.contains("No access to the speech resource."),
        "{message}"
    );
    assert_eq!(call.page_says().await?.as_deref(), Some("Error"));
    assert_eq!(call.asked()[2..], [action("terminate")]);

    // Azure takes the request and says a moment later that it could not.
    let Some(call) = PagedCall::with(vec![placed(), done()]).await? else {
        return Ok(());
    };
    call.place(&with_a_question(), "en").await?;
    call.hears("CallConnected", json!({})).await?;
    assert_eq!(call.log_says().await?.0.as_deref(), Some("Success"));
    let failed = json!({
        "resultInformation": { "code": 400, "subCode": 8565, "message": "Azure AI services refused." }
    });
    call.hears("RecognizeFailed", failed).await?;
    let (status, message) = call.log_says().await?;
    assert_eq!(status.as_deref(), Some("Error"));
    assert_eq!(
        message.as_deref(),
        Some("The call was answered, but Azure Communication Services could not read the message out (Azure AI services refused.).")
    );
    assert_eq!(call.page_says().await?.as_deref(), Some("Error"));
    assert_eq!(call.asked()[2..], [action("terminate")]);
    Ok(())
}
