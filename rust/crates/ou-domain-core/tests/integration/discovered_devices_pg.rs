//! The Discovered Devices page: what it is answered about the devices of `network_pages.sql` and
//! `discovered_devices.sql`, as Node answered it (`discovered_devices.json`, the tables below), and
//! what hiding a device from the network map and showing it again writes.

use super::network_pages_pg::{
    ask, assert_answered_as_node_does, nobody_yet, server, server_for, sign_in, sign_in_holding,
    TestResult, OWNER, PROJECT,
};
use axum::Router;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgService, PgServiceConfig, RecordingAuditEmitter, SqlxPgExecutor, UserPermission};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

const SITE_2: &str = "40000000-0000-4000-8000-000000000002";
const SITE_3: &str = "40000000-0000-4000-8000-000000000003";
const SITE_4: &str = "40000000-0000-4000-8000-000000000004";

/// Every device by each column: the first first, and the last first. What has none comes last.
const ORDERED: [(&str, &[u8], &[u8]); 5] = [
    (
        "lastSeen",
        &[
            11, 4, 9, 8, 7, 5, 19, 17, 15, 16, 1, 2, 3, 13, 14, 12, 10, 6, 18,
        ],
        &[
            6, 10, 12, 13, 14, 1, 2, 3, 15, 16, 17, 19, 5, 7, 8, 9, 4, 11, 18,
        ],
    ),
    (
        "firstSeen",
        &[
            11, 5, 6, 7, 8, 9, 10, 12, 13, 14, 15, 16, 17, 19, 1, 2, 3, 4, 18,
        ],
        &[
            4, 3, 2, 1, 19, 17, 16, 15, 14, 13, 12, 10, 9, 8, 7, 6, 5, 11, 18,
        ],
    ),
    (
        "name",
        &[
            18, 10, 12, 13, 14, 3, 19, 2, 17, 15, 16, 11, 8, 9, 1, 5, 6, 7, 4,
        ],
        &[
            4, 7, 6, 5, 1, 9, 8, 11, 16, 15, 17, 2, 19, 3, 13, 14, 12, 10, 18,
        ],
    ),
    (
        "ipAddress",
        &[
            2, 18, 7, 8, 10, 5, 6, 16, 1, 4, 15, 9, 12, 13, 14, 17, 3, 11, 19,
        ],
        &[
            13, 14, 12, 9, 15, 4, 1, 16, 5, 6, 10, 8, 7, 2, 18, 17, 3, 11, 19,
        ],
    ),
    (
        "vendor",
        &[
            16, 15, 8, 9, 2, 11, 4, 1, 5, 6, 7, 3, 10, 12, 13, 14, 17, 18, 19,
        ],
        &[
            5, 6, 7, 1, 4, 11, 2, 8, 9, 15, 16, 3, 10, 12, 13, 14, 17, 18, 19,
        ],
    ),
];

/// What a search finds, by name.
const SEARCHED: [(&str, &[u8]); 14] = [
    ("TILL", &[5, 6, 7]),
    ("10.0.0.1", &[15, 16]),
    ("aa-bb-cc-00-00-2", &[3, 8, 9, 1, 5, 6, 7, 4]),
    ("aabb.cc00.01", &[11]),
    ("00-3", &[18, 10, 13, 14, 17, 15, 16]),
    ("0100", &[]),
    ("100%", &[15]),
    ("front_desk", &[15]),
    ("_", &[15]),
    ("!", &[15]),
    ("desk acme", &[15, 16]),
    ("10.0.0.9 verifone", &[5, 6]),
    (
        "a a a a a a zzz",
        &[
            18, 10, 12, 13, 14, 3, 19, 2, 17, 15, 16, 11, 8, 9, 1, 5, 6, 7, 4,
        ],
    ),
    ("nothing like it", &[]),
];

