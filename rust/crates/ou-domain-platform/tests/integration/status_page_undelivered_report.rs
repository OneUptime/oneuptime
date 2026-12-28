//! `GET /api/status-page/undelivered-report/{statusPageId}`: whoever may read a status page's
//! report schedule hears which report did not reach every subscriber, and why.

use crate::common;
use crate::common::{
    api_key_headers, member_headers, outsider_headers, resolver, send, TestResult,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_db_pg::{UserPermission, UserTenantAccessPermission};
use ou_domain_platform::caller_guard::NOT_AUTHORIZED_FOR_PROJECT;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_domain_platform::status_page_undelivered_report::NOT_FOUND_MESSAGE;
use ou_domain_platform::testing::TwinStore;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The platform's router over `pool`, and the store to seed it through.
fn platform_over(pool: &PgPool) -> (Router, Arc<TwinStore>) {
    let config = PlatformConfig::default();
    let store = TwinStore::over(pool.clone(), &config);
    let state = PlatformDomainState::with_components(
        config,
        Arc::clone(&store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    );
    (common::router(Arc::new(state)), store)
}

async fn undelivered(
    router: &Router,
    page: &str,
    headers: &[(&str, &str)],
) -> TestResult<(StatusCode, Value)> {
    let uri = format!("/api/status-page/undelivered-report/{page}");
    let response = send(router, Method::GET, &uri, headers, None).await?;
    Ok((response.status, response.json()?))
}

#[tokio::test]
async fn whoever_reads_the_report_schedule_hears_of_a_report_that_did_not_go_out() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, store) = platform_over(&pool);
    let new_id = || Uuid::new_v4().to_string();
    let (project, other_project) = (new_id(), new_id());
    let (page, label, viewer) = (new_id(), new_id(), new_id());
    for project in [&project, &other_project] {
        let row = json!({ "_id": project, "name": "Acme" });
        store.seed_row("Project", row).await?;
    }
    let row = json!({ "_id": page, "projectId": project, "name": "Acme Status" });
    store.seed_row("StatusPage", row).await?;
    let row = json!({ "_id": label, "projectId": project, "name": "eu", "color": "#000000" });
    store.seed_row("Label", row).await?;
    let row = json!({ "statusPageId": page, "labelId": label });
    store.seed_row("StatusPageLabel", row).await?;

    // Every subscriber has the last one.
    let viewer = member_headers(&viewer, &project, "StatusPageViewer");
    let none = (StatusCode::OK, json!({}));
    assert_eq!(undelivered(&router, &page, &viewer).await?, none);

    sqlx::query(
        r#"INSERT INTO "ou_undelivered_reports" ("status_page_id", "due_at", "problem")
           VALUES ($1, '2026-12-01T09:00:00Z', $2)"#,
    )
    .bind(Uuid::parse_str(&page)?)
    .bind("The report's figures could not be read.")
    .execute(&pool)
    .await?;
    let mut said = json!({
        "dueAt": "2026-12-01T09:00:00Z",
        "problem": "The report's figures could not be read.",
        "isGivenUp": false,
    });
    let key = api_key_headers(&project);
    for headers in [&viewer, &key] {
        let answer = undelivered(&router, &page, headers).await?;
        assert_eq!(answer, (StatusCode::OK, said.clone()));
    }
    sqlx::query(r#"UPDATE "ou_undelivered_reports" SET "given_up_at" = NOW()"#)
        .execute(&pool)
        .await?;
    said["isGivenUp"] = json!(true);
    let answer = undelivered(&router, &page, &viewer).await?;
    assert_eq!(answer, (StatusCode::OK, said));

    // A page the caller may not read is as one that is not there.
    let missing = (StatusCode::NOT_FOUND, json!({ "error": NOT_FOUND_MESSAGE }));
    let blocked = new_id();
    let blocked_headers = member_headers(&blocked, &project, "");
    let mut block = UserPermission::block("ReadProjectStatusPage");
    block.label_ids = vec![label];
    let permissions = vec![UserPermission::allow("StatusPageViewer"), block];
    let access = UserTenantAccessPermission {
        permissions,
        is_sso_sign_in_awaited: false,
    };
    resolver().set_user_tenant_permissions(&blocked, &project, access, Vec::new());
    let elsewhere = new_id();
    let elsewhere = member_headers(&elsewhere, &other_project, "ProjectOwner");
    for (who, page, headers) in [
        ("a page that is not there", new_id(), &viewer),
        ("no page's ID", "acme".to_string(), &viewer),
        (
            "a block of the page's label",
            page.clone(),
            &blocked_headers,
        ),
        ("a member of another project", page.clone(), &elsewhere),
    ] {
        assert_eq!(
            undelivered(&router, &page, headers).await?,
            missing,
            "{who}"
        );
    }
    let outsider = new_id();
    let outsider = outsider_headers(&outsider, &project);
    let refused = (
        StatusCode::UNPROCESSABLE_ENTITY,
        json!({ "error": NOT_AUTHORIZED_FOR_PROJECT }),
    );
    assert_eq!(undelivered(&router, &page, &outsider).await?, refused);
    Ok(())
}
