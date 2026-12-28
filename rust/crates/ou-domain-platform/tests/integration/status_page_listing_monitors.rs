//! `POST /api/status-page/listing-monitors`, answered from a PostgreSQL
//! database of the test's own as Node answers it
//! (`StatusPagesListingMonitorsBuilder`): the project's status pages that
//! list some monitors, directly or through a monitor group, that the caller
//! may read, that are not archived and that show the kind of event asked
//! about, by name.
use crate::common;
use crate::common::{
    api_key_headers, bearer, member_headers, outsider_headers, project_api_key_headers, resolver,
    send, send_json, user_headers, HttpResponse, TestResult,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_db_pg::{UserPermission, UserTenantAccessPermission};
use ou_domain_platform::caller_guard::{
    AUTHENTICATION_REQUIRED, NOT_AUTHORIZED_FOR_PROJECT, PROJECT_ID_REQUIRED,
};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_domain_platform::testing::TwinStore;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const ROUTE: &str = "/api/status-page/listing-monitors";
const DELETED_AT: &str = "2026-01-01T00:00:00Z";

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

fn new_id() -> String {
    Uuid::new_v4().to_string()
}

/// The session of a member of `project` holding `rows`.
fn session_holding<'a>(
    user: &'a str,
    project: &'a str,
    rows: Vec<UserPermission>,
) -> Vec<(&'a str, &'a str)> {
    let headers = member_headers(user, project, "");
    resolver().set_user_tenant_permissions(
        user,
        project,
        UserTenantAccessPermission {
            permissions: rows,
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    headers
}

fn labelled(permission: &str, label: &str) -> UserPermission {
    UserPermission {
        label_ids: vec![label.to_string()],
        ..UserPermission::allow(permission)
    }
}

/// What the route answered: its status and body.
fn answer(response: &HttpResponse) -> TestResult<(StatusCode, Value)> {
    Ok((response.status, response.json()?))
}

/// The pages named, as `[id, name]` pairs.
fn named(pages: &[(&str, &str)]) -> (StatusCode, Value) {
    let pages: Vec<Value> = pages
        .iter()
        .map(|(id, name)| json!({ "statusPageId": id, "name": name }))
        .collect();
    (StatusCode::OK, json!({ "statusPages": pages }))
}

/// What a route threw: `{ error }`.
fn thrown(status: StatusCode, message: &str) -> (StatusCode, Value) {
    (status, json!({ "error": message }))
}

/// The project and what it holds.
struct World {
    project: String,
    other_project: String,
    /// On most pages, directly; labelled `monitor_label`.
    api: String,
    /// On one page directly, and on two through a monitor group.
    db: String,
    /// On no page.
    lone: String,
    /// Another project's monitor, on that project's page.
    theirs: String,
    monitor_label: String,
    page_label: String,
    acme: String,
    ecole: String,
    eu: String,
    maintenance_hidden: String,
    news_hidden: String,
    site_2: String,
    site_10: String,
    nameless: String,
}

impl World {
    /// Every page that lists `api` or `db` and shows anything, by name.
    fn every_page(&self) -> Vec<(&str, &str)> {
        vec![
            (self.acme.as_str(), "Acme Public"),
            (self.ecole.as_str(), "École"),
            (self.eu.as_str(), "eu status"),
            (self.maintenance_hidden.as_str(), "Maintenance hidden"),
            (self.news_hidden.as_str(), "News hidden"),
            (self.site_2.as_str(), "Site 2"),
            (self.site_10.as_str(), "Site 10"),
            (self.nameless.as_str(), ""),
        ]
    }

    fn every_page_but(&self, left_out: &str) -> Vec<(&str, &str)> {
        self.every_page()
            .into_iter()
            .filter(|(id, _)| *id != left_out)
            .collect()
    }
}

async fn seed_world(store: &TwinStore) -> TestResult<World> {
    let project = new_id();
    let other_project = new_id();
    let status = new_id();
    let their_status = new_id();
    for (id, project) in [(&status, &project), (&their_status, &other_project)] {
        store
            .seed_row(
                "MonitorStatus",
                json!({
                    "_id": id, "projectId": project, "name": "Operational", "color": "#2ecc71",
                    "priority": 1, "isOperationalState": true, "isOfflineState": false,
                }),
            )
            .await?;
    }
    let (api, db, lone, theirs) = (new_id(), new_id(), new_id(), new_id());
    for (id, project, status, name) in [
        (&api, &project, &status, "API"),
        (&db, &project, &status, "Database"),
        (&lone, &project, &status, "Batch"),
        (&theirs, &other_project, &their_status, "Theirs"),
    ] {
        store
            .seed_row(
                "Monitor",
                json!({
                    "_id": id, "projectId": project, "name": name,
                    "monitorType": "Website", "currentMonitorStatusId": status,
                }),
            )
            .await?;
    }

    let world = World {
        project: project.clone(),
        other_project: other_project.clone(),
        api: api.clone(),
        db: db.clone(),
        lone,
        theirs: theirs.clone(),
        monitor_label: new_id(),
        page_label: new_id(),
        acme: new_id(),
        ecole: new_id(),
        eu: new_id(),
        maintenance_hidden: new_id(),
        news_hidden: new_id(),
        site_2: new_id(),
        site_10: new_id(),
        nameless: new_id(),
    };
    let archived = new_id();
    let deleted = new_id();
    let behind_deleted_resource = new_id();
    let their_page = new_id();
    let their_page_listing_ours = new_id();

    let page = |id: &str, project: &str, name: &str, flags: Value| {
        let mut row = json!({ "_id": id, "projectId": project, "name": name });
        if let (Some(row), Value::Object(flags)) = (row.as_object_mut(), flags) {
            row.extend(flags);
        }
        row
    };
    for row in [
        page(&world.acme, &project, "Acme Public", json!({})),
        page(&world.ecole, &project, "\u{c9}cole", json!({})),
        page(&world.eu, &project, "  eu status  ", json!({})),
        page(
            &world.maintenance_hidden,
            &project,
            "Maintenance hidden",
            json!({ "showScheduledMaintenanceEventsOnStatusPage": false }),
        ),
        page(
            &world.news_hidden,
            &project,
            "News hidden",
            json!({ "showAnnouncementsOnStatusPage": false }),
        ),
        page(&world.site_2, &project, "Site 2", json!({})),
        page(&world.site_10, &project, "Site 10", json!({})),
        page(&world.nameless, &project, "   ", json!({})),
        page(
            &archived,
            &project,
            "Archived",
            json!({ "isArchived": true }),
        ),
        page(
            &deleted,
            &project,
            "Deleted",
            json!({ "deletedAt": DELETED_AT }),
        ),
        page(
            &behind_deleted_resource,
            &project,
            "No longer listing",
            json!({}),
        ),
        page(&their_page, &other_project, "Their page", json!({})),
        page(
            &their_page_listing_ours,
            &other_project,
            "Their page too",
            json!({}),
        ),
    ] {
        store.seed_row("StatusPage", row).await?;
    }

    let resource = |project: &str, page: &str, of: (&str, &str), deleted: bool| {
        let mut row = json!({
            "_id": new_id(), "projectId": project, "statusPageId": page,
            "displayName": "Resource", "order": 1,
        });
        row[of.0] = json!(of.1);
        if deleted {
            row["deletedAt"] = json!(DELETED_AT);
        }
        row
    };
    let group = new_id();
    store
        .seed_row(
            "MonitorGroup",
            json!({ "_id": group, "projectId": project, "name": "Databases" }),
        )
        .await?;
    store
        .seed_row(
            "MonitorGroupResource",
            json!({ "_id": new_id(), "projectId": project, "monitorGroupId": group, "monitorId": db }),
        )
        .await?;
    let on_api = ("monitorId", api.as_str());
    let mut resources = vec![];
    for page in [
        &world.acme,
        &world.ecole,
        &world.eu,
        &world.maintenance_hidden,
        &world.news_hidden,
        &world.nameless,
        &archived,
        &deleted,
    ] {
        resources.push(resource(&project, page, on_api, false));
    }
    // The API is on the Acme page twice: it is named once.
    resources.push(resource(&project, &world.acme, on_api, false));
    resources.push(resource(&project, &behind_deleted_resource, on_api, true));
    // Site 2 lists the database directly and through its group.
    resources.push(resource(
        &project,
        &world.site_2,
        ("monitorId", db.as_str()),
        false,
    ));
    resources.push(resource(
        &project,
        &world.site_2,
        ("monitorGroupId", group.as_str()),
        false,
    ));
    resources.push(resource(
        &project,
        &world.site_10,
        ("monitorGroupId", group.as_str()),
        false,
    ));
    resources.push(resource(
        &other_project,
        &their_page,
        ("monitorId", theirs.as_str()),
        false,
    ));
    resources.push(resource(
        &other_project,
        &their_page_listing_ours,
        on_api,
        false,
    ));
    for row in resources {
        store.seed_row("StatusPageResource", row).await?;
    }

    for (label, project) in [
        (&world.monitor_label, &project),
        (&world.page_label, &project),
    ] {
        store
            .seed_row(
                "Label",
                json!({ "_id": label, "projectId": project, "name": "Team A", "color": "#000000" }),
            )
            .await?;
    }
    store
        .seed_row(
            "MonitorLabel",
            json!({ "monitorId": api, "labelId": world.monitor_label }),
        )
        .await?;
    store
        .seed_row(
            "StatusPageLabel",
            json!({ "statusPageId": world.acme, "labelId": world.page_label }),
        )
        .await?;
    Ok(world)
}

async fn ask(
    router: &Router,
    headers: &[(&str, &str)],
    body: &Value,
) -> TestResult<(StatusCode, Value)> {
    answer(&send_json(router, Method::POST, ROUTE, headers, body).await?)
}

#[tokio::test]
async fn the_pages_listing_the_monitors_are_named_in_name_order() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, store) = platform_over(&pool);
    let world = seed_world(&store).await?;
    let owner = user_headers("listing-owner", &world.project);
    let both = json!({ "monitorIds": [world.api, world.db] });

    let response = send_json(&router, Method::POST, ROUTE, &owner, &both).await?;
    assert_eq!(answer(&response)?, named(&world.every_page()));
    assert_eq!(
        response.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );
    assert_eq!(response.header("pragma"), Some("no-cache"));
    assert_eq!(response.header("expires"), Some("0"));

    // A page that hides the kind of event asked about is left out.
    assert_eq!(
        ask(
            &router,
            &owner,
            &json!({ "monitorIds": [world.api, world.db], "eventType": "Scheduled Event" })
        )
        .await?,
        named(&world.every_page_but(&world.maintenance_hidden))
    );
    assert_eq!(
        ask(
            &router,
            &owner,
            &json!({ "monitorIds": [world.api, world.db], "eventType": "Announcement" })
        )
        .await?,
        named(&world.every_page_but(&world.news_hidden))
    );
    assert_eq!(
        ask(
            &router,
            &owner,
            &json!({ "monitorIds": [world.api, world.db], "eventType": null })
        )
        .await?,
        named(&world.every_page())
    );

    // A page listing the monitor through a group counts, and one listing it
    // both ways is named once.
    assert_eq!(
        ask(&router, &owner, &json!({ "monitorIds": [world.db] })).await?,
        named(&[
            (world.site_2.as_str(), "Site 2"),
            (world.site_10.as_str(), "Site 10")
        ])
    );

    // IDs as the Dashboard may write them: in capitals, padded, serialized,
    // more than once.
    let written = json!({
        "monitorIds": [
            format!(" {} ", world.api.to_uppercase()),
            { "_type": "ObjectID", "value": world.db },
            world.api,
        ],
    });
    assert_eq!(
        ask(&router, &owner, &written).await?,
        named(&world.every_page())
    );

    // Nothing to name: a monitor on no page, none at all, one that does not
    // exist, and another project's (whose page is not named, nor is the
    // page of that project that lists one of ours).
    for monitors in [
        json!([world.lone]),
        json!([]),
        json!([new_id()]),
        json!([world.theirs]),
    ] {
        assert_eq!(
            ask(&router, &owner, &json!({ "monitorIds": monitors })).await?,
            named(&[]),
            "{monitors}"
        );
    }

    // The project's API key, read-only or not: the route only reads.
    for key in [
        api_key_headers(&world.project),
        project_api_key_headers(&world.project, true),
    ] {
        assert_eq!(ask(&router, &key, &both).await?, named(&world.every_page()));
    }
    Ok(())
}

