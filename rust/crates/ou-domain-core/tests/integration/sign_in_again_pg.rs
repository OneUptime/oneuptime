//! What the prompt that asks a person to confirm it's them is told of their last Sign In Again
//! (Node's `Reauthentication.getStatus`), as the sign-in kept it with its session on PostgreSQL.

use super::leaving_a_project_pg::{Scene, Server, TestResult};
use axum::http::{Method, StatusCode};
use ou_auth::request_origin::{
    build_session_additional_info, SessionSignIn, SessionSignInAgain, SignInAgainRefusal,
    SignInMethod,
};
use ou_db_pg::testing::fresh_pool;
use ou_testkit::or_skip;
use serde_json::{json, Value};

/// The prompt says why a Sign In Again confirmed nothing, by the words the page knows a reason
/// for, and whose sign-in it was.
#[tokio::test]
async fn the_prompt_is_told_why_a_sign_in_again_confirmed_nothing() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let scene = Scene::start_on(pool, Server::default()).await?;
    let team = scene.team("ProjectMember").await?;
    let (person, _) = scene.person(false, &[team]).await?;
    let provider = "0f000000-0000-4000-8000-0000000000c1";
    let refused = |refusal| Some(SessionSignInAgain::Refused { refusal });
    let confirmed = Some(SessionSignInAgain::Confirmed {
        reauthenticated_at: chrono::Utc::now(),
    });
    for (sign_in_again, refusal, is_confirmed) in [
        (None, Value::Null, false),
        (
            refused(SignInAgainRefusal::ReusedSession),
            json!("ReusedSession"),
            false,
        ),
        (
            refused(SignInAgainRefusal::NoSignInTime),
            json!("NoSignInTime"),
            false,
        ),
        (confirmed, Value::Null, true),
    ] {
        let sign_in = SessionSignIn {
            method: SignInMethod::OpenIdConnect,
            second_factor: None,
            sso_provider_name: Some("Okta".to_string()),
            sso_provider_id: Some(provider.to_string()),
            sso_project_id: None,
            sign_in_again,
        };
        sqlx::query(r#"UPDATE "UserSession" SET "additionalInfo" = $2 WHERE "userId" = $1"#)
            .bind(person.id)
            .bind(build_session_additional_info(false, Some(&sign_in), None))
            .execute(&scene.pool)
            .await?;
        let (status, answer) = scene
            .ask(&person, Method::GET, "/api/user/reauthentication", None)
            .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["isConfirmed"], json!(is_confirmed), "{answer}");
        assert_eq!(
            answer["signInAgain"],
            json!({
                "route": format!("/global-oidc/{provider}"),
                "provider": "SingleSignOn",
                "providerName": "Okta",
                "refusal": refusal,
                "canUseSignInLink": true,
            })
        );
    }
    Ok(())
}
