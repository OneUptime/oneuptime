//! An UptimeRobot account in the v3 API's documented shapes
//! (<https://uptimerobot.com/api/v3/>), for the adapter's tests
//! (`UptimeRobotFixtures`): every monitor type the import knows, the ones it
//! does not, public status pages chosen by monitor and by tag, and
//! maintenance windows. Only the fields the adapter reads, with the names and
//! types UptimeRobot sends.

use super::fixture_api::{self, FixtureApi};
use serde_json::{json, Value};
use std::sync::Arc;

/// The account's Read-only API key.
pub const UPTIMEROBOT_KEY: &str = "ur_read_only_0123456789";

/// An HTTP monitor that warns before its certificate expires.
pub const HOME_ID: u64 = 101;
/// A keyword monitor, by HEAD, case insensitive.
pub const CHECKOUT_ID: u64 = 102;
/// A paused POST with headers and a JSON body.
pub const ORDERS_ID: u64 = 103;
/// A ping monitor checked faster than OneUptime can.
pub const GATEWAY_ID: u64 = 104;
/// A port monitor.
pub const DATABASE_ID: u64 = 105;
/// A port monitor that alerts while the port is open.
pub const OPEN_PORT_ID: u64 = 106;
/// A heartbeat.
pub const BACKUP_ID: u64 = 107;
/// A DNS monitor of the MX records.
pub const MX_ID: u64 = 108;
/// A UDP monitor, which OneUptime has no monitor for.
pub const SYSLOG_ID: u64 = 109;
/// An API monitor with assertions.
pub const HEALTH_ID: u64 = 110;
/// An HTTP monitor that signs in.
pub const ADMIN_ID: u64 = 111;

/// A public page that names its monitors.
pub const PUBLIC_PAGE_ID: u64 = 201;
/// A page with a password that shows the monitors of a tag.
pub const INTERNAL_PAGE_ID: u64 = 202;
/// A page that names neither monitors nor tags.
pub const EVERYTHING_PAGE_ID: u64 = 203;

/// The tag the internal page shows.
pub const PUBLIC_TAG_ID: u64 = 1;

/// The account's monitors, in its order (`UPTIMEROBOT_MONITORS`).
pub fn uptime_robot_monitors() -> Vec<Value> {
    vec![
        json!({
            "id": HOME_ID,
            "friendlyName": "Home page",
            "url": "https://example.com",
            "type": "HTTP",
            "interval": 300,
            "timeout": 30,
            "status": "UP",
            "httpMethodType": "GET",
            "successHttpResponseCodes": ["2xx", "3xx"],
            "followRedirections": true,
            "sslExpirationReminder": true,
            "config": { "sslExpirationPeriodDays": [7, 14, 30] },
            "tags": [{ "id": PUBLIC_TAG_ID, "name": "public" }],
        }),
        json!({
            "id": CHECKOUT_ID,
            "friendlyName": "Checkout",
            "url": "https://shop.example.com/checkout",
            "type": "KEYWORD",
            "interval": 60,
            "timeout": 30,
            "status": "UP",
            "httpMethodType": "HEAD",
            "keywordType": "ALERT_NOT_EXISTS",
            "keywordValue": "Pay now",
            "keywordCaseType": 1,
            "successHttpResponseCodes": ["200-299"],
            "followRedirections": false,
            "tags": [],
        }),
        json!({
            "id": ORDERS_ID,
            "friendlyName": "Orders API",
            "url": "https://api.example.com/orders",
            "type": "HTTP",
            "interval": 120,
            "timeout": 90,
            "status": "PAUSED",
            "httpMethodType": "POST",
            "customHttpHeaders": {
                "Content-Type": "application/json",
                "Authorization": "Bearer orders-secret",
            },
            "postValueType": "RAW_JSON",
            "postValueData": { "ping": true },
            "tags": [],
        }),
        json!({
            "id": GATEWAY_ID,
            "friendlyName": "Gateway",
            "url": "10.0.0.1",
            "type": "PING",
            "interval": 30,
            "status": "UP",
            "tags": [],
        }),
        json!({
            "id": DATABASE_ID,
            "friendlyName": "Database",
            "url": "db.example.com",
            "type": "PORT",
            "port": 5432,
            "portAlertCondition": "CLOSED",
            "interval": 300,
            "timeout": 10,
            "status": "UP",
            "tags": [],
        }),
        json!({
            "id": OPEN_PORT_ID,
            "friendlyName": "Telnet must stay shut",
            "url": "legacy.example.com",
            "type": "PORT",
            "port": 23,
            "portAlertCondition": "OPEN",
            "interval": 300,
            "status": "UP",
            "tags": [],
        }),
        json!({
            "id": BACKUP_ID,
            "friendlyName": "Nightly backup",
            "type": "HEARTBEAT",
            "interval": 86400,
            "gracePeriod": 3600,
            "status": "UP",
            "tags": [],
        }),
        json!({
            "id": MX_ID,
            "friendlyName": "Mail records",
            "url": "example.com",
            "type": "DNS",
            "interval": 3600,
            "status": "UP",
            "config": { "dnsRecords": { "MX": ["mx1.example.com"] } },
            "tags": [],
        }),
        json!({
            "id": SYSLOG_ID,
            "friendlyName": "Syslog",
            "url": "logs.example.com",
            "type": "UDP",
            "port": 514,
            "interval": 300,
            "status": "UP",
            "tags": [],
        }),
        json!({
            "id": HEALTH_ID,
            "friendlyName": "Health assertions",
            "url": "https://api.example.com/health",
            "type": "API",
            "interval": 300,
            "status": "UP",
            "httpMethodType": "GET",
            "config": {
                "apiAssertions": {
                    "logic": "AND",
                    "checks": [{ "property": "$.status", "comparison": "equals", "target": "ok" }],
                },
            },
            "tags": [],
        }),
        json!({
            "id": ADMIN_ID,
            "friendlyName": "Admin panel",
            "url": "https://admin.example.com",
            "type": "HTTP",
            "interval": 300,
            "status": "UP",
            "authType": "HTTP_BASIC",
            "httpUsername": "admin",
            "tags": [],
        }),
    ]
}

