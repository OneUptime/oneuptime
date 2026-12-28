//! A Better Stack Uptime team in API v2's documented shapes
//! (<https://betterstack.com/docs/uptime/api/>), as Node's
//! `BetterStackFixtures` records it: JSON:API records of
//! `{ id, type, attributes }`, paged with `pagination.next`. Every monitor
//! type the import knows and the ones it does not, heartbeats (one sharing an
//! id with a monitor, as the two lists may), a public status page with
//! sections, each kind of resource and subscribers, and a private one. For a
//! page with more subscribers than one read collects, as many as a test asks
//! for, paged as Better Stack pages them.

use super::fixture_api::{answer_with, json, response, FixtureAnswer, FixtureApi};
use serde_json::{json as value, Value};
use std::sync::Arc;

/// The token the tests read with.
pub const BETTER_STACK_TOKEN: &str = "bs_team_token_0123456789";

/// A status monitor that also warns before its certificate expires.
pub const HOME_ID: &str = "2001";
/// A keyword monitor sent as HEAD.
pub const CHECKOUT_ID: &str = "2002";
/// A keyword absence monitor.
pub const ERROR_FREE_ID: &str = "2003";
/// An expected status code monitor that posts, with secrets, paused.
pub const ORDERS_ID: &str = "2004";
/// A ping monitor.
pub const GATEWAY_ID: &str = "2005";
/// A TCP monitor, its timeout in milliseconds.
pub const DATABASE_ID: &str = "2006";
/// An SMTP monitor on two ports.
pub const MAIL_ID: &str = "2007";
/// A DNS monitor.
pub const NAMES_ID: &str = "2008";
/// A UDP monitor, which OneUptime has no monitor for.
pub const SYSLOG_ID: &str = "2009";
/// A Playwright monitor, which OneUptime has no monitor for.
pub const SIGNUP_ID: &str = "2010";

/// A heartbeat.
pub const BACKUP_HEARTBEAT_ID: &str = "3001";
/// A paused heartbeat with the same id as the Checkout monitor: the two lists
/// number apart.
pub const SYNC_HEARTBEAT_ID: &str = "2002";

/// The public status page.
pub const PUBLIC_PAGE_ID: &str = "4001";
/// The status page behind a password.
pub const INTERNAL_PAGE_ID: &str = "4002";

/// `record`: a JSON:API record, with no id when `id` is none.
fn record(kind: &str, id: Option<&str>, attributes: Value) -> Value {
    match id {
        Some(id) => value!({ "id": id, "type": kind, "attributes": attributes }),
        None => value!({ "type": kind, "attributes": attributes }),
    }
}

/// `Number(id)`: an id as the number a resource names it by.
fn number(id: &str) -> Value {
    id.parse::<i64>().map_or(Value::Null, Value::from)
}

/// `monitor`: a monitor record, `attributes` over what every one has.
fn monitor(id: Option<&str>, attributes: Value) -> Value {
    let mut merged = value!({
        "team_name": "Acme",
        "status": "up",
        "paused_at": null,
        "check_frequency": 300,
        "follow_redirects": true,
        "request_headers": [],
    });
    if let (Value::Object(merged), Value::Object(given)) = (&mut merged, attributes) {
        merged.extend(given);
    }
    record("monitor", id, merged)
}

/// `BETTER_STACK_MONITORS`: the team's monitors, the last with no id.
pub fn better_stack_monitors() -> Vec<Value> {
    vec![
        monitor(
            Some(HOME_ID),
            value!({
                "pronounceable_name": "Home page",
                "monitor_type": "status",
                "url": "https://example.com",
                "http_method": "get",
                "check_frequency": 180,
                "request_timeout": 30,
                "ssl_expiration": 14,
            }),
        ),
        monitor(
            Some(CHECKOUT_ID),
            value!({
                "pronounceable_name": "Checkout",
                "monitor_type": "keyword",
                "url": "https://shop.example.com",
                "http_method": "head",
                "required_keyword": "Pay now",
                "check_frequency": 60,
                "follow_redirects": false,
            }),
        ),
        monitor(
            Some(ERROR_FREE_ID),
            value!({
                "pronounceable_name": "Error free",
                "monitor_type": "keyword_absence",
                "url": "https://example.com/health",
                "required_keyword": "Exception",
            }),
        ),
        monitor(
            Some(ORDERS_ID),
            value!({
                "pronounceable_name": "Orders API",
                "monitor_type": "expected_status_code",
                "url": "https://api.example.com/orders",
                "http_method": "post",
                "request_body": "{\"ping\": true}",
                "request_headers": [
                    { "id": "1", "name": "X-Team", "value": "shop" },
                    { "id": "2", "name": "Authorization", "value": "Bearer orders-secret" },
                ],
                "expected_status_codes": [200, 201, 202, 204],
                "auth_username": "api",
                "auth_password": "never-read",
                "paused_at": "2026-09-01T00:00:00.000Z",
                "status": "paused",
            }),
        ),
        monitor(
            Some(GATEWAY_ID),
            value!({
                "pronounceable_name": "Gateway",
                "monitor_type": "ping",
                "url": "10.0.0.1",
                "check_frequency": 30,
            }),
        ),
        monitor(
            Some(DATABASE_ID),
            value!({
                "pronounceable_name": "Database",
                "monitor_type": "tcp",
                "url": "db.example.com",
                "port": "5432",
                // Milliseconds, for a TCP monitor.
                "request_timeout": 5000,
            }),
        ),
        monitor(
            Some(MAIL_ID),
            value!({
                "pronounceable_name": "Mail",
                "monitor_type": "smtp",
                "url": "mail.example.com",
                "port": "25,465",
            }),
        ),
        monitor(
            Some(NAMES_ID),
            value!({
                "pronounceable_name": "Names",
                "monitor_type": "dns",
                // The server to ask; the name to look up is the request body.
                "url": "1.1.1.1",
                "request_body": "example.com",
                "required_keyword": "93.184.216.34",
            }),
        ),
        monitor(
            Some(SYSLOG_ID),
            value!({
                "pronounceable_name": "Syslog",
                "monitor_type": "udp",
                "url": "logs.example.com",
                "port": "514",
            }),
        ),
        monitor(
            Some(SIGNUP_ID),
            value!({
                "pronounceable_name": "Signup flow",
                "monitor_type": "playwright",
                "url": "https://example.com/signup",
            }),
        ),
        // A record with no id: skipped.
        monitor(
            None,
            value!({ "pronounceable_name": "Ghost", "monitor_type": "status" }),
        ),
    ]
}

