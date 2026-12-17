//! A StatusCake account in API v1's documented shapes
//! (<https://developers.statuscake.com/api/>), for the adapter's tests
//! (`StatusCakeFixtures`): uptime checks as the list gives them (an overview
//! each) and as `GET /v1/uptime/{id}` gives them (all their settings), SSL
//! and heartbeat checks, and maintenance windows. Every uptime test type
//! there is, and one the import does not know.

use super::fixture_api::{self, FixtureApi};
use serde_json::{json, Value};
use std::sync::Arc;

/// The account's API key.
pub const STATUSCAKE_KEY: &str = "statuscake_key_0123456789";

/// An HTTP check that alerts on some status codes, looks for text on the
/// page, and alerts before its certificate expires.
pub const HOME_ID: &str = "5001";
/// An HTTP check that posts raw JSON with custom headers, one of them a secret.
pub const ORDERS_ID: &str = "5002";
/// A paused HEAD check, checked constantly.
pub const DOCS_ID: &str = "5003";
/// An HTTP check for text the page must not contain.
pub const ERROR_FREE_ID: &str = "5004";
/// A ping check, checked faster than OneUptime checks.
pub const GATEWAY_ID: &str = "5005";
/// A TCP check on its port.
pub const DATABASE_ID: &str = "5006";
/// An SMTP check that names no port.
pub const MAIL_ID: &str = "5007";
/// An SSH check whose address is a URL with its port.
pub const BASTION_ID: &str = "5008";
/// A DNS check that names the server it asks and the addresses it expects.
pub const NAMES_ID: &str = "5009";
/// A test type the import does not know.
pub const PUSH_ID: &str = "5010";

/// An SSL check that alerts 30, 7 and 1 days ahead.
pub const CERTIFICATE_ID: &str = "6001";
/// A paused SSL check whose address has no scheme.
pub const SHOP_CERTIFICATE_ID: &str = "6002";
/// A heartbeat check.
pub const BACKUP_HEARTBEAT_ID: &str = "7001";

/// An uptime check as the list gives it: an overview.
fn overview(
    id: &str,
    name: &str,
    test_type: &str,
    website_url: &str,
    check_rate: u64,
    paused: bool,
) -> Value {
    json!({
        "id": id,
        "name": name,
        "test_type": test_type,
        "website_url": website_url,
        "check_rate": check_rate,
        "paused": paused,
        "status": "up",
        "contact_groups": [],
        "tags": [],
        "uptime": 100,
    })
}

/// The account's uptime checks, in its order (`STATUSCAKE_UPTIME`).
pub fn status_cake_uptime() -> Vec<Value> {
    vec![
        overview(
            HOME_ID,
            "Home page",
            "HTTP",
            "https://example.com",
            300,
            false,
        ),
        overview(
            ORDERS_ID,
            "Orders API",
            "HTTP",
            "https://api.example.com/orders",
            60,
            false,
        ),
        // Constantly: as often as OneUptime can.
        overview(DOCS_ID, "Docs", "HEAD", "https://docs.example.com", 0, true),
        overview(
            ERROR_FREE_ID,
            "Error free",
            "HTTP",
            "https://example.com/health",
            1800,
            false,
        ),
        overview(GATEWAY_ID, "Gateway", "PING", "10.0.0.1", 30, false),
        overview(DATABASE_ID, "Database", "TCP", "db.example.com", 300, false),
        overview(MAIL_ID, "Mail", "SMTP", "mail.example.com", 300, false),
        overview(
            BASTION_ID,
            "Bastion",
            "SSH",
            "ssh://bastion.example.com:2222/",
            900,
            false,
        ),
        overview(NAMES_ID, "Names", "DNS", "example.com", 3600, false),
        overview(
            PUSH_ID,
            "Old push",
            "PUSH",
            "https://example.com/push",
            300,
            false,
        ),
    ]
}