/// What a filter leaves, by address.
const FILTERED: [(&str, &str, &[&str], &[u8]); 30] = [
    ("name", "is", &["FRONT_DESK 100%"], &[15]),
    (
        "name",
        "is_not",
        &["till-1"],
        &[
            2, 18, 7, 8, 10, 6, 16, 1, 4, 15, 9, 12, 13, 14, 17, 3, 11, 19,
        ],
    ),
    ("name", "contains", &["desk"], &[16, 15]),
    (
        "name",
        "not_contains",
        &["till"],
        &[2, 18, 8, 10, 16, 1, 4, 15, 9, 12, 13, 14, 17, 3, 11, 19],
    ),
    ("name", "starts_with", &["front_"], &[15]),
    ("name", "ends_with", &["-1"], &[8, 5]),
    ("name", "is_empty", &[], &[]),
    ("ipAddress", "is", &["10.0.0.9"], &[5, 6]),
    ("ipAddress", "is_empty", &[], &[3, 11, 19]),
    ("macAddress", "is", &["aabb.cc00.0110"], &[11]),
    (
        "macAddress",
        "contains",
        &["cc:00:00:3"],
        &[18, 10, 16, 15, 13, 14, 17],
    ),
    ("macAddress", "not_contains", &["00-00-"], &[11]),
    ("macAddress", "ends_with", &["0110"], &[]),
    ("macAddress", "ends_with", &["01:10"], &[11]),
    ("vendor", "is", &["verifone"], &[7, 5, 6]),
    (
        "vendor",
        "is_not",
        &["Verifone"],
        &[2, 18, 8, 10, 16, 1, 4, 15, 9, 12, 13, 14, 17, 3, 11, 19],
    ),
    (
        "vendor",
        "is_not_empty",
        &[],
        &[2, 7, 8, 5, 6, 16, 1, 4, 15, 9, 11],
    ),
    (
        "hostname",
        "is_empty",
        &[],
        &[2, 18, 10, 4, 12, 13, 14, 17, 3, 19],
    ),
    ("hostname", "contains", &["%"], &[15]),
    ("site", "is", &[SITE_3, SITE_2], &[18, 7, 8, 10, 5, 9, 14]),
    (
        "site",
        "is_not",
        &[SITE_4],
        &[2, 18, 7, 8, 10, 5, 9, 12, 13, 14, 3, 19],
    ),
    ("site", "is_empty", &[], &[12, 13, 19]),
    (
        "site",
        "is_not_empty",
        &[],
        &[2, 18, 7, 8, 10, 5, 6, 16, 1, 4, 15, 9, 14, 17, 3, 11],
    ),
    (
        "source",
        "is",
        &["walk"],
        &[2, 18, 7, 10, 5, 6, 16, 1, 4, 15, 12, 13, 14, 17, 3, 11, 19],
    ),
    ("source", "is", &["controller"], &[8, 9]),
    (
        "source",
        "is",
        &["walk", "controller"],
        &[
            2, 18, 7, 8, 10, 5, 6, 16, 1, 4, 15, 9, 12, 13, 14, 17, 3, 11, 19,
        ],
    ),
    (
        "lastSeen",
        "before",
        &["2026-12-01T11:00:00.000Z"],
        &[7, 8, 4, 9, 11],
    ),
    (
        "lastSeen",
        "after",
        &["2026-11-29"],
        &[2, 7, 8, 10, 5, 6, 16, 1, 15, 9, 12, 13, 14, 17, 3, 19],
    ),
    (
        "lastSeen",
        "after",
        &["2026-12-01T11:00:00.000Z"],
        &[2, 10, 6, 16, 1, 15, 12, 13, 14, 17, 3, 19],
    ),
    (
        "lastSeen",
        "between",
        &["2026-12-01T06:00:00.000Z", "2026-12-01T11:00:00.000Z"],
        &[7, 8, 5],
    ),
];

/// The ID of a device of the fixture, as the comments there number them.
fn device(number: u8) -> String {
    format!("52000000-0000-4000-8000-{number:012}")
}