/// The account's public status pages (`UPTIMEROBOT_PSPS`).
pub fn uptime_robot_psps() -> Vec<Value> {
    vec![
        json!({
            "id": PUBLIC_PAGE_ID,
            "friendlyName": "Public status",
            "monitorIds": [CHECKOUT_ID, HOME_ID],
            "tagIds": [],
            // A page as read sends its features as "true"/"false" strings.
            "customSettings": {
                "features": { "showUptimePercentage": "true", "showBars": "false" },
            },
            "isPasswordSet": false,
            "customDomain": "status.example.com",
            "logo": "https://cdn.example.com/logo.png",
            "subscription": true,
            "noIndex": true,
        }),
        json!({
            "id": INTERNAL_PAGE_ID,
            "friendlyName": "Internal",
            "monitorIds": [],
            "tagIds": [PUBLIC_TAG_ID],
            // Booleans, as a page is written: read the same.
            "customSettings": {
                "features": { "showUptimePercentage": false, "showBars": true },
            },
            "isPasswordSet": true,
            "subscription": false,
        }),
        json!({
            "id": EVERYTHING_PAGE_ID,
            "friendlyName": "Everything",
            "isPasswordSet": false,
        }),
    ]
}

/// One page of a list (`uptimeRobotPage`): its records, and the link to the
/// next page when `next_cursor` says there is one.
pub fn uptime_robot_page(data: &[Value], next_cursor: Option<u64>) -> Value {
    json!({
        "data": data,
        "nextLink": next_cursor.map(|cursor| {
            format!("https://api.uptimerobot.com/v3/monitors?cursor={cursor}&limit=200")
        }),
    })
}

/// The whole account, one page per list (`uptimeRobotApi`).
pub fn uptime_robot_api() -> Arc<FixtureApi> {
    let api = FixtureApi::new();
    api.route(
        "/v3/user/me",
        vec![fixture_api::json(
            json!({ "email": "ops@acme.com", "fullName": "Ops" }),
        )],
    )
    .route(
        "/v3/monitors",
        vec![fixture_api::json(uptime_robot_page(
            &uptime_robot_monitors(),
            None,
        ))],
    )
    .route(
        "/v3/psps",
        vec![fixture_api::json(uptime_robot_page(
            &uptime_robot_psps(),
            None,
        ))],
    )
    .route(
        "/v3/maintenance-windows",
        vec![fixture_api::json(uptime_robot_page(
            &[
                json!({ "id": 1, "friendlyName": "Patch night" }),
                json!({ "id": 2, "friendlyName": "Quarterly" }),
            ],
            None,
        ))],
    );
    api
}

/// An error as UptimeRobot answers one (`uptimeRobotError`).
pub fn uptime_robot_error(status: u16, message: &str) -> Value {
    json!({ "message": message, "statusCode": status })
}
