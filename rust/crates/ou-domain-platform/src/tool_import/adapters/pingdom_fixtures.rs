//! A Pingdom account in API 3.1's documented shapes, for the adapter's tests
//! (Node's `PingdomFixtures.ts`, <https://docs.pingdom.com/api/>): the check
//! list as `GET /checks` answers it, and each check's own settings as
//! `GET /checks/{id}` answers them - keyed by its type, as Pingdom writes
//! them. Every check type the import knows, the ones it does not,
//! transaction checks and maintenance windows.

use super::fixture_api::{json, FixtureApi};
use serde_json::{json as value, Map, Value};
use std::sync::Arc;

/// The API token the account is read with.
pub const PINGDOM_TOKEN: &str = "pingdom_read_0123456789";

/// An HTTPS home page with the text it should contain, down 14 days before
/// its certificate expires.
pub const HOME_ID: i64 = 1001;
/// A paused HTTPS API on port 8443 that posts JSON and sends a secret header.
pub const ORDERS_ID: i64 = 1002;
/// A plain HTTP sign-in page with text it should not contain, its headers as lines.
pub const LOGIN_ID: i64 = 1003;
/// A TCP check of a database's port.
pub const DATABASE_ID: i64 = 1004;
/// A TCP check that talks to the port.
pub const REDIS_ID: i64 = 1005;
/// An SMTP check over TLS.
pub const MAIL_ID: i64 = 1006;
/// An IMAP check, every 30 minutes.
pub const INBOX_ID: i64 = 1007;
/// A ping check.
pub const GATEWAY_ID: i64 = 1008;
/// A DNS check, with its name server and the address it expects.
pub const NAMES_ID: i64 = 1009;
/// A UDP check.
pub const SYSLOG_ID: i64 = 1010;
/// A custom HTTP check.
pub const CUSTOM_ID: i64 = 1011;
/// An HTTPS check with nothing else said.
pub const PLAIN_ID: i64 = 1012;

/// A transaction check.
pub const TRANSACTION_ID: i64 = 77;

/// A check as the list names it (`listed`).
fn listed(
    id: i64,
    name: &str,
    check_type: &str,
    hostname: &str,
    resolution: i64,
    status: Option<&str>,
) -> Value {
    value!({
        "id": id,
        "name": name,
        "type": check_type,
        "hostname": hostname,
        "resolution": resolution,
        "status": status.unwrap_or("up"),
        "created": 1_700_000_000,
        "lasttesttime": 1_760_000_000,
        "tags": [],
    })
}

/// The checks `GET /checks` lists, in the account's order (`PINGDOM_CHECKS`).
pub fn pingdom_checks() -> Vec<Value> {
    vec![
        listed(HOME_ID, "Home page", "http", "example.com", 5, None),
        listed(
            ORDERS_ID,
            "Orders API",
            "http",
            "api.example.com",
            1,
            Some("paused"),
        ),
        listed(LOGIN_ID, "Login", "http", "login.example.com", 15, None),
        listed(DATABASE_ID, "Database", "tcp", "db.example.com", 5, None),
        listed(REDIS_ID, "Redis", "tcp", "cache.example.com", 1, None),
        listed(MAIL_ID, "Mail", "smtp", "mail.example.com", 5, None),
        listed(INBOX_ID, "Inbox", "imap", "imap.example.com", 30, None),
        listed(GATEWAY_ID, "Gateway", "ping", "10.0.0.1", 1, None),
        listed(NAMES_ID, "Name server", "dns", "example.com", 60, None),
        listed(SYSLOG_ID, "Syslog", "udp", "logs.example.com", 5, None),
        listed(
            CUSTOM_ID,
            "Custom",
            "httpcustom",
            "custom.example.com",
            5,
            None,
        ),
        listed(PLAIN_ID, "Plain site", "http", "plain.example.com", 5, None),
    ]
}

/// Each check's own settings, under `type.<its type>` (`PINGDOM_CHECK_DETAILS`).
fn check_details() -> Vec<(i64, Value)> {
    vec![
        (
            HOME_ID,
            value!({ "type": { "http": {
                "url": "/",
                "encryption": true,
                "port": 443,
                "shouldcontain": "Welcome",
                "requestheaders": { "User-Agent": "Pingdom.com_bot_version_1.4" },
                "verify_certificate": true,
                "ssl_down_days_before": 14,
            } } }),
        ),
        (
            ORDERS_ID,
            value!({ "type": { "http": {
                "url": "/orders",
                "encryption": true,
                "port": 8443,
                "postdata": "{\"ping\": true}",
                "requestheaders": {
                    "User-Agent": "Pingdom.com_bot_version_1.4",
                    "X-Team": "shop",
                    "X-Api-Key": "orders-secret",
                },
                "verify_certificate": true,
                "ssl_down_days_before": 0,
            } } }),
        ),
        (
            LOGIN_ID,
            value!({ "type": { "http": {
                "url": "login",
                "encryption": false,
                "port": 80,
                "shouldnotcontain": "Error",
                "username": "admin",
                // "Name: value" lines, the other shape Pingdom writes.
                "requestheaders": ["X-Env: prod"],
                "verify_certificate": false,
                "ssl_down_days_before": 7,
            } } }),
        ),
        (DATABASE_ID, value!({ "type": { "tcp": { "port": 5432 } } })),
        (
            REDIS_ID,
            value!({ "type": { "tcp": {
                "port": 6379,
                "stringtosend": "PING",
                "stringtoexpect": "PONG",
            } } }),
        ),
        (
            MAIL_ID,
            value!({ "type": { "smtp": { "encryption": true } } }),
        ),
        (
            INBOX_ID,
            value!({ "type": { "imap": { "encryption": false } } }),
        ),
        (
            NAMES_ID,
            value!({ "type": { "dns": {
                "nameserver": "8.8.8.8",
                "expectedip": "93.184.216.34",
            } } }),
        ),
        (
            PLAIN_ID,
            value!({ "type": { "http": { "url": "/", "encryption": true } } }),
        ),
    ]
}

/// The account's API (`pingdomApi`): the check list, each check's own
/// settings, a transaction check (and one with no id), and three
/// maintenance windows.
pub fn pingdom_api() -> Arc<FixtureApi> {
    let api = FixtureApi::new();
    api.route(
        "/api/3.1/checks",
        vec![json(value!({
            "checks": pingdom_checks(),
            "counts": { "total": 12, "limited": 12 },
        }))],
    );
    // `pingdomCheckRoute`: `{ check: { id, ...its settings } }`.
    for (id, details) in check_details() {
        let mut check = Map::new();
        check.insert("id".to_string(), value!(id));
        if let Value::Object(details) = details {
            check.extend(details);
        }
        api.route(
            &format!("/api/3.1/checks/{id}"),
            vec![json(value!({ "check": check }))],
        );
    }
    api.route(
        "/api/3.1/tms/check",
        vec![json(value!({
            "checks": [
                { "id": TRANSACTION_ID, "name": "Checkout flow", "active": true },
                { "name": "No id" },
            ],
        }))],
    );
    api.route(
        "/api/3.1/maintenance",
        vec![json(value!({
            "maintenance": [
                { "id": 1, "description": "Patch night" },
                { "id": 2, "description": "Quarterly" },
                { "id": 3, "description": "Move" },
            ],
        }))],
    );
    api
}

/// Pingdom's answer to a request it refuses (`pingdomError`).
pub fn pingdom_error(status: u16, message: &str) -> Value {
    value!({
        "error": { "statuscode": status, "statusdesc": "", "errormessage": message },
    })
}
