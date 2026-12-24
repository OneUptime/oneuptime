//! Who else hears of the accounts that people make: the operator's Slack channel of every one
//! (`NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER`, #14691), and oneuptime.com of whoever asked for
//! news of security patches and new releases (#20676).

use async_trait::async_trait;
use ou_auth::router::{CreatedUserEvent, ReleaseNewsSubscriber, UserCreatedObserver};
use ou_config::EnvSource;
use ou_notifications::operator_slack::{OperatorSlackWebhooks, UserCreatedNotice};
use ou_workers::instance_check_in::InstanceCheckIn;

/// What the identity routes tell of new accounts.
#[derive(Debug)]
pub(crate) struct NewAccounts {
    slack: OperatorSlackWebhooks,
    /// None where the server tells oneuptime.com nothing.
    check_in: Option<InstanceCheckIn>,
}

impl NewAccounts {
    /// Those that `env` names.
    pub(crate) fn of(env: &EnvSource) -> Self {
        Self {
            slack: OperatorSlackWebhooks::from_lookup(|name| env.get_non_empty(name)),
            check_in: InstanceCheckIn::of(env),
        }
    }
}

#[async_trait]
impl UserCreatedObserver for NewAccounts {
    async fn on_user_created(&self, event: CreatedUserEvent) {
        let attribution = event.attribution.unwrap_or_default();
        let notice = UserCreatedNotice {
            email: Some(event.email),
            name: Some(event.name),
            company_phone_number: event.company_phone_number,
            company_name: event.company_name,
            utm_source: attribution.utm.utm_source,
            utm_medium: attribution.utm.utm_medium,
            utm_campaign: attribution.utm.utm_campaign,
            gad_source: attribution.utm.gad_source,
            gad_campaign_id: attribution.utm.gad_campaign_id,
            click_ids: attribution.click_ids,
        };
        self.slack
            .notify_user_created(&notice, Some(&event.user_id));
    }

    async fn on_release_news_asked(&self, person: ReleaseNewsSubscriber) {
        if let Some(check_in) = &self.check_in {
            check_in.register(&person).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use axum::body::Body;
    use axum::http::{header, Request, StatusCode, Uri};
    use axum::{Json, Router};
    use http_body_util::BodyExt as _;
    use ou_auth::crypto_tokens::TokenSigningKey;
    use ou_auth::oidc::SsrfGuardedOidcHttpFetcher;
    use ou_auth::passkeys::InMemoryChallengeStore;
    use ou_auth::router::{build_identity_router, IdentityAppState};
    use ou_auth::store::{GlobalAuthSettings, IdentityStore as _, InMemoryIdentityStore};
    use ou_config::AppConfig;
    use ou_notifications::slack::SlackClient;
    use ou_testkit::LateServer;
    use serde_json::{json, Value};
    use tokio::net::TcpListener;
    use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};
    use tower::ServiceExt as _;

    use super::*;
    use crate::identity::auth_config;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

    /// A server that people sign up on.
    struct Server {
        identity: Arc<IdentityAppState>,
        accounts: Arc<InMemoryIdentityStore>,
    }

    impl Server {
        /// One with `settings`, which finds Slack and oneuptime.com at `address`.
        fn new(settings: &[(&str, &str)], address: &str) -> TestResult<Self> {
            let own = [
                ("HOST", "oneuptime.example.com"),
                ("HTTP_PROTOCOL", "https"),
                ("APP_VERSION", "19.0.0"),
            ];
            let env = EnvSource::from_pairs(own.iter().chain(settings).copied());
            let mut told = NewAccounts::of(&env);
            told.slack.slack_client = Some(SlackClient::new(address, false));
            told.check_in = told.check_in.map(|check_in| check_in.telling(address));
            let accounts = Arc::new(InMemoryIdentityStore::new());
            accounts.set_environment(env.clone());
            let key = TokenSigningKey::from_encryption_secret(Some(concat!("an-app-", "test-key")));
            let identity = IdentityAppState::new(
                auth_config(&AppConfig::from_env(&env, None, None)?, &env, &key),
                accounts.clone(),
                Arc::new(InMemoryChallengeStore::new()),
                Arc::new(SsrfGuardedOidcHttpFetcher::default()),
            )?
            .with_user_created_observer(Arc::new(told));
            Ok(Self {
                identity: Arc::new(identity),
                accounts,
            })
        }

        /// Signs somebody up with `form`: what they are answered.
        async fn sign_up(&self, form: Value) -> TestResult<(StatusCode, Value)> {
            let request = Request::post("/api/identity/signup")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(form.to_string()))?;
            let routes = build_identity_router(Arc::clone(&self.identity));
            let answer = routes.oneshot(request).await?;
            let status = answer.status();
            let body = answer.into_body().collect().await?.to_bytes();
            Ok((status, serde_json::from_slice(&body)?))
        }

        /// Waits until what the sign-ups so far had to do is done.
        async fn is_done(&self) {
            self.identity.after_answer.wait().await;
        }
    }

