//! Which global LLM provider and which global probes the environment sets in part, as the two
//! lists of the Admin Dashboard ask for it (#20673): for a master admin alone.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_base_api::{InMemoryAuthResolver, UserSessionClaims};
use ou_config::setup::GLOBAL_LLM_PROVIDER_ID;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, PgCoreStore};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use std::error::Error;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

async fn asked(app: &Router, path: &str, session: &str) -> TestResult<(StatusCode, Value)> {
    let request = Request::get(format!("/api/{path}/set-by-environment"))
        .header("authorization", format!("Bearer {session}"))
        .body(Body::empty())?;
    let answer = app.clone().oneshot(request).await?;
    let status = answer.status();
    let body = answer.into_body().collect().await?.to_bytes();
    Ok((status, serde_json::from_slice(&body)?))
}

#[tokio::test]
async fn a_master_admin_is_told_what_the_environment_sets_of_which_record() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut probes = Vec::new();
    for (name, set) in [
        ("frankfurt", Some(vec!["name", "description"])),
        ("tokyo", Some(vec!["name"])),
        ("added-by-hand", None),
    ] {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Probe" ("_id", version, name, slug, key, "probeVersion",
                   "isGlobalProbe", "setByItsEnvironment")
               VALUES (gen_random_uuid(), 1, $1, $1, $1, '18.8.0', true, $2) RETURNING "_id""#,
        )
        .bind(name)
        .bind(set)
        .fetch_one(&pool)
        .await?;
        probes.push(id.to_string());
    }
    let resolver = Arc::new(InMemoryAuthResolver::new("set-by-environment"));
    let session = |is_master_admin: bool| {
        resolver.sign_user_jwt(&UserSessionClaims {
            user_id: Uuid::new_v4().to_string(),
            is_master_admin,
            session_id: None,
            exp: Some(chrono::Utc::now().timestamp() + 3_600),
        })
    };
    let (admin, somebody) = (session(true)?, session(false)?);
    let app = build_router(Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver.clone(),
        Arc::new(PgCoreStore::new(pool.clone())),
    )));

    let provider = Uuid::from_u128(GLOBAL_LLM_PROVIDER_ID).to_string();
    let columns = json!([
        "name",
        "description",
        "llmType",
        "baseUrl",
        "modelName",
        "fastModelName",
        "apiKey"
    ]);
    assert_eq!(
        asked(&app, "llm-provider", &admin).await?,
        (StatusCode::OK, json!({ provider: columns }))
    );
    let [frankfurt, tokyo, _] = &probes[..] else {
        return Err("three probes are there".into());
    };
    assert_eq!(
        asked(&app, "probe", &admin).await?,
        (
            StatusCode::OK,
            json!({ frankfurt: ["name", "description"], tokyo: ["name"] })
        )
    );
    for path in ["llm-provider", "probe"] {
        let (status, _) = asked(&app, path, &somebody).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}");
    }

    // A probe that is gone is in no list.
    sqlx::query(r#"UPDATE "Probe" SET "deletedAt" = now() WHERE name = 'tokyo'"#)
        .execute(&pool)
        .await?;
    let (_, left) = asked(&app, "probe", &admin).await?;
    assert_eq!(left, json!({ frankfurt: ["name", "description"] }));
    Ok(())
}
