//! A status page's contents read from Node's tables as Node's
//! `StatusPageAPI` reads them (#14031).
//!
//! Each answer pinned here was compared, on the rows these tests seed, with
//! what Node's own `StatusPageAPI` answered reading the same database
//! (`ts-node`, its `readShown*` methods): the same JSON.
use crate::common;
use crate::common::contents::{date, iso, new_id, oid, page, seed_announcements, Announcements};
use crate::common::{send, TestResult};
use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, Utc};
use ou_domain_platform::state::{
    PlatformStore, StatusPageRecord, StoredFile, CONTENTS_IN_POSTGRES_ONLY,
};
use ou_domain_platform::status_page_uptime::{compute_uptime_history, UptimeHistoryQuery};
use ou_domain_platform::testing::postgres;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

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

/// #17121: a page's services, added in another order than the page shows them. The page's list
/// of announcements names the newest first, as Node's does.
#[tokio::test]
async fn a_pages_lists_name_its_services_in_the_order_of_the_page() -> TestResult {
    postgres(async {
        let (state, store) = common::twin_platform();
        let router = common::router(state);
        let (project, page_id) = (new_id(), new_id());
        store
            .seed_status_page(page(&page_id, &project, "Acme Status"))
            .await?;
        for (name, order, precision) in [
            ("Website", 2, "99.9% (One Decimal)"),
            ("API", 1, "99% (No Decimal)"),
            ("Database", 3, "99.99% (Two Decimal)"),
        ] {
            let resource = json!({
                "_id": new_id(), "projectId": project, "statusPageId": page_id,
                "displayName": name, "order": order, "uptimePercentPrecision": precision,
            });
            store.seed_row("StatusPageResource", resource).await?;
        }
        let as_on_the_page = json!([
            ["API", 1, "99% (No Decimal)"],
            ["Website", 2, "99.9% (One Decimal)"],
            ["Database", 3, "99.99% (Two Decimal)"],
        ]);
        let newest_first = json!([
            ["Database", null, null],
            ["API", null, null],
            ["Website", null, null],
        ]);
        for (list, expected) in [
            ("incidents", &as_on_the_page),
            ("episodes", &as_on_the_page),
            ("scheduled-maintenance-events", &as_on_the_page),
            ("announcements", &newest_first),
        ] {
            let path = format!("/api/status-page/{list}/{page_id}");
            let answer = send(&router, Method::POST, &path, &[], None).await?;
            assert_eq!(answer.status, StatusCode::OK, "{list}");
            let services: Vec<Value> = answer.json()?["statusPageResources"]
                .as_array()
                .ok_or("no list of resources")?
                .iter()
                .map(|service| {
                    ["displayName", "order", "uptimePercentPrecision"]
                        .map(|key| service[key].clone())
                        .into()
                })
                .collect();
            assert_eq!(&Value::Array(services), expected, "{list}");
        }
        Ok(())
    })
    .await
}