/// `BETTER_STACK_HEARTBEATS`: the team's heartbeats.
pub fn better_stack_heartbeats() -> Vec<Value> {
    vec![
        record(
            "heartbeat",
            Some(BACKUP_HEARTBEAT_ID),
            value!({
                "name": "Nightly backup",
                "period": 86400,
                "grace": 3600,
                "status": "up",
                "paused_at": null,
            }),
        ),
        record(
            "heartbeat",
            Some(SYNC_HEARTBEAT_ID),
            value!({
                "name": "Hourly sync",
                "period": 3600,
                "grace": 0,
                "status": "paused",
                "paused_at": "2026-09-01T00:00:00.000Z",
            }),
        ),
    ]
}

/// `BETTER_STACK_STATUS_PAGES`: the public page and the one behind a password.
pub fn better_stack_status_pages() -> Vec<Value> {
    vec![
        record(
            "status_page",
            Some(PUBLIC_PAGE_ID),
            value!({
                "company_name": "Acme",
                "company_url": "https://acme.example",
                "subdomain": "acme",
                "custom_domain": "status.acme.com",
                "subscribable": true,
                "hide_from_search_engines": false,
                "password_enabled": false,
                "ip_allowlist": [],
                "history": 90,
                "logo_url": "https://cdn.example.com/logo.png",
            }),
        ),
        record(
            "status_page",
            Some(INTERNAL_PAGE_ID),
            value!({
                "company_name": "Internal",
                "subdomain": "acme-internal",
                "subscribable": false,
                "hide_from_search_engines": true,
                "password_enabled": true,
            }),
        ),
    ]
}

/// `PUBLIC_PAGE_SECTIONS`: the public page's sections, out of order.
pub fn public_page_sections() -> Vec<Value> {
    vec![
        record(
            "status_page_section",
            Some("51"),
            value!({ "name": "Website", "position": 1 }),
        ),
        record(
            "status_page_section",
            Some("50"),
            value!({ "name": "API", "position": 0 }),
        ),
    ]
}

/// `PUBLIC_PAGE_RESOURCES`: what the public page shows, out of order - each
/// kind of resource.
pub fn public_page_resources() -> Vec<Value> {
    vec![
        record(
            "status_page_resource",
            Some("61"),
            value!({
                "resource_id": number(HOME_ID),
                "resource_type": "Monitor",
                "public_name": "Home page",
                "explanation": "Our website",
                "status_page_section_id": 51,
                "position": 1,
                "widget_type": "history",
            }),
        ),
        record(
            "status_page_resource",
            Some("62"),
            value!({
                "resource_id": number(ORDERS_ID),
                "resource_type": "Monitor",
                "public_name": "Orders",
                "status_page_section_id": 50,
                "position": 0,
                "widget_type": "plain",
            }),
        ),
        record(
            "status_page_resource",
            Some("63"),
            value!({
                "resource_id": number(SYNC_HEARTBEAT_ID),
                "resource_type": "Heartbeat",
                "public_name": "Sync",
                "status_page_section_id": 51,
                "position": 2,
                "widget_type": "response_times",
            }),
        ),
        record(
            "status_page_resource",
            Some("64"),
            value!({
                "resource_type": "ManuallyTrackedItem",
                "public_name": "Support desk",
                // A section the page does not have: shown outside any group.
                "status_page_section_id": 999,
                "position": 3,
                "widget_type": "plain",
            }),
        ),
        record(
            "status_page_resource",
            Some("65"),
            value!({
                "resource_id": 9,
                "resource_type": "WebhookIntegration",
                "public_name": "Deploys",
                "position": 4,
                "widget_type": "plain",
            }),
        ),
    ]
}

