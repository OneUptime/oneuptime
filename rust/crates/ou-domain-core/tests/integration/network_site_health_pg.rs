//! How the Network Map is told that the sites of a level are: a site with no status yet is neither
//! down nor degraded, and a degraded one is not offline (#22003).

use super::network_pages_pg::{ask, server, TestResult};
use ou_db_pg::testing::fresh_pool;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;

const NORTH: &str = "40000000-0000-4000-8000-000000000020";

/// The statuses of the fixture's project, and none.
const OPERATIONAL: Option<i32> = Some(1);
const DEGRADED: Option<i32> = Some(2);
const OFFLINE: Option<i32> = Some(3);
const NONE_YET: Option<i32> = None;

/// The fixture's project with the region North, and a floor in it for each of `floors`, which has
/// that status.
async fn region_with(pool: &PgPool, floors: &[Option<i32>]) -> TestResult {
    sqlx::query(r#"DELETE FROM "NetworkSite" WHERE "materializedPath" LIKE $1"#)
        .bind(format!("/{NORTH}/%"))
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", version, "projectId", name, slug, "networkSiteTypeId",
               "materializedPath", depth)
           VALUES ($1::uuid, 1, id('10', 1), 'North', 'north', id('30', 1), $2, 0)"#,
    )
    .bind(NORTH)
    .bind(format!("/{NORTH}/"))
    .execute(pool)
    .await?;
    for (number, status) in (21i32..).zip(floors) {
        sqlx::query(
            r#"INSERT INTO "NetworkSite" ("_id", version, "projectId", name, slug,
                   "networkSiteTypeId", "parentSiteId", "materializedPath", depth, latitude,
                   longitude, "currentMonitorStatusId")
               VALUES (id('40', $1), 1, id('10', 1), 'Floor ' || $1, 'floor-' || $1, id('30', 4),
                   $2::uuid, '/' || $2 || '/' || id('40', $1) || '/', 1, 60, 10,
                   id('20', $3))"#,
        )
        .bind(number)
        .bind(NORTH)
        .bind(status)
        .execute(pool)
        .await?;
    }
    Ok(())
}

fn called<'a>(rows: &'a Value, name: &str) -> &'a Value {
    let found = rows.as_array().into_iter().flatten();
    let mut found = found.filter(|row| row["name"] == name);
    found.next().unwrap_or(&Value::Null)
}

#[tokio::test]
async fn a_region_says_how_many_of_its_units_are_how() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    sqlx::raw_sql(include_str!("../fixtures/network_pages.sql"))
        .execute(&pool)
        .await?;
    let (app, token) = server(&pool)?;
    // The floors, whether all that has a status is operational, whether any is offline, and how
    // many are operational, degraded and offline.
    let cases = [
        (vec![OPERATIONAL, OPERATIONAL], Some(true), false, [2, 0, 0]),
        // Two that nothing has polled yet do not make a region look down.
        (
            vec![OPERATIONAL, NONE_YET, NONE_YET],
            Some(true),
            false,
            [1, 0, 0],
        ),
        (vec![OPERATIONAL, DEGRADED], Some(false), false, [1, 1, 0]),
        (
            vec![OPERATIONAL, DEGRADED, OFFLINE, NONE_YET],
            Some(false),
            true,
            [1, 1, 1],
        ),
        (vec![NONE_YET, NONE_YET], None, false, [0, 0, 0]),
        (vec![], None, false, [0, 0, 0]),
    ];
    for (floors, is_operational, is_offline, [operational, degraded, offline]) in cases {
        region_with(&pool, &floors).await?;
        let units = json!({
            "totalUnits": floors.len(),
            "operationalUnits": operational,
            "degradedUnits": degraded,
            "offlineUnits": offline,
        });
        let (_, level) = ask(&app, &token, "/network-site/children", &json!({})).await?;
        let card = called(&level["children"], "North");
        assert_eq!(card["unitStats"], units, "{floors:?}");

        let (_, map) = ask(&app, &token, "/network-site/map", &json!({})).await?;
        let marker = called(&map["sites"], "North");
        if floors.is_empty() {
            // Nothing says where it is.
            assert_eq!(marker, &Value::Null);
            assert!(called(&map["unplacedSites"], "North").is_object());
            continue;
        }
        for (count, of) in units.as_object().into_iter().flatten() {
            assert_eq!(&marker[count], of, "{count} of {floors:?}");
        }
        assert_eq!(marker["isOperational"], json!(is_operational), "{floors:?}");
        assert_eq!(marker["isOffline"], json!(is_offline), "{floors:?}");
    }
    Ok(())
}

#[tokio::test]
async fn every_site_by_itself_says_how_it_is() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    sqlx::raw_sql(include_str!("../fixtures/network_pages.sql"))
        .execute(&pool)
        .await?;
    region_with(&pool, &[OPERATIONAL, DEGRADED, OFFLINE, NONE_YET]).await?;
    let (app, token) = server(&pool)?;
    let of_north = json!({ "siteId": NORTH, "mode": "all" });
    let (_, map) = ask(&app, &token, "/network-site/map", &of_north).await?;
    let floors = [
        ("Floor 21", json!(true), false, [1, 0, 0]),
        ("Floor 22", json!(false), false, [0, 1, 0]),
        ("Floor 23", json!(false), true, [0, 0, 1]),
        ("Floor 24", Value::Null, false, [0, 0, 0]),
    ];
    for (name, is_operational, is_offline, [operational, degraded, offline]) in floors {
        let marker = called(&map["sites"], name);
        assert_eq!(marker["isOperational"], is_operational, "{name}");
        assert_eq!(marker["isOffline"], json!(is_offline), "{name}");
        assert_eq!(marker["totalUnits"], json!(1), "{name}");
        assert_eq!(marker["operationalUnits"], json!(operational), "{name}");
        assert_eq!(marker["degradedUnits"], json!(degraded), "{name}");
        assert_eq!(marker["offlineUnits"], json!(offline), "{name}");
    }
    Ok(())
}