    /// The place of a server that stands in for Slack and oneuptime.com, and its address. Whoever
    /// calls it waits until it listens.
    async fn stand_in() -> TestResult<(TcpListener, String)> {
        let place = TcpListener::bind("127.0.0.1:0").await?;
        let address = format!("http://{}", place.local_addr()?);
        Ok((place, address))
    }

    /// What the stand-in is told: where, and what.
    type Told = UnboundedReceiver<(String, Value)>;

    /// Has it listen at `place` until the test ends.
    fn listen(place: TcpListener) -> Told {
        let (tell, told) = unbounded_channel();
        let app = Router::new().fallback(move |uri: Uri, Json(what): Json<Value>| {
            let _ = tell.send((uri.path().to_string(), what));
            async { "ok" }
        });
        tokio::spawn(async move { axum::serve(place, app).await });
        told
    }

    /// What it is told next.
    async fn next(told: &mut Told) -> TestResult<(String, Value)> {
        let next = tokio::time::timeout(Duration::from_secs(10), told.recv()).await?;
        Ok(next.ok_or("it does not listen any more")?)
    }

    /// What the sign-up form sends for `name`, with the box of the release news ticked or not.
    fn form(name: &str, is_ticked: bool) -> Value {
        let password = ["Sign", "Up", "Password", "7"].join("-");
        json!({
            "data": {
                "email": { "_type": "Email", "value": format!("{name}@example.com") },
                "name": { "_type": "Name", "value": name },
                "password": { "_type": "HashedString", "value": password },
            },
            "miscDataProps": { "notifySelfHosted": is_ticked },
        })
    }

    /// The call that has oneuptime.com write to `name`.
    fn registration(name: &str) -> (String, Value) {
        let what = json!({
            "email": format!("{name}@example.com"),
            "name": name,
            "companyName": null,
            "companyPhoneNumber": null,
            "instanceUrl": "https://oneuptime.example.com",
            "oneuptimeVersion": "19.0.0",
        });
        let path = "/api/open-source-deployment/register";
        (path.to_string(), what)
    }

    const NO_SETTINGS: &[(&str, &str)] = &[];
    /// The server can send email: whoever signs up after its first account confirms their address
    /// before they sign in.
    const SENDS_EMAIL: &[(&str, &str)] = &[
        ("GLOBAL_EMAIL_SERVER_TYPE", "smtp"),
        ("GLOBAL_EMAIL_SMTP_HOST", "smtp.example.com"),
        ("GLOBAL_EMAIL_SMTP_PORT", "587"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "noreply@example.com"),
        ("GLOBAL_EMAIL_FROM_NAME", "OneUptime"),
    ];

