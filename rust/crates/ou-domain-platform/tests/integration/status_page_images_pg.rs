//! The images of a status page on PostgreSQL: each is read for the answer that sends it, and held
//! in the memory that all answers share.
use crate::common::{self, HttpResponse, TestResult};
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::from_fn;
use axum::response::IntoResponse as _;
use axum::Router;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore, StatusPageRecord,
};
use ou_domain_platform::testing::TwinStore;
use ou_runtime::answer_memory;
use ou_runtime::requests::work_to_the_end;
use std::collections::BTreeMap;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

const MIB: usize = 1024 * 1024;

/// `inside`, asked while another request holds memory for `bytes`.
fn while_another_holds(bytes: usize, inside: Router) -> Router {
    let answer = move |request: Request| {
        let inside = inside.clone();
        async move {
            if let Err(held) = answer_memory::hold(bytes) {
                return (StatusCode::CONFLICT, held.to_string()).into_response();
            }
            // In a task of its own it is a request of its own.
            match tokio::spawn(inside.oneshot(request)).await {
                Ok(answer) => answer.into_response(),
                Err(ended) => (StatusCode::CONFLICT, ended.to_string()).into_response(),
            }
        }
    };
    Router::new()
        .fallback(answer)
        .layer(from_fn(work_to_the_end))
}

async fn get(router: &Router, path: &str) -> TestResult<HttpResponse> {
    common::send(router, Method::GET, path, &[], None).await
}

#[tokio::test]
async fn a_large_image_is_read_only_where_other_answers_leave_memory_for_it() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let config = PlatformConfig::default();
    let store = TwinStore::over(pool, &config);
    let state = Arc::new(PlatformDomainState::with_components(
        config,
        Arc::clone(&store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    ));
    let logo = vec![7; 2 * MIB];
    let page = StatusPageRecord {
        id: Uuid::new_v4().to_string(),
        project_id: Uuid::new_v4().to_string(),
        name: "Acme".to_string(),
        is_public: true,
        assets: BTreeMap::from([
            ("favicon".to_string(), vec![1, 2, 3]),
            ("logo".to_string(), logo.clone()),
        ]),
        ..StatusPageRecord::default()
    };
    store.seed_status_page(page.clone()).await?;
    let routes = common::router(state).layer(from_fn(work_to_the_end));
    let path_of = |image: &str| format!("/api/status-page/{image}/{}", page.id);

    // One request holds what is shared, another the place of the one that may hold more.
    let while_all_is_held =
        while_another_holds(1028 * MIB, while_another_holds(usize::MAX, routes.clone()));
    let refused = get(&while_all_is_held, &path_of("logo")).await?;
    assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        refused.json()?["message"],
        "OneUptime is sending many large files right now. Try again in a moment."
    );
    // A small one needs no more than what each request has at once, and nor does the page.
    let favicon = get(&while_all_is_held, &path_of("favicon")).await?;
    assert_eq!(
        (favicon.status, favicon.body),
        (StatusCode::OK, vec![1, 2, 3])
    );
    let seo = get(&while_all_is_held, &path_of("seo")).await?;
    assert_eq!(seo.status, StatusCode::OK);
    // Its settings name the images, however they are asked for.
    for method in [Method::GET, Method::POST] {
        let path = path_of("master-page");
        let answer = common::send(&while_all_is_held, method.clone(), &path, &[], None).await?;
        assert_eq!(answer.status, StatusCode::OK, "{method}");
        let settings = answer.json()?;
        assert_eq!(
            settings["logoUrl"],
            format!("/status-page-api/logo/{}", page.id),
            "{method}"
        );
        assert!(settings["statusPage"].get("logoFile").is_none(), "{method}");
    }

    let sent = get(&routes, &path_of("logo")).await?;
    assert_eq!(sent.status, StatusCode::OK);
    assert!(sent.body == logo, "{} bytes", sent.body.len());
    Ok(())
}