/// `PUBLIC_PAGE_SUBSCRIBERS`: the public page's email subscribers.
pub fn public_page_subscribers() -> Vec<Value> {
    vec![
        record(
            "status_page_subscriber",
            Some("71"),
            value!({
                "email": "Ann@Example.com",
                "confirmed_at": "2026-01-02T03:04:05.000Z",
                "status_page_resource_ids": [],
            }),
        ),
        record(
            "status_page_subscriber",
            Some("72"),
            value!({ "email": "bob@example.com", "confirmed_at": null }),
        ),
        record(
            "status_page_subscriber",
            Some("73"),
            value!({
                "email": "carol@example.com",
                "confirmed_at": "2026-01-02T03:04:05.000Z",
                "status_page_resource_ids": [61, 63],
            }),
        ),
        // Not an address: skipped.
        record(
            "status_page_subscriber",
            Some("74"),
            value!({ "email": "not-an-email", "confirmed_at": "2026-01-02T03:04:05.000Z" }),
        ),
        // No id: skipped.
        record(
            "status_page_subscriber",
            None,
            value!({ "email": "noid@example.com", "confirmed_at": "2026-01-02T03:04:05.000Z" }),
        ),
    ]
}

/// `INTERNAL_PAGE_RESOURCES`: what the page behind a password shows.
pub fn internal_page_resources() -> Vec<Value> {
    vec![record(
        "status_page_resource",
        Some("66"),
        value!({
            "resource_id": number(DATABASE_ID),
            "resource_type": "Monitor",
            "public_name": "Database",
            "position": 0,
            "widget_type": "history",
        }),
    )]
}

/// `betterStackPage`: one page of a list, saying the next one when there is.
pub fn better_stack_page(data: Vec<Value>, next: Option<&str>) -> Value {
    value!({
        "data": data,
        "pagination": { "first": "first", "last": "last", "prev": null, "next": next },
    })
}

/// `betterStackSubscribers`: `count` confirmed email subscribers of a page,
/// numbered from `from`.
pub fn better_stack_subscribers(count: usize, from: usize) -> Vec<Value> {
    (0..count)
        .map(|index| {
            record(
                "status_page_subscriber",
                Some(&(100_000 + from + index).to_string()),
                value!({
                    "email": format!("person{}@example.com", from + index),
                    "confirmed_at": "2026-01-02T03:04:05.000Z",
                    "status_page_resource_ids": [],
                }),
            )
        })
        .collect()
}

/// `betterStackPaged`: a list as Better Stack pages it - the page asked for
/// (counting from 1), as many records as `per_page` asks for, and
/// `pagination.next` while records are left after it.
pub fn better_stack_paged(records: Vec<Value>) -> FixtureAnswer {
    answer_with(move |_, url| {
        let size = FixtureApi::query_of(url, "per_page")
            .and_then(|size| size.parse::<usize>().ok())
            .unwrap_or(0);
        let page = FixtureApi::query_of(url, "page")
            .and_then(|page| page.parse::<usize>().ok())
            .unwrap_or(1);
        let from = page.saturating_sub(1) * size;
        let data: Vec<Value> = records.iter().skip(from).take(size).cloned().collect();
        let next = (from + size < records.len()).then(|| {
            let mut next = url.clone();
            next.set_query(Some(&format!("per_page={size}&page={}", page + 1)));
            next.to_string()
        });
        response(better_stack_page(data, next.as_deref()), 200)
    })
}

/// `betterStackApi`: the team, as Better Stack's Uptime API answers it.
pub fn better_stack_api() -> Arc<FixtureApi> {
    let api = FixtureApi::new();
    let public_page = format!("/api/v2/status-pages/{PUBLIC_PAGE_ID}");
    let internal_page = format!("/api/v2/status-pages/{INTERNAL_PAGE_ID}");
    api.route(
        "/api/v2/monitors",
        vec![json(better_stack_page(better_stack_monitors(), None))],
    )
    .route(
        "/api/v2/heartbeats",
        vec![json(better_stack_page(better_stack_heartbeats(), None))],
    )
    .route(
        "/api/v2/status-pages",
        vec![json(better_stack_page(better_stack_status_pages(), None))],
    )
    .route(
        &format!("{public_page}/sections"),
        vec![json(better_stack_page(public_page_sections(), None))],
    )
    .route(
        &format!("{public_page}/resources"),
        vec![json(better_stack_page(public_page_resources(), None))],
    )
    .route(
        &format!("{public_page}/subscribers"),
        vec![json(better_stack_page(public_page_subscribers(), None))],
    )
    .route(
        &format!("{internal_page}/sections"),
        vec![json(better_stack_page(Vec::new(), None))],
    )
    .route(
        &format!("{internal_page}/resources"),
        vec![json(better_stack_page(internal_page_resources(), None))],
    )
    .route(
        &format!("{internal_page}/subscribers"),
        vec![json(better_stack_page(Vec::new(), None))],
    );
    api
}

/// `betterStackError`: an error as Better Stack answers it.
pub fn better_stack_error(message: &str) -> Value {
    value!({ "errors": message })
}