async fn seen_devices(pool: &PgPool) -> TestResult {
    for rows in [
        include_str!("../fixtures/network_pages.sql"),
        include_str!("../fixtures/discovered_devices.sql"),
    ] {
        sqlx::raw_sql(rows).execute(pool).await?;
    }
    Ok(())
}

/// The numbers of the devices a list has, in its order.
async fn numbers(app: &Router, token: &str, list: &Value) -> TestResult<Vec<u8>> {
    let (status, answer) = ask(app, token, "/network-discovered-device/ids", list).await?;
    let devices = answer["devices"].as_array().ok_or("no devices")?;
    if status != 200 || answer["count"] != json!(devices.len()) {
        return Err(format!("{list}: {status} {answer}").into());
    }
    let number = |device: &Value| -> Option<u8> { device["id"].as_str()?.get(24..)?.parse().ok() };
    Ok(devices.iter().filter_map(number).collect())
}

#[tokio::test]
async fn the_list_is_answered_as_node_answers_it() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    seen_devices(&pool).await?;
    let (app, token) = server(&pool)?;
    let some: [(Value, &[u8]); 4] = [
        // What is not monitored, the one seen last first.
        (json!({}), &[6, 10, 14, 1, 3, 15, 16, 17, 19, 7, 9, 4, 18]),
        (json!({ "show": "hidden" }), &[3, 16]),
        // Every filter has to hold.
        (
            json!({ "show": "all", "filters": [
                { "field": "vendor", "operator": "is", "values": ["Verifone"] },
                { "field": "site", "operator": "is_not", "values": [SITE_4] },
                { "field": "lastSeen", "operator": "before", "values": ["2026-12-01T11:00:00.000Z"] },
            ] }),
            &[7],
        ),
        // Where Node differs: it misses the first, whose address has a space before it that the
        // page does not show.
        (
            json!({ "show": "all", "sort": "ipAddress", "filters": [
                { "field": "ipAddress", "operator": "starts_with", "values": ["192.168"] },
            ] }),
            &[13, 14],
        ),
    ];
    let mut lists = Vec::from(some);
    for (sort, first, last) in ORDERED {
        for (order, devices) in [("asc", first), ("desc", last)] {
            let list = json!({ "show": "all", "sort": sort, "sortOrder": order });
            lists.push((list, devices));
        }
    }
    for (search, devices) in SEARCHED {
        let list = json!({ "show": "all", "sort": "name", "search": search });
        lists.push((list, devices));
    }
    for (field, operator, values, devices) in FILTERED {
        let filter = json!({ "field": field, "operator": operator, "values": values });
        let list = json!({ "show": "all", "sort": "ipAddress", "filters": [filter] });
        lists.push((list, devices));
    }
    let mut wrong = Vec::new();
    for (list, devices) in lists {
        let here = numbers(&app, &token, &list).await?;
        if here != devices {
            wrong.push(format!("{list}\n  here: {here:?}\n  Node: {devices:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_answered_as_node_does(
        &app,
        &token,
        include_str!("../fixtures/discovered_devices.json"),
    )
    .await
}

/// The nodes that `project` has off its map.
async fn hidden_nodes(pool: &PgPool, project: &str) -> TestResult<BTreeSet<String>> {
    let nodes: Vec<String> = sqlx::query_scalar(
        r#"SELECT "nodeKey" FROM "NetworkTopologySuppression" WHERE "projectId" = $1"#,
    )
    .bind(Uuid::parse_str(project)?)
    .fetch_all(pool)
    .await?;
    Ok(nodes.into_iter().collect())
}

/// Each device hidden or shown is one entry, by who asked. One that was so already is in none.
#[tokio::test]
async fn who_hides_a_device_and_who_shows_it_again_is_in_the_audit_log() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    seen_devices(&pool).await?;
    let told = Arc::new(RecordingAuditEmitter::default());
    let config = PgServiceConfig {
        audit_emitter: Some(told.clone()),
        ..PgServiceConfig::default()
    };
    let records = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config);
    let people = nobody_yet();
    let token = sign_in(&people, OWNER, &["NetworkMember"])?;
    let app = server_for(&pool, people, Some(Arc::new(records)));
    // Whose map it is, who changed it, and of which kind the caller is.
    let by_whom = || -> BTreeSet<(Option<String>, Option<String>, String)> {
        let events = told.events().into_iter();
        events
            .map(|it| (it.tenant_id, it.user_id, it.actor_type))
            .collect()
    };
    let the_member = (
        Some(PROJECT.to_string()),
        Some(OWNER.to_string()),
        "User".to_string(),
    );

    // The second is monitored, the third is off the map already.
    let devices = json!({ "endpointIds": [device(1), device(2), device(3)] });
    for _ in 0..2 {
        let route = "/network-discovered-device/hide-from-map";
        assert_eq!(ask(&app, &token, route, &devices).await?.0, 200);
    }
    let created = told.events();
    assert_eq!(created.len(), 1, "{created:?}");
    assert_eq!(created[0].operation, "create");
    assert_eq!(created[0].table_name, "NetworkTopologySuppression");
    assert_eq!(by_whom(), BTreeSet::from([the_member.clone()]));
    let stored: Value = sqlx::query_scalar(
        r#"SELECT to_jsonb(s) FROM "NetworkTopologySuppression" s WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&created[0].record_id)?)
    .fetch_one(&pool)
    .await?;
    let node = format!("endpoint:{}", device(1));
    for (column, value) in [
        ("projectId", PROJECT),
        ("nodeKey", node.as_str()),
        ("nodeName", "Printer"),
        (
            "reason",
            "Hidden from the map on the Discovered Devices list.",
        ),
        ("createdByUserId", OWNER),
        ("createdByActorType", "User"),
    ] {
        assert_eq!(stored[column], value, "{column}");
    }

    // The fourth is on the map.
    let devices = json!({ "endpointIds": [device(1), device(4)] });
    let route = "/network-discovered-device/show-on-map";
    assert_eq!(ask(&app, &token, route, &devices).await?.0, 200);
    let deleted = told.deletes();
    assert_eq!(deleted.len(), 1, "{deleted:?}");
    assert_eq!(deleted[0].0.record_id, created[0].record_id);
    assert_eq!(deleted[0].1["nodeName"], "Printer");

    let theirs = "10000000-0000-4000-8000-000000000002";
    let (off_the_map, off_theirs) = (
        hidden_nodes(&pool, PROJECT).await?,
        hidden_nodes(&pool, theirs).await?,
    );
    assert_eq!((off_the_map.len(), off_theirs.len()), (4, 2));
    for changed in [4, 0] {
        let route = "/network-discovered-device/show-everything-on-map";
        let (status, answer) = ask(&app, &token, route, &json!({})).await?;
        assert_eq!((status, answer), (200, json!({ "changed": changed })));
    }
    let deleted = told.deletes();
    let shown = deleted.iter().skip(1);
    let shown: BTreeSet<String> = shown
        .filter_map(|(_, row)| Some(row["nodeKey"].as_str()?.to_string()))
        .collect();
    assert_eq!((deleted.len(), shown), (5, off_the_map));
    assert_eq!(told.events().len(), 6);
    assert_eq!(by_whom(), BTreeSet::from([the_member]));
    assert!(hidden_nodes(&pool, PROJECT).await?.is_empty());
    assert_eq!(hidden_nodes(&pool, theirs).await?, off_theirs);
    Ok(())
}

#[tokio::test]
async fn a_person_sees_and_changes_what_their_roles_let_them() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    seen_devices(&pool).await?;
    let people = nobody_yet();
    let person = |number: u8, permissions: &[&str]| {
        let person = format!("11000000-0000-4000-8000-{number:012}");
        sign_in(&people, &person, permissions)
    };
    let sees_the_list = person(2, &["ReadNetworkEndpoint"])?;
    let sees_devices = person(3, &["ReadNetworkDevice"])?;
    // Whoever deletes a record may read it too.
    let shows_devices = person(
        4,
        &[
            "ReadNetworkTopologySuppression",
            "DeleteNetworkTopologySuppression",
        ],
    )?;
    let app = server_for(&pool, people, None);

    // Somebody who may read neither network devices nor sites sees where a device is without
    // their names.
    let list = json!({ "show": "monitored", "sort": "name", "limit": 1 });
    let route = "/network-discovered-device/list";
    let (status, answer) = ask(&app, &sees_the_list, route, &list).await?;
    assert_eq!(status, 200, "{answer}");
    let row = &answer["rows"][0];
    assert_eq!(
        row["seenOn"],
        json!({ "id": "50000000-0000-4000-8000-000000000001" })
    );
    assert_eq!(
        row["monitoredDevice"],
        json!({ "id": "50000000-0000-4000-8000-000000000005" })
    );

    let one = json!({ "endpointIds": [device(1)] });
    let not_the_list = "You may not see this project's discovered devices.";
    let not_hide = "You may not hide devices from this project's topology map.";
    let not_show = "You may not show hidden devices on this project's topology map again.";
    for (token, action, body, refusal) in [
        (&sees_devices, "list", json!({}), not_the_list),
        (&sees_devices, "ids", json!({}), not_the_list),
        (&shows_devices, "show-on-map", one.clone(), not_the_list),
        (&sees_the_list, "hide-from-map", one.clone(), not_hide),
        (&sees_the_list, "show-on-map", one, not_show),
        (
            &sees_the_list,
            "show-everything-on-map",
            json!({}),
            not_show,
        ),
    ] {
        let route = format!("/network-discovered-device/{action}");
        let (status, answer) = ask(&app, token, &route, &body).await?;
        assert_eq!(
            (status, &answer["message"]),
            (422, &json!(refusal)),
            "{action}"
        );
    }
    assert_eq!(hidden_nodes(&pool, PROJECT).await?.len(), 4);
    // "Show them" on the map itself needs no list.
    let route = "/network-discovered-device/show-everything-on-map";
    let shown = ask(&app, &shows_devices, route, &json!({})).await?;
    assert_eq!(shown, (200, json!({ "changed": 4 })));
    Ok(())
}

