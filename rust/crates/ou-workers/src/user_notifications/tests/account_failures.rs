//! Pages through a project's own Twilio account (#18118): a number that Twilio refuses says nothing
//! of the account, credentials that it refuses stop its SMS and calls until one of them goes out,
//! and the project's owners are told once each time.

use crate::catalog::DomainExecutorRegistry;
use crate::executors::project_notices;
use crate::test_helpers::{seed_person, CapturedEmails};
use crate::testing::run_owed_notices;

use super::secret_messages::{project, serve};
use super::*;

/// Twilio's answer to the next message: its code and its words, or that it takes it.
type Answer = Arc<Mutex<Option<(u16, u32, &'static str)>>>;

/// Twilio, which gives the answer that is set.
async fn twilio(answer: &Answer) -> std::io::Result<String> {
    let answer = Arc::clone(answer);
    let app = Router::new().fallback(move || {
        let (status, body) = match *answer.lock() {
            Some((status, code, message)) => (status, json!({ "code": code, "message": message })),
            None => (201, json!({ "sid": "message-1", "status": "queued" })),
        };
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::IM_A_TEAPOT);
        async move { (status, Json(body)) }
    });
    Ok(format!("http://{}", serve(app).await?))
}

/// What is kept of the project's account, and whether its owners were told.
async fn kept(pool: &PgPool) -> Result<(Value, bool), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT COALESCE("sendingHealth", '{}'), "failingNoticeSentToOwners"
           FROM "ProjectCallSMSConfig""#,
    )
    .fetch_one(pool)
    .await
}

/// Who was emailed, and about what.
async fn told(emails: &CapturedEmails) -> Vec<(String, String)> {
    let emails = emails.lock().await;
    let told = emails
        .iter()
        .map(|(to, subject, _)| (to.clone(), subject.clone()));
    told.collect()
}

#[tokio::test]
async fn a_projects_account_fails_for_what_stops_its_pages(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = project(&pool, json!({})).await?;
    let id = project.to_string();
    let owns = [(json!({ "permission": "ProjectOwner" }), None)];
    seed_person(&pool, &id, "ada", &owns).await?;
    let account = json!({
        "name": "Pages", "usedFor": "Calls and SMS", "twilioAccountSID": "AC1",
        "twilioAuthToken": "token", "twilioPrimaryPhoneNumber": "+15550007777",
        "failingNoticeSentToOwners": false,
    });
    let account = seed_row(&pool, &id, "ProjectCallSMSConfig", account).await?;
    let about = NotificationAbout {
        project_id: Some(project),
        project_call_sms_config_id: Some(Uuid::parse_str(&account)?),
        ..NotificationAbout::default()
    };
    let answer = Answer::default();
    let (mail, emails) = capture_mail_service(&pool, false);
    let mut registry = DomainExecutorRegistry::ported_only();
    let deps = test_deps(pool.clone()).with_mail_service(Arc::clone(&mail));
    project_notices::register(&mut registry, &deps);
    let url = "https://oneuptime.example.com";
    let dispatcher =
        ChannelDispatcher::new(pool.clone(), Some(mail), &EnvSource::new(), false, url)
            .with_twilio_base_url(twilio(&answer).await?);
    let page = |is_call: bool| {
        let (dispatcher, about) = (&dispatcher, &about);
        async move {
            let (to, text) = ("+15551230001", "Disk full");
            let outcome = if is_call {
                let steps = [TwimlStep::Say {
                    message: text.to_owned(),
                }];
                dispatcher.make_call(to, text, &steps, about).await
            } else {
                dispatcher.send_sms(to, text, about).await
            };
            outcome.sent
        }
    };

    for is_call in [false, true] {
        *answer.lock() = Some((400, 21211, "The 'To' number is not a valid phone number."));
        assert!(!page(is_call).await);
        assert_eq!(kept(&pool).await?, (json!({}), false), "{is_call}");
    }

    let of_ada = |times| {
        let subject = "Twilio config Pages isn't sending for Acme";
        vec![("ada@example.com".to_owned(), subject.to_owned()); times]
    };
    for (times, is_call) in [(1, false), (2, true)] {
        *answer.lock() = Some((401, 20003, "Authenticate"));
        for is_call in [is_call, !is_call] {
            assert!(!page(is_call).await);
        }
        let (health, _) = kept(&pool).await?;
        let account = &health["account"];
        assert!(account["failingSince"].is_string(), "{health}");
        assert_eq!(account["lastFailure"], "Authenticate", "{health}");
        assert_eq!(account["errorCode"], "20003", "{health}");
        assert!(run_owed_notices(&registry, &pool).await?.is_empty());
        assert_eq!(told(&emails).await, of_ada(times));
        assert!(kept(&pool).await?.1, "her owner has it");

        // The next one that goes out ends it, for the other kind too.
        *answer.lock() = None;
        assert!(page(is_call).await);
        let (health, is_told) = kept(&pool).await?;
        assert_eq!(health["account"]["failingSince"], Value::Null, "{health}");
        assert!(!is_told, "{health}");
    }
    assert!(run_owed_notices(&registry, &pool).await?.is_empty());
    assert_eq!(told(&emails).await, of_ada(2));
    Ok(())
}
