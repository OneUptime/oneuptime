//! The status page badge route answers its link's token as Node's does.
use crate::common;
use crate::common::{send, TestResult};
use axum::http::{Method, StatusCode};
use ou_domain_platform::state::{StatusPageBadgeRecord, StatusPageContent, StatusPageRecord};
use ou_domain_platform::testing::TwinResult;
use std::sync::Arc;
use uuid::Uuid;

const NOT_FOUND: &str = "Status badge not found or disabled";

fn page(project_id: &str, is_archived: bool) -> StatusPageRecord {
    StatusPageRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project_id.to_string(),
        name: "Badge".to_string(),
        is_public: true,
        is_archived,
        ..StatusPageRecord::default()
    }
}

fn content() -> StatusPageContent {
    StatusPageContent {
        overall_status: "Operational".to_string(),
        ..StatusPageContent::default()
    }
}

async fn answer(router: &axum::Router, uri: &str) -> TestResult<(StatusCode, String, String)> {
    let response = send(router, Method::GET, uri, &[], None).await?;
    let content_type = response
        .header("content-type")
        .unwrap_or_default()
        .to_string();
    Ok((response.status, content_type, response.text()?))
}

async fn the_badge_answers_its_links_token_as_node_does() -> TwinResult {
    let (state, store) = common::twin_platform();
    let project = Uuid::new_v4().to_string();
    let token = concat!("badge-", "token-of-the-page");

    let shown = page(&project, false);
    common::seed_twin_page(&store, (shown.clone(), content())).await?;
    store.seed_status_page_badge(&shown.id, Some(token)).await?;
    // A page whose badge is off, one archived, one with no token set.
    let off = page(&project, false);
    common::seed_twin_page(&store, (off.clone(), content())).await?;
    let archived = page(&project, true);
    common::seed_twin_page(&store, (archived.clone(), content())).await?;
    store
        .seed_status_page_badge(&archived.id, Some(token))
        .await?;
    let unset = page(&project, false);
    common::seed_twin_page(&store, (unset.clone(), content())).await?;
    store.seed_status_page_badge(&unset.id, None).await?;
    let router = common::router(Arc::clone(&state));
    let badge = |id: &str, query: &str| format!("/api/status-page/badge/{id}{query}");

    // No token, or an empty one.
    for query in ["", "?token=", "?other=1"] {
        let (status, content_type, text) = answer(&router, &badge(&shown.id, query)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(content_type, "text/html; charset=utf-8");
        assert_eq!(text, "Token is required");
    }
    // A token that is not the page's, in another case, or on a page that
    // shows no badge.
    for uri in [
        badge(&shown.id, "?token=wrong"),
        badge(&shown.id, &format!("?token={}", token.to_uppercase())),
        badge(&off.id, &format!("?token={token}")),
        badge(&archived.id, &format!("?token={token}")),
        badge(&unset.id, &format!("?token={token}")),
        badge(&Uuid::new_v4().to_string(), &format!("?token={token}")),
    ] {
        let (status, _, text) = answer(&router, &uri).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(text, NOT_FOUND, "{uri}");
    }
    // What Express's parser reads as an array or an object, and an id that
    // is no id: errors the route answers with its catch-all.
    for uri in [
        badge(&shown.id, &format!("?token={token}&token={token}")),
        badge(&shown.id, &format!("?token[]={token}")),
        badge("not-an-id", &format!("?token={token}")),
    ] {
        let (status, _, text) = answer(&router, &uri).await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{uri}");
        assert_eq!(text, "Internal Server Error", "{uri}");
    }
    // The page's own token, percent-encoded as a link may carry it.
    let (status, content_type, text) = answer(
        &router,
        &badge(&shown.id, "?token=badge%2Dtoken-of-the-page&theme=dark"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type, "image/svg+xml; charset=utf-8");
    assert!(text.contains("Operational"), "{text}");
    Ok(())
}

ou_domain_platform::twin_tests!(the_badge_answers_its_links_token_as_node_does);

#[tokio::test]
async fn a_store_out_of_reach_answers_the_catch_all() -> TestResult {
    let store = Arc::new(common::ScriptedStore::default());
    let project = Uuid::new_v4().to_string();
    let shown = page(&project, false);
    store.inner.seed_status_page(shown.clone());
    store.inner.seed_status_page_badge(&shown.id, Some("token"));
    let router = common::router(common::state_over(store.clone()));
    store.fail("find_status_page_badge");
    let (status, _, text) = answer(
        &router,
        &format!("/api/status-page/badge/{}?token=token", shown.id),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(text, "Internal Server Error");
    // Nor what the badge shows.
    store.heal();
    store.fail("status_page_content");
    let (status, _, text) = answer(
        &router,
        &format!("/api/status-page/badge/{}?token=token", shown.id),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(text, "Internal Server Error");
    // The token is never printed.
    let record = StatusPageBadgeRecord {
        project_id: project,
        token: Some("token-never-printed".to_string()),
    };
    assert!(!format!("{record:?}").contains("token-never-printed"));
    Ok(())
}