/// Each uptime check's own settings, as `GET /v1/uptime/{id}` answers them
/// (`STATUSCAKE_UPTIME_DETAILS`); none for the ping check, whose overview is
/// all of it.
fn status_cake_uptime_details(id: &str) -> Option<Value> {
    let details = match id {
        HOME_ID => json!({
            "follow_redirects": true,
            "timeout": 15,
            "find_string": "Welcome",
            "do_not_find": false,
            // The codes that raise an alert.
            "status_codes": ["404", "500", "502", "503", "504"],
            "enable_ssl_alert": true,
            "custom_header": "",
            "post_body": "",
            "post_raw": "",
        }),
        ORDERS_ID => json!({
            "post_raw": "{\"ping\": true}",
            "custom_header": "{\"X-Team\":\"shop\",\"X-Auth-Token\":\"orders-secret\"}",
            "status_codes": [],
            "enable_ssl_alert": false,
        }),
        DOCS_ID => json!({
            "follow_redirects": true,
            "find_string": "",
            "status_codes": [],
        }),
        ERROR_FREE_ID => json!({
            "find_string": "Exception",
            "do_not_find": true,
            "status_codes": [],
        }),
        DATABASE_ID => json!({ "port": 5432, "timeout": 10 }),
        MAIL_ID | PUSH_ID => json!({}),
        BASTION_ID => json!({ "port": 2222 }),
        NAMES_ID => json!({
            "dns_server": "8.8.8.8",
            "dns_ips": ["93.184.216.34"],
        }),
        _ => return None,
    };
    Some(details)
}

/// The account's SSL checks (`STATUSCAKE_SSL`).
fn status_cake_ssl() -> Vec<Value> {
    vec![
        json!({
            "id": CERTIFICATE_ID,
            "website_url": "https://example.com",
            "check_rate": 86400,
            "alert_at": [1, 7, 30],
            "paused": false,
        }),
        json!({
            "id": SHOP_CERTIFICATE_ID,
            // No scheme: a certificate is read over https all the same.
            "website_url": "shop.example.com",
            "check_rate": 3600,
            "alert_at": [],
            "paused": true,
        }),
    ]
}

/// The account's heartbeat checks (`STATUSCAKE_HEARTBEATS`).
fn status_cake_heartbeats() -> Vec<Value> {
    vec![
        json!({
            "id": BACKUP_HEARTBEAT_ID,
            "name": "Nightly backup",
            "period": 86400,
            "paused": false,
            "status": "up",
        }),
        // No id: skipped.
        json!({ "name": "Ghost", "period": 60 }),
    ]
}

/// One page of a list, as StatusCake answers it (`statusCakePage`).
pub fn status_cake_page(data: &[Value], page_count: u64, page: u64) -> Value {
    json!({
        "data": data,
        "metadata": {
            "page": page,
            "per_page": 100,
            "page_count": page_count,
            "total_count": data.len(),
        },
    })
}

/// The answer to `GET /v1/uptime/{id}`: the check's overview with its own
/// settings over it (`statusCakeDetailRoute`).
fn status_cake_detail(id: &str, details: Value) -> Value {
    let mut test = status_cake_uptime()
        .into_iter()
        .find(|listed| listed["id"] == id)
        .unwrap_or_else(|| json!({}));
    if let (Value::Object(fields), Value::Object(details)) = (&mut test, details) {
        fields.extend(details);
    }
    json!({ "data": test })
}

/// The whole account, every uptime check's settings on its own route
/// (`statusCakeApi`).
pub fn status_cake_api() -> Arc<FixtureApi> {
    let api = FixtureApi::new();
    api.route(
        "/v1/uptime",
        vec![fixture_api::json(status_cake_page(
            &status_cake_uptime(),
            1,
            1,
        ))],
    );
    for test in status_cake_uptime() {
        let id = test["id"].as_str().unwrap_or_default();
        if let Some(details) = status_cake_uptime_details(id) {
            api.route(
                &format!("/v1/uptime/{id}"),
                vec![fixture_api::json(status_cake_detail(id, details))],
            );
        }
    }
    api.route(
        "/v1/ssl",
        vec![fixture_api::json(status_cake_page(
            &status_cake_ssl(),
            1,
            1,
        ))],
    )
    .route(
        "/v1/heartbeat",
        vec![fixture_api::json(status_cake_page(
            &status_cake_heartbeats(),
            1,
            1,
        ))],
    )
    .route(
        "/v1/maintenance-windows",
        vec![fixture_api::json(status_cake_page(
            &[json!({ "id": "1", "name": "Patch night" })],
            1,
            1,
        ))],
    );
    api
}

/// An error as StatusCake answers one (`statusCakeError`).
pub fn status_cake_error(message: &str) -> Value {
    json!({ "message": message, "errors": {} })
}