/// Two at one number reach the page the older first, as the Dashboard lists them: the rules that
/// colour its days, of which the first one reached paints a day, its statuses and its states. Its
/// groups and resources at one place come in the order of their IDs, as their numbers say.
#[tokio::test]
async fn of_two_at_one_number_the_older_reaches_the_page_first() -> TestResult {
    postgres(async {
        let (state, store) = common::twin_platform();
        let router = common::router(state);
        let (project, page_id) = (new_id(), new_id());
        store
            .seed_status_page(page(&page_id, &project, "Acme Status"))
            .await?;
        // The older of each two has the higher ID.
        let (older, newer) = ("f0000000", "10000000");
        for (id, days) in [(newer, 1), (older, 9)] {
            let id = format!("{id}{}", &new_id()[8..]);
            let row = |more: Value| {
                let mut row = json!({
                    "_id": id, "projectId": project,
                    "createdAt": iso(Utc::now() - Duration::days(days)),
                });
                if let (Some(row), Some(more)) = (row.as_object_mut(), more.as_object()) {
                    row.extend(more.clone());
                }
                row
            };
            for (table, more) in [
                (
                    "StatusPageHistoryChartBarColorRule",
                    json!({
                        "statusPageId": page_id, "order": 1, "barColor": "#2ecc71",
                        "uptimePercentGreaterThanOrEqualTo": 99,
                    }),
                ),
                (
                    "MonitorStatus",
                    json!({ "name": id, "color": "#2ecc71", "priority": 1 }),
                ),
                (
                    "IncidentState",
                    json!({ "name": id, "color": "#2ecc71", "order": 1 }),
                ),
                (
                    "ScheduledMaintenanceState",
                    json!({ "name": id, "color": "#2ecc71", "order": 1 }),
                ),
                (
                    "StatusPageGroup",
                    json!({ "statusPageId": page_id, "name": id, "order": 1 }),
                ),
                (
                    "StatusPageResource",
                    json!({ "statusPageId": page_id, "displayName": id, "order": 1 }),
                ),
            ] {
                store.seed_row(table, row(more)).await?;
            }
        }
        for (list, key, expected) in [
            (
                "overview",
                "statusPageHistoryChartBarColorRules",
                [older, newer],
            ),
            ("overview", "monitorStatuses", [older, newer]),
            ("overview", "scheduledMaintenanceStates", [older, newer]),
            (
                "scheduled-maintenance-events",
                "scheduledMaintenanceStates",
                [older, newer],
            ),
            ("incidents", "incidentStates", [older, newer]),
            ("episodes", "incidentStates", [older, newer]),
            ("overview", "resourceGroups", [newer, older]),
            ("overview", "statusPageResources", [newer, older]),
            ("incidents", "statusPageResources", [newer, older]),
        ] {
            let path = format!("/api/status-page/{list}/{page_id}");
            let answer = send(&router, Method::POST, &path, &[], None).await?;
            assert_eq!(answer.status, StatusCode::OK, "{list}");
            let answer = answer.json()?;
            let rows = answer[key].as_array().ok_or_else(|| format!("no {key}"))?;
            let ids: Vec<&str> = rows
                .iter()
                .filter_map(|row| row["_id"].as_str()?.get(..8))
                .collect();
            assert_eq!(ids, expected, "{key} of {list}");
        }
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

#[tokio::test]
async fn overview_incidents_episodes_maintenances_and_incident_attachments_match_node() -> TestResult
{
    postgres(async {
        let (state, store) = common::twin_platform();
        let router = common::router(Arc::clone(&state));
        let now = Utc::now();

        let project = new_id();
        let foreign_project = new_id();
        let page_id = new_id();
        let other_page_id = new_id();
        let op_status = new_id();
        let down_status = new_id();
        let mon_id = new_id();
        let foreign_mon_id = new_id();
        let grp_mon_id = new_id();
        let mon_group_id = new_id();
        let res_group_id = new_id();
        let res_id = new_id();
        let grp_res_id = new_id();
        let bar_rule_id = new_id();

        store
            .seed_status_page(page(&page_id, &project, "Acme Status"))
            .await?;
        store
            .seed_status_page(page(&other_page_id, &project, "Other Audience"))
            .await?;
        // Ensure a foreign project exists for cross-project file ownership refusal checks.
        let foreign_page = new_id();
        store
            .seed_status_page(page(&foreign_page, &foreign_project, "Foreign"))
            .await?;

        // Configure full status page switches on PG.
        let pool = store.pg_pool().ok_or("expected pg pool")?.clone();
        sqlx::query(
            r#"UPDATE "StatusPage"
               SET "showIncidentsOnStatusPage" = true,
                   "showEpisodesOnStatusPage" = true,
                   "showScheduledMaintenanceEventsOnStatusPage" = true,
                   "showAnnouncementsOnStatusPage" = true,
                   "groupIncidentsByEpisode" = true,
                   "showRelatedIncidentsOnEpisodes" = true,
                   "showUptimeHistoryInDays" = 7,
                   "onlyShowScopedIncidents" = false
               WHERE "_id" = $1::uuid"#,
        )
        .bind(&page_id)
        .execute(&pool)
        .await?;

        // Seed MonitorStatuses + StatusPageDownMonitorStatus.
        store
            .seed_row(
                "MonitorStatus",
                json!({
                    "_id": op_status, "projectId": project, "name": "Operational",
                    "color": "#2ecc71", "priority": 1, "isOperationalState": true, "isOfflineState": false,
                }),
            )
            .await?;
        store
            .seed_row(
                "MonitorStatus",
                json!({
                    "_id": down_status, "projectId": project, "name": "Offline",
                    "color": "#e74c3c", "priority": 3, "isOperationalState": false, "isOfflineState": true,
                }),
            )
            .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPageDownMonitorStatus" ("statusPageId", "monitorStatusId")
               VALUES ($1::uuid, $2::uuid)"#,
        )
        .bind(&page_id)
        .bind(&down_status)
        .execute(&pool)
        .await?;

        // Seed Monitors + MonitorGroup + StatusPageGroup + StatusPageResources + BarColorRule.
        for (mid, name, status) in [
            (&mon_id, "Public API", &down_status),
            (&foreign_mon_id, "Internal Admin", &op_status),
            (&grp_mon_id, "Worker", &op_status),
        ] {
            store
                .seed_row(
                    "Monitor",
                    json!({
                        "_id": mid, "projectId": project, "name": name,
                        "monitorType": "Website", "currentMonitorStatusId": status,
                        "isArchived": false, "disableActiveMonitoring": false,
                        "firstMeasuredAt": iso(now - Duration::days(3)),
                    }),
                )
                .await?;
        }
        store
            .seed_row(
                "MonitorGroup",
                json!({ "_id": mon_group_id, "projectId": project, "name": "Workers" }),
            )
            .await?;
        store
            .seed_row(
                "MonitorGroupResource",
                json!({
                    "_id": new_id(), "projectId": project,
                    "monitorGroupId": mon_group_id, "monitorId": grp_mon_id,
                }),
            )
            .await?;
        store
            .seed_row(
                "StatusPageGroup",
                json!({
                    "_id": res_group_id, "projectId": project, "statusPageId": page_id,
                    "name": "Core", "order": 1,
                }),
            )
            .await?;
        store
            .seed_row(
                "StatusPageResource",
                json!({
                    "_id": res_id, "projectId": project, "statusPageId": page_id,
                    "statusPageGroupId": res_group_id, "monitorId": mon_id,
                    "displayName": "API", "order": 1,
                    "showStatusHistoryChart": true, "showUptimePercent": true,
                }),
            )
            .await?;
        store
            .seed_row(
                "StatusPageResource",
                json!({
                    "_id": grp_res_id, "projectId": project, "statusPageId": page_id,
                    "monitorGroupId": mon_group_id, "displayName": "Worker Fleet", "order": 2,
                    "showStatusHistoryChart": true, "showUptimePercent": true,
                }),
            )
            .await?;
        store
            .seed_row(
                "StatusPageHistoryChartBarColorRule",
                json!({
                    "_id": bar_rule_id, "projectId": project, "statusPageId": page_id,
                    "uptimePercentGreaterThanOrEqualTo": 99, "barColor": "#2ecc71", "order": 1,
                }),
            )
            .await?;

        // Seed MonitorStatusTimeline spans (operational + offline + paused by Incident).
        let span_start = now - Duration::hours(6);
        store
            .seed_row(
                "MonitorStatusTimeline",
                json!({
                    "_id": new_id(), "projectId": project, "monitorId": mon_id,
                    "monitorStatusId": op_status,
                    "startsAt": iso(span_start), "endsAt": iso(now - Duration::hours(2)),
                    "isMonitoringOff": false,
                }),
            )
            .await?;
        store
            .seed_row(
                "MonitorStatusTimeline",
                json!({
                    "_id": new_id(), "projectId": project, "monitorId": mon_id,
                    "monitorStatusId": down_status,
                    "startsAt": iso(now - Duration::hours(2)), "endsAt": iso(now - Duration::hours(1)),
                    "isMonitoringOff": false,
                }),
            )
            .await?;
        store
            .seed_row(
                "MonitorStatusTimeline",
                json!({
                    "_id": new_id(), "projectId": project, "monitorId": mon_id,
                    "monitorStatusId": op_status,
                    "startsAt": iso(now - Duration::hours(1)), "endsAt": iso(now),
                    "isMonitoringOff": true, "pausedBy": "Incident",
                }),
            )
            .await?;
        store
            .seed_row(
                "MonitorStatusTimeline",
                json!({
                    "_id": new_id(), "projectId": project, "monitorId": grp_mon_id,
                    "monitorStatusId": op_status,
                    "startsAt": iso(span_start), "endsAt": iso(now),
                    "isMonitoringOff": false,
                }),
            )
            .await?;

        // Seed IncidentStates, IncidentSeverity, Incidents, PublicNotes, Episode, Maintenance, Files.
        let created_state = new_id();
        let resolved_state = new_id();
        let sev_id = new_id();
        store
            .seed_row(
                "IncidentState",
                json!({
                    "_id": created_state, "projectId": project, "name": "Investigating",
                    "color": "#e74c3c", "order": 1, "isCreatedState": true, "isResolvedState": false,
                }),
            )
            .await?;
        store
            .seed_row(
                "IncidentState",
                json!({
                    "_id": resolved_state, "projectId": project, "name": "Resolved",
                    "color": "#2ecc71", "order": 2, "isCreatedState": false, "isResolvedState": true,
                }),
            )
            .await?;
        store
            .seed_row(
                "IncidentSeverity",
                json!({
                    "_id": sev_id, "projectId": project, "name": "Major", "color": "#e67e22", "order": 1,
                }),
            )
            .await?;

        let shown_inc = new_id();
        let hidden_pm_inc = new_id();
        let private_inc = new_id();
        let other_scoped_inc = new_id();

        let note_file = new_id();
        let pm_file = new_id();
        let ep_file = new_id();
        let foreign_file = new_id();
        for (fid, owner_proj, name, bytes) in [
            (&note_file, &project, "inc-note.txt", b"note-body".to_vec()),
            (&pm_file, &project, "postmortem.txt", b"pm-body".to_vec()),
            (&ep_file, &project, "episode.txt", b"ep-body".to_vec()),
            (&foreign_file, &foreign_project, "secret.txt", b"secret".to_vec()),
        ] {
            store
                .seed_file(StoredFile {
                    id: fid.clone(),
                    project_id: Some(owner_proj.clone()),
                    name: name.to_string(),
                    file_type: "text/plain".to_string(),
                    bytes,
                })
                .await?;
        }

        for (iid, title, is_priv, show_pm, scoped) in [
            (&shown_inc, "API Outage", false, true, false),
            (&hidden_pm_inc, "Hidden PM Incident", false, false, false),
            (&private_inc, "Secret Internal Incident", true, true, false),
            (&other_scoped_inc, "Other Page Only", false, true, true),
        ] {
            store
                .seed_row(
                    "Incident",
                    json!({
                        "_id": iid, "projectId": project, "title": title,
                        "description": "Details", "currentIncidentStateId": created_state,
                        "incidentSeverityId": sev_id,
                        "isVisibleOnStatusPage": true, "isPrivate": is_priv,
                        "isScopedToStatusPages": scoped,
                        "showPostmortemOnStatusPage": show_pm,
                        "postmortemNote": "Root cause analysis",
                        "postmortemPostedAt": iso(now - Duration::minutes(10)),
                        "declaredAt": iso(now - Duration::hours(1)),
                    }),
                )
                .await?;
            // Link to page monitor (plus foreign_mon_id on shown_inc to test monitor narrowing).
            sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1::uuid, $2::uuid)"#)
                .bind(iid)
                .bind(&mon_id)
                .execute(&pool)
                .await?;
        }
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1::uuid, $2::uuid)"#)
            .bind(&shown_inc)
            .bind(&foreign_mon_id)
            .execute(&pool)
            .await?;
        sqlx::query(r#"INSERT INTO "IncidentStatusPage" ("incidentId", "statusPageId") VALUES ($1::uuid, $2::uuid)"#)
            .bind(&other_scoped_inc)
            .bind(&other_page_id)
            .execute(&pool)
            .await?;

        // Attach postmortem files (including a foreign-project file on shown_inc!).
        for (iid, fid) in [
            (&shown_inc, &pm_file),
            (&shown_inc, &foreign_file),
            (&hidden_pm_inc, &pm_file),
            (&private_inc, &pm_file),
        ] {
            sqlx::query(
                r#"INSERT INTO "IncidentPostmortemAttachmentFile" ("incidentId", "fileId")
                   VALUES ($1::uuid, $2::uuid)"#,
            )
            .bind(iid)
            .bind(fid)
            .execute(&pool)
            .await?;
        }

        // Seed published & draft IncidentPublicNotes + state timeline.
        let pub_note = new_id();
        let draft_note = new_id();
        store
            .seed_row(
                "IncidentPublicNote",
                json!({
                    "_id": new_id(), "projectId": project, "incidentId": shown_inc,
                    "note": "Something is wrong.", "postedAt": iso(now - Duration::minutes(45)),
                    "isPublished": true,
                }),
            )
            .await?;
        store
            .seed_row(
                "IncidentPublicNote",
                json!({
                    "_id": pub_note, "projectId": project, "incidentId": shown_inc,
                    "note": "We are investigating.", "postedAt": iso(now - Duration::minutes(30)),
                    "isPublished": true,
                }),
            )
            .await?;
        store
            .seed_row(
                "IncidentPublicNote",
                json!({
                    "_id": draft_note, "projectId": project, "incidentId": shown_inc,
                    "note": "Unapproved draft", "postedAt": iso(now - Duration::minutes(15)),
                    "isPublished": false,
                }),
            )
            .await?;
        for (nid, fid) in [
            (&pub_note, &note_file),
            (&pub_note, &foreign_file),
            (&draft_note, &note_file),
        ] {
            sqlx::query(
                r#"INSERT INTO "IncidentPublicNoteFile" ("incidentPublicNoteId", "fileId")
                   VALUES ($1::uuid, $2::uuid)"#,
            )
            .bind(nid)
            .bind(fid)
            .execute(&pool)
            .await?;
        }
        store
            .seed_row(
                "IncidentStateTimeline",
                json!({
                    "_id": new_id(), "projectId": project, "incidentId": shown_inc,
                    "incidentStateId": created_state, "startsAt": iso(now - Duration::hours(1)),
                }),
            )
            .await?;

        // Seed Episode + Member + Published/Draft Episode PublicNotes + StateTimeline.
        let ep_id = new_id();
        store
            .seed_row(
                "IncidentEpisode",
                json!({
                    "_id": ep_id, "projectId": project, "title": "Regional Outage Episode",
                    "description": "Grouped outage", "currentIncidentStateId": created_state,
                    "incidentSeverityId": sev_id, "isVisibleOnStatusPage": true,
                    "isPrivate": false, "declaredAt": iso(now - Duration::hours(1)),
                    "episodeNumber": 7,
                }),
            )
            .await?;
        store
            .seed_row(
                "IncidentEpisodeMember",
                json!({
                    "_id": new_id(), "projectId": project,
                    "incidentEpisodeId": ep_id, "incidentId": shown_inc,
                }),
            )
            .await?;
        let ep_pub_note = new_id();
        let ep_draft_note = new_id();
        store
            .seed_row(
                "IncidentEpisodePublicNote",
                json!({
                    "_id": ep_pub_note, "projectId": project, "incidentEpisodeId": ep_id,
                    "note": "Episode update", "postedAt": iso(now - Duration::minutes(20)),
                    "isPublished": true,
                }),
            )
            .await?;
        store
            .seed_row(
                "IncidentEpisodePublicNote",
                json!({
                    "_id": ep_draft_note, "projectId": project, "incidentEpisodeId": ep_id,
                    "note": "Draft episode update", "postedAt": iso(now - Duration::minutes(10)),
                    "isPublished": false,
                }),
            )
            .await?;
        for (nid, fid) in [
            (&ep_pub_note, &ep_file),
            (&ep_pub_note, &foreign_file),
            (&ep_draft_note, &ep_file),
        ] {
            sqlx::query(
                r#"INSERT INTO "IncidentEpisodePublicNoteFile" ("incidentEpisodePublicNoteId", "fileId")
                   VALUES ($1::uuid, $2::uuid)"#,
            )
            .bind(nid)
            .bind(fid)
            .execute(&pool)
            .await?;
        }
        store
            .seed_row(
                "IncidentEpisodeStateTimeline",
                json!({
                    "_id": new_id(), "projectId": project, "incidentEpisodeId": ep_id,
                    "incidentStateId": created_state, "startsAt": iso(now - Duration::hours(1)),
                }),
            )
            .await?;

        // Seed ScheduledMaintenance states + ongoing + hidden events + public note.
        let sm_sched_state = new_id();
        let sm_ongoing_state = new_id();
        store
            .seed_row(
                "ScheduledMaintenanceState",
                json!({
                    "_id": sm_sched_state, "projectId": project, "name": "Scheduled",
                    "color": "#3498db", "order": 1, "isScheduledState": true,
                }),
            )
            .await?;
        store
            .seed_row(
                "ScheduledMaintenanceState",
                json!({
                    "_id": sm_ongoing_state, "projectId": project, "name": "Ongoing",
                    "color": "#f39c12", "order": 2, "isOngoingState": true,
                }),
            )
            .await?;
        let sm_shown = new_id();
        let sm_unpublished = new_id();
        store
            .seed_row(
                "ScheduledMaintenance",
                json!({
                    "_id": sm_shown, "projectId": project, "title": "DB Upgrade",
                    "description": "Rolling upgrade",
                    "currentScheduledMaintenanceStateId": sm_ongoing_state,
                    "startsAt": iso(now - Duration::minutes(30)),
                    "endsAt": iso(now + Duration::hours(1)),
                    "isVisibleOnStatusPage": true,
                    "publishOnStatusPageAt": iso(now - Duration::hours(2)),
                }),
            )
            .await?;
        store
            .seed_row(
                "ScheduledMaintenance",
                json!({
                    "_id": sm_unpublished, "projectId": project, "title": "Future Secret Upgrade",
                    "description": "Not published yet",
                    "currentScheduledMaintenanceStateId": sm_sched_state,
                    "startsAt": iso(now + Duration::hours(2)),
                    "endsAt": iso(now + Duration::hours(3)),
                    "isVisibleOnStatusPage": true,
                    "publishOnStatusPageAt": iso(now + Duration::hours(1)),
                }),
            )
            .await?;
        for sid in [&sm_shown, &sm_unpublished] {
            sqlx::query(
                r#"INSERT INTO "ScheduledMaintenanceStatusPage" ("scheduledMaintenanceId", "statusPageId")
                   VALUES ($1::uuid, $2::uuid)"#,
            )
            .bind(sid)
            .bind(&page_id)
            .execute(&pool)
            .await?;
        }
        store
            .seed_row(
                "ScheduledMaintenancePublicNote",
                json!({
                    "_id": new_id(), "projectId": project, "scheduledMaintenanceId": sm_shown,
                    "note": "Upgrade underway", "postedAt": iso(now - Duration::minutes(20)),
                    "isPublished": true,
                }),
            )
            .await?;

        // 1. OVERVIEW endpoint: full StatusPageAPI payload + Cache-Control + ETag + 304!
        // The uptime window is counted back from the clock in 10-second ticks, so the
        // two requests that follow are held to one instant: a tick boundary falling
        // between them would give the second a new ETag and a 200.
        state.config.set_now(Some(Utc::now()));
        let ov_resp = send(
            &router,
            Method::GET,
            &format!("/api/status-page/overview/{page_id}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(ov_resp.status, StatusCode::OK);
        assert_eq!(
            ov_resp.header("cache-control"),
            Some("public, max-age=10, s-maxage=15, stale-while-revalidate=15")
        );
        let ov_etag = ov_resp.header("etag").ok_or("overview etag")?.to_string();
        let ov_304 = send(
            &router,
            Method::GET,
            &format!("/api/status-page/overview/{page_id}"),
            &[("if-none-match", &ov_etag)],
            None,
        )
        .await?;
        assert_eq!(ov_304.status, StatusCode::NOT_MODIFIED);
        state.config.set_now(None);
        let ov_post = send(
            &router,
            Method::POST,
            &format!("/api/status-page/overview/{page_id}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(ov_post.status, StatusCode::OK);
        assert_eq!(
            ov_post.header("cache-control"),
            Some("no-store, no-cache, must-revalidate")
        );

        let ov = ov_resp.json()?;
        assert_eq!(ov["incidentListMode"], "GroupedByEpisode");
        assert_eq!(ov["overallStatus"]["name"], "Offline");
        // Internal statusPage columns stripped.
        assert!(ov["statusPage"].get("projectId").is_none());
        assert!(ov["statusPage"].get("onlyShowScopedIncidents").is_none());
        // Resource groups, resources, monitor statuses, bar rules, monitorsInGroup, current statuses.
        assert_eq!(ov["resourceGroups"].as_array().map(Vec::len), Some(1));
        assert_eq!(ov["statusPageResources"].as_array().map(Vec::len), Some(2));
        assert!(ov["statusPageResources"][0]["monitor"].get("firstMeasuredAt").is_none());
        assert_eq!(ov["monitorStatuses"].as_array().map(Vec::len), Some(2));
        assert_eq!(ov["statusPageHistoryChartBarColorRules"].as_array().map(Vec::len), Some(1));
        assert_eq!(ov["monitorsInGroup"][&mon_group_id][0], oid(&grp_mon_id));
        assert_eq!(ov["monitorGroupCurrentStatuses"][&mon_group_id], oid(&op_status));
        // MonitorStatusTimeline entries are included on overview for status page rendering (#14445 / StatusPagePublic).
        let timelines = ov["monitorStatusTimelines"]
            .as_array()
            .ok_or("monitorStatusTimelines array")?;
        assert!(
            timelines.iter().any(|row| row["monitorId"] == oid(&mon_id)),
            "expected monitorStatusTimelines to contain monitor {mon_id}, got {timelines:?}"
        );
        // Uptime daily aggregates populated from MonitorStatusTimeline!
        let mon_agg = ov["uptimeDailyAggregate"]["monitors"]
            .as_array()
            .ok_or("uptime monitors")?;
        let api_entry = mon_agg
            .iter()
            .find(|m| m["monitorId"] == mon_id)
            .ok_or("api monitor in uptimeDailyAggregate")?;
        let total_covered: f64 = api_entry["buckets"]
            .as_array()
            .ok_or("buckets")?
            .iter()
            .filter_map(|b| b["coveredSeconds"].as_f64())
            .sum();
        assert!(total_covered > 17_000.0, "expected ~5h coveredSeconds, got {total_covered}");
        // The hour an incident paused the monitor, summed over the days it falls on: in the
        // first hour of a day it is split between that day's bucket and the day before's.
        let paused_by_incident: f64 = api_entry["buckets"]
            .as_array()
            .ok_or("buckets")?
            .iter()
            .filter(|b| b["pausedBy"] == "Incident")
            .filter_map(|b| b["pausedSeconds"].as_f64())
            .sum();
        assert!(
            paused_by_incident > 3500.0,
            "expected ~1h pausedSeconds by Incident in uptimeDailyAggregate, got {paused_by_incident}"
        );
        assert!(ov["monitorGroupUptimeDailyAggregate"]["monitorGroups"]
            .as_array()
            .is_some_and(|arr| !arr.is_empty()));
        assert!(ov["monitorGroupMergedDowntime"][&mon_group_id]["coveredSeconds"]
            .as_f64()
            .unwrap_or(0.0) > 20_000.0);

        // Active incidents: only shown_inc & hidden_pm_inc (never private_inc or other_scoped_inc).
        let active_incs = ov["activeIncidents"].as_array().ok_or("activeIncidents")?;
        assert_eq!(active_incs.len(), 2);
        assert!(active_incs.iter().all(|i| i["_id"] != private_inc && i["_id"] != other_scoped_inc));
        // Only published notes of an incident are given, the newest first.
        let notes = |answer: &Value| -> Vec<String> {
            answer["incidentPublicNotes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|note| note["note"].as_str().map(str::to_string))
                .collect()
        };
        let newest_first = ["We are investigating.", "Something is wrong."];
        assert_eq!(notes(&ov), newest_first);
        assert_eq!(ov["activeEpisodes"].as_array().map(Vec::len), Some(1));
        assert_eq!(ov["episodePublicNotes"].as_array().map(Vec::len), Some(1));
        assert_eq!(ov["scheduledMaintenanceEvents"].as_array().map(Vec::len), Some(1));
        assert_eq!(ov["scheduledMaintenanceEvents"][0]["_id"], sm_shown);
        // The uptime history names an episode's incidents while the page shows them there,
        let titles = |overview: &Value| -> Vec<String> {
            overview["timelineIncidents"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|incident| incident["title"].as_str().map(str::to_string))
                .collect()
        };
        assert!(titles(&ov).contains(&"API Outage".to_string()), "{:?}", titles(&ov));
        assert_eq!(ov["timelineEpisodes"], json!([]));
        // the episode in their place while it hides them, and only episodes on a page that
        // shows no incidents: when and where, and never which incident it was.
        for (column, left) in [
            ("showRelatedIncidentsOnEpisodes", vec!["Hidden PM Incident".to_string()]),
            ("showIncidentsOnStatusPage", Vec::new()),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "StatusPage" SET "{column}" = false WHERE "_id" = $1::uuid"#
            )))
            .bind(&page_id)
            .execute(&pool)
            .await?;
            let hiding = send(
                &router,
                Method::GET,
                &format!("/api/status-page/overview/{page_id}"),
                &[],
                None,
            )
            .await?
            .json()?;
            assert_eq!(titles(&hiding), left, "{column}");
            let episodes = hiding["timelineEpisodes"].as_array().ok_or("episodes")?;
            assert_eq!(episodes.len(), 1, "{column}");
            assert_eq!(episodes[0]["_id"], ep_id, "{column}");
            assert!(episodes[0]["title"].is_string() && episodes[0]["incidentSeverity"].is_object());
            let of_episode = episodes[0]["incidents"].as_array().ok_or("incidents")?;
            assert!(!of_episode.is_empty(), "{column}");
            for incident in of_episode {
                assert!(incident["declaredAt"].is_object() || incident["declaredAt"].is_string());
                assert_eq!(incident["monitors"], json!([{ "_id": mon_id }]));
                assert!(incident.get("_id").is_none() && incident.get("title").is_none());
            }
        }
        sqlx::query(
            r#"UPDATE "StatusPage" SET "showRelatedIncidentsOnEpisodes" = true,
                   "showIncidentsOnStatusPage" = true WHERE "_id" = $1::uuid"#,
        )
        .bind(&page_id)
        .execute(&pool)
        .await?;

        // 2. INCIDENTS list & item routes: postmortem stripping, monitor narrowing, partOfEpisodes.
        let inc_list = send(
            &router,
            Method::GET,
            &format!("/api/status-page/incidents/{page_id}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(inc_list.status, StatusCode::OK);
        let inc_json = inc_list.json()?;
        assert_eq!(notes(&inc_json), newest_first);
        assert_eq!(inc_json["historyInDays"], 14);
        assert_eq!(inc_json["incidentListMode"], "GroupedByEpisode");
        let incs = inc_json["incidents"].as_array().ok_or("incidents")?;
        assert_eq!(incs.len(), 2);
        let shown_item = incs.iter().find(|i| i["_id"] == shown_inc).ok_or("shown_inc")?;
        // foreign_mon_id MUST NOT leak in monitors array!
        assert_eq!(shown_item["monitors"], json!([{ "_id": mon_id }]));
        assert_eq!(shown_item["postmortemNote"], "Root cause analysis");
        let hidden_pm_item = incs.iter().find(|i| i["_id"] == hidden_pm_inc).ok_or("hidden_pm")?;
        assert!(hidden_pm_item.get("postmortemNote").is_none());
        assert!(hidden_pm_item.get("postmortemAttachments").is_none());

        let inc_detail = send(
            &router,
            Method::GET,
            &format!("/api/status-page/incidents/{page_id}/{shown_inc}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(inc_detail.status, StatusCode::OK);
        let detail_json = inc_detail.json()?;
        assert_eq!(notes(&detail_json), newest_first);
        assert_eq!(
            detail_json["partOfEpisodes"],
            json!([{ "_id": ep_id, "title": "Regional Outage Episode" }])
        );

        // 3. EPISODES list & item routes.
        let ep_list = send(
            &router,
            Method::GET,
            &format!("/api/status-page/episodes/{page_id}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(ep_list.status, StatusCode::OK);
        let ep_json = ep_list.json()?;
        assert_eq!(ep_json["episodes"].as_array().map(Vec::len), Some(1));
        assert_eq!(ep_json["episodes"][0]["monitors"], json!([{ "_id": mon_id }]));
        assert_eq!(ep_json["episodes"][0]["incidents"].as_array().map(Vec::len), Some(1));
        assert_eq!(ep_json["episodePublicNotes"].as_array().map(Vec::len), Some(1));

        // 4. SCHEDULED MAINTENANCE list route.
        let sm_list = send(
            &router,
            Method::GET,
            &format!("/api/status-page/scheduled-maintenance-events/{page_id}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(sm_list.status, StatusCode::OK);
        let sm_json = sm_list.json()?;
        assert_eq!(sm_json["scheduledMaintenanceEvents"].as_array().map(Vec::len), Some(1));
        assert_eq!(sm_json["scheduledMaintenanceEventsPublicNotes"].as_array().map(Vec::len), Some(1));

        // 5. ALL THREE INCIDENT ATTACHMENT ROUTES: allowed vs refused!
        let ok_note_att = send(
            &router,
            Method::GET,
            &format!("/api/status-page/incident-public-note/attachment/{page_id}/{shown_inc}/{pub_note}/{note_file}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(ok_note_att.status, StatusCode::OK);
        assert_eq!(ok_note_att.body, b"note-body");
        assert!(ok_note_att.header("cache-control").unwrap_or("").contains("no-store"));

        let ok_ep_att = send(
            &router,
            Method::GET,
            &format!("/api/status-page/incident-episode-public-note/attachment/{page_id}/{ep_id}/{ep_pub_note}/{ep_file}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(ok_ep_att.status, StatusCode::OK);
        assert_eq!(ok_ep_att.body, b"ep-body");

        // Regression (#21745): hiding the episode's member incidents removes the episode from the
        // list, but its direct item link and public-note attachments stay served while the episode
        // itself is visible and the member incident is not private.
        sqlx::query(
            r#"UPDATE "Incident" SET "isVisibleOnStatusPage" = false WHERE "_id" = $1::uuid"#,
        )
        .bind(&shown_inc)
        .execute(&pool)
        .await?;
        let hidden_ep_list = send(
            &router,
            Method::GET,
            &format!("/api/status-page/episodes/{page_id}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(hidden_ep_list.status, StatusCode::OK);
        assert_eq!(
            hidden_ep_list.json()?["episodes"].as_array().map(Vec::len),
            Some(0)
        );
        let hidden_ep_item = send(
            &router,
            Method::GET,
            &format!("/api/status-page/episodes/{page_id}/{ep_id}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(hidden_ep_item.status, StatusCode::OK);
        assert_eq!(
            hidden_ep_item.json()?["episodePublicNotes"]
                .as_array()
                .map(Vec::len),
            Some(1)
        );
        let hidden_inc_ep_att = send(
            &router,
            Method::GET,
            &format!("/api/status-page/incident-episode-public-note/attachment/{page_id}/{ep_id}/{ep_pub_note}/{ep_file}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(hidden_inc_ep_att.status, StatusCode::OK);
        assert_eq!(hidden_inc_ep_att.body, b"ep-body");

        // Private member incidents must still block the episode's attachment.
        sqlx::query(r#"UPDATE "Incident" SET "isPrivate" = true WHERE "_id" = $1::uuid"#)
            .bind(&shown_inc)
            .execute(&pool)
            .await?;
        let private_inc_ep_att = send(
            &router,
            Method::GET,
            &format!("/api/status-page/incident-episode-public-note/attachment/{page_id}/{ep_id}/{ep_pub_note}/{ep_file}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(private_inc_ep_att.status, StatusCode::NOT_FOUND);
        sqlx::query(
            r#"UPDATE "Incident" SET "isVisibleOnStatusPage" = true, "isPrivate" = false WHERE "_id" = $1::uuid"#,
        )
        .bind(&shown_inc)
        .execute(&pool)
        .await?;

        let ok_pm_att = send(
            &router,
            Method::GET,
            &format!("/api/status-page/incident/postmortem/attachment/{page_id}/{shown_inc}/{pm_file}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(ok_pm_att.status, StatusCode::OK);
        assert_eq!(ok_pm_att.body, b"pm-body");

        // Refused cases: draft notes, hidden postmortem, private incident, foreign-project file!
        for refused_uri in [
            format!("/api/status-page/incident-public-note/attachment/{page_id}/{shown_inc}/{draft_note}/{note_file}"),
            format!("/api/status-page/incident-public-note/attachment/{page_id}/{shown_inc}/{pub_note}/{foreign_file}"),
            format!("/api/status-page/incident-episode-public-note/attachment/{page_id}/{ep_id}/{ep_draft_note}/{ep_file}"),
            format!("/api/status-page/incident-episode-public-note/attachment/{page_id}/{ep_id}/{ep_pub_note}/{foreign_file}"),
            format!("/api/status-page/incident/postmortem/attachment/{page_id}/{hidden_pm_inc}/{pm_file}"),
            format!("/api/status-page/incident/postmortem/attachment/{page_id}/{private_inc}/{pm_file}"),
            format!("/api/status-page/incident/postmortem/attachment/{page_id}/{shown_inc}/{foreign_file}"),
        ] {
            let resp = send(&router, Method::GET, &refused_uri, &[], None).await?;
            assert_eq!(resp.status, StatusCode::NOT_FOUND, "expected 404 for {refused_uri}");
        }

        // Flip onlyShowScopedIncidents = true -> unscoped shown_inc is now hidden & attachments 404!
        sqlx::query(r#"UPDATE "StatusPage" SET "onlyShowScopedIncidents" = true WHERE "_id" = $1::uuid"#)
            .bind(&page_id)
            .execute(&pool)
            .await?;
        let scoped_incs = send(
            &router,
            Method::GET,
            &format!("/api/status-page/incidents/{page_id}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(scoped_incs.status, StatusCode::OK);
        assert_eq!(scoped_incs.json()?["incidents"].as_array().map(Vec::len), Some(0));
        let scoped_att = send(
            &router,
            Method::GET,
            &format!("/api/status-page/incident-public-note/attachment/{page_id}/{shown_inc}/{pub_note}/{note_file}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(scoped_att.status, StatusCode::NOT_FOUND);

        Ok(())
    })
    .await
}

/// The days a status page shows when read in `zone` (`?timezone=...`), as
/// `(bucketStart, bucketEnd, daySeconds)`.
type Days = Vec<(String, String, f64)>;

/// A status page read in British Columbia (`?timezone=America/Vancouver`) starts each day at
/// 07:00 UTC, midnight there, after 2026-11-01 too, and that day is 24 hours long: the zone
/// stays on UTC-7 from then (tzdata 2026b; #9999, #14528). With the 2025b data the server
/// had, 2026-11-01 was 25 hours and the days after it started at 08:00 UTC, as Los Angeles's
/// still do.
#[tokio::test]
async fn a_status_page_read_in_british_columbia_starts_its_days_at_its_midnight() -> TestResult {
    postgres(async {
        let (_state, store) = common::twin_platform();
        let pool = store.pool().ok_or("a PostgreSQL run")?.clone();
        let (project, operational, monitor) = (new_id(), new_id(), new_id());
        store
            .seed_row(
                "MonitorStatus",
                json!({
                    "_id": operational, "projectId": project, "name": "Operational",
                    "color": "#2ecc71", "priority": 1, "isOperationalState": true,
                    "isOfflineState": false,
                }),
            )
            .await?;
        store
            .seed_row(
                "Monitor",
                json!({
                    "_id": monitor, "projectId": project, "name": "API",
                    "monitorType": "Manual", "currentMonitorStatusId": operational,
                }),
            )
            .await?;
        store
            .seed_row(
                "MonitorStatusTimeline",
                json!({
                    "projectId": project, "monitorId": monitor, "monitorStatusId": operational,
                    "startsAt": "2026-10-01T00:00:00.000Z", "isMonitoringOff": false,
                }),
            )
            .await?;

        let days = |zone: &'static str, start: &'static str, end: &'static str| {
            let pool = pool.clone();
            let (monitor, operational) = (monitor.clone(), operational.clone());
            async move {
                let history = compute_uptime_history(
                    &pool,
                    &UptimeHistoryQuery {
                        monitor_ids: &[Uuid::parse_str(&monitor)?],
                        monitor_groups: &[],
                        merged_downtime_group_ids: &HashSet::new(),
                        ranked_status_ids: &[Uuid::parse_str(&operational)?],
                        downtime_status_ids: &HashSet::new(),
                        service_hours: None,
                        start: DateTime::parse_from_rfc3339(start)?.with_timezone(&Utc),
                        end: DateTime::parse_from_rfc3339(end)?.with_timezone(&Utc),
                        requested_timezone: Some(zone),
                    },
                )
                .await?;
                let aggregate = history.uptime_daily_aggregate;
                assert_eq!(aggregate["timezone"], zone);
                let days: Days = aggregate["monitors"][0]["buckets"]
                    .as_array()
                    .ok_or("no days")?
                    .iter()
                    .map(|day| {
                        (
                            day["bucketStart"].as_str().unwrap_or_default().to_string(),
                            day["bucketEnd"].as_str().unwrap_or_default().to_string(),
                            day["daySeconds"].as_f64().unwrap_or_default(),
                        )
                    })
                    .collect();
                // Up all day, every day.
                assert!(aggregate["monitors"][0]["buckets"]
                    .as_array()
                    .is_some_and(|all| all
                        .iter()
                        .all(|day| day["coveredSeconds"] == day["daySeconds"])));
                Ok::<Days, Box<dyn std::error::Error + Send + Sync>>(days)
            }
        };
        let day =
            |start: &str, end: &str, seconds: f64| (start.to_string(), end.to_string(), seconds);

        for zone in ["America/Vancouver", "Canada/Pacific"] {
            assert_eq!(
                days(zone, "2026-10-31T07:00:00Z", "2026-11-03T07:00:00Z").await?,
                vec![
                    day(
                        "2026-10-31T07:00:00.000Z",
                        "2026-11-01T07:00:00.000Z",
                        86_400.0
                    ),
                    day(
                        "2026-11-01T07:00:00.000Z",
                        "2026-11-02T07:00:00.000Z",
                        86_400.0
                    ),
                    day(
                        "2026-11-02T07:00:00.000Z",
                        "2026-11-03T07:00:00.000Z",
                        86_400.0
                    ),
                ],
                "{zone}"
            );
        }
        assert_eq!(
            days(
                "America/Los_Angeles",
                "2026-10-31T07:00:00Z",
                "2026-11-03T08:00:00Z"
            )
            .await?,
            vec![
                day(
                    "2026-10-31T07:00:00.000Z",
                    "2026-11-01T07:00:00.000Z",
                    86_400.0
                ),
                day(
                    "2026-11-01T07:00:00.000Z",
                    "2026-11-02T08:00:00.000Z",
                    90_000.0
                ),
                day(
                    "2026-11-02T08:00:00.000Z",
                    "2026-11-03T08:00:00.000Z",
                    86_400.0
                ),
            ]
        );
        Ok(())
    })
    .await
}

/// "Show history in days" takes any number, such as 999999999 for "for ever": the page shows all
/// there is.
#[tokio::test]
async fn a_history_of_any_number_of_days_is_shown() -> TestResult {
    postgres(async {
        let (state, store) = common::twin_platform();
        let router = common::router(state);
        let world = seed_announcements(&store).await?;
        let pool = store.pool().ok_or("a database")?;
        sqlx::query(
            r#"UPDATE "StatusPage"
               SET "showIncidentHistoryInDays" = $2, "showEpisodeHistoryInDays" = $2,
                   "showAnnouncementHistoryInDays" = $2, "showScheduledEventHistoryInDays" = $2,
                   "showUptimeHistoryInDays" = $2, "reportDataInDays" = $2,
                   "showIncidentsOnStatusPage" = TRUE, "showEpisodesOnStatusPage" = TRUE
               WHERE _id = $1"#,
        )
        .bind(Uuid::parse_str(&world.page)?)
        .bind(i32::MAX)
        .execute(pool)
        .await?;

        for list in [
            "overview",
            "incidents",
            "episodes",
            "announcements",
            "scheduled-maintenance-events",
        ] {
            let uri = format!("/api/status-page/{list}/{}", world.page);
            let answer = send(&router, Method::POST, &uri, &[], None).await?;
            assert_eq!(answer.status, StatusCode::OK, "{list}");
            if list == "announcements" {
                let titles: Vec<Value> = answer.json()?["announcements"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|announcement| announcement["title"].clone())
                    .collect();
                assert_eq!(titles, ["Maintenance window moved", "Old news"]);
            }
        }
        // What the page's summary, badges and feeds are made from.
        store.status_page_content(&world.page).await?;
        Ok(())
    })
    .await
}

/// A private incident brings no episode onto a status page: one that holds nothing else is in no
/// answer about the page, and is not found by its link. One that is only hidden from status pages
/// has the link open, which names neither, and the lists show the episode once it holds an
/// incident that they show.
#[tokio::test]
async fn a_private_incident_brings_no_episode_onto_a_page() -> TestResult {
    postgres(async {
        let (state, store) = common::twin_platform();
        let router = common::router(state);
        let world = seed_announcements(&store).await?;
        let pool = store.pool().ok_or("a database")?;
        sqlx::query(
            r#"UPDATE "StatusPage"
               SET "showIncidentsOnStatusPage" = TRUE, "showEpisodesOnStatusPage" = TRUE
               WHERE _id = $1"#,
        )
        .bind(Uuid::parse_str(&world.page)?)
        .execute(pool)
        .await?;
        let (open, severity, episode) = (new_id(), new_id(), new_id());
        let state = json!({
            "_id": open, "projectId": world.project, "name": "Investigating",
            "color": "#e74c3c", "order": 1, "isCreatedState": true, "isResolvedState": false,
        });
        store.seed_row("IncidentState", state).await?;
        let major = json!({
            "_id": severity, "projectId": world.project, "name": "Major",
            "color": "#e67e22", "order": 1,
        });
        store.seed_row("IncidentSeverity", major).await?;
        let grouped = json!({
            "_id": episode, "projectId": world.project,
            "title": "Private incident on Checkout", "episodeNumber": 7,
            "currentIncidentStateId": open, "incidentSeverityId": severity,
            "isVisibleOnStatusPage": true, "isPrivate": false, "declaredAt": iso(world.now),
        });
        store.seed_row("IncidentEpisode", grouped).await?;

        // As they join the episode, one after the other: whether the page's lists show it then,
        // and whether its link opens it.
        let (private, hidden) = ("The laptop of a director", "A drill");
        for (title, is_private, is_visible, is_listed, is_opened) in [
            (private, true, true, false, false),
            (hidden, false, false, false, true),
            ("Checkout is down", false, true, true, true),
        ] {
            let incident = new_id();
            let joined = json!({
                "_id": incident, "projectId": world.project, "title": title,
                "currentIncidentStateId": open, "incidentSeverityId": severity,
                "isPrivate": is_private, "isVisibleOnStatusPage": is_visible,
                "isScopedToStatusPages": false, "declaredAt": iso(world.now),
            });
            store.seed_row("Incident", joined).await?;
            let on = json!({ "incidentId": incident, "monitorId": world.monitor });
            store.seed_row("IncidentMonitor", on).await?;
            let member = json!({
                "projectId": world.project, "incidentEpisodeId": episode, "incidentId": incident,
            });
            store.seed_row("IncidentEpisodeMember", member).await?;

            for (list, episodes) in [("overview", "activeEpisodes"), ("episodes", "episodes")] {
                let uri = format!("/api/status-page/{list}/{}", world.page);
                let answer = send(&router, Method::POST, &uri, &[], None).await?;
                let shown = answer.json()?[episodes].as_array().map(Vec::len);
                assert_eq!(shown, Some(usize::from(is_listed)), "{list}: {title}");
            }
            let uri = format!("/api/status-page/episodes/{}/{episode}", world.page);
            let answer = send(&router, Method::POST, &uri, &[], None).await?;
            let status = if is_opened {
                StatusCode::OK
            } else {
                StatusCode::NOT_FOUND
            };
            assert_eq!(answer.status, status, "{title}");
            let said = answer.json()?.to_string();
            assert!(!said.contains(private) && !said.contains(hidden), "{said}");
            // What the page's summary, badges and feeds are made from.
            let content = store.status_page_content(&world.page).await?;
            assert_eq!(content.episodes.len(), usize::from(is_listed), "{title}");
        }
        Ok(())
    })
    .await
}

/// An incident is on a page that shows what it is about, when its own switch says so: one whose
/// switch was never set is hidden, as Node read it, and one that is limited to the page still has
/// to be about something on it. The page's lists, its overview and the incident's own link agree,
/// and so do the episodes that hold them.
#[tokio::test]
async fn an_incident_is_on_a_page_by_its_switch_and_by_what_it_is_about() -> TestResult {
    postgres(async {
        let (state, store) = common::twin_platform();
        let router = common::router(state);
        let world = seed_announcements(&store).await?;
        let pool = store.pool().ok_or("a database")?;
        sqlx::query(
            r#"UPDATE "StatusPage"
               SET "showIncidentsOnStatusPage" = TRUE, "showEpisodesOnStatusPage" = TRUE
               WHERE _id = $1"#,
        )
        .bind(Uuid::parse_str(&world.page)?)
        .execute(pool)
        .await?;
        let (open, severity, printer) = (new_id(), new_id(), new_id());
        let state = json!({
            "_id": open, "projectId": world.project, "name": "Investigating",
            "color": "#e74c3c", "order": 1, "isCreatedState": true, "isResolvedState": false,
        });
        store.seed_row("IncidentState", state).await?;
        let major = json!({
            "_id": severity, "projectId": world.project, "name": "Major",
            "color": "#e67e22", "order": 1,
        });
        store.seed_row("IncidentSeverity", major).await?;
        let not_on_the_page = json!({
            "_id": printer, "projectId": world.project, "name": "Office printer",
            "monitorType": "Manual", "currentMonitorStatusId": world.operational,
        });
        store.seed_row("Monitor", not_on_the_page).await?;

        for (title, switch, is_limited, monitor, is_shown) in [
            ("Nobody said", Value::Null, false, &world.monitor, false),
            ("Said no", json!(false), false, &world.monitor, false),
            ("Paper jam", json!(true), true, &printer, false),
            ("Checkout is slow", json!(true), true, &world.monitor, true),
            ("Checkout is down", json!(true), false, &world.monitor, true),
        ] {
            let (incident, episode) = (new_id(), new_id());
            let declared = json!({
                "_id": incident, "projectId": world.project, "title": title,
                "currentIncidentStateId": open, "incidentSeverityId": severity,
                "isPrivate": false, "isVisibleOnStatusPage": switch,
                "isScopedToStatusPages": is_limited, "declaredAt": iso(world.now),
            });
            store.seed_row("Incident", declared).await?;
            let on = json!({ "incidentId": incident, "monitorId": monitor });
            store.seed_row("IncidentMonitor", on).await?;
            if is_limited {
                let to = json!({ "incidentId": incident, "statusPageId": world.page });
                store.seed_row("IncidentStatusPage", to).await?;
            }
            let grouped = json!({
                "_id": episode, "projectId": world.project, "title": format!("{title} again"),
                "currentIncidentStateId": open, "incidentSeverityId": severity,
                "isVisibleOnStatusPage": true, "isPrivate": false, "declaredAt": iso(world.now),
            });
            store.seed_row("IncidentEpisode", grouped).await?;
            let member = json!({
                "projectId": world.project, "incidentEpisodeId": episode, "incidentId": incident,
            });
            store.seed_row("IncidentEpisodeMember", member).await?;

            let page = &world.page;
            for (route, shown, id) in [
                (format!("overview/{page}"), "activeIncidents", &incident),
                (format!("incidents/{page}"), "incidents", &incident),
                (
                    format!("incidents/{page}/{incident}"),
                    "incidents",
                    &incident,
                ),
                (format!("overview/{page}"), "activeEpisodes", &episode),
                (format!("episodes/{page}"), "episodes", &episode),
            ] {
                let uri = format!("/api/status-page/{route}");
                let answer = send(&router, Method::POST, &uri, &[], None).await?.json()?;
                let rows = answer[shown].as_array().ok_or("no list")?;
                let is_listed = rows.iter().any(|row| row["_id"] == **id);
                assert_eq!(is_listed, is_shown, "{title}: {shown} of {route}");
            }
            // So does the older reader of a page's contents.
            let content = store.status_page_content(&world.page).await?;
            for (rows, id) in [
                (&content.incidents, &incident),
                (&content.episodes, &episode),
            ] {
                let is_listed = rows.iter().any(|row| row["_id"] == **id);
                assert_eq!(is_listed, is_shown, "{title}");
            }
        }
        Ok(())
    })
    .await
}

/// The days a page's list of episodes reaches back are about what is over. An episode that is
/// still open is listed however old its incidents are, with them, as the overview shows it. Node
/// left it out.
#[tokio::test]
async fn an_open_episode_is_listed_however_old_its_incidents_are() -> TestResult {
    postgres(async {
        let (state, store) = common::twin_platform();
        let router = common::router(state);
        let world = seed_announcements(&store).await?;
        let pool = store.pool().ok_or("a database")?;
        let page = Uuid::parse_str(&world.page)?;
        sqlx::query(
            r#"UPDATE "StatusPage"
               SET "showIncidentsOnStatusPage" = TRUE, "showEpisodesOnStatusPage" = TRUE,
                   "groupIncidentsByEpisode" = TRUE, "showRelatedIncidentsOnEpisodes" = TRUE,
                   "showEpisodeHistoryInDays" = 14
               WHERE _id = $1"#,
        )
        .bind(page)
        .execute(pool)
        .await?;
        let (open, resolved, severity, printer) = (new_id(), new_id(), new_id(), new_id());
        for (id, name, order, is_resolved) in [
            (&open, "Investigating", 1, false),
            (&resolved, "Resolved", 2, true),
        ] {
            let state = json!({
                "_id": id, "projectId": world.project, "name": name, "color": "#e74c3c",
                "order": order, "isCreatedState": !is_resolved, "isResolvedState": is_resolved,
            });
            store.seed_row("IncidentState", state).await?;
        }
        let major = json!({
            "_id": severity, "projectId": world.project, "name": "Major",
            "color": "#e67e22", "order": 1,
        });
        store.seed_row("IncidentSeverity", major).await?;
        let not_on_the_page = json!({
            "_id": printer, "projectId": world.project, "name": "Office printer",
            "monitorType": "Manual", "currentMonitorStatusId": world.operational,
        });
        store.seed_row("Monitor", not_on_the_page).await?;

        // The state of an episode and the service it is on, and how many days ago it and its
        // latest incident were declared.
        for (number, (title, state, monitor, days_ago, latest_days_ago)) in [
            ("Slow checkout", &open, &world.monitor, 40, 39),
            ("Slow search", &open, &world.monitor, 60, 3),
            ("Failed payments", &resolved, &world.monitor, 4, 3),
            ("Old outage", &resolved, &world.monitor, 40, 39),
            ("Paper jam", &open, &printer, 40, 39),
        ]
        .into_iter()
        .enumerate()
        {
            let (episode, incident) = (new_id(), new_id());
            let declared = iso(world.now - Duration::days(days_ago));
            let grouped = json!({
                "_id": episode, "projectId": world.project, "title": title,
                "episodeNumber": number + 1, "currentIncidentStateId": state,
                "incidentSeverityId": severity, "isVisibleOnStatusPage": true,
                "isPrivate": false, "declaredAt": declared, "createdAt": declared,
            });
            store.seed_row("IncidentEpisode", grouped).await?;
            let declared = iso(world.now - Duration::days(latest_days_ago));
            let joined = json!({
                "_id": incident, "projectId": world.project, "title": format!("{title} again"),
                "currentIncidentStateId": state, "incidentSeverityId": severity,
                "isPrivate": false, "isVisibleOnStatusPage": true,
                "isScopedToStatusPages": false, "declaredAt": declared, "createdAt": declared,
            });
            store.seed_row("Incident", joined).await?;
            let on = json!({ "incidentId": incident, "monitorId": monitor });
            store.seed_row("IncidentMonitor", on).await?;
            let member = json!({
                "projectId": world.project, "incidentEpisodeId": episode, "incidentId": incident,
            });
            store.seed_row("IncidentEpisodeMember", member).await?;
        }

        let uri = |list: &str| format!("/api/status-page/{list}/{}", world.page);
        let open_ones = ["Slow checkout", "Slow search"];
        for (list, episodes, over) in [
            ("episodes", "episodes", Some("Failed payments")),
            ("overview", "activeEpisodes", None),
        ] {
            let answer = send(&router, Method::POST, &uri(list), &[], None).await?;
            let answer = answer.json()?;
            let shown: Vec<Value> = (answer[episodes].as_array().into_iter().flatten())
                .map(|episode| json!([episode["title"], episode["incidents"][0]["title"]]))
                .collect();
            let expected: Vec<Value> = (over.into_iter().chain(open_ones))
                .map(|title| json!([title, format!("{title} again")]))
                .collect();
            assert_eq!(shown, expected, "{list}");
        }

        // A page that asks for the incidents scoped to it has none of them.
        let scoped = r#"UPDATE "StatusPage" SET "onlyShowScopedIncidents" = TRUE WHERE _id = $1"#;
        sqlx::query(scoped).bind(page).execute(pool).await?;
        let answer = send(&router, Method::POST, &uri("episodes"), &[], None).await?;
        assert_eq!(answer.json()?["episodes"], json!([]));
        Ok(())
    })
    .await
}

/// A maintenance event shows on the pages it names and on no other. That a public page shows a
/// monitor of the event, itself or in a group, tells its visitors nothing of an event for a
/// private page, for another page or for no page: not in the overview with its timeline, the
/// summary, the list or by the event's ID.
#[tokio::test]
async fn a_maintenance_event_shows_on_no_page_that_it_does_not_name() -> TestResult {
    postgres(async {
        let (state, store) = common::twin_platform();
        let router = common::router(state);
        let world = seed_announcements(&store).await?;
        let staff_page = new_id();
        store
            .seed_status_page(StatusPageRecord {
                is_public: false,
                ..page(&staff_page, &world.project, "Staff")
            })
            .await?;
        sqlx::query(
            r#"UPDATE "StatusPage"
               SET "showScheduledMaintenanceEventsOnStatusPage" = TRUE,
                   "showScheduledEventHistoryInDays" = 30"#,
        )
        .execute(store.pool().ok_or("a database")?)
        .await?;

        // Upcoming, ongoing and ended work on both monitors of the public page; that for its
        // customers on the first of them alone.
        let mut of_customers = Vec::new();
        let mut of_others = Vec::new();
        for (order, name, starts_in_hours) in [(1, "Planned", 24), (2, "Ongoing", -1), (3, "Done", -24)]
        {
            let state = new_id();
            let row = json!({
                "_id": state, "projectId": world.project, "name": name, "color": "#f39c12",
                "order": order, "isScheduledState": order == 1, "isOngoingState": order == 2,
                "isEndedState": order == 3, "isResolvedState": order == 3,
            });
            store.seed_row("ScheduledMaintenanceState", row).await?;
            for (whom, named) in [
                ("customers", Some(&world.page)),
                ("staff", Some(&staff_page)),
                ("somebody else", Some(&world.other_page)),
                ("nobody", None),
            ] {
                let event = new_id();
                let starts_at = world.now + Duration::hours(starts_in_hours);
                let row = json!({
                    "_id": event, "projectId": world.project, "title": format!("{name} for {whom}"),
                    "description": format!("What {whom} should know"), "isVisibleOnStatusPage": true,
                    "currentScheduledMaintenanceStateId": state, "startsAt": iso(starts_at),
                    "endsAt": iso(starts_at + Duration::hours(3)),
                });
                store.seed_row("ScheduledMaintenance", row).await?;
                if let Some(page) = named {
                    let row = json!({ "scheduledMaintenanceId": event, "statusPageId": page });
                    store.seed_row("ScheduledMaintenanceStatusPage", row).await?;
                }
                let (events, monitors) = if whom == "customers" {
                    (&mut of_customers, vec![&world.monitor])
                } else {
                    (&mut of_others, vec![&world.monitor, &world.grouped_monitor])
                };
                for monitor in monitors {
                    let row = json!({ "scheduledMaintenanceId": event, "monitorId": monitor });
                    store.seed_row("ScheduledMaintenanceMonitor", row).await?;
                }
                events.push(event);
            }
        }

        let read = async |route: &str| {
            let uri = format!("/api/status-page/{route}");
            send(&router, Method::POST, &uri, &[], None).await
        };
        for (route, shown) in [
            ("overview", &["Planned", "Ongoing", "Done"][..]),
            ("summary", &["Planned", "Ongoing"]),
            ("scheduled-maintenance-events", &["Planned", "Ongoing", "Done"]),
        ] {
            let answer = read(&format!("{route}/{}", world.page)).await?;
            let said = answer.text()?;
            assert_eq!(answer.status, StatusCode::OK, "{route}: {said}");
            for name in shown {
                assert!(said.contains(&format!("{name} for customers")), "{route}: {said}");
            }
            for whom in ["staff", "somebody else", "nobody"] {
                assert!(!said.contains(&format!("for {whom}")), "{route}: {said}");
                assert!(!said.contains(&format!("What {whom}")), "{route}: {said}");
            }
            for event in &of_others {
                assert!(!said.contains(event.as_str()), "{route}: {said}");
            }
            let refused = read(&format!("{route}/{staff_page}")).await?;
            assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "{route}");
        }
        // Nor does such an event mark the page's other service as under maintenance.
        let summary = read(&format!("summary/{}", world.page)).await?.json()?;
        let resources = summary["resources"].as_array().ok_or("resources")?;
        let marked = resources
            .iter()
            .map(|r| (r["name"].as_str(), r["isUnderMaintenance"].as_bool()));
        assert_eq!(
            marked.collect::<BTreeMap<_, _>>(),
            BTreeMap::from([(Some("Public API"), Some(true)), (Some("Backend"), Some(false))])
        );

        for (events, count) in [(&of_customers, 1), (&of_others, 0)] {
            for event in events {
                let item = format!("scheduled-maintenance-events/{}/{event}", world.page);
                let listed = read(&item).await?.json()?;
                let listed = listed["scheduledMaintenanceEvents"].as_array().ok_or("events")?;
                assert_eq!(listed.len(), count, "{listed:?}");
            }
        }
        Ok(())
    })
    .await
}

/// Public status page overview and scheduled-maintenance list must omit monitors that are not
/// on the status page, drop timeline maintenance events with no page monitor, and return only
/// Node's six fields on `timelineScheduledMaintenanceEvents`.
#[tokio::test]
async fn public_status_page_overview_and_maintenance_lists_omit_off_page_monitors() -> TestResult {
    postgres(async {
        let (state, store) = common::twin_platform();
        let router = common::router(state);
        let world = seed_announcements(&store).await?;
        let pool = store.pool().ok_or("a database")?;
        let page = Uuid::parse_str(&world.page)?;
        sqlx::query(
            r#"UPDATE "StatusPage"
               SET "showScheduledMaintenanceEventsOnStatusPage" = TRUE,
                   "showScheduledEventHistoryInDays" = 30
               WHERE _id = $1"#,
        )
        .bind(page)
        .execute(pool)
        .await?;

        let off_page_monitor = new_id();
        store
            .seed_row(
                "Monitor",
                json!({
                    "_id": off_page_monitor,
                    "projectId": world.project,
                    "name": "Internal DB Monitor",
                    "monitorType": "Manual",
                    "currentMonitorStatusId": world.operational,
                }),
            )
            .await?;

        let ongoing_state = new_id();
        let ended_state = new_id();
        store
            .seed_row(
                "ScheduledMaintenanceState",
                json!({
                    "_id": ongoing_state,
                    "projectId": world.project,
                    "name": "Ongoing",
                    "color": "#f39c12",
                    "order": 1,
                    "isScheduledState": false,
                    "isOngoingState": true,
                    "isEndedState": false,
                    "isResolvedState": false,
                }),
            )
            .await?;
        store
            .seed_row(
                "ScheduledMaintenanceState",
                json!({
                    "_id": ended_state,
                    "projectId": world.project,
                    "name": "Completed",
                    "color": "#2ecc71",
                    "order": 2,
                    "isScheduledState": false,
                    "isOngoingState": false,
                    "isEndedState": true,
                    "isResolvedState": true,
                }),
            )
            .await?;

        // 1. Active ongoing maintenance on both page monitor and off-page monitor.
        let active_both = new_id();
        // 2. Completed maintenance on both page monitor and off-page monitor.
        let completed_both = new_id();
        // 3. Completed maintenance on off-page monitor only (still linked to the status page).
        let completed_off_only = new_id();

        let seed_maint =
            |id: &str, title: &str, desc: &str, state_id: &str, start_h: i64, end_h: i64| {
                json!({
                    "_id": id,
                    "projectId": world.project,
                    "title": title,
                    "description": desc,
                    "currentScheduledMaintenanceStateId": state_id,
                    "isVisibleOnStatusPage": true,
                    "startsAt": iso(world.now - Duration::hours(start_h)),
                    "endsAt": iso(world.now - Duration::hours(end_h)),
                })
            };
        store
            .seed_row(
                "ScheduledMaintenance",
                seed_maint(
                    &active_both,
                    "Active Mixed Maintenance",
                    "Active description",
                    &ongoing_state,
                    2,
                    -2,
                ),
            )
            .await?;
        store
            .seed_row(
                "ScheduledMaintenance",
                seed_maint(
                    &completed_both,
                    "Completed Mixed Maintenance",
                    "Secret past description",
                    &ended_state,
                    48,
                    46,
                ),
            )
            .await?;
        store
            .seed_row(
                "ScheduledMaintenance",
                seed_maint(
                    &completed_off_only,
                    "Off-Page Only Maintenance",
                    "Secret off-page description",
                    &ended_state,
                    24,
                    22,
                ),
            )
            .await?;

        for sm in [&active_both, &completed_both, &completed_off_only] {
            store
                .seed_row(
                    "ScheduledMaintenanceStatusPage",
                    json!({ "scheduledMaintenanceId": sm, "statusPageId": world.page }),
                )
                .await?;
        }
        for (sm, mon) in [
            (&active_both, &world.monitor),
            (&active_both, &off_page_monitor),
            (&completed_both, &world.monitor),
            (&completed_both, &off_page_monitor),
            (&completed_off_only, &off_page_monitor),
        ] {
            store
                .seed_row(
                    "ScheduledMaintenanceMonitor",
                    json!({ "scheduledMaintenanceId": sm, "monitorId": mon }),
                )
                .await?;
        }

        // Overview:
        let overview = send(
            &router,
            Method::POST,
            &format!("/api/status-page/overview/{}", world.page),
            &[],
            None,
        )
        .await?
        .json()?;
        let overview_str = overview.to_string();
        assert!(
            !overview_str.contains(&off_page_monitor),
            "overview leaked off-page monitor ID: {overview_str}"
        );

        let active = overview["scheduledMaintenanceEvents"]
            .as_array()
            .ok_or("scheduledMaintenanceEvents")?;
        assert_eq!(active.len(), 1);
        assert_eq!(active[0]["_id"], active_both);
        assert_eq!(active[0]["monitors"], json!([{ "_id": world.monitor }]));

        let timeline = overview["timelineScheduledMaintenanceEvents"]
            .as_array()
            .ok_or("timelineScheduledMaintenanceEvents")?;
        // Active + completed_both are both started and affect page monitor; completed_off_only
        // has no monitor on this page and must be dropped.
        assert_eq!(
            timeline.len(),
            2,
            "unexpected timeline events: {timeline:?}"
        );
        for ev in timeline {
            assert_ne!(ev["_id"], completed_off_only);
            assert_eq!(ev["monitors"], json!([{ "_id": world.monitor }]));
            let obj = ev.as_object().ok_or("expected timeline object")?;
            let keys: std::collections::BTreeSet<&str> = obj.keys().map(String::as_str).collect();
            let expected_keys: std::collections::BTreeSet<&str> = [
                "_id",
                "title",
                "startsAt",
                "endsAt",
                "currentScheduledMaintenanceState",
                "monitors",
            ]
            .into_iter()
            .collect();
            assert_eq!(
                keys, expected_keys,
                "timelineScheduledMaintenanceEvents must contain only the 6 minimal fields"
            );
        }
        assert!(
            !overview_str.contains("Secret past description"),
            "overview timeline leaked maintenance description"
        );
        assert!(
            !overview_str.contains("Off-Page Only Maintenance"),
            "overview timeline leaked off-page-only maintenance event"
        );

        // Scheduled-maintenance list endpoint must also strip off-page monitor IDs.
        let list = send(
            &router,
            Method::POST,
            &format!(
                "/api/status-page/scheduled-maintenance-events/{}",
                world.page
            ),
            &[],
            None,
        )
        .await?
        .json()?;
        let list_str = list.to_string();
        assert!(
            !list_str.contains(&off_page_monitor),
            "maintenance list leaked off-page monitor ID: {list_str}"
        );
        Ok(())
    })
    .await
}
