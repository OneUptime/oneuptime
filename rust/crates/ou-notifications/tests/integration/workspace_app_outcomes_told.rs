//! What the code that uses the server's own Slack and Microsoft Teams apps
//! tells of how they fare (#14707, Node's `WorkspaceAppOutcomes`): each bot
//! token request the Teams client makes - a token Entra gave, or what it
//! refused it with - and never a token it kept; each Slack request whose
//! signature was checked, a refused one with the workspaces its body names;
//! and why the bot refused a token Teams sent, when the Bot Framework signed
//! it for another app ID or in the other Azure cloud (#13057).
//!
//! The outcomes are told to a recorder registered for the whole process, so
//! the tests that register one take turns.

use std::sync::Arc;
use std::time::Duration;

use crate::router_support::{router, send};
use crate::teams_client::app_of;
use async_trait::async_trait;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{KeyPair as _, RsaKeyPair, RSA_PKCS1_SHA256};
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::Utc;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::teams::{
    BotFrameworkTokenVerifier, MicrosoftTeamsClient, MicrosoftTeamsCloud,
};
use ou_notifications::workspace_app_health::{
    MicrosoftTeamsIncomingOutcome, MicrosoftTeamsSignInOutcome, WorkspaceAppProblem,
};
use ou_notifications::workspace_app_outcomes::{
    register, slack_request_checked, WorkspaceAppOutcome, WorkspaceAppOutcomeRecorder,
};
use ou_notifications::workspace_user_groups::teams::TeamsConnection;
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The tests that register a recorder for the process take turns.
static REGISTRY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A recorder that keeps what it was told.
#[derive(Default)]
struct Collected {
    outcomes: Mutex<Vec<WorkspaceAppOutcome>>,
}

#[async_trait]
impl WorkspaceAppOutcomeRecorder for Collected {
    async fn record(&self, outcome: WorkspaceAppOutcome) {
        self.outcomes.lock().push(outcome);
    }
}

impl Collected {
    /// What it was told, once it was told `count` outcomes or a second passed.
    async fn after(&self, count: usize) -> Vec<WorkspaceAppOutcome> {
        for _ in 0..100 {
            if self.outcomes.lock().len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        self.outcomes.lock().clone()
    }
}

/// What the fake Entra answers: a status and a body; a token when unset.
#[derive(Default)]
struct FakeEntra {
    answer: Mutex<Option<(StatusCode, Value)>>,
}

async fn token(State(fake): State<Arc<FakeEntra>>, _body: Bytes) -> axum::response::Response {
    match fake.answer.lock().clone() {
        Some((status, body)) => (status, Json(body)).into_response(),
        None => {
            Json(json!({ "token_type": "Bearer", "expires_in": 3599, "access_token": "eyJ.fake" }))
                .into_response()
        }
    }
}

async fn serve(app: Router) -> Result<String, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(origin)
}

/// A client that signs in at `fake`, and asks once.
async fn signing_in_at(
    fake: &Arc<FakeEntra>,
) -> Result<MicrosoftTeamsClient, Box<dyn std::error::Error>> {
    let origin = serve(
        Router::new()
            .route("/{tenant}/oauth2/v2.0/token", post(token))
            .with_state(Arc::clone(fake)),
    )
    .await?;
    let mut client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    client.sign_in_origin_override = Some(origin);
    client.retry_max_attempts = 0;
    Ok(client)
}

/// An organization that does not let the app in says nothing of the app: its bot signs in where
/// the app is registered.
#[tokio::test]
async fn what_a_projects_organization_answers_the_app_is_not_told_of_the_bot() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let _turn = REGISTRY.lock().await;
    let collected = Arc::new(Collected::default());
    register(Some(collected.clone()));
    let fake = Arc::new(FakeEntra::default());
    let client = signing_in_at(&fake).await?;
    let executor = Arc::new(SqlxPgExecutor::new(pool, None));
    let service = PgService::new(executor, PgServiceConfig::default());
    let connection = TeamsConnection {
        project_id: Uuid::new_v4().to_string(),
        tenant_id: "the-projects".to_owned(),
        auth_token: String::new(),
        auth_token_expires_at: None,
        misc_data: json!({}),
    };
    let app = app_of("the-apps");
    let not_found = json!({
        "error": "unauthorized_client",
        "error_description": "AADSTS700016: Application 'app-1' was not found in the directory.",
    });
    *fake.answer.lock() = Some((StatusCode::BAD_REQUEST, not_found));
    let refused = client.graph_token(&app, &service, &connection).await;
    assert!(refused.is_err());
    *fake.answer.lock() = None;
    client.graph_token(&app, &service, &connection).await?;

    client.get_bot_access_token(&app).await?;
    assert_eq!(
        collected.after(1).await,
        vec![WorkspaceAppOutcome::MicrosoftTeamsSignIn(
            MicrosoftTeamsSignInOutcome::SignedIn
        )]
    );
    register(None);
    Ok(())
}