#[tokio::test]
async fn a_caller_learns_only_of_the_monitors_and_pages_they_may_read() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, store) = platform_over(&pool);
    let world = seed_world(&store).await?;
    let both = json!({ "monitorIds": [world.api, world.db] });

    // Status page access limited to a label: only the labelled page.
    let pages_by_label = session_holding(
        "listing-pages-by-label",
        &world.project,
        vec![
            UserPermission::allow("ReadProjectMonitor"),
            labelled("ReadProjectStatusPage", &world.page_label),
        ],
    );
    assert_eq!(
        ask(&router, &pages_by_label, &both).await?,
        named(&[(world.acme.as_str(), "Acme Public")])
    );

    // Monitor access limited to a label: the database is not looked up.
    let monitors_by_label = session_holding(
        "listing-monitors-by-label",
        &world.project,
        vec![
            labelled("ReadProjectMonitor", &world.monitor_label),
            UserPermission::allow("ReadProjectStatusPage"),
        ],
    );
    assert_eq!(
        ask(&router, &monitors_by_label, &both).await?,
        named(&[
            (world.acme.as_str(), "Acme Public"),
            (world.ecole.as_str(), "École"),
            (world.eu.as_str(), "eu status"),
            (world.maintenance_hidden.as_str(), "Maintenance hidden"),
            (world.news_hidden.as_str(), "News hidden"),
            (world.nameless.as_str(), ""),
        ])
    );

    // A member who may read monitors but no status page, status pages but
    // no monitor, or nothing at all, is told of no page.
    for (user, rows) in [
        (
            "listing-monitors-only",
            vec![UserPermission::allow("ReadProjectMonitor")],
        ),
        (
            "listing-pages-only",
            vec![UserPermission::allow("ReadProjectStatusPage")],
        ),
        ("listing-roleless", Vec::new()),
        // A team block on reading status pages wins over a broader role.
        (
            "listing-blocked-from-pages",
            vec![
                UserPermission::allow("ProjectOwner"),
                UserPermission {
                    is_block_permission: true,
                    ..UserPermission::allow("ReadProjectStatusPage")
                },
            ],
        ),
    ] {
        let session = session_holding(user, &world.project, rows);
        assert_eq!(ask(&router, &session, &both).await?, named(&[]), "{user}");
    }

    // Someone else's project: the owner there learns nothing of ours.
    let theirs = user_headers("listing-their-owner", &world.other_project);
    assert_eq!(ask(&router, &theirs, &both).await?, named(&[]));
    Ok(())
}

