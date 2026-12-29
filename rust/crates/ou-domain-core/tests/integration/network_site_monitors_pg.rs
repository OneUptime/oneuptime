//! What the network pages are told of the monitors at the sites (#22009): how many are how, at a
//! site and below it, as the site's status counts them.

use super::network_pages_pg::{
    ask, nobody_yet, server, server_for, sign_in, TestResult, OWNER, PROJECT,
};
use ou_db_pg::testing::fresh_pool;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;

const EUROPE: &str = "40000000-0000-4000-8000-000000000001";
const BERLIN: &str = "40000000-0000-4000-8000-000000000002";
const HEAD_OFFICE: &str = "40000000-0000-4000-8000-000000000004";

/// The fixture's project, whose website is at Berlin and whose server is at its head office, with
/// more monitors there: a degraded door, one nobody checks, one that planned work holds, an
/// archived one, and two that stand for network devices.
async fn project(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(include_str!("../fixtures/network_pages.sql"))
        .execute(pool)
        .await?;
    sqlx::raw_sql(
        r#"INSERT INTO "Monitor" ("_id", version, "projectId", name, slug, "monitorType",
             "currentMonitorStatusId", "siteId", "disableActiveMonitoring",
             "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", "isArchived") VALUES
             (id('60', 11), 1, id('10', 1), 'Door', 'door', 'API', id('20', 2), id('40', 4),
               false, false, false),
             (id('60', 12), 1, id('10', 1), 'Backup', 'backup', 'Server', id('20', 3), id('40', 4),
               true, false, false),
             (id('60', 13), 1, id('10', 1), 'Heating', 'heating', 'Port', id('20', 3), id('40', 6),
               false, true, false),
             (id('60', 14), 1, id('10', 1), 'Old till', 'old-till', 'Server', id('20', 3),
               id('40', 6), false, false, true),
             (id('60', 15), 1, id('10', 2), 'Theirs', 'theirs', 'Server', id('20', 3), id('40', 9),
               false, false, false);
           -- The camera of Berlin has its status from the first. The second pings a switch of
           -- Munich, and is at Berlin's head office.
           UPDATE "Monitor" SET "siteId" = id('40', 2) WHERE "_id" = id('60', 1);
           UPDATE "Monitor" SET "siteId" = id('40', 4), "networkDeviceId" = id('50', 10)
             WHERE "_id" = id('60', 3)"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

fn counts([down, degraded, healthy, unknown]: [i64; 4]) -> Value {
    json!({
        "total": down + degraded + healthy + unknown,
        "down": down,
        "degraded": degraded,
        "healthy": healthy,
        "unknown": unknown,
    })
}

/// What `rows` say of their monitors, by the names of the sites.
fn monitors_of(rows: &Value) -> Vec<(&str, &Value)> {
    let rows = rows.as_array().into_iter().flatten();
    rows.filter_map(|row| Some((row["name"].as_str()?, &row["monitorStats"])))
        .collect()
}

#[tokio::test]
async fn a_level_and_its_map_count_the_monitors_of_each_site() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    project(&pool).await?;
    let (app, token) = server(&pool)?;
    let none = counts([0; 4]);
    // The monitor that pings a switch of Munich counts at Berlin, and not in Europe, which counts
    // that switch.
    let (europe, berlin) = (counts([1, 1, 1, 2]), counts([1, 2, 1, 2]));
    let (head_office, floor_2) = (counts([1, 2, 0, 2]), counts([0, 0, 0, 1]));
    let levels = [
        (
            Value::Null,
            &none,
            vec![("Asia", &none), ("Europe", &europe), ("Warehouse", &none)],
        ),
        (
            json!(EUROPE),
            &none,
            vec![("Berlin", &berlin), ("Munich", &none)],
        ),
        // The camera's own monitor is not counted beside the camera.
        (
            json!(BERLIN),
            &counts([0, 0, 1, 0]),
            vec![("Head office", &head_office)],
        ),
        (
            json!(HEAD_OFFICE),
            &counts([1, 2, 0, 1]),
            vec![("Floor 1", &none), ("Floor 2", &floor_2)],
        ),
    ];
    for (site, own, children) in &levels {
        let of_level = json!({ "siteId": site });
        let (_, level) = ask(&app, &token, "/network-site/children", &of_level).await?;
        assert_eq!(&&level["ownMonitorStats"], own, "{site}");
        assert_eq!(&monitors_of(&level["children"]), children, "{site}");
    }

    let (_, map) = ask(&app, &token, "/network-site/map", &json!({})).await?;
    assert_eq!(monitors_of(&map["sites"]), [("Europe", &europe)]);
    let all = json!({ "mode": "all" });
    let (_, map) = ask(&app, &token, "/network-site/map", &all).await?;
    let of_each = [
        ("Berlin", &berlin),
        ("Head office", &head_office),
        ("Munich", &none),
    ];
    assert_eq!(monitors_of(&map["sites"]), of_each);

    let (_, tree) = ask(&app, &token, "/network-site/device-counts", &json!({})).await?;
    let in_tree: Vec<Value> = [(1, 5), (2, 6), (4, 5), (6, 1)]
        .iter()
        .map(|(site, monitors)| {
            let site = format!("40000000-0000-4000-8000-{site:012}");
            json!({ "siteId": site, "monitorCount": monitors })
        })
        .collect();
    assert_eq!(tree["monitorCounts"], json!(in_tree));
    Ok(())
}