/// A team's block on hiding devices from the map, or on showing them again, holds on the list as it
/// does on the map's own settings, whatever else the person's teams allow.
#[tokio::test]
async fn a_block_on_hiding_or_showing_devices_holds_on_the_list() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    seen_devices(&pool).await?;
    let people = nobody_yet();
    let blocked = |number: u8, permission: &str| {
        let person = format!("11000000-0000-4000-8000-{number:012}");
        let holds = vec![
            UserPermission::allow("NetworkMember"),
            UserPermission::block(permission),
        ];
        sign_in_holding(&people, &person, holds)
    };
    let may_not_hide = blocked(2, "CreateNetworkTopologySuppression")?;
    let may_not_show = blocked(3, "DeleteNetworkTopologySuppression")?;
    let app = server_for(&pool, people, None);

    let before = hidden_nodes(&pool, PROJECT).await?;
    assert!(!before.is_empty());
    let not_hide = "You may not hide devices from this project's topology map.";
    let not_show = "You may not show hidden devices on this project's topology map again.";
    let (shown, hidden) = (
        json!({ "endpointIds": [device(1)] }),
        json!({ "endpointIds": [device(3)] }),
    );
    for (token, action, body, refusal) in [
        (&may_not_hide, "hide-from-map", &shown, not_hide),
        (&may_not_show, "show-on-map", &hidden, not_show),
        (
            &may_not_show,
            "show-everything-on-map",
            &json!({}),
            not_show,
        ),
    ] {
        let route = format!("/network-discovered-device/{action}");
        let (status, answer) = ask(&app, token, &route, body).await?;
        assert_eq!(
            (status, &answer["message"]),
            (422, &json!(refusal)),
            "{action}"
        );
    }
    assert_eq!(hidden_nodes(&pool, PROJECT).await?, before);

    // What no team blocks, they do as before.
    for (token, action, body) in [
        (&may_not_show, "hide-from-map", &shown),
        (&may_not_hide, "show-on-map", &shown),
    ] {
        let route = format!("/network-discovered-device/{action}");
        let (status, answer) = ask(&app, token, &route, body).await?;
        assert_eq!(status, 200, "{action}: {answer}");
        assert_eq!(answer["changedIds"], json!([device(1)]), "{action}");
    }
    assert_eq!(hidden_nodes(&pool, PROJECT).await?, before);
    Ok(())
}

