//! What the page of a network device is told of its monitors (`device_monitors.sql`): those that
//! watch it, and those that check its address and are of no device. The answers have the names that
//! the Dashboard reads (`DeviceMonitorLookupUtil.ts`).

use super::network_pages_pg::{ask, nobody_yet, server_for, sign_in, TestResult, OWNER, PROJECT};
use axum::Router;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{UserPermission, UserTenantAccessPermission};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;

const READER: &str = "11000000-0000-4000-8000-000000000002";
const NETWORK_VIEWER: &str = "11000000-0000-4000-8000-000000000003";
const VAULT: &str = "21000000-0000-4000-8000-000000000001";

const WATCHING: &str = "watching-monitors";
const UNTIED: &str = "untied-monitors";

/// The pages of the fixture's devices, and who opens them.
struct Pages {
    app: Router,
    owner: String,
    /// Reads all but what has the label Vault.
    reader: String,
    /// Reads the devices and no monitors.
    network_viewer: String,
}

impl Pages {
    async fn of(pool: &PgPool) -> TestResult<Self> {
        sqlx::raw_sql(include_str!("../fixtures/device_monitors.sql"))
            .execute(pool)
            .await?;
        let people = nobody_yet();
        let owner = sign_in(&people, OWNER, &["ProjectOwner"])?;
        let network_viewer = sign_in(&people, NETWORK_VIEWER, &["NetworkViewer"])?;
        let reader = sign_in(&people, READER, &[])?;
        people.set_user_tenant_permissions(
            READER,
            PROJECT,
            UserTenantAccessPermission {
                permissions: vec![
                    UserPermission::allow("MonitorViewer"),
                    UserPermission::allow("NetworkViewer"),
                    UserPermission::block("ReadProjectMonitor").with_labels([VAULT]),
                    UserPermission::block("ReadNetworkDevice").with_labels([VAULT]),
                ],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        Ok(Self {
            app: server_for(pool, people, None),
            owner,
            reader,
            network_viewer,
        })
    }

    async fn ask(&self, who: &str, device: usize, what: &str) -> TestResult<(u16, Value)> {
        let route = format!("/network-device/{}/{what}", id("50", device));
        ask(&self.app, who, &route, &json!({})).await
    }
}

fn id(kind: &str, number: usize) -> String {
    format!("{kind}000000-0000-4000-8000-{number:012}")
}

fn ids(kind: &str, numbers: &[usize]) -> Vec<String> {
    numbers.iter().map(|number| id(kind, *number)).collect()
}

/// A monitor whose probes see the device.
fn sees_it(number: usize, name: &str, monitor_type: &str) -> Value {
    json!({
        "monitorId": id("60", number), "name": name, "monitorType": monitor_type,
        "match": "ThisDevice",
    })
}

/// A monitor whose probes cannot tell the device from `others`.
fn cannot_tell(
    (number, name, monitor_type): (usize, &str, &str),
    reason: &str,
    others: &[usize],
) -> Value {
    json!({
        "monitorId": id("60", number), "name": name, "monitorType": monitor_type,
        "match": "CannotTellApart", "ambiguousReason": reason, "otherDeviceIds": ids("50", others),
    })
}

/// Every Network Device monitor whose steps name the device, made by hand or by an alert policy,
/// that whoever asks may read; not one that is only tied to the device.
#[tokio::test]
async fn a_device_names_the_monitors_that_watch_it() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let pages = Pages::of(&pool).await?;
    for (who, device, watching) in [
        (&pages.owner, 1, &[1, 2, 3][..]),
        (&pages.owner, 2, &[3, 4]),
        (&pages.owner, 6, &[]),
        (&pages.reader, 1, &[1, 3]),
    ] {
        assert_eq!(
            pages.ask(who, device, WATCHING).await?,
            (200, json!({ "monitorIds": ids("60", watching) })),
            "device {device}"
        );
    }
    Ok(())
}

/// Three routers have one address: which of them a monitor of that address checks, its probes say,
/// or the page says why they cannot, and names the others that whoever asks may read.
#[tokio::test]
async fn a_monitor_on_a_devices_address_says_what_its_probes_see() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let pages = Pages::of(&pool).await?;
    let polls_both = (12, "By both", "Port");
    let looks_into_both = (14, "By neighbours", "IP");
    let looks_nowhere = (13, "By none", "NTP");
    for (who, device, monitors) in [
        (
            &pages.owner,
            1,
            vec![
                cannot_tell(polls_both, "PollSeveral", &[2]),
                cannot_tell(looks_into_both, "SeveralInTheirSites", &[2, 3]),
                cannot_tell(looks_nowhere, "ReachUnknown", &[2, 3]),
                sees_it(11, "By north", "Ping"),
            ],
        ),
        (
            &pages.owner,
            2,
            vec![
                cannot_tell(polls_both, "PollSeveral", &[1]),
                cannot_tell(looks_into_both, "SeveralInTheirSites", &[1, 3]),
                cannot_tell(looks_nowhere, "ReachUnknown", &[1, 3]),
            ],
        ),
        (
            &pages.owner,
            3,
            vec![
                cannot_tell(looks_into_both, "SeveralInTheirSites", &[1, 2]),
                cannot_tell(looks_nowhere, "ReachUnknown", &[1, 2]),
            ],
        ),
        (
            &pages.reader,
            1,
            vec![
                cannot_tell(polls_both, "PollSeveral", &[2]),
                cannot_tell(looks_into_both, "SeveralInTheirSites", &[2]),
                cannot_tell(looks_nowhere, "ReachUnknown", &[2]),
                sees_it(11, "By north", "Ping"),
            ],
        ),
        (
            &pages.owner,
            7,
            vec![json!({
                "monitorId": id("60", 15), "name": "By a new probe", "monitorType": "Ping",
                "match": "ProbesInNoSite",
            })],
        ),
    ] {
        assert_eq!(
            pages.ask(who, device, UNTIED).await?,
            (200, json!({ "monitors": monitors, "hasMore": false })),
            "device {device}"
        );
    }
    Ok(())
}