#[tokio::test]
async fn a_site_names_its_monitors_that_are_not_operational_the_worst_first() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    project(&pool).await?;
    let (app, token) = server(&pool)?;
    let health = |site: &str| format!("/network-site/{site}/monitor-health");
    let (_, of_head_office) = ask(&app, &token, &health(HEAD_OFFICE), &json!({})).await?;
    assert_eq!(of_head_office["monitorStats"], counts([1, 2, 0, 1]));
    let named: Vec<(&str, &str)> = of_head_office["notOperational"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|monitor| {
            let status = monitor["currentMonitorStatus"]["name"].as_str()?;
            Some((monitor["name"].as_str()?, status))
        })
        .collect();
    assert_eq!(
        named,
        [
            ("Till server", "Offline"),
            ("Door", "Degraded"),
            ("Leased line", "Degraded")
        ]
    );
    assert_eq!(of_head_office["isTruncated"], json!(false));

    // The camera is named among the devices, not its monitor here.
    let nothing_wrong = |healthy: i64| {
        json!({
            "monitorStats": counts([0, 0, healthy, 0]),
            "notOperational": [],
            "isTruncated": false,
        })
    };
    let of_berlin = ask(&app, &token, &health(BERLIN), &json!({})).await?;
    assert_eq!(of_berlin, (200, nothing_wrong(1)));
    // Another project's site has none here.
    let theirs = health("40000000-0000-4000-8000-000000000009");
    assert_eq!(
        ask(&app, &token, &theirs, &json!({})).await?,
        (200, nothing_wrong(0))
    );
    let (status, _) = ask(&app, &token, &health("berlin"), &json!({})).await?;
    assert_eq!(status, 400);

    sqlx::query(
        r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType",
             "currentMonitorStatusId", "siteId")
           SELECT 1, $1::uuid, 'Shelf ' || n, 'shelf-' || n, 'Server', id('20', 3), $2::uuid
           FROM generate_series(1, 100) n"#,
    )
    .bind(PROJECT)
    .bind(BERLIN)
    .execute(&pool)
    .await?;
    let (_, of_berlin) = ask(&app, &token, &health(BERLIN), &json!({})).await?;
    let named = |answer: &Value| answer["notOperational"].as_array().map_or(0, Vec::len);
    assert_eq!(
        (named(&of_berlin), &of_berlin["isTruncated"]),
        (100, &json!(false))
    );
    sqlx::query(
        r#"UPDATE "Monitor" SET "currentMonitorStatusId" = id('20', 3) WHERE name = 'Shop'"#,
    )
    .execute(&pool)
    .await?;
    let (_, of_berlin) = ask(&app, &token, &health(BERLIN), &json!({})).await?;
    assert_eq!(of_berlin["monitorStats"], counts([101, 0, 0, 0]));
    assert_eq!(
        (named(&of_berlin), &of_berlin["isTruncated"]),
        (100, &json!(true))
    );
    Ok(())
}

/// Who may read the network and no monitors sees the pages without them, a link that a monitor
/// watches among the rest.
#[tokio::test]
async fn who_may_read_no_monitors_is_told_nothing_of_them() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    project(&pool).await?;
    let people = nobody_yet();
    let permissions = ["NetworkViewer", "ReadProjectMonitorStatus"];
    let token = sign_in(&people, OWNER, &permissions)?;
    let app = server_for(&pool, people, None);
    let none = counts([0; 4]);

    let of_europe = json!({ "siteId": EUROPE });
    let (status, level) = ask(&app, &token, "/network-site/children", &of_europe).await?;
    assert_eq!(status, 200, "{level}");
    let expected = [("Berlin", &none), ("Munich", &none)];
    assert_eq!(monitors_of(&level["children"]), expected);
    let is_drawn = |link: &Value| link["name"] == "Berlin - Munich";
    assert!(
        level["links"]
            .as_array()
            .into_iter()
            .flatten()
            .any(is_drawn),
        "{level}"
    );
    let (status, map) = ask(&app, &token, "/network-site/map", &of_europe).await?;
    assert_eq!(status, 200, "{map}");
    assert_eq!(monitors_of(&map["sites"]), expected);
    let (_, tree) = ask(&app, &token, "/network-site/device-counts", &json!({})).await?;
    assert_eq!(tree["monitorCounts"], json!([]));
    let health = format!("/network-site/{HEAD_OFFICE}/monitor-health");
    let (status, health) = ask(&app, &token, &health, &json!({})).await?;
    assert_eq!((status, &health["monitorStats"]), (200, &none));
    assert_eq!(health["notOperational"], json!([]));
    Ok(())
}

/// Deleting the empty sites takes no site away that a monitor is at, archived or not.
#[tokio::test]
async fn a_site_with_a_monitor_is_not_an_empty_one() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    project(&pool).await?;
    let (app, token) = server(&pool)?;
    let empty = "/network-site/empty-sites";
    let (_, found) = ask(&app, &token, empty, &json!({})).await?;
    let warehouse = "40000000-0000-4000-8000-000000000008";
    assert_eq!(
        found,
        json!({ "sites": [{ "id": warehouse, "name": "Warehouse" }] })
    );

    sqlx::query(r#"UPDATE "Monitor" SET "siteId" = $1::uuid WHERE name = 'Old till'"#)
        .bind(warehouse)
        .execute(&pool)
        .await?;
    let (_, found) = ask(&app, &token, empty, &json!({})).await?;
    assert_eq!(found, json!({ "sites": [] }));
    let delete = json!({ "siteIds": [warehouse] });
    let (_, deleted) = ask(&app, &token, "/network-site/delete-empty-sites", &delete).await?;
    assert_eq!(deleted, json!({ "deletedCount": 0, "keptCount": 1 }));
    Ok(())
}
