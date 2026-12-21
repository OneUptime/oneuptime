//! The Admin Dashboard's OneUptime Health is served the answer the Workers
//! keep while it is younger than 5 minutes, and "Re-check" checks again
//! (#12786, Node's `getInstallationHealthAnswerForReader`).

use std::sync::Arc;

use crate::support::{cluster_key_gate, seed_master_admin, send, TestResult};
use axum::body::Body;
use axum::http::Request;
use chrono::{Duration, SecondsFormat, Utc};
use ou_admin::stored_answer::{read_stored_answer, store_answer};
use ou_admin::{build_admin_router, AdminServices, AdminSettings, AdminState};
use ou_base_api::{AuthResolver, InMemoryAuthResolver, UserSessionClaims};
use ou_cache::{CacheBackend, LocalCacheBackend};
use serde_json::{json, Value};

#[tokio::test]
async fn the_doctor_serves_the_kept_answer_while_it_is_young_and_re_check_checks_again(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let master_id = seed_master_admin(&pool).await?;
    let auth = Arc::new(InMemoryAuthResolver::new("doctor-jwt-secret"));
    let jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: master_id.to_string(),
        session_id: Some("doctor-session".to_string()),
        is_master_admin: true,
        exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
    })?;
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(100));
    let router = build_admin_router(
        AdminState::new(
            pool.clone(),
            AdminSettings {
                host: "oneuptime.example.com".to_string(),
                encryption: ou_admin::certificates::EncryptionSecrets::new(
                    "an encryption secret",
                    None,
                ),
            },
            AdminServices {
                cluster_key: cluster_key_gate(),
                rate_limit_store: None,
                client_ip: ou_security::ClientIpResolver::default(),
                installation_health: None,
            },
        )
        .with_auth_resolver(auth as Arc<dyn AuthResolver>)
        .with_cache(Arc::clone(&cache)),
    );
    let ask = |query: &str| {
        Request::get(format!("/api/admin/health/doctor{query}"))
            .header("authorization", format!("Bearer {jwt}"))
            .body(Body::empty())
    };

    // What the Workers kept a minute ago: served as it is, no datastore asked.
    let kept = json!({
        "checkedAt": (Utc::now() - Duration::minutes(1)).to_rfc3339_opts(SecondsFormat::Millis, true),
        "checked": ["postgres"],
        "unchecked": [],
        "findings": [{ "id": "kept-by-the-workers", "level": "warn", "title": "Kept by the Workers" }],
        "addressProof": null,
    });
    store_answer(cache.as_ref(), &kept).await;
    let served = send(&router, ask("")?).await?;
    assert_eq!(served.status, 200, "{}", served.body);
    assert_eq!(served.header("cache-control"), Some("no-store"));
    assert_eq!(served.json()?, kept);

    // Re-check: a minute is older than 15 seconds, so every check runs again.
    let live = send(&router, ask("?live=true")?).await?.json()?;
    assert_ne!(live["checkedAt"], kept["checkedAt"]);
    assert!(live["checked"]
        .as_array()
        .is_some_and(|checked| checked.contains(&json!("postgres"))));
    assert_eq!(live["addressProof"], Value::Null);

    // Kept for the next reader, who is served it.
    let mut is_kept = false;
    for _ in 0..100 {
        if read_stored_answer(cache.as_ref())
            .await
            .is_some_and(|kept| kept["checkedAt"] == live["checkedAt"])
        {
            is_kept = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(is_kept, "the live answer was not kept");
    assert_eq!(
        send(&router, ask("")?).await?.json()?["checkedAt"],
        live["checkedAt"]
    );

    // An answer older than 5 minutes - the Workers stopped - is never served.
    let old = json!({
        "checkedAt": (Utc::now() - Duration::minutes(6)).to_rfc3339_opts(SecondsFormat::Millis, true),
        "checked": [],
        "unchecked": [],
        "findings": [],
    });
    store_answer(cache.as_ref(), &old).await;
    let checked_again = send(&router, ask("")?).await?.json()?;
    assert_ne!(checked_again["checkedAt"], old["checkedAt"]);
    Ok(())
}

/// Where the Admin Dashboard was opened is compared with HOST and
/// HTTP_PROTOCOL (#14998, the Node release's `withAddressMismatch`, #12777):
/// the answer the Workers kept gets the asking browser's mismatch, in place
/// of any it held, and an address that agrees adds nothing.
#[tokio::test]
async fn the_doctor_says_when_the_dashboard_was_opened_where_the_links_do_not_point() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let master_id = seed_master_admin(&pool).await?;
    let auth = Arc::new(InMemoryAuthResolver::new("opened-at-jwt-secret"));
    let jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: master_id.to_string(),
        session_id: Some("opened-at-session".to_string()),
        is_master_admin: true,
        exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
    })?;
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(100));
    let router = build_admin_router(
        AdminState::new(
            pool.clone(),
            AdminSettings {
                host: "oneuptime.example.com".to_string(),
                encryption: ou_admin::certificates::EncryptionSecrets::new(
                    "an encryption secret",
                    None,
                ),
            },
            AdminServices {
                cluster_key: cluster_key_gate(),
                rate_limit_store: None,
                client_ip: ou_security::ClientIpResolver::default(),
                installation_health: None,
            },
        )
        .with_auth_resolver(auth as Arc<dyn AuthResolver>)
        .with_cache(Arc::clone(&cache)),
    );
    let ask = |query: &str| {
        Request::get(format!("/api/admin/health/doctor{query}"))
            .header("authorization", format!("Bearer {jwt}"))
            .body(Body::empty())
    };
    let kept = json!({
        "checkedAt": (Utc::now() - Duration::minutes(1)).to_rfc3339_opts(SecondsFormat::Millis, true),
        "checked": ["postgres"],
        "unchecked": [],
        "findings": [
            { "id": "postgres", "level": "fix", "title": "PostgreSQL" },
            { "id": "address-mismatch", "level": "warn", "title": "Address" },
        ],
        "addressProof": null,
    });
    store_answer(cache.as_ref(), &kept).await;

    // Opened over HTTPS, while HTTP_PROTOCOL is http: the links say http://.
    let served = send(
        &router,
        ask("?openedAt=https%3A%2F%2Foneuptime.example.com")?,
    )
    .await?
    .json()?;
    let findings = served["findings"].as_array().ok_or("the findings")?;
    assert_eq!(findings.len(), 2, "{findings:?}");
    assert_eq!(findings[0]["id"], "postgres");
    assert_eq!(findings[1]["id"], "address-mismatch");
    assert_eq!(
        findings[1]["values"]["openedAt"],
        "https://oneuptime.example.com"
    );
    assert_eq!(
        findings[1]["values"]["linksAt"],
        "http://oneuptime.example.com"
    );
    assert_eq!(
        findings[1]["sentence"],
        "You opened OneUptime at https://oneuptime.example.com (HOST oneuptime.example.com, HTTP_PROTOCOL https), but HOST is oneuptime.example.com and HTTP_PROTOCOL is http, so links in emails and SMS point to http://oneuptime.example.com."
    );

    // Opened where the links point: the answer as it was kept.
    let agrees = send(
        &router,
        ask("?openedAt=http%3A%2F%2Foneuptime.example.com")?,
    )
    .await?
    .json()?;
    assert_eq!(agrees, kept);
    Ok(())
}
