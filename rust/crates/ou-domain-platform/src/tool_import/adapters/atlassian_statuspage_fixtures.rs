//! An Atlassian Statuspage organization in REST API v1's documented shapes
//! (<https://developer.statuspage.io/>), as Node's
//! `AtlassianStatuspageFixtures` records it: two pages - a public one with a
//! component group, components in each state, email subscribers and some by
//! other means, and a private one - as `GET /v1/pages` and the lists under
//! each page answer them.

use super::fixture_api::{answer_with, json, json_status, response, FixtureAnswer, FixtureApi};
use serde_json::{json as value, Value};
use std::sync::Arc;

/// The key the tests read with.
pub const STATUSPAGE_KEY: &str = "statuspage_key_0123456789";

/// The public page.
pub const PUBLIC_PAGE_ID: &str = "pg1acme";
/// The page only team members may see.
pub const INTERNAL_PAGE_ID: &str = "pg2internal";

/// The public page's component group.
pub const WEBSITE_GROUP_ID: &str = "grp1website";
/// A component in the group, showcased.
pub const WEB_APP_ID: &str = "cmp1webapp";
/// A component in the group, not showcased, degraded.
pub const API_ID: &str = "cmp2api";
/// A component in no group.
pub const EMAIL_ID: &str = "cmp3email";
/// The private page's component, in a major outage.
pub const DATABASE_ID: &str = "cmp9database";

/// `STATUSPAGE_PAGES`: every page the key sees.
pub fn statuspage_pages() -> Vec<Value> {
    vec![
        value!({
            "id": PUBLIC_PAGE_ID,
            "name": "Acme",
            "headline": "Acme systems",
            "page_description": "Live status of Acme",
            "subdomain": "acme",
            "domain": "status.acme.com",
            "url": "https://acme.example",
            "viewers_must_be_team_members": false,
            "ip_restrictions": null,
            "allow_page_subscribers": true,
            "allow_email_subscribers": true,
            "hidden_from_search": false,
            "favicon_logo": { "url": "https://cdn.example.com/favicon.png" },
            "transactional_logo": { "url": "" },
            "hero_cover": null
        }),
        value!({
            "id": INTERNAL_PAGE_ID,
            "name": "Internal",
            "subdomain": "acme-internal",
            "viewers_must_be_team_members": true,
            "allow_page_subscribers": true,
            "allow_email_subscribers": false,
            "hidden_from_search": true,
            "favicon_logo": null,
            "transactional_logo": null,
            "hero_cover": null
        }),
        // No id: skipped.
        value!({ "name": "Ghost" }),
    ]
}

/// `PUBLIC_PAGE_COMPONENTS`: the public page's components, its group among them.
pub fn public_page_components() -> Value {
    value!([
        // A group is listed among the components too.
        {
            "id": WEBSITE_GROUP_ID,
            "name": "Website",
            "group": true,
            "position": 1,
            "status": "operational"
        },
        {
            "id": WEB_APP_ID,
            "name": "Web app",
            "description": "The app",
            "status": "operational",
            "position": 2,
            "group_id": WEBSITE_GROUP_ID,
            "showcase": true,
            "group": false
        },
        {
            "id": API_ID,
            "name": "API",
            "status": "degraded_performance",
            "position": 3,
            "group_id": WEBSITE_GROUP_ID,
            "showcase": false,
            "group": false
        },
        {
            "id": EMAIL_ID,
            "name": "Email delivery",
            "status": "operational",
            "position": 0,
            "group_id": null,
            "showcase": true,
            "group": false
        },
        // No id: skipped.
        { "name": "No id", "position": 9 }
    ])
}

/// `PUBLIC_PAGE_GROUPS`: the public page's component groups.
pub fn public_page_groups() -> Value {
    value!([
        {
            "id": WEBSITE_GROUP_ID,
            "name": "Website",
            "description": "Public website",
            "position": 1,
            "components": [WEB_APP_ID, API_ID]
        }
    ])
}