/// The network device that carries the label saw the devices 1, 4, 6, 11, 12 and 15 to 19.
#[tokio::test]
async fn a_role_limited_to_a_label_works_with_the_devices_it_reads() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    seen_devices(&pool).await?;
    let people = nobody_yet();
    let label = "70000000-0000-4000-8000-000000000001";
    let holds = vec![
        UserPermission::allow("ReadNetworkEndpoint").with_labels([label]),
        UserPermission::allow("ReadNetworkTopologySuppression"),
        UserPermission::allow("CreateNetworkTopologySuppression"),
        UserPermission::allow("DeleteNetworkTopologySuppression"),
        UserPermission::allow("CreateNetworkDevice"),
    ];
    let token = sign_in_holding(&people, OWNER, holds)?;
    let app = server_for(&pool, people, None);

    let list = json!({ "show": "all", "sort": "name", "limit": 100 });
    let read = [18, 12, 19, 17, 15, 16, 11, 1, 6, 4];
    // Those the page selects with one press, and those it lists.
    assert_eq!(numbers(&app, &token, &list).await?, read);
    let (status, page) = ask(&app, &token, "/network-discovered-device/list", &list).await?;
    let rows = page["rows"].as_array().into_iter().flatten();
    let rows: Vec<&Value> = rows.map(|row| &row["id"]).collect();
    assert_eq!((status, json!(rows)), (200, json!(read.map(device))));

    // The tenth is on the map, the third is off it.
    let before = hidden_nodes(&pool, PROJECT).await?;
    let asked = json!({ "endpointIds": [device(1), device(10), device(15)] });
    let route = "/network-discovered-device/hide-from-map";
    let (status, hidden) = ask(&app, &token, route, &asked).await?;
    assert_eq!(status, 200, "{hidden}");
    assert_eq!(hidden["changedIds"], json!([device(1), device(15)]));
    assert_eq!(hidden["notFoundIds"], json!([device(10)]));
    let mut off = before.clone();
    off.extend([1, 15].map(|number| format!("endpoint:{}", device(number))));
    assert_eq!(hidden_nodes(&pool, PROJECT).await?, off);
    let asked = json!({ "endpointIds": [device(1), device(3), device(15)] });
    let route = "/network-discovered-device/show-on-map";
    let (status, shown) = ask(&app, &token, route, &asked).await?;
    assert_eq!(status, 200, "{shown}");
    assert_eq!(shown["notFoundIds"], json!([device(3)]));
    assert_eq!(hidden_nodes(&pool, PROJECT).await?, before);

    // An import of both has the one they read.
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let settings = json!({ "alerting": "None" });
    let asked = json!({ "endpointIds": [device(10), device(15)], "settings": settings });
    let route = "/network-device-discovery-import/start-from-discovered-devices";
    let (status, started) = ask(&app, &token, route, &asked).await?;
    assert_eq!(status, 200, "{started}");
    let hosts: Value = sqlx::query_scalar(r#"SELECT "hosts" FROM "NetworkDeviceDiscoveryImport""#)
        .fetch_one(&pool)
        .await?;
    let hosts = hosts.as_array().into_iter().flatten();
    let addresses: Vec<&Value> = hosts.map(|host| &host["ipAddress"]).collect();
    assert_eq!(addresses, [&json!("10.0.0.110")]);
    Ok(())
}