/// Of every kind that checks an address, whatever way it is written; none that checks another
/// address, and none that is a device's already.
#[tokio::test]
async fn only_monitors_of_the_devices_address_without_a_device_are_named() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let pages = Pages::of(&pool).await?;
    let mut monitors = vec![
        sees_it(21, "API", "API"),
        sees_it(22, "IP", "IP"),
        sees_it(23, "NTP", "NTP"),
        sees_it(24, "Ping", "Ping"),
        sees_it(25, "Port", "Port"),
        sees_it(26, "SSL Certificate", "SSL Certificate"),
        sees_it(27, "Vault", "Ping"),
        sees_it(28, "Website", "Website"),
    ];
    assert_eq!(
        pages.ask(&pages.owner, 6, UNTIED).await?,
        (200, json!({ "monitors": monitors, "hasMore": false }))
    );
    monitors.retain(|monitor| monitor["name"] != "Vault");
    assert_eq!(
        pages.ask(&pages.reader, 6, UNTIED).await?,
        (200, json!({ "monitors": monitors, "hasMore": false }))
    );
    assert_eq!(
        pages.ask(&pages.owner, 10, UNTIED).await?,
        (200, json!({ "monitors": [], "hasMore": false }))
    );
    Ok(())
}

#[tokio::test]
async fn a_page_says_when_more_monitors_check_the_address_than_it_names() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let pages = Pages::of(&pool).await?;
    for has_more in [true, false] {
        let (status, answer) = pages.ask(&pages.owner, 9, UNTIED).await?;
        assert_eq!((status, &answer["hasMore"]), (200, &json!(has_more)));
        assert_eq!(answer["monitors"].as_array().map(Vec::len), Some(100));
        assert_eq!(answer["monitors"][0]["monitorId"], id("61", 1));
        sqlx::query(r#"UPDATE "Monitor" SET "deletedAt" = now() WHERE "name" = 'Check 101'"#)
            .execute(&pool)
            .await?;
    }
    Ok(())
}

/// Whoever may read no monitors is refused, as the list of monitors refuses them. A device that
/// they may not read, or another project's, is none to them.
#[tokio::test]
async fn the_answers_are_for_whoever_may_read_the_device_and_monitors() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let pages = Pages::of(&pool).await?;
    for (who, device, expected) in [
        (&pages.network_viewer, 1, 422),
        (&pages.reader, 3, 404),
        (&pages.owner, 8, 404),
    ] {
        for what in [WATCHING, UNTIED] {
            let (status, answer) = pages.ask(who, device, what).await?;
            assert_eq!(status, expected, "{what} of device {device}: {answer}");
        }
    }
    Ok(())
}