    #[tokio::test]
    async fn whoever_ticks_the_box_is_registered_once_however_their_sign_up_ends() -> TestResult {
        const TWO_FACTOR: &str = "twoFactorAuthRequired";
        const CONFIRM_ADDRESS: &str = "emailVerificationRequired";
        for (settings, ending) in [
            (NO_SETTINGS, None),
            (NO_SETTINGS, Some(TWO_FACTOR)),
            (SENDS_EMAIL, Some(CONFIRM_ADDRESS)),
        ] {
            let (place, address) = stand_in().await?;
            let server = Server::new(settings, &address)?;
            let mut told = listen(place);
            server.accounts.set_global_settings(GlobalAuthSettings {
                require_two_factor_for_master_admins: ending == Some(TWO_FACTOR),
                ..GlobalAuthSettings::default()
            });
            if ending == Some(CONFIRM_ADDRESS) {
                server.sign_up(form("admin", false)).await?;
            }
            let (status, answer) = server.sign_up(form("ada", true)).await?;
            assert_eq!(status, StatusCode::OK, "{answer}");
            for possible in [TWO_FACTOR, CONFIRM_ADDRESS] {
                let is_so = answer["_miscData"][possible] == true;
                assert_eq!(is_so, ending == Some(possible), "{answer}");
            }
            server.is_done().await;
            assert_eq!(told.try_recv()?, registration("ada"));
            assert!(told.try_recv().is_err(), "{answer}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn nobody_else_is_registered() -> TestResult {
        const TURNED_OFF: &[(&str, &str)] = &[("DISABLE_INSTANCE_CHECK_IN", "true")];
        const CLOUD: &[(&str, &str)] = &[("BILLING_ENABLED", "true")];
        for (settings, is_ticked) in [
            (NO_SETTINGS, false),
            (SENDS_EMAIL, false),
            (TURNED_OFF, true),
            (CLOUD, true),
        ] {
            let (place, address) = stand_in().await?;
            let server = Server::new(settings, &address)?;
            let mut told = listen(place);
            server.sign_up(form("ada", is_ticked)).await?;
            server.is_done().await;
            let account = server.accounts.find_user_by_email("ada@example.com");
            assert!(account.await?.is_some(), "{settings:?}");
            // There is an account at this address by now.
            server.sign_up(form("ada", true)).await?;
            server.is_done().await;
            assert!(told.try_recv().is_err(), "{settings:?}");
        }
        Ok(())
    }

    /// oneuptime.com is not even listening until she has her answer.
    #[tokio::test]
    async fn a_sign_up_does_not_wait_for_oneuptime_com() -> TestResult {
        let (place, address) = stand_in().await?;
        let server = Server::new(NO_SETTINGS, &address)?;
        let sign_up = server.sign_up(form("ada", true));
        let (status, answer) = tokio::time::timeout(Duration::from_secs(10), sign_up).await??;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(next(&mut listen(place)).await?, registration("ada"));
        Ok(())
    }

    #[tokio::test]
    async fn a_sign_up_is_answered_alike_where_oneuptime_com_is_out_of_reach() -> TestResult {
        let away = LateServer::new()?;
        let address = format!("http://127.0.0.1:{}", away.port());
        let mut answers = Vec::new();
        for is_ticked in [false, true] {
            let server = Server::new(NO_SETTINGS, &address)?;
            let (status, mut answer) = server.sign_up(form("ada", is_ticked)).await?;
            server.is_done().await;
            // Each account has an id of its own.
            answer["_id"].take();
            answers.push((status, answer));
        }
        assert_eq!(answers[0].0, StatusCode::OK);
        assert_eq!(answers[0], answers[1]);
        Ok(())
    }

    #[tokio::test]
    async fn the_operators_slack_channel_hears_of_a_sign_up() -> TestResult {
        let (place, address) = stand_in().await?;
        let webhook = format!("{address}/services/created-user");
        let setting = (
            "NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER",
            webhook.as_str(),
        );
        let server = Server::new(&[setting], &address)?;
        let mut told = listen(place);
        let mut form = form("grace", false);
        form["data"]["name"]["value"] = json!("Grace Hopper");
        form["data"]["companyName"] = json!("Navy Lab");
        form["data"]["companyPhoneNumber"] = json!({ "_type": "Phone", "value": "+12025550101" });
        form["data"]["utmSource"] = json!("newsletter");
        let (status, answer) = server.sign_up(form).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let (path, message) = next(&mut told).await?;
        assert_eq!(path, "/services/created-user");
        let message = message.to_string();
        for part in [
            "New OneUptime User:",
            "grace@example.com",
            "Grace Hopper",
            "Navy Lab",
            "+12025550101",
            "newsletter",
        ] {
            assert!(message.contains(part), "{part} is not in {message}");
        }
        Ok(())
    }
}
