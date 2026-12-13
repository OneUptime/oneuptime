//! A status page's contents read from Node's tables as Node's
//! `StatusPageAPI` reads them (#14031).
//!
//! Each answer pinned here was compared, on the rows these tests seed, with
//! what Node's own `StatusPageAPI` answered reading the same database
//! (`ts-node`, its `readShown*` methods): the same JSON.

mod common;

use axum::http::{Method, StatusCode};
use chrono::Duration;
use common::contents::{date, new_id, oid, page, seed_announcements, Announcements};
use common::{send, TestResult};
use ou_domain_platform::state::{StatusPageRecord, CONTENTS_IN_POSTGRES_ONLY};
use ou_domain_platform::testing::postgres;
use serde_json::{json, Value};

fn listed_resources(world: &Announcements) -> Value {
    json!([
        {
            "_id": world.group_resource,
            "columnAxisValue": null,
            "displayDescription": null,
            "displayName": "Backend",
            "displayTooltip": null,
            "monitor": null,
            "monitorGroupId": oid(&world.monitor_group),
            "monitorId": null,
            "rowAxisValue": null,
            "statusPageGroup": null,
            "statusPageGroupId": null,
        },
        {
            "_id": world.resource,
            "columnAxisValue": null,
            "displayDescription": "The **API**",
            "displayName": "Public API",
            "displayTooltip": "Answers requests",
            "monitor": {
                "_id": world.monitor,
                "currentMonitorStatusId": oid(&world.operational),
                "disableActiveMonitoring": false,
                "isArchived": false,
            },
            "monitorGroupId": null,
            "monitorId": oid(&world.monitor),
            "rowAxisValue": null,
            "statusPageGroup": {
                "_id": world.resource_group,
                "columnAxisLabel": null,
                "name": "Services",
                "rowAxisLabel": null,
                "viewMode": "List",
            },
            "statusPageGroupId": oid(&world.resource_group),
        },
    ])
}

fn announcement(world: &Announcements, id: &str, title: &str, days_ago: i64) -> Value {
    let shown_at = world.now - Duration::days(days_ago);
    let shown = id == world.shown;
    json!({
        "_id": id,
        "attachments": if shown { json!([{ "_id": world.file, "name": "notes.pdf" }]) } else { json!([]) },
        "createdAt": date(shown_at),
        "description": format!("{title}, in **Markdown**"),
        "endAnnouncementAt": date(shown_at + Duration::days(7)),
        "monitors": if shown { json!([{ "_id": world.monitor }]) } else { json!([]) },
        "showAnnouncementAt": date(shown_at),
        "title": title,
    })
}

fn announcements_answer(world: &Announcements, announcements: Vec<Value>) -> Value {
    json!({
        "historyInDays": 14,
        "announcements": announcements,
        "statusPageResources": listed_resources(world),
        "monitorsInGroup": { world.monitor_group.clone(): [oid(&world.grouped_monitor)] },
    })
}