#[tokio::test]
async fn the_teams_client_tells_each_bot_token_request_it_makes_and_never_a_kept_token(
) -> TestResult {
    let _turn = REGISTRY.lock().await;
    let collected = Arc::new(Collected::default());
    register(Some(collected.clone()));
    let fake = Arc::new(FakeEntra::default());
    let client = signing_in_at(&fake).await?;

    // A token Entra gave: told. The same token again, kept: not told.
    client.get_bot_access_token(&app_of("tenant")).await?;
    client.get_bot_access_token(&app_of("tenant")).await?;
    assert_eq!(
        collected.after(1).await,
        vec![WorkspaceAppOutcome::MicrosoftTeamsSignIn(
            MicrosoftTeamsSignInOutcome::SignedIn
        )]
    );

    // An expired secret: told with Entra's code.
    *fake.answer.lock() = Some((
        StatusCode::UNAUTHORIZED,
        json!({
            "error": "invalid_client",
            "error_description": "AADSTS7000222: The provided client secret keys for app 'app' are expired. Trace ID: 1",
            "error_codes": [7000222],
        }),
    ));
    let refused = client.get_bot_access_token(&app_of("tenant-2")).await;
    assert!(refused.is_err());
    let told = collected.after(2).await;
    assert_eq!(told.len(), 2);
    let WorkspaceAppOutcome::MicrosoftTeamsSignIn(MicrosoftTeamsSignInOutcome::NotSignedIn(
        reading,
    )) = &told[1]
    else {
        return Err(format!("a refused sign-in is told, not {:?}", told[1]).into());
    };
    assert!(reading.is_refusal);
    assert_eq!(reading.problem, Some(WorkspaceAppProblem::SecretExpired));
    assert_eq!(reading.code.as_deref(), Some("AADSTS7000222"));

    // Entra not answering: told, as no answer, which says nothing of the app.
    *fake.answer.lock() = Some((
        StatusCode::SERVICE_UNAVAILABLE,
        json!({ "error": "temporarily_unavailable" }),
    ));
    let unavailable = client.get_bot_access_token(&app_of("tenant-3")).await;
    assert!(unavailable.is_err());
    let told = collected.after(3).await;
    assert!(matches!(
        &told[2],
        WorkspaceAppOutcome::MicrosoftTeamsSignIn(MicrosoftTeamsSignInOutcome::NotSignedIn(reading))
            if !reading.is_refusal
    ));
    register(None);
    Ok(())
}

#[tokio::test]
async fn a_slack_request_checked_is_told_with_the_workspaces_a_refused_one_names() -> TestResult {
    let _turn = REGISTRY.lock().await;
    // Nothing registered: nothing read, nothing told.
    register(None);
    assert!(slack_request_checked(false, Some("application/json"), b"{}").is_none());

    let collected = Arc::new(Collected::default());
    register(Some(collected.clone()));
    let form = "command=%2Foneuptime&team_id=T0123&enterprise_id=E0456";
    slack_request_checked(
        false,
        Some("application/x-www-form-urlencoded"),
        form.as_bytes(),
    )
    .ok_or("told")?
    .await?;
    slack_request_checked(
        true,
        Some("application/x-www-form-urlencoded"),
        form.as_bytes(),
    )
    .ok_or("told")?
    .await?;
    assert_eq!(
        collected.after(2).await,
        vec![
            WorkspaceAppOutcome::SlackRequest {
                is_accepted: false,
                workspace_ids: vec!["T0123".to_string(), "E0456".to_string()],
            },
            WorkspaceAppOutcome::SlackRequest {
                is_accepted: true,
                workspace_ids: Vec::new(),
            },
        ]
    );
    register(None);
    Ok(())
}

