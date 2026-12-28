//! Whoever ticks "Notify me about security patches and new releases" as they sign up is passed
//! on once the account is theirs, and nobody else is (#20676).

use crate::common::{query_value, user, App, TestResult};
use async_trait::async_trait;
use axum::http::StatusCode;
use ou_auth::router::{
    CreatedUserEvent, IdentityStore, ReleaseNewsSubscriber, UserCreatedObserver,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;

/// Everybody who was passed on.
#[derive(Debug, Default)]
struct PassedOn(Mutex<Vec<ReleaseNewsSubscriber>>);

#[async_trait]
impl UserCreatedObserver for PassedOn {
    async fn on_user_created(&self, _: CreatedUserEvent) {}

    async fn on_release_news_asked(&self, person: ReleaseNewsSubscriber) {
        self.0.lock().push(person);
    }
}

/// `app`, and whom it passes on.
fn passing_on(app: App) -> Result<(App, Arc<PassedOn>), Box<dyn std::error::Error>> {
    let passed_on = Arc::new(PassedOn::default());
    let observer = Arc::clone(&passed_on);
    let app = app.changed(|state| state.with_user_created_observer(observer))?;
    Ok((app, passed_on))
}

/// Signs somebody up at `email`, with `misc` beside what their account is made of, and waits for
/// what the answer did not wait for.
async fn sign_up(
    app: &App,
    email: &str,
    misc: Value,
) -> Result<StatusCode, Box<dyn std::error::Error>> {
    let form = json!({
        "data": {
            "email": email,
            "name": "Ada Lovelace",
            "password": (["Sign", "Up", "Password", "7"].join("-")),
            "companyName": "Acme",
            "companyPhoneNumber": "+15555550100",
        },
        "miscDataProps": misc,
    });
    let (status, _, _) = app.post("/api/identity/signup", form).await?;
    app.outbox().await?;
    Ok(status)
}

async fn an_invited_person_is_passed_on_once_the_account_is_theirs() -> TestResult {
    let (app, passed_on) = passing_on(App::cloud()?)?;
    let mut invited = user("ada@example.com", "unused")?;
    invited.password_hash = String::new();
    invited.password_salt = None;
    app.store.upsert_user(invited).await?;

    // She is sent a link to set her account up with: it is not hers before.
    let ticked = json!({ "notifySelfHosted": true });
    let status = sign_up(&app, "ada@example.com", ticked).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(passed_on.0.lock().is_empty());

    let sent = app.outbox().await?;
    let link = sent[0].link.as_deref().ok_or("no link")?;
    let token = query_value(link, "token")?;
    let with_link = json!({ "notifySelfHosted": true, "registrationToken": token });
    let status = sign_up(&app, "ada@example.com", with_link).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        *passed_on.0.lock(),
        [ReleaseNewsSubscriber {
            email: "ada@example.com".to_string(),
            name: "Ada Lovelace".to_string(),
            company_name: Some("Acme".to_string()),
            company_phone_number: Some("+15555550100".to_string()),
        }]
    );
    Ok(())
}

async fn nobody_is_passed_on_who_did_not_ask_or_had_an_account() -> TestResult {
    // Both servers of a run over PostgreSQL share its one database: each signs up its own people.
    for (server, app) in [App::new()?, App::cloud()?].into_iter().enumerate() {
        let (app, passed_on) = passing_on(app)?;
        let taken = format!("taken{server}@example.com");
        for (email, misc) in [
            (taken.clone(), json!({ "notifySelfHosted": false })),
            (format!("ada{server}@example.com"), json!({})),
            (
                format!("grace{server}@example.com"),
                json!({ "notifySelfHosted": "true" }),
            ),
        ] {
            assert_eq!(sign_up(&app, &email, misc).await?, StatusCode::OK);
        }
        sign_up(&app, &taken, json!({ "notifySelfHosted": true })).await?;
        assert!(passed_on.0.lock().is_empty(), "{passed_on:?}");
    }
    Ok(())
}

ou_auth::twin_tests!(
    an_invited_person_is_passed_on_once_the_account_is_theirs,
    nobody_is_passed_on_who_did_not_ask_or_had_an_account,
);