#[tokio::test]
async fn announcements_are_read_as_node_reads_them() -> TestResult {
    postgres(async {
        let (state, store) = common::twin_platform();
        let router = common::router(state);
        let world = seed_announcements(&store).await?;
        let list = format!("/api/status-page/announcements/{}", world.page);

        // The list: what the page shows within its history, newest first,
        // each with its monitors and files; the page's resources but the
        // archived one; and each monitor group's monitors but its archived
        // one.
        let answer = send(&router, Method::POST, &list, &[], None).await?;
        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(
            answer.json()?,
            announcements_answer(
                &world,
                vec![announcement(&world, &world.shown, "Maintenance window moved", 2)]
            )
        );

        // One by its ID: older than the history too, but never one still
        // to come, nor another page's, nor a deleted one.
        let item = |id: &str| format!("{list}/{id}");
        let answer = send(&router, Method::GET, &item(&world.old), &[], None).await?;
        assert_eq!(
            answer.json()?,
            announcements_answer(&world, vec![announcement(&world, &world.old, "Old news", 20)])
        );
        for hidden in [&world.future, &world.elsewhere, &world.deleted] {
            let answer = send(&router, Method::GET, &item(hidden), &[], None).await?;
            assert_eq!(answer.json()?, announcements_answer(&world, vec![]));
        }
        // An ID in braces, upper case, hyphens where PostgreSQL takes them.
        let braced = format!("{{{}}}", world.old.to_uppercase());
        let answer = send(&router, Method::GET, &item(&braced), &[], None).await?;
        assert_eq!(answer.json()?["announcements"][0]["title"], "Old news");
        let regrouped = world.old.replace('-', "");
        let regrouped = format!("{}-{}", &regrouped[..4], &regrouped[4..]);
        let answer = send(&router, Method::GET, &item(&regrouped), &[], None).await?;
        assert_eq!(answer.json()?["announcements"][0]["title"], "Old news");

        // An ID that is none, refused in Node's words.
        for (given, described) in [
            ("not-an-id".to_string(), "\"not-an-id\"".to_string()),
            (format!("{}-", world.old), format!("\"{}-\"", world.old)),
            ("-1234".to_string(), "\"-1234\"".to_string()),
            ("a".repeat(90), format!("\"{}…\"", "a".repeat(80))),
        ] {
            let answer = send(&router, Method::GET, &item(&given), &[], None).await?;
            assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{given}");
            assert_eq!(
                answer.json()?["message"],
                format!(
                    "Invalid ID for \"_id\" in the query: {described}. An ID is a UUID, such as \"550e8400-e29b-41d4-a716-446655440000\"."
                )
            );
        }

        // A page that shows no announcements says so, before any ID is read.
        for uri in [
            format!("/api/status-page/announcements/{}", world.quiet_page),
            format!("/api/status-page/announcements/{}/not-an-id", world.quiet_page),
        ] {
            let answer = send(&router, Method::GET, &uri, &[], None).await?;
            assert_eq!(answer.status, StatusCode::BAD_REQUEST);
            assert_eq!(
                answer.json()?["message"],
                "Announcements are not enabled for this status page."
            );
        }
        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_lists_answer_is_kept_only_for_a_get_of_a_page_open_to_everyone() -> TestResult {
    postgres(async {
        let (state, store) = common::twin_platform();
        let router = common::router(state);
        let world = seed_announcements(&store).await?;
        let list = format!("/api/status-page/announcements/{}", world.page);

        let answer = send(&router, Method::GET, &list, &[], None).await?;
        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(
            answer.header("cache-control"),
            Some("public, max-age=10, s-maxage=15, stale-while-revalidate=15")
        );
        assert_eq!(answer.header("vary"), Some("Accept-Encoding"));
        assert_eq!(
            answer.header("content-type"),
            Some("application/json; charset=utf-8")
        );
        assert_eq!(answer.header("pragma"), None);
        let etag = answer.header("etag").ok_or("an ETag")?.to_string();
        assert_eq!(etag.len(), 34);
        assert!(etag.starts_with('"') && etag.ends_with('"'));

        // Its ETag, however the reader names it, answers 304 with no body.
        for named in [
            etag.clone(),
            format!("W/{etag}"),
            format!("\"other\", {etag}"),
            "*".to_string(),
        ] {
            let answer = send(
                &router,
                Method::GET,
                &list,
                &[("if-none-match", &named)],
                None,
            )
            .await?;
            assert_eq!(answer.status, StatusCode::NOT_MODIFIED, "{named}");
            assert!(answer.body.is_empty());
            assert_eq!(answer.header("etag"), Some(etag.as_str()));
            assert_eq!(answer.header("content-type"), None);
        }
        for named in ["\"other\"", "  "] {
            let answer = send(
                &router,
                Method::GET,
                &list,
                &[("if-none-match", named)],
                None,
            )
            .await?;
            assert_eq!(answer.status, StatusCode::OK, "{named}");
        }

        // A POST is never kept.
        let answer = send(
            &router,
            Method::POST,
            &list,
            &[("if-none-match", &etag)],
            None,
        )
        .await?;
        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(
            answer.header("cache-control"),
            Some("no-store, no-cache, must-revalidate")
        );
        assert_eq!(answer.header("pragma"), Some("no-cache"));
        assert_eq!(answer.header("expires"), Some("0"));
        assert_eq!(answer.header("etag"), None);
        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_private_pages_contents_are_refused_to_a_reader_it_does_not_let_in() -> TestResult {
    postgres(async {
        let (state, store) = common::twin_platform();
        let router = common::router(state);
        let project = new_id();
        let private = new_id();
        store
            .seed_status_page(StatusPageRecord {
                is_public: false,
                ..page(&private, &project, "Private")
            })
            .await?;
        let answer = send(
            &router,
            Method::POST,
            &format!("/api/status-page/announcements/{private}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
        let answer = send(
            &router,
            Method::GET,
            &format!("/api/status-page/announcements/{}", new_id()),
            &[],
            None,
        )
        .await?;
        assert_eq!(answer.status, StatusCode::NOT_FOUND);
        Ok(())
    })
    .await
}

#[tokio::test]
async fn contents_kept_in_memory_are_read_from_nowhere() -> TestResult {
    let (state, store) = common::platform();
    store.seed_status_page(page("page-in-memory", "project-in-memory", "Memory"));
    let router = common::router(state);
    let answer = send(
        &router,
        Method::GET,
        "/api/status-page/announcements/page-in-memory",
        &[],
        None,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(answer.json()?["message"], CONTENTS_IN_POSTGRES_ONLY);
    Ok(())
}