// ---------------------------------------------------------------------------
// The tokens Teams sends the bot (#13057)
// ---------------------------------------------------------------------------

const NOW: i64 = 1_700_000_000;
const APP_ID: &str = "0e5480fd-a9c5-4ad3-9c0b-9f6045318daf";
const OTHER_APP_ID: &str = "9a9a9a9a-0000-1111-2222-333333333333";
const SERVICE_URL: &str = "https://smba.trafficmanager.net/teams/";
const PUBLIC_ISSUER: &str = "https://api.botframework.com";
const GOVERNMENT_ISSUER: &str = "https://api.botframework.us";

/// An RSA-2048 signing key published under `kid`.
struct Signer {
    key: RsaKeyPair,
    kid: String,
}

impl Signer {
    fn new(kid: &str) -> Result<Self, Box<dyn std::error::Error>> {
        Ok(Self {
            key: RsaKeyPair::generate(KeySize::Rsa2048)?,
            kid: kid.to_owned(),
        })
    }

    fn jwk(&self) -> Value {
        let public = self.key.public_key();
        json!({
            "kty": "RSA",
            "kid": self.kid,
            "n": URL_SAFE_NO_PAD.encode(public.modulus().big_endian_without_leading_zero()),
            "e": URL_SAFE_NO_PAD.encode(public.exponent().big_endian_without_leading_zero()),
            "endorsements": ["msteams"],
        })
    }

    fn bearer(&self, claims: &Value) -> Result<String, Box<dyn std::error::Error>> {
        let header = URL_SAFE_NO_PAD
            .encode(json!({ "alg": "RS256", "typ": "JWT", "kid": self.kid }).to_string());
        let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
        let signing_input = format!("{header}.{payload}");
        let mut signature = vec![0u8; self.key.public_modulus_len()];
        self.key.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            signing_input.as_bytes(),
            &mut signature,
        )?;
        Ok(format!(
            "Bearer {signing_input}.{}",
            URL_SAFE_NO_PAD.encode(signature)
        ))
    }
}

/// Two clouds' Bot Framework identities: each publishes its own key.
async fn identities(
    public: &Signer,
    government: &Signer,
) -> Result<String, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let (public_key, government_key) = (public.jwk(), government.jwk());
    let base_c = base.clone();
    let app = Router::new()
        .route(
            "/public/openid",
            get({
                let base = base_c.clone();
                move || async move { Json(json!({ "jwks_uri": format!("{base}/public/jwks") })) }
            }),
        )
        .route(
            "/public/jwks",
            get(move || async move { Json(json!({ "keys": [public_key] })) }),
        )
        .route(
            "/government/openid",
            get({
                let base = base_c;
                move || async move { Json(json!({ "jwks_uri": format!("{base}/government/jwks") })) }
            }),
        )
        .route(
            "/government/jwks",
            get(move || async move { Json(json!({ "keys": [government_key] })) }),
        );
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(base)
}

fn claims(issuer: &str, audience: &str) -> Value {
    json!({
        "iss": issuer,
        "aud": audience,
        "exp": NOW + 3_600,
        "nbf": NOW - 60,
        "serviceurl": SERVICE_URL,
    })
}