#[tokio::test]
async fn a_caller_or_request_node_refuses_is_refused_in_its_words() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, store) = platform_over(&pool);
    let world = seed_world(&store).await?;
    let both = json!({ "monitorIds": [world.api, world.db] });

    assert_eq!(
        ask(&router, &[], &both).await?,
        (
            StatusCode::UNAUTHORIZED,
            json!({ "message": AUTHENTICATION_REQUIRED })
        )
    );
    let signed_in = [("authorization", bearer("listing-no-project"))];
    assert_eq!(
        ask(&router, &signed_in, &both).await?,
        thrown(StatusCode::BAD_REQUEST, PROJECT_ID_REQUIRED)
    );
    let outsider = outsider_headers("listing-outsider", &world.project);
    assert_eq!(
        ask(&router, &outsider, &both).await?,
        thrown(StatusCode::UNPROCESSABLE_ENTITY, NOT_AUTHORIZED_FOR_PROJECT)
    );

    let owner = user_headers("listing-refused-owner", &world.project);
    // One project or across projects, never both: no page is named.
    let mut across = owner.clone();
    across.push(("is-multi-tenant-query", "true"));
    let response = send_json(&router, Method::POST, ROUTE, &across, &both).await?;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert!(!response.text()?.contains("Acme Public"));

    let too_many: Vec<String> = (0..1001).map(|_| new_id()).collect();
    for (body, message) in [
        (
            json!({ "monitorIds": "all" }),
            "monitorIds must be a list of IDs.",
        ),
        (json!({}), "monitorIds must be a list of IDs."),
        (json!([world.api]), "monitorIds must be a list of IDs."),
        (
            json!({ "monitorIds": too_many }),
            "monitorIds can list at most 1000 IDs.",
        ),
        (
            json!({ "monitorIds": [world.api], "eventType": "Incident" }),
            "eventType must be one of: Scheduled Event, Announcement.",
        ),
        (
            json!({ "monitorIds": [world.api, "not-an-id"] }),
            "monitorIds must be a list of valid IDs.",
        ),
    ] {
        assert_eq!(
            ask(&router, &owner, &body).await?,
            thrown(StatusCode::BAD_REQUEST, message),
            "{body}"
        );
    }
    let mut with_type = vec![("content-type", "application/json")];
    with_type.extend_from_slice(&owner);
    let unread = send(
        &router,
        Method::POST,
        ROUTE,
        &with_type,
        Some(b"{".to_vec()),
    )
    .await?;
    assert_eq!(
        answer(&unread)?,
        thrown(StatusCode::BAD_REQUEST, "Invalid JSON body.")
    );
    Ok(())
}
