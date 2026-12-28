//! What a monitor of chosen components reports of a page (#17127), read over HTTP.

use super::super::{check_external_status_page, ExternalStatusPageConfig};
use super::*;
use crate::outbound_proxy::ProbeProxy;
use crate::test_support::{loopback_ssrf_policy, serve, BoxError};
use crate::trusted_ca::TrustedCas;
use crate::wire::ExternalStatusPageProviderType;
use axum::http::StatusCode;
use axum::{routing::get, Json, Router};
use chrono::Utc;
use serde_json::json;
use std::time::Duration;

type TestResult = Result<(), BoxError>;

/// The page's components: id, name, group and status. The incident "Slow API" is open on `API`.
const COMPONENTS: [(&str, &str, Option<&str>, &str); 6] = [
    ("c1", "Git Operations", Some("Git"), "degraded_performance"),
    (
        "c2",
        "Checkout  Page",
        Some("Payments API"),
        "partial_outage",
    ),
    ("c3", "Café", None, "major_outage"),
    ("c4", "API", None, "operational"),
    ("c5", "API Requests", None, "operational"),
    ("c6", "Pull Requests", None, "operational"),
];

/// A site that answers each path with its JSON.
fn site(answers: impl IntoIterator<Item = (&'static str, Value)>) -> Router {
    answers
        .into_iter()
        .fold(Router::new(), |app, (path, json)| {
            app.route(path, get(move || async move { Json(json) }))
        })
}

fn atlassian_page() -> Router {
    let mut components = vec![
        json!({ "id": "g1", "name": "Git", "group": true, "status": "degraded_performance" }),
        json!({ "id": "g2", "name": "Payments API", "group": true, "status": "partial_outage" }),
    ];
    components.extend(COMPONENTS.map(|(id, name, group, status)| {
        let group_id = group.map(|group| if group == "Git" { "g1" } else { "g2" });
        json!({ "id": id, "name": name, "group": false, "group_id": group_id, "status": status })
    }));
    let incident = json!({
        "name": "Slow API",
        "status": "investigating",
        "components": [{ "id": "c4", "name": "API" }],
    });
    site([
        (
            "/api/v2/status.json",
            json!({ "status": { "indicator": "major", "description": "Partial System Outage" } }),
        ),
        (
            "/api/v2/components.json",
            json!({ "components": components }),
        ),
        (
            "/api/v2/incidents/unresolved.json",
            json!({ "incidents": [incident] }),
        ),
    ])
}

fn incident_io_page() -> Router {
    let structure = COMPONENTS.map(|(id, name, group, _)| {
        let component = json!({ "component_id": id, "name": name });
        match group {
            Some(group) => json!({ "group": { "name": group, "components": [component] } }),
            None => json!({ "component": component }),
        }
    });
    let affected: Vec<Value> = COMPONENTS
        .iter()
        .filter(|(_, _, _, status)| *status != "operational")
        .map(|(id, _, _, status)| json!({ "component_id": id, "status": status }))
        .collect();
    site([(
        "/proxy/127.0.0.1",
        json!({ "summary": {
            "components": COMPONENTS.map(|(id, name, _, _)| json!({ "id": id, "name": name })),
            "structure": { "items": structure },
            "affected_components": affected,
            "ongoing_incidents": [
                { "name": "Slow API", "affected_components": [{ "component_id": "c4" }] },
            ],
        } }),
    )])
}

fn oneuptime_page() -> Router {
    let resources = COMPONENTS.map(|(id, name, group, status)| {
        let status = match status {
            "degraded_performance" => "Degraded",
            "partial_outage" => "Partial Outage",
            "major_outage" => "Offline",
            _ => "Operational",
        };
        json!({
            "id": id,
            "name": name,
            "groupName": group,
            "currentStatus": { "name": status, "isOperational": status == "Operational" },
            "isMonitored": true,
            "isUnderMaintenance": false,
        })
    });
    site([(
        "/status-page-api/summary/127.0.0.1",
        json!({
            "overallStatus": { "name": "Offline", "isOperational": false },
            "resources": resources,
            "activeIncidents": [{ "id": "i1", "title": "Slow API", "affectedResourceIds": ["c4"] }],
            "ongoingScheduledMaintenance": [],
        }),
    )])
}

/// The page at `url`, watched by a monitor whose step is `step`.
fn watching(url: String, step: &Value) -> ExternalStatusPageConfig {
    ExternalStatusPageConfig {
        url,
        provider: ExternalStatusPageProviderType::Auto,
        scope: PageScope::of_step(step),
        timeout: Duration::from_secs(20),
        ssrf_policy: loopback_ssrf_policy(),
        trusted_cas: TrustedCas::default(),
        proxy: ProbeProxy::default(),
        private_network_hint: None,
    }
}

async fn answer_of(
    config: &ExternalStatusPageConfig,
) -> Result<ExternalStatusPageMonitorResponse, BoxError> {
    let answer = check_external_status_page(config, 0, None).await;
    Ok(answer.ok_or("the check reported nothing")?)
}

fn names(components: &[ExternalStatusPageComponentStatus]) -> Vec<&str> {
    components.iter().map(|c| c.name.as_str()).collect()
}

#[tokio::test]
async fn chosen_components_are_found_as_the_guide_says_on_every_kind_of_page() -> TestResult {
    // What the step chooses, then the overall status, the components and the open incidents.
    let choices: [(Value, &str, &[&str], usize); 12] = [
        (
            json!({ "componentNames": ["Git*"] }),
            "degraded_performance",
            &["Git Operations"],
            0,
        ),
        (
            json!({ "componentGroupName": "Pay" }),
            "partial_outage",
            &["Checkout  Page"],
            0,
        ),
        (
            json!({ "componentNames": ["CAFÉ"] }),
            "major_outage",
            &["Café"],
            0,
        ),
        (
            json!({ "componentNames": ["checkout page"] }),
            "partial_outage",
            &["Checkout  Page"],
            0,
        ),
        // A monitor saved before it could watch several components.
        (
            json!({ "componentName": "Operations" }),
            "degraded_performance",
            &["Git Operations"],
            0,
        ),
        // Well, but an incident is open on it.
        (
            json!({ "componentNames": ["API"] }),
            "degraded_performance",
            &["API"],
            1,
        ),
        (
            json!({ "componentNames": ["* requests"] }),
            "operational",
            &["API Requests", "Pull Requests"],
            0,
        ),
        (
            json!({ "componentNames": ["Pull Requests", "Git Operations"] }),
            "degraded_performance",
            &["Git Operations", "Pull Requests"],
            0,
        ),
        (
            json!({ "componentGroupName": "git", "componentNames": ["*operations"] }),
            "degraded_performance",
            &["Git Operations"],
            0,
        ),
        // What the page does not have is no outage.
        (
            json!({ "componentNames": ["Billing"] }),
            "operational",
            &[],
            0,
        ),
        (
            json!({ "componentGroupName": "Billing" }),
            "operational",
            &[],
            0,
        ),
        (
            json!({ "componentGroupName": "Git", "componentNames": ["API"] }),
            "operational",
            &[],
            0,
        ),
    ];
    for (provider, page, own_status) in [
        (
            "Atlassian Statuspage",
            atlassian_page(),
            "Partial System Outage",
        ),
        ("incident.io", incident_io_page(), "major_outage"),
        ("OneUptime Status Page", oneuptime_page(), "major_outage"),
    ] {
        let url = format!("http://{}/", serve(page).await?);
        for (step, overall_status, components, incidents) in &choices {
            let answer = answer_of(&watching(url.clone(), step)).await?;
            let context = format!("{provider}, {step}");
            assert_eq!(answer.provider.as_deref(), Some(provider), "{context}");
            assert_eq!(answer.overall_status, *overall_status, "{context}");
            assert_eq!(names(&answer.component_statuses), *components, "{context}");
            assert_eq!(answer.active_incident_count, *incidents, "{context}");
            assert_eq!(
                answer.incidents_outside_scope_count,
                Some(1 - incidents),
                "{context}"
            );
            let chosen = step.get("componentNames").and_then(|names| names.get(0));
            let unmatched = chosen
                .and_then(Value::as_str)
                .filter(|_| components.is_empty());
            assert_eq!(
                answer.unmatched_component_names,
                unmatched.map(|name| vec![name.to_string()]),
                "{context}"
            );
        }

        // An empty list is the whole page, whatever the older filter says.
        let step = json!({ "componentNames": [], "componentName": "Git" });
        let whole = answer_of(&watching(url, &step)).await?;
        assert_eq!(whole.overall_status, own_status, "{provider}");
        assert_eq!(whole.component_statuses.len(), 6, "{provider}");
        assert_eq!(whole.active_incident_count, 1, "{provider}");
        assert_eq!(
            whole.active_incident_names,
            Some(vec!["Slow API".to_string()])
        );
        assert_eq!(whole.incidents_outside_scope_count, None, "{provider}");
    }
    Ok(())
}

#[test]
fn an_incident_counts_for_the_component_it_affects_not_for_its_namesake() -> TestResult {
    let page = json!({
        "components": [
            { "id": "g1", "name": "Europe", "group": true },
            { "id": "g2", "name": "America", "group": true },
            { "id": "c1", "name": "API", "group_id": "g1", "status": "operational" },
            { "id": "c2", "name": "API", "group_id": "g2", "status": "operational" },
        ],
        "incidents": [
            { "name": "Slow", "components": [{ "id": "c2", "name": "API" }] },
            { "name": "Without ids", "components": [{ "name": " api " }] },
            { "name": "Of nothing named", "components": [] },
        ],
    })
    .to_string();
    for (group, counted) in [
        ("Europe", vec!["Without ids"]),
        ("America", vec!["Slow", "Without ids"]),
    ] {
        let answer = super::super::parse_status_page_payload(
            &page,
            ExternalStatusPageProviderType::Auto,
            Some(group),
            &["API".to_string()],
            1.0,
            Utc::now(),
        )?;
        let counted: Vec<String> = counted.into_iter().map(ToString::to_string).collect();
        assert_eq!(answer.active_incident_names, Some(counted), "{group}");
        assert_eq!(answer.overall_status, "degraded_performance", "{group}");
    }
    Ok(())
}

fn component(status: &str, is_monitored: bool) -> PageComponent {
    PageComponent {
        name: "API".to_string(),
        status: status.to_string(),
        description: None,
        group_name: None,
        key: None,
        is_monitored,
    }
}

#[test]
fn components_are_together_as_the_worst_of_them() {
    for (statuses, has_open_incident, together) in [
        (
            &["operational", "under_maintenance"][..],
            false,
            "under_maintenance",
        ),
        (
            &["partial_outage", "degraded_performance"],
            true,
            "partial_outage",
        ),
        (&["full_outage", "major_outage"], false, "full_outage"),
        // Not a word of any known page: not operational.
        (&["operational", "on fire"], false, "on fire"),
        (&["operational"], true, "degraded_performance"),
        (&["operational"], false, "operational"),
        (&[], false, "operational"),
        (&[], true, "degraded_performance"),
    ] {
        let mut components: Vec<PageComponent> = statuses
            .iter()
            .map(|status| component(status, true))
            .collect();
        assert_eq!(
            status_of(&components, has_open_incident),
            together,
            "{statuses:?}"
        );
        // What nothing checks decides nothing, unless nothing else is watched.
        components.push(component("unknown", false));
        let with_unchecked = if statuses.is_empty() && !has_open_incident {
            "unknown"
        } else {
            together
        };
        assert_eq!(
            status_of(&components, has_open_incident),
            with_unchecked,
            "{statuses:?}"
        );
    }
}

#[test]
fn a_name_is_kept_once_and_one_of_stars_alone_is_the_whole_page() {
    let step = json!({ "componentNames": [
        " Git  Operations ", "git operations", "", "**", 7, null, "*us-east-1*",
    ] });
    let scope = PageScope::of_step(&step);
    assert_eq!(scope.names, ["Git  Operations", "*us-east-1*"]);
    assert_eq!(scope.single_name(), None);
    for (step, single_name) in [
        (json!({ "componentNames": ["us-*-api-*"] }), Some("-api-")),
        (
            json!({ "componentName": " Operations " }),
            Some("Operations"),
        ),
        (json!({ "componentName": "  " }), None),
        (json!({ "componentNames": ["*"] }), None),
        (json!({ "componentGroupName": " " }), None),
    ] {
        let scope = PageScope::of_step(&step);
        assert_eq!(scope.single_name().as_deref(), single_name, "{step}");
        assert_eq!(scope.is_whole_page(), single_name.is_none(), "{step}");
    }
}

#[test]
fn a_star_stands_for_any_text() {
    for (pattern, text, is_match) in [
        ("api", "api", true),
        ("api", "api requests", false),
        ("api*", "api requests", true),
        ("*api", "public api", true),
        ("*api*", "the api of europe", true),
        ("a*b*c", "a-b-b-c", true),
        ("a*b*c", "a-c-b", false),
        ("a*a", "a", false),
        ("a**a", "aa", true),
        ("*", "", true),
        ("", "api", false),
    ] {
        assert_eq!(
            wildcard_matches(pattern, text),
            is_match,
            "{pattern} {text}"
        );
    }
    assert_eq!(comparable("\u{a0}CAFÉ \t\u{3000}Zürich\n"), "café zürich");
}

/// A feed of items published just now, one without a title.
fn feed() -> Router {
    let titles = [
        "Unresolved DNS errors",
        "DNS errors not yet resolved",
        "Partially resolved: slow DNS",
        "Payments can't be completed",
        "",
        "Resolved: Slow API",
        "[RESOLVED] Slow API",
        "Slow API - Resolved",
        "Slow API has been resolved.",
        "Scheduled Maintenance Completed",
    ];
    let now = Utc::now().to_rfc2822();
    let items = titles.map(|t| format!("<item><title>{t}</title><pubDate>{now}</pubDate></item>"));
    let feed = format!(
        "<rss version=\"2.0\"><channel>{}</channel></rss>",
        items.concat()
    );
    Router::new().route("/feed.xml", get(move || async move { feed }))
}

/// The log keeps what was read beside what was made of it (#17153).
#[tokio::test]
async fn what_a_page_answered_goes_with_the_reading_of_it() -> TestResult {
    let long = "é".repeat(120_000);
    let long_feed = format!("<rss version=\"2.0\"><channel><title>{long}</title></channel></rss>");
    let long_page = Router::new().route("/feed.xml", get(move || async move { long_feed }));
    for (page, path, said) in [
        (atlassian_page(), "/", "Partial System Outage"),
        (incident_io_page(), "/", "ongoing_incidents"),
        (oneuptime_page(), "/", "ongoingScheduledMaintenance"),
        (feed(), "/feed.xml", "<title>Unresolved DNS errors</title>"),
        (long_page, "/feed.xml", "<channel><title>éé"),
    ] {
        let url = format!("http://{}{path}", serve(page).await?);
        let answer = answer_of(&watching(url, &json!({}))).await?;
        let raw = answer.raw_body.ok_or("nothing of the page is kept")?;
        assert!(raw.contains(said), "{said}");
        assert!(raw.chars().count() <= 100_000, "{said}");
    }
    Ok(())
}

#[tokio::test]
async fn a_feed_item_counts_until_its_title_says_that_it_is_over() -> TestResult {
    let url = format!("http://{}/feed.xml", serve(feed()).await?);
    let step = json!({ "componentGroupName": "Core" });
    let all = answer_of(&watching(url.clone(), &step)).await?;
    assert_eq!(all.provider.as_deref(), Some("RSS"));
    assert_eq!(all.overall_status, "degraded_performance");
    assert_eq!(
        names(&all.component_statuses),
        [
            "Unresolved DNS errors",
            "DNS errors not yet resolved",
            "Partially resolved: slow DNS",
            "Payments can't be completed",
            "Unknown",
        ]
    );
    assert_eq!(all.incidents_outside_scope_count, None);

    for (step, overall_status, incidents) in [
        (
            json!({ "componentNames": ["dns*errors"] }),
            "degraded_performance",
            2,
        ),
        (
            json!({ "componentName": "slow dns" }),
            "degraded_performance",
            1,
        ),
        (json!({ "componentNames": ["CDN"] }), "operational", 0),
    ] {
        let part = answer_of(&watching(url.clone(), &step)).await?;
        assert_eq!(part.overall_status, overall_status, "{step}");
        assert_eq!(part.active_incident_count, incidents, "{step}");
        assert_eq!(
            part.incidents_outside_scope_count,
            Some(5 - incidents),
            "{step}"
        );
    }
    Ok(())
}

/// Nothing chosen is on a list nobody has read: that must not pass for a page in order.
#[tokio::test]
async fn a_page_whose_components_do_not_arrive_in_time_fails_the_check() -> TestResult {
    let status = json!({ "status": { "indicator": "none" } });
    let page = site([("/api/v2/status.json", status.clone())]).route(
        "/api/v2/components.json",
        get(|| async {
            tokio::time::sleep(Duration::from_secs(30)).await;
            StatusCode::OK
        }),
    );
    let step = json!({ "componentNames": ["API"] });
    let mut slow = watching(format!("http://{}/", serve(page).await?), &step);
    slow.timeout = Duration::from_secs(1);
    let late = answer_of(&slow).await?;
    assert!(!late.is_online);
    assert_eq!(late.is_timeout, Some(true));

    // A page that has no such list is checked without it, and says that `API` is not on it.
    let page = site([("/api/v2/status.json", status)]);
    let bare = answer_of(&watching(format!("http://{}/", serve(page).await?), &step)).await?;
    assert!(bare.is_online);
    assert_eq!(bare.overall_status, "operational");
    assert_eq!(
        bare.unmatched_component_names,
        Some(vec!["API".to_string()])
    );
    Ok(())
}

#[test]
fn a_check_names_a_few_incidents_and_none_at_full_length() -> TestResult {
    let long = format!("  {}  ", "ä".repeat(300));
    let names = std::iter::repeat_n(long.as_str(), 30);
    let reported = reported_names(names).ok_or("no names")?;
    assert_eq!(reported.len(), 20);
    assert_eq!(reported[0], format!("{}…", "ä".repeat(199)));
    assert_eq!(reported_names(["", " "].into_iter()), None);
    Ok(())
}