#[tokio::test]
async fn the_bot_says_why_it_refused_a_token_the_bot_framework_signed() -> TestResult {
    let public = Signer::new("public-key")?;
    let government = Signer::new("government-key")?;
    let base = identities(&public, &government).await?;
    let mut verifier = BotFrameworkTokenVerifier::new(
        MicrosoftTeamsCloud::Commercial,
        APP_ID,
        Some(format!("{base}/public/openid")),
    );
    verifier.other_cloud_openid_metadata_url = format!("{base}/government/openid");

    // This cloud's Bot Framework, for another app ID: refused, and why.
    let for_another_app = public.bearer(&claims(PUBLIC_ISSUER, OTHER_APP_ID))?;
    assert!(verifier
        .verify_request(&for_another_app, "msteams", NOW)
        .await
        .is_err());
    assert_eq!(
        verifier
            .read_refusal(&for_another_app, "msteams", NOW)
            .await,
        Some(MicrosoftTeamsIncomingOutcome::Refused {
            problem: WorkspaceAppProblem::BotAppIdMismatch,
            refusal: OTHER_APP_ID.to_string(),
        })
    );

    // The other cloud's, for this app ID: MICROSOFT_TEAMS_CLOUD names the wrong cloud.
    let from_the_other_cloud = government.bearer(&claims(GOVERNMENT_ISSUER, APP_ID))?;
    assert!(verifier
        .verify_request(&from_the_other_cloud, "msteams", NOW)
        .await
        .is_err());
    assert_eq!(
        verifier
            .read_refusal(&from_the_other_cloud, "msteams", NOW)
            .await,
        Some(MicrosoftTeamsIncomingOutcome::Refused {
            problem: WorkspaceAppProblem::BotCloudMismatch,
            refusal: GOVERNMENT_ISSUER.to_string(),
        })
    );

    // Anything else says nothing: the other cloud's for another app, a token
    // nobody here signed, an expired one, one for no Teams service URL, a
    // token for this app (accepted), or one not from Teams.
    let mut no_service_url = claims(PUBLIC_ISSUER, OTHER_APP_ID);
    no_service_url["serviceurl"] = json!("https://example.com/");
    let mut expired = claims(PUBLIC_ISSUER, OTHER_APP_ID);
    expired["exp"] = json!(NOW - 600);
    let stranger = Signer::new("public-key")?;
    for (bearer, channel) in [
        (
            government.bearer(&claims(GOVERNMENT_ISSUER, OTHER_APP_ID))?,
            "msteams",
        ),
        (
            stranger.bearer(&claims(PUBLIC_ISSUER, OTHER_APP_ID))?,
            "msteams",
        ),
        (public.bearer(&expired)?, "msteams"),
        (public.bearer(&no_service_url)?, "msteams"),
        (public.bearer(&claims(PUBLIC_ISSUER, APP_ID))?, "msteams"),
        (for_another_app.clone(), "webchat"),
        ("Bearer".to_string(), "msteams"),
        (for_another_app.replacen("Bearer ", "Basic ", 1), "msteams"),
    ] {
        assert_eq!(verifier.read_refusal(&bearer, channel, NOW).await, None);
    }
    Ok(())
}

#[tokio::test]
async fn bot_endpoint_refused_token_tells_outcome_with_activity_tenant_id() -> TestResult {
    let _turn = REGISTRY.lock().await;
    let collected = Arc::new(Collected::default());
    register(Some(collected.clone()));

    let public = Signer::new("public-key")?;
    let government = Signer::new("government-key")?;
    let base = identities(&public, &government).await?;
    let mut verifier = BotFrameworkTokenVerifier::new(
        MicrosoftTeamsCloud::Commercial,
        APP_ID,
        Some(format!("{base}/public/openid")),
    );
    verifier.other_cloud_openid_metadata_url = format!("{base}/government/openid");
    let app = router(NotificationRouterState {
        bot_verifier: Some(Arc::new(verifier)),
        ..NotificationRouterState::default()
    });

    let now = Utc::now().timestamp();
    let live_claims = json!({
        "iss": PUBLIC_ISSUER,
        "aud": OTHER_APP_ID,
        "exp": now + 600,
        "nbf": now - 60,
        "serviceurl": SERVICE_URL,
    });
    let bearer = public.bearer(&live_claims)?;
    let activity = json!({
        "type": "message",
        "channelId": "msteams",
        "conversation": {"id": "19:conv", "tenantId": "tenant-from-conv"},
        "text": "hi"
    });
    let req = Request::builder()
        .method("POST")
        .uri("/api/microsoft-bot/messages")
        .header("content-type", "application/json")
        .header("authorization", bearer)
        .body(Body::from(activity.to_string()))?;
    let reply = send(&app, req).await?;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);

    let told = collected.after(1).await;
    register(None);
    assert_eq!(told.len(), 1);
    assert!(matches!(
        &told[0],
        WorkspaceAppOutcome::MicrosoftTeamsIncoming {
            outcome: MicrosoftTeamsIncomingOutcome::Refused {
                problem: WorkspaceAppProblem::BotAppIdMismatch,
                ..
            },
            tenant_id: Some(t),
        } if t == "tenant-from-conv"
    ));
    Ok(())
}