/// `PUBLIC_PAGE_SUBSCRIBERS`: the public page's active email subscribers.
pub fn public_page_subscribers() -> Value {
    value!([
        { "id": "sub1", "mode": "email", "email": "Ann@Example.com", "components": [] },
        {
            "id": "sub2",
            "mode": "email",
            "email": "bob@example.com",
            "components": [WEB_APP_ID]
        },
        // A component written as an object is read by its id.
        {
            "id": "sub3",
            "mode": "email",
            "email": "carol@example.com",
            "components": [{ "id": API_ID }]
        },
        // Not an address, and no id: skipped.
        { "id": "sub4", "mode": "email", "email": "not-an-address" },
        { "mode": "email", "email": "noid@example.com" }
    ])
}

/// `INTERNAL_PAGE_COMPONENTS`: the private page's one component.
pub fn internal_page_components() -> Value {
    value!([
        {
            "id": DATABASE_ID,
            "name": "Database",
            "status": "major_outage",
            "position": 0,
            "showcase": true,
            "group": false
        }
    ])
}

/// `statuspageApi`: the organization, as Statuspage answers each request.
/// The private page has no component groups (404).
pub fn statuspage_api() -> Arc<FixtureApi> {
    let public_page = format!("/v1/pages/{PUBLIC_PAGE_ID}");
    let internal_page = format!("/v1/pages/{INTERNAL_PAGE_ID}");
    let api = FixtureApi::new();
    api.route("/v1/pages", vec![json(Value::Array(statuspage_pages()))])
        .route(
            &format!("{public_page}/components"),
            vec![json(public_page_components())],
        )
        .route(
            &format!("{public_page}/component-groups"),
            vec![json(public_page_groups())],
        )
        .route(
            &format!("{public_page}/subscribers"),
            vec![json(public_page_subscribers())],
        )
        .route(
            &format!("{public_page}/subscribers/count"),
            vec![json(value!({
                "email": 3,
                "sms": 2,
                "webhook": 1,
                "slack": 0,
                "teams": 0,
                "integration_partner": 0
            }))],
        )
        .route(
            &format!("{internal_page}/components"),
            vec![json(internal_page_components())],
        )
        .route(
            &format!("{internal_page}/component-groups"),
            vec![json_status(statuspage_error("Not found"), 404)],
        )
        .route(
            &format!("{internal_page}/subscribers"),
            vec![json(value!([]))],
        )
        .route(
            &format!("{internal_page}/subscribers/count"),
            vec![json(value!({ "email": 0 }))],
        );
    api
}

/// `statuspageSubscribers`: `count` email subscribers of the public page,
/// numbered from `from`.
pub fn statuspage_subscribers(count: usize, from: usize) -> Vec<Value> {
    (from..from + count)
        .map(|index| {
            value!({
                "id": format!("sub-{index}"),
                "mode": "email",
                "email": format!("person{index}@example.com"),
                "components": []
            })
        })
        .collect()
}

/// `statuspagePaged`: a list as Statuspage pages it - the page asked for
/// (the first when no number is given, counting from 0), as many records as
/// `per_page` or `limit` asks for, and an empty page past the end.
pub fn statuspage_paged(records: Vec<Value>) -> FixtureAnswer {
    answer_with(move |_, url| {
        let given = |name: &str| FixtureApi::query_of(url, name).filter(|text| !text.is_empty());
        let size: usize = given("per_page")
            .or_else(|| given("limit"))
            .and_then(|text| text.parse().ok())
            .unwrap_or(0);
        let page: usize = given("page")
            .and_then(|text| text.parse().ok())
            .unwrap_or(0);
        let from = page.saturating_mul(size);
        response(
            Value::Array(records.iter().skip(from).take(size).cloned().collect()),
            200,
        )
    })
}

/// `statuspageError`: Statuspage's error body.
pub fn statuspage_error(message: &str) -> Value {
    value!({ "error": message })
}
