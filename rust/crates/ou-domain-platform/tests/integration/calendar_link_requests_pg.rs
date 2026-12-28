//! Which requests publish or rotate a calendar link: ones that say they are JSON, the one kind
//! another site's page cannot have a person's browser send with their session.

use crate::common::{api_key_headers, send, user_headers, HttpResponse, TestResult};
use crate::hooked_platform::HookedPlatform;
use axum::http::{Method, StatusCode};
use ou_db_pg::server_products::{ProductKey, ServerProductOffReason};
use ou_domain_platform::testing::ensure_project;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

/// The tables calendar links are kept in.
const LINK_TABLES: [&str; 4] = [
    "UserOnCallCalendarFeed",
    "OnCallDutyPolicyScheduleCalendarFeed",
    "ProjectOnCallCalendarFeed",
    "ScheduledMaintenanceCalendarFeed",
];

struct Served {
    platform: HookedPlatform,
    project: String,
    user: String,
    /// Every route that publishes or rotates a link, a link's publish before its rotate.
    routes: [String; 7],
}

impl Served {
    async fn over(pool: &PgPool) -> TestResult<Self> {
        let [project, user, schedule] = std::array::from_fn(|_| Uuid::new_v4());
        ensure_project(pool, project).await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'Ann', 'ann@acme.test', 'ann', NOW(), NOW())"#,
        )
        .bind(user)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicySchedule" (
                   "_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, 'Primary', 'primary', NOW(), NOW())"#,
        )
        .bind(schedule)
        .bind(project)
        .execute(pool)
        .await?;
        Ok(Self {
            platform: HookedPlatform::over(pool)?,
            project: project.to_string(),
            user: user.to_string(),
            routes: [
                "/api/on-call-calendar/feed/rotate".to_string(),
                format!("/api/on-call-calendar/schedule-feed/{schedule}/publish"),
                format!("/api/on-call-calendar/schedule-feed/{schedule}/rotate"),
                "/api/on-call-calendar/project-feed/publish".to_string(),
                "/api/on-call-calendar/project-feed/rotate".to_string(),
                "/api/scheduled-maintenance-calendar/project-feed/publish".to_string(),
                "/api/scheduled-maintenance-calendar/project-feed/rotate".to_string(),
            ],
        })
    }

    /// What `route` answers a request of `caller`'s whose content type is `content_type`.
    async fn ask(
        &self,
        route: &str,
        caller: &[(&str, &str)],
        content_type: Option<&str>,
    ) -> TestResult<HttpResponse> {
        let mut headers = caller.to_vec();
        headers.extend(content_type.map(|said| ("content-type", said)));
        let body = Some(b"{}".to_vec());
        send(&self.platform.router, Method::POST, route, &headers, body).await
    }

    /// Every link there is: its token's hash, and how often it was changed.
    async fn links(&self) -> TestResult<Vec<(String, i32)>> {
        let mut links = Vec::new();
        for table in LINK_TABLES {
            let sql =
                format!(r#"SELECT "tokenHash"::text, "version" FROM "{table}" ORDER BY "_id""#);
            links.extend(
                sqlx::query_as::<_, (String, i32)>(sqlx::AssertSqlSafe(sql))
                    .fetch_all(&self.platform.pool)
                    .await?,
            );
        }
        Ok(links)
    }
}

#[tokio::test]
async fn a_calendar_link_is_changed_by_json_requests_alone() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let served = Served::over(&pool).await?;
    let owner = user_headers(&served.user, &served.project);

    // Whatever follows the type, and however it is written, it is JSON.
    let json_types = [
        "application/json",
        "application/json;charset=UTF-8",
        "Application/JSON; charset=utf-8",
    ];
    for (route, content_type) in served.routes.iter().zip(json_types.iter().cycle()) {
        let changed = served.ask(route, &owner, Some(content_type)).await?;
        assert_eq!(
            changed.status,
            StatusCode::OK,
            "{route} {content_type}: {}",
            changed.text()?
        );
        assert_eq!(changed.json()?["exists"], true, "{route}");
    }
    let links = served.links().await?;
    assert_eq!(links.len(), 4);

    for route in &served.routes {
        for content_type in [
            None,
            Some(""),
            Some("text/plain"),
            Some("text/plain;charset=UTF-8"),
            Some("application/x-www-form-urlencoded"),
            Some("multipart/form-data; boundary=x"),
            Some("text/json"),
            Some("text/plain, application/json"),
        ] {
            let refused = served.ask(route, &owner, content_type).await?;
            assert_eq!(
                (refused.status, refused.json()?),
                (
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    json!({
                        "error": "This endpoint expects a JSON request (Content-Type: application/json)."
                    })
                ),
                "{route} {content_type:?}"
            );
        }
    }
    assert_eq!(served.links().await?, links);

    pool.close().await;
    Ok(())
}

/// A request is refused for the first of these it lacks: a credential, the product being on, a
/// JSON content type, and somebody signed in.
#[tokio::test]
async fn a_calendar_link_request_is_refused_for_what_node_checks_first() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let served = Served::over(&pool).await?;
    let owner = user_headers(&served.user, &served.project);
    let key = api_key_headers(&served.project);

    for route in &served.routes {
        let nobody = served.ask(route, &[], Some("text/plain")).await?;
        assert_eq!(nobody.status, StatusCode::UNAUTHORIZED, "{route}");
        let typed = served.ask(route, &key, Some("application/json")).await?;
        assert_eq!(typed.status, StatusCode::UNPROCESSABLE_ENTITY, "{route}");
        let untyped = served.ask(route, &key, None).await?;
        assert_eq!(
            untyped.status,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "{route}"
        );
    }

    for product in [ProductKey::OnCall, ProductKey::ScheduledMaintenance] {
        let reason = ServerProductOffReason::SwitchedOff;
        served.platform.state.set_product_off(product, reason);
    }
    for route in &served.routes {
        let off = served.ask(route, &owner, Some("text/plain")).await?;
        assert_eq!(off.status, StatusCode::FORBIDDEN, "{route}");
    }
    assert!(served.links().await?.is_empty());

    pool.close().await;
    Ok(())
}
