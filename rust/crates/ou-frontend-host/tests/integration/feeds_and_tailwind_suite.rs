//! Comprehensive unit, HTTP handler, and live PostgreSQL integration tests for
//! Status Page RSS feeds (`/rss`, `/status-page/{id}/rss`), RFC 5545 scheduled
//! maintenance calendars (`/maintenance.ics`, `/status-page/{id}/maintenance.ics`,
//! `?event={uuid}`), `llms.txt` endpoints, Tailwind stylesheet class parsing,
//! and `status_page_loads_tailwind_runtime`.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri};
use chrono::{DateTime, Duration, TimeZone, Utc};
use http_body_util::BodyExt;
use ou_base_api::session_token::{sign_ordered, sign_session_token, SessionTokenFields};
use ou_base_api::{PgAuthResolver, PgAuthSettings};
use ou_frontend_host::feeds::{
    affected_resource_labels, calendar_etag, describe_maintenance_window, escape_ical_text,
    fold_ical_line, if_none_match_matches, is_maintenance_called_off,
    maintenance_description_to_plain_text, render_public_dashboard_llms_txt,
    render_status_page_llms_txt, render_status_page_maintenance_ics, render_status_page_rss_xml,
    rss_etag, unfold_ical, IncidentDisplayMode, MaintenanceCalendarEvent,
    ScheduledMaintenanceStateMeta, StatusPageMaintenanceFeedData, StatusPageResourceMeta,
    StatusPageRssAnnouncement, StatusPageRssEpisode, StatusPageRssFeedData, StatusPageRssIncident,
    StatusPageRssMaintenance, LLMS_TXT_CACHE_CONTROL, MAINTENANCE_CALENDAR_CACHE_CONTROL,
    MAINTENANCE_CALENDAR_CALLED_OFF_LINE, MAINTENANCE_CALENDAR_MAX_EVENTS,
    MAINTENANCE_CALENDAR_TRUNCATED_NOTE, PRIVATE_FEED_CACHE_CONTROL,
    PUBLIC_STATUS_PAGE_RSS_CACHE_CONTROL, STATUS_PAGE_CALENDAR_NO_MAINTENANCE_REASON,
    STATUS_PAGE_CALENDAR_PRIVATE_REASON,
};
use ou_frontend_host::pg_resolver::{PgFrontendResolver, PgFrontendSettings};
use ou_frontend_host::public_pages::{
    read_frontend_tailwind_classes, read_stylesheet_classes, status_page_loads_tailwind_runtime,
    stylesheet_holds_custom_code_classes,
};
use ou_frontend_host::spa::{
    CustomDomainKind, Feed, FrontendDomainResolver, InMemoryFrontendResolver, PageFeeds,
    ProductBranding, PublicDashboardDocumentMeta, StaticProductBrandingProvider,
    StatusPageDocumentMeta,
};
use ou_frontend_host::testing::{rows, Dashboard, Page, PRIMARY_HOST, SIGNING_KEY};
use sqlx::PgPool;
use tempfile::tempdir;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn utc(y: i32, m: u32, d: u32, hh: u32, mm: u32, ss: u32) -> Result<DateTime<Utc>, String> {
    Utc.with_ymd_and_hms(y, m, d, hh, mm, ss)
        .single()
        .ok_or_else(|| format!("invalid datetime {y}-{m}-{d} {hh}:{mm}:{ss}"))
}

fn header_str(resp: &axum::response::Response, name: &str) -> Option<String> {
    resp.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

async fn body_string(resp: axum::response::Response) -> Result<String, Box<dyn std::error::Error>> {
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok(String::from_utf8(bytes.to_vec())?)
}

fn page_feeds(
    resolver: Arc<dyn FrontendDomainResolver>,
    branding: Option<ProductBranding>,
) -> PageFeeds {
    PageFeeds {
        primary_host: PRIMARY_HOST.to_string(),
        http_protocol: "https".to_string(),
        branding: Arc::new(StaticProductBrandingProvider(branding)),
        resolver,
        limits: ou_frontend_host::in_process_calendar_limits(),
    }
}

async fn send_req(
    feeds: &PageFeeds,
    method: Method,
    host_header: &str,
    uri: &str,
    extra_headers: &[(&str, &str)],
) -> Result<axum::response::Response, Box<dyn std::error::Error>> {
    send_req_with_ip(
        feeds,
        method,
        host_header,
        uri,
        extra_headers,
        IpAddr::V4(Ipv4Addr::LOCALHOST),
    )
    .await
}

async fn send_req_with_ip(
    feeds: &PageFeeds,
    method: Method,
    host_header: &str,
    uri: &str,
    extra_headers: &[(&str, &str)],
    client_ip: IpAddr,
) -> Result<axum::response::Response, Box<dyn std::error::Error>> {
    let mut headers = HeaderMap::new();
    if !host_header.is_empty() {
        headers.insert(header::HOST, HeaderValue::from_str(host_header)?);
    }
    for &(name, value) in extra_headers {
        headers.insert(
            axum::http::HeaderName::from_bytes(name.as_bytes())?,
            HeaderValue::from_str(value)?,
        );
    }
    let parsed_uri: Uri = uri.parse()?;
    let feed = Feed::at(parsed_uri.path()).ok_or_else(|| format!("{uri} is no feed's address"))?;
    Ok(feeds
        .answer(feed, &method, &headers, &parsed_uri, client_ip)
        .await)
}

// ============================================================================
// 1. Tailwind Stylesheet Class Reader & status_page_loads_tailwind_runtime
// ============================================================================

#[test]
fn read_stylesheet_classes_handles_escapes_at_rules_strings_comments_and_decimals() {
    let css = concat!(
        "/*! tailwindcss v3.4.5 | https://tailwindcss.com */",
        "/* .commented{} */",
        "[data-x=\".attribute\"]{content:\".string{\"}",
        "@font-face{font-family:\"Inter\";src:url(a.woff2);}",
        "@keyframes spin{0%{opacity:0}33.3%{opacity:.5}to{opacity:1}}",
        "@-webkit-keyframes pulse{50.5%{opacity:.25}}",
        "@layer utilities{.flex{display:flex}.md\\:flex{display:flex}.\\32xl\\:p-4{padding:1rem}}",
        "@media (min-width:40.5rem){.bg-\\[\\#123\\]{background:#123}.\\31 0{order:10}.a\\{b\\}{}}",
        "@supports (display:grid){.supported:not(.excluded):is(.nested *)::before{opacity:.5}}",
        ".5{opacity:.5}.\\1F600 x{}.\\0 z{}.after{background:url(a.png)}",
    );

    let classes = read_stylesheet_classes(css);
    for expected in [
        "flex",
        "md:flex",
        "2xl:p-4",
        "bg-[#123]",
        "10",
        "a{b}",
        "supported",
        "excluded",
        "nested",
        "\u{1F600}x",
        "\u{FFFD}z",
        "after",
    ] {
        assert!(
            classes.contains(expected),
            "expected class {expected:?} in {classes:?}"
        );
    }
    for forbidden in [
        "commented",
        "attribute",
        "string",
        "5",
        "3",
        "25",
        "woff2",
        "png",
        "com",
        "tailwindcss",
    ] {
        assert!(
            !classes.contains(forbidden),
            "unexpected class {forbidden:?} in {classes:?}"
        );
    }

    // Empty and truncated CSS never panic.
    assert!(read_stylesheet_classes("").is_empty());
    let truncated = read_stylesheet_classes(".a{}.b");
    assert_eq!(truncated, HashSet::from(["a".to_string()]));
    let unclosed_str = read_stylesheet_classes(".a{content:\"}");
    assert_eq!(unclosed_str, HashSet::from(["a".to_string()]));
}

#[test]
fn read_frontend_tailwind_classes_and_holds_check() -> TestResult {
    let dir = tempdir()?;
    let dist = dir.path().join("dist");
    std::fs::create_dir_all(&dist)?;

    // No stylesheet yet -> None.
    assert!(read_frontend_tailwind_classes(&dist).is_none());

    // Single valid stylesheet -> parsed classes.
    let sheet_a = dist.join("tailwind-0123456789AB.css");
    std::fs::write(&sheet_a, ".flex{display:flex}.md\\:flex{display:flex}")?;
    let classes = read_frontend_tailwind_classes(&dist).ok_or("expected parsed classes")?;
    assert!(classes.contains("flex"));
    assert!(classes.contains("md:flex"));

    assert!(stylesheet_holds_custom_code_classes(
        Some(&["flex".to_string(), "md:flex".to_string()]),
        Some(&classes)
    ));
    assert!(stylesheet_holds_custom_code_classes(
        Some(&[]),
        Some(&classes)
    ));
    assert!(!stylesheet_holds_custom_code_classes(
        Some(&["Flex".to_string()]),
        Some(&classes)
    ));
    assert!(!stylesheet_holds_custom_code_classes(
        Some(&["flex".to_string(), "w-[13px]".to_string()]),
        Some(&classes)
    ));
    assert!(!stylesheet_holds_custom_code_classes(None, Some(&classes)));
    assert!(!stylesheet_holds_custom_code_classes(Some(&[]), None));

    // Two stylesheets -> ambiguous, returns None.
    std::fs::write(dist.join("tailwind-FEDCBA987654.css"), ".grid{}")?;
    assert!(read_frontend_tailwind_classes(&dist).is_none());
    Ok(())
}

#[tokio::test]
async fn status_page_loads_tailwind_runtime_covers_all_five_branches() -> TestResult {
    let sp_id = Uuid::new_v4().to_string();
    let mut resolver = InMemoryFrontendResolver::default();
    resolver
        .customization_hosts
        .insert("status.acme.test".to_string(), sp_id.clone());

    let sheet: HashSet<String> = ["flex", "items-center", "md:flex"]
        .into_iter()
        .map(String::from)
        .collect();

    let make_meta = |has_custom_code: bool, classes: Option<Vec<&str>>| StatusPageDocumentMeta {
        id: sp_id.clone(),
        title: "Acme Status".to_string(),
        has_custom_code,
        custom_code_classes: classes.map(|v| v.into_iter().map(String::from).collect()),
        is_archived_or_missing: false,
        ..StatusPageDocumentMeta::default()
    };

    // Branch 1: Preview path or missing/archived page -> always false.
    let custom_js_meta = make_meta(true, None);
    assert!(
        !status_page_loads_tailwind_runtime(
            &resolver,
            Some("status.acme.test"),
            PRIMARY_HOST,
            true,
            Some(&custom_js_meta),
            Some(&sheet),
        )
        .await
    );
    let missing_meta = StatusPageDocumentMeta::not_found();
    assert!(
        !status_page_loads_tailwind_runtime(
            &resolver,
            Some("status.acme.test"),
            PRIMARY_HOST,
            false,
            Some(&missing_meta),
            Some(&sheet),
        )
        .await
    );

    // Branch 2: Lookup failed (None) -> true on custom domain, false on primary/localhost/missing.
    assert!(
        status_page_loads_tailwind_runtime(
            &resolver,
            Some("status.acme.test"),
            PRIMARY_HOST,
            false,
            None,
            Some(&sheet),
        )
        .await
    );
    for host in [
        Some(PRIMARY_HOST),
        Some("localhost:3000"),
        Some("ingress"),
        None,
    ] {
        assert!(
            !status_page_loads_tailwind_runtime(
                &resolver,
                host,
                PRIMARY_HOST,
                false,
                None,
                Some(&sheet),
            )
            .await,
            "expected false for host={host:?}"
        );
    }

    // Branch 3: No custom code -> false.
    let plain_meta = make_meta(false, None);
    assert!(
        !status_page_loads_tailwind_runtime(
            &resolver,
            Some("status.acme.test"),
            PRIMARY_HOST,
            false,
            Some(&plain_meta),
            Some(&sheet),
        )
        .await
    );

    // Branch 4: Custom HTML whose classes are all in compiled stylesheet -> false.
    let covered_meta = make_meta(true, Some(vec!["flex", "md:flex"]));
    assert!(
        !status_page_loads_tailwind_runtime(
            &resolver,
            Some("status.acme.test"),
            PRIMARY_HOST,
            false,
            Some(&covered_meta),
            Some(&sheet),
        )
        .await
    );

    // Branch 5: Missing class or unknown classes (custom JS) or no stylesheet ->
    // true only when customizations are served on that verified non-primary host.
    let uncovered_meta = make_meta(true, Some(vec!["flex", "w-[13px]"]));
    assert!(
        status_page_loads_tailwind_runtime(
            &resolver,
            Some("status.acme.test"),
            PRIMARY_HOST,
            false,
            Some(&uncovered_meta),
            Some(&sheet),
        )
        .await
    );
    assert!(
        status_page_loads_tailwind_runtime(
            &resolver,
            Some("status.acme.test"),
            PRIMARY_HOST,
            false,
            Some(&custom_js_meta),
            Some(&sheet),
        )
        .await
    );
    assert!(
        status_page_loads_tailwind_runtime(
            &resolver,
            Some("status.acme.test"),
            PRIMARY_HOST,
            false,
            Some(&covered_meta),
            None,
        )
        .await
    );
    // Unverified / other domain or primary host -> false.
    assert!(
        !status_page_loads_tailwind_runtime(
            &resolver,
            Some("unverified.acme.test"),
            PRIMARY_HOST,
            false,
            Some(&uncovered_meta),
            Some(&sheet),
        )
        .await
    );
    assert!(
        !status_page_loads_tailwind_runtime(
            &resolver,
            Some(PRIMARY_HOST),
            PRIMARY_HOST,
            false,
            Some(&uncovered_meta),
            Some(&sheet),
        )
        .await
    );

    Ok(())
}

// ============================================================================
// 2. RSS Feed Renderer & HTTP Handler
// ============================================================================

#[test]
fn rss_xml_escaping_window_formatting_all_modes_and_sorting() -> TestResult {
    // What XML cannot carry is left out of every text of the feed, and the rest is escaped.
    let pasted = "A & B < C > \"D\" 'E' \u{0008}\u{000B}\u{001B}\u{FFFE}\u{FFFF}\t]]>";
    let of_pasted_text = render_status_page_rss_xml(
        &StatusPageRssFeedData {
            title: pasted.to_string(),
            description: pasted.to_string(),
            is_open_to_everyone: true,
            incidents: vec![StatusPageRssIncident {
                id: "inc-pasted".to_string(),
                title: pasted.to_string(),
                description: pasted.to_string(),
                declared_at: Some(utc(2026, 10, 25, 10, 0, 0)?),
                created_at: None,
            }],
            ..StatusPageRssFeedData::default()
        },
        "https://status.acme.test",
        "https://status.acme.test/rss",
        utc(2026, 10, 25, 12, 0, 0)?,
    );
    let written = "A &amp; B &lt; C &gt; &quot;D&quot; &apos;E&apos; \t]]&gt;";
    assert_eq!(
        of_pasted_text.matches(written).count(),
        4,
        "{of_pasted_text}"
    );
    assert!(
        of_pasted_text
            .chars()
            .all(|c| c == '\n' || c == '\t' || !(c < ' ' || matches!(c, '\u{FFFE}' | '\u{FFFF}'))),
        "{of_pasted_text}"
    );

    // Maintenance window formatting.
    let t1 = utc(2026, 10, 25, 2, 0, 0)?;
    let t2 = utc(2026, 10, 25, 4, 0, 0)?;
    let t3 = utc(2026, 10, 26, 1, 30, 0)?;
    assert_eq!(
        describe_maintenance_window(Some(t1), Some(t2)),
        "Scheduled from Sun, 25 Oct 2026 02:00 to 04:00 UTC."
    );
    assert_eq!(
        describe_maintenance_window(Some(t1), Some(t3)),
        "Scheduled from Sun, 25 Oct 2026 02:00 UTC to Mon, 26 Oct 2026 01:30 UTC."
    );
    assert_eq!(
        describe_maintenance_window(Some(t1), None),
        "Scheduled for Sun, 25 Oct 2026 02:00 UTC."
    );
    assert_eq!(describe_maintenance_window(None, Some(t2)), "");

    // Build rich RSS data with all 4 item kinds + grouped episode + undated item.
    let base_data = StatusPageRssFeedData {
        status_page_id: "sp-1".to_string(),
        title: "Acme & Co".to_string(),
        description: String::new(), // tests default description fallback
        is_search_engine_indexing_enabled: true,
        is_open_to_everyone: true,
        has_read_access: None,
        incident_display_mode: IncidentDisplayMode::GroupedByEpisode,
        incidents: vec![
            StatusPageRssIncident {
                id: "inc-grouped".to_string(),
                title: "API 500s".to_string(),
                description: "Elevated 500 rate".to_string(),
                declared_at: Some(utc(2026, 10, 25, 10, 0, 0)?),
                created_at: None,
            },
            StatusPageRssIncident {
                id: "inc-solo".to_string(),
                title: "DNS latency".to_string(),
                description: "Slow lookups".to_string(),
                declared_at: Some(utc(2026, 10, 25, 12, 0, 0)?),
                created_at: None,
            },
            StatusPageRssIncident {
                id: "inc-undated".to_string(),
                title: "Undated issue".to_string(),
                description: "No timestamp".to_string(),
                declared_at: None,
                created_at: None,
            },
        ],
        episodes: vec![
            StatusPageRssEpisode {
                id: "ep-1".to_string(),
                title: "US-East Outage".to_string(),
                description: "Regional incident cluster".to_string(),
                declared_at: Some(utc(2026, 10, 25, 11, 0, 0)?),
                created_at: None,
                member_incident_ids: vec!["INC-GROUPED".to_string()],
                related_incident_titles: vec!["API 500s".to_string()],
            },
            StatusPageRssEpisode {
                id: "ep-empty".to_string(),
                title: "Empty Episode".to_string(),
                description: "No shown members".to_string(),
                declared_at: Some(utc(2026, 10, 25, 9, 0, 0)?),
                created_at: None,
                member_incident_ids: Vec::new(),
                related_incident_titles: Vec::new(),
            },
        ],
        announcements: vec![StatusPageRssAnnouncement {
            id: "ann-1".to_string(),
            title: "New Region".to_string(),
            description: "Launching EU-Central".to_string(),
            show_announcement_at: Some(utc(2026, 10, 25, 13, 0, 0)?),
            created_at: None,
        }],
        scheduled_maintenances: vec![StatusPageRssMaintenance {
            id: "sm-1".to_string(),
            title: "DB Upgrade".to_string(),
            description: "Brief failover".to_string(),
            starts_at: Some(t1),
            ends_at: Some(t2),
            created_at: None,
        }],
        last_build_date: None,
    };

    let built_at = utc(2026, 10, 25, 14, 0, 0)?;
    let grouped_xml = render_status_page_rss_xml(
        &base_data,
        "https://status.acme.test",
        "https://status.acme.test/rss",
        built_at,
    );

    assert!(
        grouped_xml.contains("<rss version=\"2.0\" xmlns:atom=\"http://www.w3.org/2005/Atom\">")
    );
    assert!(grouped_xml.contains("<title>Acme &amp; Co Updates</title>"));
    assert!(grouped_xml.contains("<link>https://status.acme.test</link>"));
    assert!(grouped_xml.contains(
        "<description>Status Page lets you see real-time information about the status of our services.</description>"
    ));
    assert!(grouped_xml.contains(
        "<atom:link href=\"https://status.acme.test/rss\" rel=\"self\" type=\"application/rss+xml\" />"
    ));
    assert!(grouped_xml.contains("<lastBuildDate>Sun, 25 Oct 2026 14:00:00 GMT</lastBuildDate>"));

    // GroupedByEpisode folds inc-grouped into ep-1 and drops ep-empty.
    assert!(grouped_xml.contains("<title>Incident: US-East Outage</title>"));
    assert!(grouped_xml.contains("Regional incident cluster\n\nRelated incidents: API 500s."));
    assert!(!grouped_xml.contains("<title>Incident: API 500s</title>"));
    assert!(!grouped_xml.contains("Empty Episode"));
    assert!(grouped_xml.contains("<title>Incident: DNS latency</title>"));
    assert!(grouped_xml.contains("<title>Announcement: New Region</title>"));
    assert!(grouped_xml.contains("<title>Scheduled Maintenance: DB Upgrade</title>"));
    assert!(grouped_xml
        .contains("Scheduled from Sun, 25 Oct 2026 02:00 to 04:00 UTC.\n\nBrief failover"));

    // Verify newest-first ordering (ann-1 13:00 -> inc-solo 12:00 -> ep-1 11:00 -> sm-1 02:00 -> undated last).
    let pos_ann = grouped_xml.find("Announcement: New Region").ok_or("ann")?;
    let pos_solo = grouped_xml.find("Incident: DNS latency").ok_or("solo")?;
    let pos_ep = grouped_xml.find("Incident: US-East Outage").ok_or("ep")?;
    let pos_sm = grouped_xml
        .find("Scheduled Maintenance: DB Upgrade")
        .ok_or("sm")?;
    let pos_undated = grouped_xml
        .find("Incident: Undated issue")
        .ok_or("undated")?;
    assert!(pos_ann < pos_solo);
    assert!(pos_solo < pos_ep);
    assert!(pos_ep < pos_sm);
    assert!(pos_sm < pos_undated);

    // Check remaining 4 IncidentDisplayMode variants.
    let mut none_mode = base_data.clone();
    none_mode.incident_display_mode = IncidentDisplayMode::None;
    let none_xml =
        render_status_page_rss_xml(&none_mode, "https://s.test", "https://s.test/rss", built_at);
    assert!(!none_xml.contains("Incident:"));
    assert!(none_xml.contains("Announcement: New Region"));
    assert!(none_xml.contains("Scheduled Maintenance: DB Upgrade"));

    let mut inc_only = base_data.clone();
    inc_only.incident_display_mode = IncidentDisplayMode::IncidentsOnly;
    let inc_xml =
        render_status_page_rss_xml(&inc_only, "https://s.test", "https://s.test/rss", built_at);
    assert!(inc_xml.contains("Incident: API 500s"));
    assert!(inc_xml.contains("Incident: DNS latency"));
    assert!(!inc_xml.contains("US-East Outage"));

    let mut ep_only = base_data.clone();
    ep_only.incident_display_mode = IncidentDisplayMode::EpisodesOnly;
    let ep_xml =
        render_status_page_rss_xml(&ep_only, "https://s.test", "https://s.test/rss", built_at);
    assert!(ep_xml.contains("Incident: US-East Outage"));
    assert!(ep_xml.contains("Incident: Empty Episode"));
    assert!(!ep_xml.contains("Related incidents:"));
    assert!(!ep_xml.contains("Incident: DNS latency"));

    let mut separate = base_data.clone();
    separate.incident_display_mode = IncidentDisplayMode::Separate;
    let sep_xml =
        render_status_page_rss_xml(&separate, "https://s.test", "https://s.test/rss", built_at);
    assert!(sep_xml.contains("Incident: API 500s"));
    assert!(sep_xml.contains("Incident: US-East Outage"));
    assert!(sep_xml.contains("Related incidents: API 500s."));

    // ETag & If-None-Match matching.
    let etag = rss_etag(&grouped_xml);
    assert!(etag.starts_with('"') && etag.ends_with('"'));
    assert_eq!(etag.len(), 34); // 32 hex chars + 2 quotes
    let mut hdrs = HeaderMap::new();
    hdrs.insert(header::IF_NONE_MATCH, HeaderValue::from_str(&etag)?);
    assert!(if_none_match_matches(&hdrs, &etag));
    hdrs.insert(
        header::IF_NONE_MATCH,
        HeaderValue::from_str(&format!("W/{etag}"))?,
    );
    assert!(if_none_match_matches(&hdrs, &etag));
    hdrs.insert(
        header::IF_NONE_MATCH,
        HeaderValue::from_str(&format!("\"deadbeef\", W/{etag}, \"cafe\""))?,
    );
    assert!(if_none_match_matches(&hdrs, &etag));
    hdrs.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
    assert!(if_none_match_matches(&hdrs, &etag));
    hdrs.insert(header::IF_NONE_MATCH, HeaderValue::from_static("\"other\""));
    assert!(!if_none_match_matches(&hdrs, &etag));

    Ok(())
}

// ============================================================================
// 3. Maintenance Calendar (.ics) Renderer & Helpers
// ============================================================================

#[test]
fn ical_folding_escaping_markdown_and_event_rendering() -> TestResult {
    // Text escaping per RFC 5545 §3.3.11.
    assert_eq!(
        escape_ical_text("a\\b;c,d\ne\r\tf\0\u{0007}\u{007F}g"),
        "a\\\\b\\;c\\,d\\ne\tfg"
    );

    // 75-octet UTF-8-safe folding with multi-byte Japanese & 4-byte emoji on boundary.
    let long_line = format!("SUMMARY:{}{}", "a".repeat(64), "🔥日本語テスト".repeat(6));
    let folded = fold_ical_line(&long_line);
    for physical in folded.split("\r\n") {
        assert!(
            physical.len() <= 75,
            "physical line exceeded 75 octets ({} bytes): {physical:?}",
            physical.len()
        );
    }
    assert_eq!(unfold_ical(&folded), long_line);

    // Markdown to plain text: strips fenced code & HTML, keeps link words, image alt, inline code.
    let md = "# Heading\n\nUpgrade **Postgres** (`pg_upgrade`) — see [runbook](https://example.com) and ![diagram](https://img.example/x.png).\n\n```sql\nSELECT secret FROM internal;\n```\n\n<script>alert(1)</script>Safe text.";
    let plain = maintenance_description_to_plain_text(md);
    assert!(plain.contains("Heading"));
    assert!(plain.contains("Upgrade Postgres (pg_upgrade)"));
    assert!(plain.contains("see runbook and diagram."));
    assert!(!plain.contains("https://example.com"));
    assert!(!plain.contains("SELECT secret"));
    assert!(!plain.contains("<script>"));
    assert!(plain.contains("Safe text."));

    // Affected resources always use StatusPageResource.displayName / group label, never Monitor.name.
    let resources = vec![
        StatusPageResourceMeta {
            monitor_id: Some("m-1".to_string()),
            display_name: "Public API".to_string(),
            group_name: Some("Core".to_string()),
            ..Default::default()
        },
        StatusPageResourceMeta {
            monitor_group_id: Some("g-1".to_string()),
            display_name: "Cluster".to_string(),
            group_name: Some("Regions".to_string()),
            group_view_mode: Some("Grid".to_string()),
            row_axis_value: Some("US-East".to_string()),
            column_axis_value: Some("Compute".to_string()),
            ..Default::default()
        },
    ];
    let mut group_map = HashMap::new();
    group_map.insert("g-1".to_string(), vec!["m-2".to_string()]);
    let labels = affected_resource_labels(
        &["m-1".to_string(), "m-2".to_string()],
        &resources,
        &group_map,
    );
    assert_eq!(
        labels,
        vec!["Core: Public API", "Regions — US-East × Compute"]
    );

    // State phase & called-off detection.
    let states = vec![
        ScheduledMaintenanceStateMeta {
            id: "s-sched".to_string(),
            name: "Scheduled".to_string(),
            order: 1,
            is_scheduled_state: true,
            is_ongoing_state: false,
            is_ended_state: false,
            is_resolved_state: false,
        },
        ScheduledMaintenanceStateMeta {
            id: "s-ongoing".to_string(),
            name: "Ongoing".to_string(),
            order: 2,
            is_scheduled_state: false,
            is_ongoing_state: true,
            is_ended_state: false,
            is_resolved_state: false,
        },
        ScheduledMaintenanceStateMeta {
            id: "s-ended".to_string(),
            name: "Ended".to_string(),
            order: 3,
            is_scheduled_state: false,
            is_ongoing_state: false,
            is_ended_state: true,
            is_resolved_state: false,
        },
        ScheduledMaintenanceStateMeta {
            id: "s-done".to_string(),
            name: "Completed".to_string(),
            order: 4,
            is_scheduled_state: false,
            is_ongoing_state: false,
            is_ended_state: false,
            is_resolved_state: true,
        },
    ];
    // Over with only Scheduled + Completed in timeline -> called off!
    assert!(is_maintenance_called_off(
        &states,
        "s-done",
        &["s-sched".to_string(), "s-done".to_string()]
    ));
    // Over with Ongoing in timeline -> NOT called off!
    assert!(!is_maintenance_called_off(
        &states,
        "s-done",
        &[
            "s-sched".to_string(),
            "s-ongoing".to_string(),
            "s-done".to_string()
        ]
    ));
    // Still Scheduled -> NOT called off!
    assert!(!is_maintenance_called_off(
        &states,
        "s-sched",
        &["s-sched".to_string()]
    ));

    // Render full calendar with normal event (clamped DTEND + long description > 2000 chars) + called-off event.
    let start_a = utc(2026, 11, 1, 3, 0, 0)?;
    let start_b = utc(2026, 11, 2, 5, 0, 0)?;
    let now = utc(2026, 10, 25, 0, 0, 0)?;
    let long_desc = "x".repeat(2500);
    let data = StatusPageMaintenanceFeedData {
        status_page_id: "sp-1".to_string(),
        page_title: "Acme Status".to_string(),
        is_open_to_everyone: true,
        shows_maintenance: true,
        events: vec![
            MaintenanceCalendarEvent {
                id: "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb".to_string(),
                title: "Cancelled Window".to_string(),
                description: Some("Moved to next quarter.".to_string()),
                starts_at: start_b,
                ends_at: Some(start_b + Duration::hours(2)),
                state_name: Some("Completed".to_string()),
                is_called_off: true,
                created_at: Some(now),
                updated_at: Some(now),
                version: Some(3),
                affects: vec!["Core API".to_string()],
                labels: ["10. Storage", "Zone", "Église", "eu-west", "2. Network"]
                    .map(str::to_string)
                    .to_vec(),
            },
            MaintenanceCalendarEvent {
                id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".to_string(),
                title: "Primary Failover".to_string(),
                description: Some(long_desc),
                starts_at: start_a,
                // Invalid end <= start: must clamp to starts_at + 1 hour!
                ends_at: Some(start_a - Duration::minutes(10)),
                state_name: Some("Scheduled".to_string()),
                is_called_off: false,
                created_at: Some(now),
                updated_at: Some(now),
                version: Some(1),
                affects: vec!["Core API".to_string()],
                labels: Vec::new(),
            },
        ],
        ..StatusPageMaintenanceFeedData::default()
    };

    let ics =
        render_status_page_maintenance_ics(&data, "https://status.acme.test", "Acme//Cloud", now);
    // CRLF line endings everywhere, no bare LF.
    assert!(ics.ends_with("\r\n"));
    let stripped_crlf = ics.replace("\r\n", "");
    assert!(!stripped_crlf.contains('\n'));
    assert!(!stripped_crlf.contains('\r'));
    for physical in ics.split("\r\n") {
        assert!(physical.len() <= 75, "line > 75 octets: {physical:?}");
    }

    let unfolded = unfold_ical(&ics);
    assert!(unfolded.contains("BEGIN:VCALENDAR\r\n"));
    assert!(unfolded.contains("VERSION:2.0\r\n"));
    assert!(unfolded.contains("PRODID:-//Acme/Cloud//Scheduled Maintenance//EN\r\n"));
    assert!(unfolded.contains("CALSCALE:GREGORIAN\r\n"));
    assert!(!unfolded.contains("METHOD:PUBLISH"));
    assert!(unfolded.contains("NAME:Acme Status · Maintenance\r\n"));
    assert!(unfolded.contains("X-WR-CALNAME:Acme Status · Maintenance\r\n"));
    assert!(unfolded.contains("REFRESH-INTERVAL;VALUE=DURATION:PT1H\r\n"));
    assert!(unfolded.contains("X-PUBLISHED-TTL:PT1H\r\n"));

    // Sorted by starts_at ASC: aaaa before bbbb.
    let pos_a = unfolded
        .find("UID:scheduled-maintenance-aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa@oneuptime")
        .ok_or("uid a")?;
    let pos_b = unfolded
        .find("UID:scheduled-maintenance-bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb@oneuptime")
        .ok_or("uid b")?;
    assert!(pos_a < pos_b);

    // Event A: clamped DTEND (+1h = 04:00:00Z), truncated description with ellipsis, STATUS:CONFIRMED.
    assert!(unfolded.contains("DTSTART:20261101T030000Z\r\nDTEND:20261101T040000Z\r\n"));
    assert!(unfolded.contains("…\\n\\nStatus: Scheduled\\nAffects: Core API\\nDetails: https://status.acme.test/scheduled-events/aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"));
    assert!(unfolded.contains("STATUS:CONFIRMED\r\nTRANSP:TRANSPARENT\r\n"));

    // Event B: STATUS:CANCELLED, called-off note, SEQUENCE:2, and its labels in the order of the Dashboard.
    assert!(unfolded.contains(&format!(
        "DESCRIPTION:{MAINTENANCE_CALENDAR_CALLED_OFF_LINE}\\n\\nMoved to next quarter."
    )));
    assert!(unfolded.contains("SEQUENCE:2\r\n"));
    assert!(unfolded.contains("STATUS:CANCELLED\r\nTRANSP:TRANSPARENT\r\n"));
    assert!(unfolded.contains("CATEGORIES:2. Network,10. Storage,Église,eu-west,Zone\r\n"));

    // Cap at MAINTENANCE_CALENDAR_MAX_EVENTS (1000) with truncation note.
    let many_events: Vec<MaintenanceCalendarEvent> = (0..1005)
        .map(|i| MaintenanceCalendarEvent {
            id: format!("00000000-0000-4000-8000-{i:012}"),
            title: format!("Event {i}"),
            description: None,
            starts_at: start_a + Duration::hours(i64::from(i)),
            ends_at: None,
            state_name: None,
            is_called_off: false,
            created_at: None,
            updated_at: None,
            version: None,
            affects: Vec::new(),
            labels: Vec::new(),
        })
        .collect();
    let capped_data = StatusPageMaintenanceFeedData {
        page_title: "Big".to_string(),
        events: many_events,
        ..StatusPageMaintenanceFeedData::default()
    };
    let capped_ics =
        render_status_page_maintenance_ics(&capped_data, "https://s.test", "OneUptime", now);
    // Undated events stay byte-identical regardless of wall-clock `now` (DTSTAMP/LAST-MODIFIED
    // fall back to `starts_at`, SEQUENCE defaults to 0), keeping ETag deterministic.
    let later = now + Duration::hours(6);
    let capped_ics_later =
        render_status_page_maintenance_ics(&capped_data, "https://s.test", "OneUptime", later);
    assert_eq!(capped_ics, capped_ics_later);
    let capped_unfolded = unfold_ical(&capped_ics);
    assert!(capped_unfolded
        .contains("DTSTAMP:20261101T030000Z\r\nLAST-MODIFIED:20261101T030000Z\r\nSEQUENCE:0\r\n"));
    assert_eq!(
        capped_unfolded.matches("BEGIN:VEVENT").count(),
        MAINTENANCE_CALENDAR_MAX_EVENTS
    );
    assert!(capped_unfolded.contains(&escape_ical_text(MAINTENANCE_CALENDAR_TRUNCATED_NOTE)));

    Ok(())
}

// ============================================================================
// 4. llms.txt & Full HTTP Handler Parity (In-Memory)
// ============================================================================

#[tokio::test]
async fn http_handlers_for_rss_maintenance_ics_llms_txt_and_head() -> TestResult {
    let sp_id = Uuid::new_v4().to_string();
    let private_sp_id = Uuid::new_v4().to_string();
    let no_maint_sp_id = Uuid::new_v4().to_string();
    let dash_id = Uuid::new_v4().to_string();
    let event_id = Uuid::new_v4().to_string();
    let t1 = utc(2026, 12, 1, 2, 0, 0)?;

    let mut resolver = InMemoryFrontendResolver::default();
    let sp_meta = StatusPageDocumentMeta {
        id: sp_id.clone(),
        title: "Acme Status".to_string(),
        description: "Live service status".to_string(),
        allow_search_engine_indexing: true,
        is_open_to_everyone: true,
        ..StatusPageDocumentMeta::default()
    };
    resolver
        .status_pages
        .insert("status.acme.test".to_string(), sp_meta.clone());
    resolver.status_pages.insert(sp_id.clone(), sp_meta);
    resolver.custom_domains.insert(
        "status.acme.test".to_string(),
        CustomDomainKind::StatusPage {
            status_page_id: sp_id.clone(),
        },
    );

    resolver.rss_feeds.insert(
        sp_id.clone(),
        StatusPageRssFeedData {
            status_page_id: sp_id.clone(),
            title: "Acme Status".to_string(),
            description: "Live service status".to_string(),
            is_search_engine_indexing_enabled: true,
            is_open_to_everyone: true,
            incidents: vec![StatusPageRssIncident {
                id: "inc-1".to_string(),
                title: "Brief hiccup".to_string(),
                description: "Recovered quickly".to_string(),
                declared_at: Some(t1),
                created_at: Some(t1),
            }],
            last_build_date: Some(t1),
            ..StatusPageRssFeedData::default()
        },
    );

    resolver.maintenance_calendars.insert(
        sp_id.clone(),
        StatusPageMaintenanceFeedData {
            status_page_id: sp_id.clone(),
            page_title: "Acme Status".to_string(),
            is_open_to_everyone: true,
            shows_maintenance: true,
            events: vec![MaintenanceCalendarEvent {
                id: event_id.clone(),
                title: "Database Migration".to_string(),
                description: Some("Planned switchover".to_string()),
                starts_at: t1,
                ends_at: Some(t1 + Duration::hours(2)),
                state_name: Some("Scheduled".to_string()),
                is_called_off: false,
                created_at: Some(t1),
                updated_at: Some(t1),
                version: Some(1),
                affects: vec!["API".to_string()],
                labels: Vec::new(),
            }],
            last_modified: Some(t1),
            ..StatusPageMaintenanceFeedData::default()
        },
    );

    // Private status page
    resolver.status_pages.insert(
        private_sp_id.clone(),
        StatusPageDocumentMeta {
            id: private_sp_id.clone(),
            title: "Internal Status".to_string(),
            is_open_to_everyone: false,
            allow_search_engine_indexing: false,
            ..StatusPageDocumentMeta::default()
        },
    );
    resolver.rss_feeds.insert(
        private_sp_id.clone(),
        StatusPageRssFeedData {
            status_page_id: private_sp_id.clone(),
            title: "Internal Status".to_string(),
            is_open_to_everyone: false,
            is_search_engine_indexing_enabled: false,
            incidents: vec![StatusPageRssIncident {
                id: "secret-inc".to_string(),
                title: "Should Never Leak".to_string(),
                description: "Secret".to_string(),
                declared_at: Some(t1),
                created_at: Some(t1),
            }],
            ..StatusPageRssFeedData::default()
        },
    );
    resolver.maintenance_calendars.insert(
        private_sp_id.clone(),
        StatusPageMaintenanceFeedData {
            status_page_id: private_sp_id.clone(),
            page_title: "Internal Status".to_string(),
            is_open_to_everyone: false,
            shows_maintenance: true,
            events: vec![MaintenanceCalendarEvent {
                id: event_id.clone(),
                title: "Secret Maintenance".to_string(),
                description: None,
                starts_at: t1,
                ends_at: None,
                state_name: None,
                is_called_off: false,
                created_at: Some(t1),
                updated_at: Some(t1),
                version: Some(1),
                affects: Vec::new(),
                labels: Vec::new(),
            }],
            ..StatusPageMaintenanceFeedData::default()
        },
    );

    // Maintenance-disabled status page
    resolver.status_pages.insert(
        no_maint_sp_id.clone(),
        StatusPageDocumentMeta {
            id: no_maint_sp_id.clone(),
            title: "No Maint Status".to_string(),
            is_open_to_everyone: true,
            allow_search_engine_indexing: true,
            ..StatusPageDocumentMeta::default()
        },
    );
    resolver.maintenance_calendars.insert(
        no_maint_sp_id.clone(),
        StatusPageMaintenanceFeedData {
            status_page_id: no_maint_sp_id.clone(),
            page_title: "No Maint Status".to_string(),
            is_open_to_everyone: true,
            shows_maintenance: false,
            events: Vec::new(),
            ..StatusPageMaintenanceFeedData::default()
        },
    );

    // Public dashboard
    let dash_meta = PublicDashboardDocumentMeta {
        id: dash_id.clone(),
        title: "Latency Metrics".to_string(),
        description: "SLO charts".to_string(),
        theme: "dark".to_string(),
        is_open_to_everyone: true,
        is_private_or_missing: false,
    };
    resolver
        .public_dashboards
        .insert("dash.acme.test".to_string(), dash_meta.clone());
    resolver
        .public_dashboards
        .insert(dash_id.clone(), dash_meta);
    resolver.custom_domains.insert(
        "dash.acme.test".to_string(),
        CustomDomainKind::DashboardDomain {
            dashboard_id: dash_id.clone(),
        },
    );

    let branding = ProductBranding {
        product_name: Some("Acme Cloud".to_string()),
        ..Default::default()
    };
    let feeds = page_feeds(Arc::new(resolver), Some(branding));

    // --- RSS custom domain + ETag/304 + HEAD ---
    let rss_resp = send_req(&feeds, Method::GET, "status.acme.test", "/rss", &[]).await?;
    assert_eq!(rss_resp.status(), StatusCode::OK);
    assert_eq!(
        header_str(&rss_resp, "content-type").as_deref(),
        Some("application/rss+xml; charset=utf-8")
    );
    assert_eq!(
        header_str(&rss_resp, "cache-control").as_deref(),
        Some(PUBLIC_STATUS_PAGE_RSS_CACHE_CONTROL)
    );
    assert_eq!(header_str(&rss_resp, "x-robots-tag"), None);
    let rss_etag_val = header_str(&rss_resp, "etag").ok_or("missing rss etag")?;
    let rss_body = body_string(rss_resp).await?;
    assert!(rss_body.contains("<title>Acme Status Updates</title>"));
    assert!(rss_body.contains("Incident: Brief hiccup"));
    assert_eq!(rss_etag_val, rss_etag(&rss_body));

    // Conditional 304 with weak W/ prefix
    let weak = format!("W/{rss_etag_val}");
    let rss_304 = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        "/rss",
        &[("if-none-match", &weak)],
    )
    .await?;
    assert_eq!(rss_304.status(), StatusCode::NOT_MODIFIED);
    assert!(body_string(rss_304).await?.is_empty());

    // HEAD /rss returns 200 with headers and empty body
    let rss_head = send_req(&feeds, Method::HEAD, "status.acme.test", "/rss", &[]).await?;
    assert_eq!(rss_head.status(), StatusCode::OK);
    assert_eq!(
        header_str(&rss_head, "etag").as_deref(),
        Some(rss_etag_val.as_str())
    );
    assert!(body_string(rss_head).await?.is_empty());

    // Preview /status-page/{id}/rss ALWAYS sets X-Robots-Tag: noindex, nofollow
    let rss_prev = send_req(
        &feeds,
        Method::GET,
        PRIMARY_HOST,
        &format!("/status-page/{sp_id}/rss"),
        &[],
    )
    .await?;
    assert_eq!(rss_prev.status(), StatusCode::OK);
    assert_eq!(
        header_str(&rss_prev, "x-robots-tag").as_deref(),
        Some("noindex, nofollow")
    );
    assert!(body_string(rss_prev).await?.contains(&format!(
        "https://{PRIMARY_HOST}/status-page/{sp_id}/incidents/inc-1"
    )));

    // Private RSS -> no-store, no leaked incidents
    let rss_priv = send_req(
        &feeds,
        Method::GET,
        PRIMARY_HOST,
        &format!("/status-page/{private_sp_id}/rss"),
        &[],
    )
    .await?;
    assert_eq!(rss_priv.status(), StatusCode::OK);
    assert_eq!(
        header_str(&rss_priv, "cache-control").as_deref(),
        Some(PRIVATE_FEED_CACHE_CONTROL)
    );
    assert!(!body_string(rss_priv).await?.contains("Should Never Leak"));

    // --- Maintenance .ics full feed, ?event=, 304, private & disabled ---
    let ics_resp = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        "/maintenance.ics",
        &[],
    )
    .await?;
    assert_eq!(ics_resp.status(), StatusCode::OK);
    assert_eq!(
        header_str(&ics_resp, "content-type").as_deref(),
        Some("text/calendar; charset=utf-8")
    );
    assert_eq!(
        header_str(&ics_resp, "content-disposition").as_deref(),
        Some("inline; filename=\"maintenance.ics\"")
    );
    assert_eq!(
        header_str(&ics_resp, "cache-control").as_deref(),
        Some(MAINTENANCE_CALENDAR_CACHE_CONTROL)
    );
    assert!(header_str(&ics_resp, "expires").is_some());
    assert!(header_str(&ics_resp, "last-modified").is_some());
    assert_eq!(
        header_str(&ics_resp, "x-content-type-options").as_deref(),
        Some("nosniff")
    );
    assert_eq!(
        header_str(&ics_resp, "x-robots-tag").as_deref(),
        Some("noindex")
    );
    let ics_etag = header_str(&ics_resp, "etag").ok_or("missing ics etag")?;
    let ics_body = body_string(ics_resp).await?;
    assert_eq!(ics_etag, calendar_etag(&ics_body));
    assert!(ics_body.contains("PRODID:-//Acme Cloud//Scheduled Maintenance//EN"));

    // Conditional 304 on .ics
    let ics_304 = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        "/maintenance.ics",
        &[("if-none-match", &ics_etag)],
    )
    .await?;
    assert_eq!(ics_304.status(), StatusCode::NOT_MODIFIED);

    // Single event ?event={uuid} download
    let one_resp = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        &format!("/maintenance.ics?event={}", event_id.to_uppercase()),
        &[],
    )
    .await?;
    assert_eq!(one_resp.status(), StatusCode::OK);
    assert_eq!(
        header_str(&one_resp, "content-disposition").as_deref(),
        Some(format!("attachment; filename=\"scheduled-maintenance-{event_id}.ics\"").as_str())
    );
    let one_body = body_string(one_resp).await?;
    assert_eq!(unfold_ical(&one_body).matches("BEGIN:VEVENT").count(), 1);

    // Invalid UUID -> 404; unknown valid UUID -> 404
    let bad_ev = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        "/maintenance.ics?event=not-a-uuid",
        &[],
    )
    .await?;
    assert_eq!(bad_ev.status(), StatusCode::NOT_FOUND);
    let missing_ev = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        &format!("/maintenance.ics?event={}", Uuid::new_v4()),
        &[],
    )
    .await?;
    assert_eq!(missing_ev.status(), StatusCode::NOT_FOUND);

    // Private page: full feed -> 200 empty VCALENDAR; ?event= -> 401
    let priv_ics = send_req(
        &feeds,
        Method::GET,
        PRIMARY_HOST,
        &format!("/status-page/{private_sp_id}/maintenance.ics"),
        &[],
    )
    .await?;
    assert_eq!(priv_ics.status(), StatusCode::OK);
    let priv_ics_body = unfold_ical(&body_string(priv_ics).await?);
    assert_eq!(priv_ics_body.matches("BEGIN:VEVENT").count(), 0);
    assert!(priv_ics_body.contains(&escape_ical_text(STATUS_PAGE_CALENDAR_PRIVATE_REASON)));

    let priv_ev = send_req(
        &feeds,
        Method::GET,
        PRIMARY_HOST,
        &format!("/status-page/{private_sp_id}/maintenance.ics?event={event_id}"),
        &[],
    )
    .await?;
    assert_eq!(priv_ev.status(), StatusCode::UNAUTHORIZED);

    // Maintenance-disabled page: full feed -> 200 empty VCALENDAR; ?event= -> 404
    let dis_ics = send_req(
        &feeds,
        Method::GET,
        PRIMARY_HOST,
        &format!("/status-page/{no_maint_sp_id}/maintenance.ics"),
        &[],
    )
    .await?;
    assert_eq!(dis_ics.status(), StatusCode::OK);
    let dis_ics_body = unfold_ical(&body_string(dis_ics).await?);
    assert_eq!(dis_ics_body.matches("BEGIN:VEVENT").count(), 0);
    assert!(dis_ics_body.contains(STATUS_PAGE_CALENDAR_NO_MAINTENANCE_REASON));

    let dis_ev = send_req(
        &feeds,
        Method::GET,
        PRIMARY_HOST,
        &format!("/status-page/{no_maint_sp_id}/maintenance.ics?event={event_id}"),
        &[],
    )
    .await?;
    assert_eq!(dis_ev.status(), StatusCode::NOT_FOUND);

    // --- llms.txt (custom domains, preview paths, verbatim Node copy, HEAD) ---
    let sp_llms = send_req(&feeds, Method::GET, "status.acme.test", "/llms.txt", &[]).await?;
    assert_eq!(sp_llms.status(), StatusCode::OK);
    assert_eq!(
        header_str(&sp_llms, "content-type").as_deref(),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(
        header_str(&sp_llms, "cache-control").as_deref(),
        Some(LLMS_TXT_CACHE_CONTROL)
    );
    assert_eq!(header_str(&sp_llms, "x-robots-tag"), None);
    let expected_sp_llms = render_status_page_llms_txt(
        "Acme Status",
        "Acme Cloud",
        "https://status.acme.test/rss",
        &format!("https://status.acme.test/status-page-api/overview/{sp_id}"),
    );
    assert_eq!(body_string(sp_llms).await?, expected_sp_llms);

    // Preview status page llms.txt has X-Robots-Tag: noindex, nofollow
    let prev_llms = send_req(
        &feeds,
        Method::GET,
        PRIMARY_HOST,
        &format!("/status-page/{sp_id}/llms.txt"),
        &[],
    )
    .await?;
    assert_eq!(prev_llms.status(), StatusCode::OK);
    assert_eq!(
        header_str(&prev_llms, "x-robots-tag").as_deref(),
        Some("noindex, nofollow")
    );
    assert_eq!(
        body_string(prev_llms).await?,
        render_status_page_llms_txt(
            "Acme Status",
            "Acme Cloud",
            &format!("https://{PRIMARY_HOST}/status-page/{sp_id}/rss"),
            &format!("https://{PRIMARY_HOST}/status-page-api/overview/{sp_id}"),
        )
    );

    // Custom domain dashboard /llms.txt + HEAD
    let dash_llms = send_req(&feeds, Method::GET, "dash.acme.test", "/llms.txt", &[]).await?;
    assert_eq!(dash_llms.status(), StatusCode::OK);
    assert_eq!(
        header_str(&dash_llms, "cache-control").as_deref(),
        Some(LLMS_TXT_CACHE_CONTROL)
    );
    let expected_dash_llms = render_public_dashboard_llms_txt(
        "Latency Metrics",
        "Acme Cloud",
        &format!("https://dash.acme.test/public-dashboard-api/overview/{dash_id}"),
    );
    assert_eq!(body_string(dash_llms).await?, expected_dash_llms);

    let head_llms = send_req(&feeds, Method::HEAD, "dash.acme.test", "/llms.txt", &[]).await?;
    assert_eq!(head_llms.status(), StatusCode::OK);
    assert_eq!(
        header_str(&head_llms, "content-type").as_deref(),
        Some("text/plain; charset=utf-8")
    );
    assert!(body_string(head_llms).await?.is_empty());

    // Direct /public-dashboard/{id}/llms.txt
    let path_dash_llms = send_req(
        &feeds,
        Method::GET,
        PRIMARY_HOST,
        &format!("/public-dashboard/{dash_id}/llms.txt"),
        &[],
    )
    .await?;
    assert_eq!(path_dash_llms.status(), StatusCode::OK);
    assert!(body_string(path_dash_llms).await?.contains(&format!(
        "https://{PRIMARY_HOST}/public-dashboard-api/overview/{dash_id}"
    )));

    Ok(())
}

// ============================================================================
// 5. Live PostgreSQL Integration Tests (PgFrontendResolver + PageFeeds)
// ============================================================================

async fn seed_monitor_status(pool: &PgPool, project_id: Uuid) -> Result<Uuid, TestResultError> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES ($1, 1, $2, 'Operational', $3, '#00ff00', 1, true)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(format!("operational-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

type TestResultError = Box<dyn std::error::Error>;

async fn seed_monitor(
    pool: &PgPool,
    project_id: Uuid,
    status_id: Uuid,
    name: &str,
) -> Result<Uuid, TestResultError> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, $3, $4, 'Manual', $5)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("mon-{}", id.simple()))
    .bind(status_id)
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn pg_resolver_end_to_end_rss_maintenance_ics_and_llms_txt() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    let project_str = rows::project(&pool, "Acme Corp").await?;
    let project_id = Uuid::parse_str(&project_str)?;
    let status_page_str = rows::status_page(
        &pool,
        &project_str,
        &Page::titled("Acme Cloud Status", "Real-time service status"),
    )
    .await?;
    let sp_id = Uuid::parse_str(&status_page_str)?;
    rows::set(
        &pool,
        "StatusPage",
        &status_page_str,
        "showScheduledEventLabelsOnStatusPage",
        true,
    )
    .await?;

    let domain_str = rows::domain(&pool, &project_str, "acme.test", true).await?;
    rows::status_page_domain(
        &pool,
        &project_str,
        &domain_str,
        &status_page_str,
        "status.acme.test",
        true,
    )
    .await?;

    // Also seed a public dashboard on its own domain for /llms.txt dispatch.
    let dash_str = rows::dashboard(
        &pool,
        &project_str,
        &Dashboard::titled("Platform Telemetry", "SLO overview"),
    )
    .await?;
    rows::dashboard_domain(
        &pool,
        &project_str,
        &domain_str,
        &dash_str,
        "dash.acme.test",
    )
    .await?;

    // Monitor with internal secret name mapped to public StatusPageResource.displayName.
    let mon_status = seed_monitor_status(&pool, project_id).await?;
    let mon_api = seed_monitor(&pool, project_id, mon_status, "internal-pg-secret-host-01").await?;
    let sp_res_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" ("_id", "version", "projectId", "statusPageId", "monitorId", "displayName", "order")
           VALUES ($1, 1, $2, $3, $4, 'Core API', 1)"#,
    )
    .bind(sp_res_id)
    .bind(project_id)
    .bind(sp_id)
    .bind(mon_api)
    .execute(&pool)
    .await?;

    // Incident states + severity + incidents + episode (GroupedByEpisode is DB default = true).
    let inc_state_open = Uuid::new_v4();
    let inc_state_resolved = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "isCreatedState", "isResolvedState", "order")
           VALUES ($1, 1, $2, 'Investigating', 'investigating', '#ff0000', true, false, 1),
                  ($3, 1, $2, 'Resolved', 'resolved', '#00ff00', false, true, 2)"#,
    )
    .bind(inc_state_open)
    .bind(project_id)
    .bind(inc_state_resolved)
    .execute(&pool)
    .await?;

    let sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Major', 'major', '#ff0000', 1)"#,
    )
    .bind(sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    // Visible standalone incident, visible grouped incident, hidden incident, private incident.
    let inc_solo = Uuid::new_v4();
    let inc_grouped = Uuid::new_v4();
    let inc_hidden = Uuid::new_v4();
    let inc_private = Uuid::new_v4();
    for (id, title, visible, private, declared) in [
        (
            inc_solo,
            "Edge DNS Slowdown",
            true,
            false,
            now - Duration::hours(1),
        ),
        (
            inc_grouped,
            "Primary DB Spike",
            true,
            false,
            now - Duration::hours(2),
        ),
        (
            inc_hidden,
            "Hidden Internal Blip",
            false,
            false,
            now - Duration::hours(1),
        ),
        (
            inc_private,
            "Private Security Review",
            true,
            true,
            now - Duration::hours(1),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "description", "slug",
                 "currentIncidentStateId", "incidentSeverityId", "isVisibleOnStatusPage", "isPrivate", "declaredAt")
               VALUES ($1, 1, $2, $3, 'Details', $4, $5, $6, $7, $8, $9)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(title)
        .bind(format!("inc-{}", id.simple()))
        .bind(inc_state_open)
        .bind(sev_id)
        .bind(visible)
        .bind(private)
        .bind(declared)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(id)
            .bind(mon_api)
            .execute(&pool)
            .await?;
    }

    // One episode for each of these; the feed names those with an incident that the page shows.
    for (title, incident) in [
        ("Database Cluster Degradation", inc_grouped),
        ("Blips Of The Day", inc_hidden),
        ("Private incident on Core API", inc_private),
    ] {
        let ep_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title", "description",
                 "currentIncidentStateId", "isVisibleOnStatusPage", "isPrivate", "declaredAt")
               VALUES ($1, 1, $2, $5, 'Investigating cluster load', $3, true, false, $4)"#,
        )
        .bind(ep_id)
        .bind(project_id)
        .bind(inc_state_open)
        .bind(now - Duration::hours(2))
        .bind(title)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentEpisodeMember" ("_id", "version", "projectId", "incidentEpisodeId", "incidentId")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(ep_id)
        .bind(incident)
        .execute(&pool)
        .await?;
    }

    // Announcements: 1 published now, 1 scheduled for tomorrow (must be excluded!).
    let ann_live = Uuid::new_v4();
    let ann_future = Uuid::new_v4();
    for (id, title, show_at) in [
        (
            ann_live,
            "Scheduled Security Audit",
            now - Duration::minutes(30),
        ),
        (
            ann_future,
            "Embargoed Future Announcement",
            now + Duration::days(2),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "StatusPageAnnouncement" ("_id", "version", "projectId", "title", "description", "showAnnouncementAt")
               VALUES ($1, 1, $2, $3, 'Announcement body', $4)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(title)
        .bind(show_at)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AnnouncementStatusPage" ("announcementId", "statusPageId") VALUES ($1, $2)"#,
        )
        .bind(id)
        .bind(sp_id)
        .execute(&pool)
        .await?;
    }

    // Scheduled maintenance states: Scheduled -> Ongoing -> Ended -> Completed.
    let sm_sched = Uuid::new_v4();
    let sm_ongoing = Uuid::new_v4();
    let sm_ended = Uuid::new_v4();
    let sm_done = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color",
             "isScheduledState", "isOngoingState", "isEndedState", "isResolvedState", "order")
           VALUES
             ($1, 1, $5, 'Scheduled', 'scheduled', '#0000ff', true, false, false, false, 1),
             ($2, 1, $5, 'Ongoing', 'ongoing', '#ffaa00', false, true, false, false, 2),
             ($3, 1, $5, 'Ended', 'ended', '#00aa00', false, false, true, false, 3),
             ($4, 1, $5, 'Completed', 'completed', '#00ff00', false, false, false, true, 4)"#,
    )
    .bind(sm_sched)
    .bind(sm_ongoing)
    .bind(sm_ended)
    .bind(sm_done)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Label for maintenance event
    let label_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, 'Database', 'database', '#112233')"#,
    )
    .bind(label_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Maintenance events:
    // 1. Upcoming confirmed maintenance (visible, published) affecting mon_api -> Affects: Core API
    // 2. Called-off maintenance (Completed without ever entering Ongoing) -> STATUS:CANCELLED
    // 3. Normal completed maintenance (entered Ongoing then Completed) -> STATUS:CONFIRMED
    // 4. Unpublished future publishOnStatusPageAt -> must be hidden everywhere!
    let ev_upcoming = Uuid::new_v4();
    let ev_called_off = Uuid::new_v4();
    let ev_completed = Uuid::new_v4();
    let ev_unpublished = Uuid::new_v4();

    for (id, title, state_id, starts, ends, pub_at) in [
        (
            ev_upcoming,
            "Upcoming Storage Maintenance",
            sm_sched,
            now + Duration::days(3),
            now + Duration::days(3) + Duration::hours(2),
            None,
        ),
        (
            ev_called_off,
            "Cancelled Network Swap",
            sm_done,
            now - Duration::hours(4),
            now - Duration::hours(2),
            None,
        ),
        (
            ev_completed,
            "Completed Kernel Patch",
            sm_done,
            now - Duration::hours(6),
            now - Duration::hours(5),
            None,
        ),
        (
            ev_unpublished,
            "Draft Unpublished Maintenance",
            sm_sched,
            now + Duration::days(4),
            now + Duration::days(4) + Duration::hours(1),
            Some(now + Duration::days(1)),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title", "description", "slug",
                 "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "isVisibleOnStatusPage", "publishOnStatusPageAt")
               VALUES ($1, 2, $2, $3, '**Planned** maintenance on [status](https://status.acme.test)', $4, $5, $6, $7, true, $8)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(title)
        .bind(format!("sm-{}", id.simple()))
        .bind(state_id)
        .bind(starts)
        .bind(ends)
        .bind(pub_at)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceStatusPage" ("scheduledMaintenanceId", "statusPageId") VALUES ($1, $2)"#,
        )
        .bind(id)
        .bind(sp_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceMonitor" ("scheduledMaintenanceId", "monitorId") VALUES ($1, $2)"#,
        )
        .bind(id)
        .bind(mon_api)
        .execute(&pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceLabel" ("scheduledMaintenanceId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(ev_upcoming)
    .bind(label_id)
    .execute(&pool)
    .await?;

    // Timelines:
    // ev_called_off: Scheduled -> Completed (never Ongoing!)
    for (ev, st, at) in [
        (ev_called_off, sm_sched, now - Duration::hours(10)),
        (ev_called_off, sm_done, now - Duration::hours(8)),
        // ev_completed: Scheduled -> Ongoing -> Completed
        (ev_completed, sm_sched, now - Duration::hours(10)),
        (ev_completed, sm_ongoing, now - Duration::hours(6)),
        (ev_completed, sm_done, now - Duration::hours(5)),
    ] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceStateTimeline" ("_id", "version", "projectId",
                 "scheduledMaintenanceId", "scheduledMaintenanceStateId", "startsAt")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(ev)
        .bind(st)
        .bind(at)
        .execute(&pool)
        .await?;
    }

    let auth = Arc::new(PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings::default(),
        SIGNING_KEY.to_string(),
    ));
    let resolver = Arc::new(PgFrontendResolver::new(
        pool.clone(),
        auth,
        PgFrontendSettings {
            billing_enabled: false,
            host: PRIMARY_HOST.to_string(),
        },
    ));
    let feeds = page_feeds(resolver, None);

    // 1. Live PG RSS feed on custom domain + 304 ETag check.
    let rss_resp = send_req(&feeds, Method::GET, "status.acme.test", "/rss", &[]).await?;
    assert_eq!(rss_resp.status(), StatusCode::OK);
    let rss_etag_hdr = header_str(&rss_resp, "etag").ok_or("etag")?;
    let rss_xml = body_string(rss_resp).await?;
    assert!(rss_xml.contains("<title>Acme Cloud Status Updates</title>"));
    assert!(rss_xml.contains("Incident: Edge DNS Slowdown"));
    assert!(rss_xml.contains("Incident: Database Cluster Degradation"));
    assert!(rss_xml.contains("Related incidents: Primary DB Spike."));
    // Grouped incident must NOT appear as its own item, and hidden/private/future items must NOT appear!
    assert!(!rss_xml.contains("<title>Incident: Primary DB Spike</title>"));
    assert!(!rss_xml.contains("Hidden Internal Blip"));
    assert!(!rss_xml.contains("Private Security Review"));
    assert!(!rss_xml.contains("Blips Of The Day"));
    assert!(!rss_xml.contains("Private incident on Core API"));
    assert!(rss_xml.contains("Announcement: Scheduled Security Audit"));
    assert!(!rss_xml.contains("Embargoed Future Announcement"));
    assert!(rss_xml.contains("Scheduled Maintenance: Upcoming Storage Maintenance"));
    assert!(!rss_xml.contains("Draft Unpublished Maintenance"));

    let rss_304 = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        "/rss",
        &[("if-none-match", &rss_etag_hdr)],
    )
    .await?;
    assert_eq!(rss_304.status(), StatusCode::NOT_MODIFIED);

    // 2. Live PG Maintenance Calendar (.ics): resource displayName masks monitor name, called-off = CANCELLED.
    let ics_resp = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        "/maintenance.ics",
        &[],
    )
    .await?;
    assert_eq!(ics_resp.status(), StatusCode::OK);
    let ics_unfolded = unfold_ical(&body_string(ics_resp).await?);
    assert_eq!(ics_unfolded.matches("BEGIN:VEVENT").count(), 3);
    assert!(ics_unfolded.contains("Affects: Core API"));
    assert!(
        !ics_unfolded.contains("internal-pg-secret-host-01"),
        "raw monitor name must never leak into calendar!"
    );
    assert!(ics_unfolded.contains("CATEGORIES:Database\r\n"));
    assert!(!ics_unfolded.contains("Draft Unpublished Maintenance"));

    // Verify called-off event specifically via ?event=
    let called_off_resp = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        &format!("/maintenance.ics?event={ev_called_off}"),
        &[],
    )
    .await?;
    assert_eq!(called_off_resp.status(), StatusCode::OK);
    assert_eq!(
        header_str(&called_off_resp, "content-disposition").as_deref(),
        Some(
            format!("attachment; filename=\"scheduled-maintenance-{ev_called_off}.ics\"").as_str()
        )
    );
    let called_off_body = unfold_ical(&body_string(called_off_resp).await?);
    assert!(called_off_body.contains("STATUS:CANCELLED\r\n"));
    assert!(called_off_body.contains(MAINTENANCE_CALENDAR_CALLED_OFF_LINE));

    // Verify completed-after-ongoing event is CONFIRMED (not CANCELLED)
    let completed_resp = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        &format!("/maintenance.ics?event={ev_completed}"),
        &[],
    )
    .await?;
    assert_eq!(completed_resp.status(), StatusCode::OK);
    let completed_body = unfold_ical(&body_string(completed_resp).await?);
    assert!(completed_body.contains("STATUS:CONFIRMED\r\n"));
    assert!(!completed_body.contains(MAINTENANCE_CALENDAR_CALLED_OFF_LINE));

    // Unpublished event via ?event= -> 404
    let unpub_resp = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        &format!("/maintenance.ics?event={ev_unpublished}"),
        &[],
    )
    .await?;
    assert_eq!(unpub_resp.status(), StatusCode::NOT_FOUND);

    // 3. Live PG llms.txt on status page domain & dashboard domain.
    let sp_llms = send_req(&feeds, Method::GET, "status.acme.test", "/llms.txt", &[]).await?;
    assert_eq!(sp_llms.status(), StatusCode::OK);
    assert!(body_string(sp_llms).await?.starts_with(
        "# Acme Cloud Status Status\n\n> This is a service status page powered by OneUptime."
    ));

    let dash_llms = send_req(&feeds, Method::GET, "dash.acme.test", "/llms.txt", &[]).await?;
    assert_eq!(dash_llms.status(), StatusCode::OK);
    assert!(body_string(dash_llms)
        .await?
        .starts_with("# Platform Telemetry\n\n> This is a public dashboard powered by OneUptime."));

    // 4. Make page private -> RSS empty + no-store, full .ics 200 empty, ?event= 401.
    rows::set(
        &pool,
        "StatusPage",
        &status_page_str,
        "isPublicStatusPage",
        false,
    )
    .await?;
    let priv_rss = send_req(&feeds, Method::GET, "status.acme.test", "/rss", &[]).await?;
    assert_eq!(priv_rss.status(), StatusCode::OK);
    assert_eq!(
        header_str(&priv_rss, "cache-control").as_deref(),
        Some(PRIVATE_FEED_CACHE_CONTROL)
    );
    assert!(!body_string(priv_rss).await?.contains("<item>"));

    let priv_ics = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        "/maintenance.ics",
        &[],
    )
    .await?;
    assert_eq!(priv_ics.status(), StatusCode::OK);
    assert_eq!(
        unfold_ical(&body_string(priv_ics).await?)
            .matches("BEGIN:VEVENT")
            .count(),
        0
    );

    let priv_ev = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        &format!("/maintenance.ics?event={ev_upcoming}"),
        &[],
    )
    .await?;
    assert_eq!(priv_ev.status(), StatusCode::UNAUTHORIZED);

    // 4b. Private status page with valid private user session cookie -> RSS, .ics, and ?event= succeed with no-store!
    let status_page_id = Uuid::parse_str(&status_page_str)?;
    let private_user_id = Uuid::new_v4();
    let private_session_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPagePrivateUser" ("_id", "version", "projectId", "statusPageId", "email", "isSsoUser")
           VALUES ($1, 1, $2, $3, 'reader@acme.test', false)"#,
    )
    .bind(private_user_id)
    .bind(project_id)
    .bind(status_page_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPagePrivateUserSession"
             ("_id", "version", "projectId", "statusPageId", "statusPagePrivateUserId", "refreshToken", "refreshTokenExpiresAt", "isRevoked")
           VALUES ($1, 1, $2, $3, $4, 'tok-hash-1', $5, false)"#,
    )
    .bind(private_session_id)
    .bind(project_id)
    .bind(status_page_id)
    .bind(private_user_id)
    .bind(now + Duration::days(7))
    .execute(&pool)
    .await?;

    let exp_secs = (Utc::now() + Duration::hours(1)).timestamp();
    let private_jwt = sign_ordered(
        SIGNING_KEY,
        &[
            ("purpose", serde_json::json!("status-page-session")),
            ("statusPageId", serde_json::json!(status_page_str)),
            ("userId", serde_json::json!(private_user_id.to_string())),
            (
                "sessionId",
                serde_json::json!(private_session_id.to_string()),
            ),
            ("exp", serde_json::json!(exp_secs)),
        ],
    );
    let private_cookie = format!("user-token-{status_page_str}={private_jwt}");

    let authed_rss = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        "/rss",
        &[("cookie", &private_cookie)],
    )
    .await?;
    assert_eq!(authed_rss.status(), StatusCode::OK);
    assert_eq!(
        header_str(&authed_rss, "cache-control").as_deref(),
        Some(PRIVATE_FEED_CACHE_CONTROL)
    );
    assert!(header_str(&authed_rss, "etag").is_none());
    let authed_rss_xml = body_string(authed_rss).await?;
    assert!(authed_rss_xml.contains("Incident: Edge DNS Slowdown"));
    assert!(authed_rss_xml.contains("Scheduled Maintenance: Upcoming Storage Maintenance"));

    let authed_ics = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        "/maintenance.ics",
        &[("cookie", &private_cookie)],
    )
    .await?;
    assert_eq!(authed_ics.status(), StatusCode::OK);
    assert_eq!(
        header_str(&authed_ics, "cache-control").as_deref(),
        Some(PRIVATE_FEED_CACHE_CONTROL)
    );
    assert_eq!(
        unfold_ical(&body_string(authed_ics).await?)
            .matches("BEGIN:VEVENT")
            .count(),
        3
    );

    let authed_ev = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        &format!("/maintenance.ics?event={ev_upcoming}"),
        &[("cookie", &private_cookie)],
    )
    .await?;
    assert_eq!(authed_ev.status(), StatusCode::OK);
    assert_eq!(
        header_str(&authed_ev, "cache-control").as_deref(),
        Some(PRIVATE_FEED_CACHE_CONTROL)
    );
    assert_eq!(
        unfold_ical(&body_string(authed_ev).await?)
            .matches("BEGIN:VEVENT")
            .count(),
        1
    );

    // Login-code session must NOT grant read access.
    sqlx::query(
        r#"UPDATE "StatusPagePrivateUserSession"
           SET "additionalInfo" = '{"oneuptimeStatusPageSessionPurpose": "login-code"}'::jsonb
           WHERE "_id" = $1"#,
    )
    .bind(private_session_id)
    .execute(&pool)
    .await?;
    let login_code_ev = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        &format!("/maintenance.ics?event={ev_upcoming}"),
        &[("cookie", &private_cookie)],
    )
    .await?;
    assert_eq!(login_code_ev.status(), StatusCode::UNAUTHORIZED);

    // Revoked session must NOT grant read access.
    sqlx::query(
        r#"UPDATE "StatusPagePrivateUserSession"
           SET "additionalInfo" = NULL, "isRevoked" = true
           WHERE "_id" = $1"#,
    )
    .bind(private_session_id)
    .execute(&pool)
    .await?;
    let revoked_ev = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        &format!("/maintenance.ics?event={ev_upcoming}"),
        &[("cookie", &private_cookie)],
    )
    .await?;
    assert_eq!(revoked_ev.status(), StatusCode::UNAUTHORIZED);

    // 4c. Require SSO for login: password session rejected; active StatusPageSSO session accepted;
    // disabling SSO immediately revokes access.
    sqlx::query(
        r#"UPDATE "StatusPagePrivateUserSession" SET "isRevoked" = false WHERE "_id" = $1"#,
    )
    .bind(private_session_id)
    .execute(&pool)
    .await?;
    rows::set(
        &pool,
        "StatusPage",
        &status_page_str,
        "requireSsoForLogin",
        true,
    )
    .await?;
    let pwd_on_sso = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        &format!("/maintenance.ics?event={ev_upcoming}"),
        &[("cookie", &private_cookie)],
    )
    .await?;
    assert_eq!(pwd_on_sso.status(), StatusCode::UNAUTHORIZED);

    let sso_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageSSO"
             ("_id", "version", "projectId", "statusPageId", "name", "description", "signatureMethod",
              "digestMethod", "signOnURL", "issuerURL", "publicCertificate", "isEnabled", "isTested")
           VALUES ($1, 1, $2, $3, 'Okta', 'SSO', 'sha256', 'sha256', 'https://idp.test/sso',
                   'https://idp.test', 'CERT', true, true)"#,
    )
    .bind(sso_id)
    .bind(project_id)
    .bind(status_page_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "StatusPagePrivateUserSession" SET "statusPageSsoId" = $1 WHERE "_id" = $2"#,
    )
    .bind(sso_id)
    .bind(private_session_id)
    .execute(&pool)
    .await?;
    let sso_ev = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        &format!("/maintenance.ics?event={ev_upcoming}"),
        &[("cookie", &private_cookie)],
    )
    .await?;
    assert_eq!(sso_ev.status(), StatusCode::OK);

    // Disable SSO provider -> immediately denied.
    sqlx::query(r#"UPDATE "StatusPageSSO" SET "isEnabled" = false WHERE "_id" = $1"#)
        .bind(sso_id)
        .execute(&pool)
        .await?;
    let disabled_sso_ev = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        &format!("/maintenance.ics?event={ev_upcoming}"),
        &[("cookie", &private_cookie)],
    )
    .await?;
    assert_eq!(disabled_sso_ev.status(), StatusCode::UNAUTHORIZED);
    rows::set(
        &pool,
        "StatusPage",
        &status_page_str,
        "requireSsoForLogin",
        false,
    )
    .await?;

    // 4d. Master password cookie grants read access on private status page with master password enabled.
    sqlx::query(
        r#"UPDATE "StatusPage" SET "enableMasterPassword" = true, "masterPassword" = 'hashed-secret' WHERE "_id" = $1"#,
    )
    .bind(status_page_id)
    .execute(&pool)
    .await?;
    let password_version = ou_crypto::credential_version_tag(
        SIGNING_KEY,
        "status-page-master-password-v1",
        &status_page_str,
        "hashed-secret",
    );
    let mp_jwt = sign_ordered(
        SIGNING_KEY,
        &[
            ("statusPageId", serde_json::json!(status_page_str)),
            ("type", serde_json::json!("status-page-master-password")),
            ("pwv", serde_json::json!(password_version)),
            ("exp", serde_json::json!(exp_secs)),
        ],
    );
    let mp_cookie = format!("status-page-master-password-{status_page_str}={mp_jwt}");
    let mp_rss = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        "/rss",
        &[("cookie", &mp_cookie)],
    )
    .await?;
    assert_eq!(mp_rss.status(), StatusCode::OK);
    assert_eq!(
        header_str(&mp_rss, "cache-control").as_deref(),
        Some(PRIVATE_FEED_CACHE_CONTROL)
    );
    assert!(body_string(mp_rss)
        .await?
        .contains("Incident: Edge DNS Slowdown"));

    let mp_ev = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        &format!("/maintenance.ics?event={ev_upcoming}"),
        &[("cookie", &mp_cookie)],
    )
    .await?;
    assert_eq!(mp_ev.status(), StatusCode::OK);

    // 4e. Project member auth (`Authorization: Bearer`) grants read access; non-member is denied.
    sqlx::query(
        r#"UPDATE "StatusPage" SET "enableMasterPassword" = false, "masterPassword" = NULL WHERE "_id" = $1"#,
    )
    .bind(status_page_id)
    .execute(&pool)
    .await?;
    let member_user_id = Uuid::new_v4();
    let member_session_id = Uuid::new_v4();
    let outsider_user_id = Uuid::new_v4();
    let outsider_session_id = Uuid::new_v4();
    for (uid, sid, email, slug) in [
        (
            member_user_id,
            member_session_id,
            "member@acme.test",
            "member-acme",
        ),
        (
            outsider_user_id,
            outsider_session_id,
            "outsider@acme.test",
            "outsider-acme",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug", "name", "isMasterAdmin", "isEmailVerified")
               VALUES ($1, 1, $2, $3, 'Test User', false, true)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(slug)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken", "refreshTokenExpiresAt", "isRevoked")
               VALUES ($1, 1, $2, $3, $4, false)"#,
        )
        .bind(sid)
        .bind(uid)
        .bind(format!("rt-{}", sid.simple()))
        .bind(now + Duration::days(7))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(member_user_id)
    .execute(&pool)
    .await?;

    let member_token = sign_session_token(
        SIGNING_KEY,
        &SessionTokenFields {
            user_id: member_user_id.to_string(),
            email: "member@acme.test".to_string(),
            name: "Test User".to_string(),
            timezone: None,
            is_master_admin: false,
            is_global_login: false,
            session_id: member_session_id.to_string(),
            signed_in_at_ms: None,
            last_active_at_ms: None,
        },
        Utc::now().timestamp(),
        3600,
    );
    let outsider_token = sign_session_token(
        SIGNING_KEY,
        &SessionTokenFields {
            user_id: outsider_user_id.to_string(),
            email: "outsider@acme.test".to_string(),
            name: "Test User".to_string(),
            timezone: None,
            is_master_admin: false,
            is_global_login: false,
            session_id: outsider_session_id.to_string(),
            signed_in_at_ms: None,
            last_active_at_ms: None,
        },
        Utc::now().timestamp(),
        3600,
    );
    let member_bearer = format!("Bearer {member_token}");
    let outsider_bearer = format!("Bearer {outsider_token}");

    let member_rss = send_req(
        &feeds,
        Method::GET,
        "status.acme.test",
        "/rss",
        &[("authorization", &member_bearer)],
    )
    .await?;
    // The page is its private users': a OneUptime account is none, a member's of its project
    // included.
    assert_eq!(member_rss.status(), StatusCode::OK);
    assert!(!body_string(member_rss).await?.contains("<item>"));

    for bearer in [&member_bearer, &outsider_bearer] {
        let event = send_req(
            &feeds,
            Method::GET,
            "status.acme.test",
            &format!("/maintenance.ics?event={ev_upcoming}"),
            &[("authorization", bearer)],
        )
        .await?;
        assert_eq!(event.status(), StatusCode::UNAUTHORIZED);
    }

    // 4f. IP allowlist on public status page: allowlisted IP gets items with no-store;
    // non-allowlisted IP is blocked even with a valid project-member Bearer token.
    rows::set(
        &pool,
        "StatusPage",
        &status_page_str,
        "isPublicStatusPage",
        true,
    )
    .await?;
    rows::set(
        &pool,
        "StatusPage",
        &status_page_str,
        "ipWhitelist",
        "10.20.30.0/24\n203.0.113.5",
    )
    .await?;
    let allowed_ip = IpAddr::V4(Ipv4Addr::new(10, 20, 30, 99));
    let blocked_ip = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 7));

    let ip_ok_rss = send_req_with_ip(
        &feeds,
        Method::GET,
        "status.acme.test",
        "/rss",
        &[],
        allowed_ip,
    )
    .await?;
    assert_eq!(ip_ok_rss.status(), StatusCode::OK);
    assert_eq!(
        header_str(&ip_ok_rss, "cache-control").as_deref(),
        Some(PRIVATE_FEED_CACHE_CONTROL)
    );
    assert!(header_str(&ip_ok_rss, "etag").is_none());
    assert!(body_string(ip_ok_rss)
        .await?
        .contains("Incident: Edge DNS Slowdown"));

    let ip_ok_ev = send_req_with_ip(
        &feeds,
        Method::GET,
        "status.acme.test",
        &format!("/maintenance.ics?event={ev_upcoming}"),
        &[],
        allowed_ip,
    )
    .await?;
    assert_eq!(ip_ok_ev.status(), StatusCode::OK);

    let ip_denied_rss = send_req_with_ip(
        &feeds,
        Method::GET,
        "status.acme.test",
        "/rss",
        &[("authorization", &member_bearer)],
        blocked_ip,
    )
    .await?;
    assert_eq!(ip_denied_rss.status(), StatusCode::OK);
    assert!(!body_string(ip_denied_rss).await?.contains("<item>"));

    let ip_denied_ev = send_req_with_ip(
        &feeds,
        Method::GET,
        "status.acme.test",
        &format!("/maintenance.ics?event={ev_upcoming}"),
        &[("authorization", &member_bearer)],
        blocked_ip,
    )
    .await?;
    assert_eq!(ip_denied_ev.status(), StatusCode::UNAUTHORIZED);

    // A list of blank lines names no address, so the feeds answer nobody.
    rows::set(&pool, "StatusPage", &status_page_str, "ipWhitelist", "\n").await?;
    let of_nobody = send_req_with_ip(
        &feeds,
        Method::GET,
        "status.acme.test",
        "/rss",
        &[],
        allowed_ip,
    )
    .await?;
    assert_eq!(of_nobody.status(), StatusCode::OK);
    assert!(!body_string(of_nobody).await?.contains("<item>"));
    let of_nobody = send_req_with_ip(
        &feeds,
        Method::GET,
        "status.acme.test",
        &format!("/maintenance.ics?event={ev_upcoming}"),
        &[],
        allowed_ip,
    )
    .await?;
    assert_eq!(of_nobody.status(), StatusCode::UNAUTHORIZED);
    rows::set(
        &pool,
        "StatusPage",
        &status_page_str,
        "ipWhitelist",
        Option::<&str>::None,
    )
    .await?;

    // 5. Block the project -> RSS, .ics, and llms.txt all return 404.
    rows::set(
        &pool,
        "StatusPage",
        &status_page_str,
        "isPublicStatusPage",
        true,
    )
    .await?;
    rows::set(&pool, "Project", &project_str, "isBlocked", true).await?;
    for uri in ["/rss", "/maintenance.ics", "/llms.txt"] {
        let resp = send_req(&feeds, Method::GET, "status.acme.test", uri, &[]).await?;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "blocked {uri}");
    }

    Ok(())
}

#[test]
fn feeds_rss_ical_maintenance_states_markdown_and_llms_edge_cases() -> TestResult {
    // 1. affected_resource_labels: empty, Grid row-only, Grid col-only, Grid no group, monitor group
    assert!(affected_resource_labels(&[], &[], &HashMap::new()).is_empty());
    let resources = vec![
        StatusPageResourceMeta {
            monitor_id: Some("mon-1".to_string()),
            monitor_group_id: None,
            display_name: "API".to_string(),
            group_name: Some("Core".to_string()),
            group_view_mode: Some("Grid".to_string()),
            row_axis_value: Some("US-East".to_string()),
            column_axis_value: None,
        },
        StatusPageResourceMeta {
            monitor_id: Some("mon-2".to_string()),
            monitor_group_id: None,
            display_name: "Web".to_string(),
            group_name: None,
            group_view_mode: Some("Grid".to_string()),
            row_axis_value: None,
            column_axis_value: Some("EU".to_string()),
        },
        StatusPageResourceMeta {
            monitor_id: None,
            monitor_group_id: Some("grp-1".to_string()),
            display_name: "Storage Group".to_string(),
            group_name: None,
            group_view_mode: None,
            row_axis_value: None,
            column_axis_value: None,
        },
    ];
    let mut group_map = HashMap::new();
    group_map.insert("grp-1".to_string(), vec!["mon-3".to_string()]);
    let labels = affected_resource_labels(
        &["mon-1".into(), "mon-2".into(), "mon-3".into()],
        &resources,
        &group_map,
    );
    assert_eq!(labels, vec!["Core — US-East", "EU", "Storage Group"]);

    // 2. ScheduledMaintenanceStateMeta custom intermediate states (order-based anchor resolution)
    let states = vec![
        ScheduledMaintenanceStateMeta {
            id: "s-sched".into(),
            name: "Scheduled".into(),
            order: 1,
            is_scheduled_state: true,
            is_ongoing_state: false,
            is_ended_state: false,
            is_resolved_state: false,
        },
        ScheduledMaintenanceStateMeta {
            id: "s-custom-wait".into(),
            name: "Approved".into(),
            order: 2,
            is_scheduled_state: false,
            is_ongoing_state: false,
            is_ended_state: false,
            is_resolved_state: false,
        },
        ScheduledMaintenanceStateMeta {
            id: "s-ongoing".into(),
            name: "Ongoing".into(),
            order: 3,
            is_scheduled_state: false,
            is_ongoing_state: true,
            is_ended_state: false,
            is_resolved_state: false,
        },
        ScheduledMaintenanceStateMeta {
            id: "s-custom-prog".into(),
            name: "Verifying".into(),
            order: 4,
            is_scheduled_state: false,
            is_ongoing_state: false,
            is_ended_state: false,
            is_resolved_state: false,
        },
        ScheduledMaintenanceStateMeta {
            id: "s-ended".into(),
            name: "Ended".into(),
            order: 5,
            is_scheduled_state: false,
            is_ongoing_state: false,
            is_ended_state: true,
            is_resolved_state: false,
        },
        ScheduledMaintenanceStateMeta {
            id: "s-custom-over".into(),
            name: "Post-check".into(),
            order: 6,
            is_scheduled_state: false,
            is_ongoing_state: false,
            is_ended_state: false,
            is_resolved_state: false,
        },
        ScheduledMaintenanceStateMeta {
            id: "s-pre".into(),
            name: "Draft".into(),
            order: 0,
            is_scheduled_state: false,
            is_ongoing_state: false,
            is_ended_state: false,
            is_resolved_state: false,
        },
    ];
    assert!(!is_maintenance_called_off(&states, "   ", &[]));
    assert!(!is_maintenance_called_off(&states, "unknown", &[]));
    assert!(!is_maintenance_called_off(&states, "s-pre", &[]));
    assert!(!is_maintenance_called_off(&states, "s-custom-wait", &[]));
    assert!(!is_maintenance_called_off(&states, "s-custom-prog", &[]));
    assert!(is_maintenance_called_off(
        &states,
        "s-custom-over",
        &["  ".into()]
    ));
    assert!(!is_maintenance_called_off(
        &states,
        "s-custom-over",
        &["s-custom-prog".into()]
    ));

    // 3. maintenance_description_to_plain_text: empty, HTML comments/script/style/attrs, tables, hr, lists, code blocks
    assert_eq!(maintenance_description_to_plain_text(""), "");
    let rich_md = "<!-- comment -->\n\n<script type=\"text/javascript\">alert(1)</script><style>body{}</style><div data-a='>'>Visible</div>\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n---\n\n- item one\n- item two\n\nLine 1  \nLine 2\n\n```sh\nhidden\n```\n\n<script>unclosed\n<!-- unclosed";
    let plain = maintenance_description_to_plain_text(rich_md);
    assert!(plain.contains("Visible"));
    assert!(plain.contains("1 2"));
    assert!(plain.contains("item one"));
    assert!(!plain.contains("hidden"));
    assert!(!plain.contains("<script"));
    assert!(!plain.contains("<!--"));

    // 4. render_status_page_maintenance_ics edge cases: empty title, empty product_name, >5 affects,
    // empty event title, empty base_url, truncated note, called-off, labels with digits & control chars
    let now = utc(2026, 6, 1, 12, 0, 0)?;
    let many_affects: Vec<String> = (1..=23).map(|i| format!("Service {i}")).collect();
    let cal_data = StatusPageMaintenanceFeedData {
        status_page_id: "sp-1".into(),
        page_title: "   ".into(),
        is_open_to_everyone: true,
        has_read_access: Some(true),
        shows_maintenance: true,
        events: vec![
            MaintenanceCalendarEvent {
                id: "ev-b".into(),
                title: "   ".into(),
                description: Some("Line 1\n\n\n\nLine 2".into()),
                starts_at: now,
                ends_at: Some(now - Duration::minutes(10)),
                state_name: Some("Cancelled".into()),
                affects: many_affects,
                labels: vec!["node-10".into(), "node-2".into(), "00\x07tag".into()],
                is_called_off: true,
                created_at: Some(now - Duration::hours(2)),
                updated_at: None,
                version: Some(3),
            },
            MaintenanceCalendarEvent {
                id: "ev-a".into(),
                title: "Second event".into(),
                description: None,
                starts_at: now,
                ends_at: Some(now + Duration::hours(2)),
                state_name: None,
                affects: Vec::new(),
                labels: Vec::new(),
                is_called_off: false,
                created_at: None,
                updated_at: None,
                version: None,
            },
        ],
        empty_reason: None,
        is_truncated: true,
        last_modified: Some(now),
    };
    let ics = render_status_page_maintenance_ics(&cal_data, "", "   ", now);
    let unfolded = unfold_ical(&ics);
    assert!(unfolded.contains("X-WR-CALNAME:Scheduled maintenance"));
    assert!(unfolded.contains("PRODID:-//OneUptime//Scheduled Maintenance//EN"));
    assert!(unfolded.contains("and 3 more"));
    assert!(unfolded.contains("STATUS:CANCELLED"));
    assert!(unfolded.contains(&escape_ical_text(MAINTENANCE_CALENDAR_TRUNCATED_NOTE)));
    assert!(!unfolded.contains("\r\nURL:"));

    // 5. render_status_page_rss_xml edge cases: episode grouping, standalone incidents, empty fields, custom product_name
    let rss_data = StatusPageRssFeedData {
        status_page_id: "sp-1".into(),
        title: "Acme".into(),
        description: "Status".into(),
        is_search_engine_indexing_enabled: true,
        is_open_to_everyone: true,
        has_read_access: Some(true),
        incident_display_mode: IncidentDisplayMode::GroupedByEpisode,
        incidents: vec![
            StatusPageRssIncident {
                id: "inc-1".into(),
                title: "Child incident".into(),
                description: "Child desc".into(),
                declared_at: Some(now),
                created_at: None,
            },
            StatusPageRssIncident {
                id: "inc-2".into(),
                title: "Standalone".into(),
                description: String::new(),
                declared_at: None,
                created_at: Some(now - Duration::minutes(5)),
            },
        ],
        episodes: vec![StatusPageRssEpisode {
            id: "ep-1".into(),
            title: "Outage Episode".into(),
            description: "Big outage".into(),
            declared_at: Some(now),
            created_at: None,
            member_incident_ids: vec!["inc-1".into()],
            related_incident_titles: vec!["Child incident".into()],
        }],
        announcements: vec![StatusPageRssAnnouncement {
            id: "ann-1".into(),
            title: "Notice".into(),
            description: String::new(),
            show_announcement_at: Some(now - Duration::hours(1)),
            created_at: None,
        }],
        scheduled_maintenances: vec![StatusPageRssMaintenance {
            id: "m-1".into(),
            title: "Upgrade".into(),
            description: "DB upgrade".into(),
            starts_at: Some(now + Duration::hours(1)),
            ends_at: Some(now + Duration::hours(2)),
            created_at: Some(now),
        }],
        last_build_date: Some(now),
    };
    // Work planned for later does not date the feed ahead.
    assert_eq!(rss_data.deterministic_build_date(), now);
    let xml = render_status_page_rss_xml(
        &rss_data,
        "https://status.acme.test",
        "https://status.acme.test/rss",
        now,
    );
    assert!(xml.contains("Outage Episode"));
    assert!(xml.contains("Child incident"));
    assert!(xml.contains("Standalone"));
    assert!(describe_maintenance_window(None, None).is_empty());
    assert!(!describe_maintenance_window(Some(now), None).is_empty());

    // 6. llms.txt default product_name fallback when blank
    assert!(render_status_page_llms_txt("Acme", "  ", "/rss", "/api").contains("OneUptime"));
    assert!(render_public_dashboard_llms_txt("Dash", "  ", "/api").contains("OneUptime"));

    // 6b. Private RSS without read access, older build date tie, blank titles, unclosed <script>,
    // soft breaks, blank maintenance state & empty reason.
    let mut private_rss = rss_data.clone();
    private_rss.is_open_to_everyone = false;
    private_rss.has_read_access = Some(false);
    let priv_xml = render_status_page_rss_xml(
        &private_rss,
        "https://status.acme.test",
        "https://status.acme.test/rss",
        private_rss.deterministic_build_date(),
    );
    assert!(priv_xml.contains("<rss"));
    let mut blank_rss = StatusPageRssFeedData {
        status_page_id: "sp-2".into(),
        title: "   ".into(),
        description: "   ".into(),
        incidents: vec![
            StatusPageRssIncident {
                id: "inc-new".into(),
                title: "   ".into(),
                description: String::new(),
                declared_at: Some(now),
                created_at: None,
            },
            StatusPageRssIncident {
                id: "inc-old".into(),
                title: "Older".into(),
                description: String::new(),
                declared_at: Some(now - Duration::hours(5)),
                created_at: None,
            },
        ],
        episodes: vec![StatusPageRssEpisode {
            id: "ep-blank".into(),
            title: "   ".into(),
            description: String::new(),
            declared_at: Some(now - Duration::hours(2)),
            created_at: None,
            member_incident_ids: Vec::new(),
            related_incident_titles: Vec::new(),
        }],
        scheduled_maintenances: vec![StatusPageRssMaintenance {
            id: "m-nostart".into(),
            title: "   ".into(),
            description: String::new(),
            starts_at: None,
            ends_at: None,
            created_at: Some(now - Duration::hours(3)),
        }],
        ..StatusPageRssFeedData::default()
    };
    let build_dt = blank_rss.deterministic_build_date();
    let blank_xml = render_status_page_rss_xml(
        &blank_rss,
        "https://status.acme.test",
        "https://status.acme.test/rss",
        build_dt,
    );
    assert!(blank_xml.contains("Status Page"));
    blank_rss.incident_display_mode = IncidentDisplayMode::GroupedByEpisode;
    let _ = render_status_page_rss_xml(
        &blank_rss,
        "https://status.acme.test",
        "https://status.acme.test/rss",
        build_dt,
    );
    let plain2 = maintenance_description_to_plain_text(
        "Line A\nLine B  \nLine C <b>bold</b> <script>unclosed script tag",
    );
    assert!(plain2.contains("Line A"));
    assert!(plain2.contains("bold"));
    let empty_reason_cal = StatusPageMaintenanceFeedData {
        status_page_id: "sp-1".into(),
        page_title: "Acme".into(),
        is_open_to_everyone: true,
        has_read_access: Some(true),
        shows_maintenance: true,
        events: vec![MaintenanceCalendarEvent {
            id: "ev-state".into(),
            title: "Check".into(),
            description: Some("ok".into()),
            starts_at: now,
            ends_at: Some(now + Duration::hours(1)),
            state_name: Some("   ".into()),
            affects: Vec::new(),
            labels: Vec::new(),
            is_called_off: false,
            created_at: None,
            updated_at: None,
            version: None,
        }],
        empty_reason: Some("   ".into()),
        is_truncated: false,
        last_modified: None,
    };
    let _ = render_status_page_maintenance_ics(&empty_reason_cal, "https://acme.test", "Acme", now);

    // 7. public_pages Tailwind helper edge cases
    let dir = tempdir()?;
    let classes = read_stylesheet_classes(".foo\\:bar { color: red; } .text-\\[14px\\] {}\n");
    assert!(classes.contains("foo:bar"));
    assert!(classes.contains("text-[14px]"));
    assert!(read_frontend_tailwind_classes(dir.path()).is_none());

    Ok(())
}

/// R5-APP-001: preview feeds ignore untrusted Host header (prevents cache poisoning)
/// and emit Vary: Host on public feed responses.
#[tokio::test]
async fn preview_feeds_ignore_untrusted_host_and_emit_vary_host() -> TestResult {
    let now = utc(2026, 6, 1, 12, 0, 0)?;
    let sp_id = Uuid::new_v4().to_string();
    let mut resolver = InMemoryFrontendResolver::default();
    resolver.status_pages.insert(
        sp_id.clone(),
        StatusPageDocumentMeta {
            id: sp_id.clone(),
            title: "Acme Status".to_string(),
            is_open_to_everyone: true,
            ..StatusPageDocumentMeta::default()
        },
    );
    resolver.rss_feeds.insert(
        sp_id.clone(),
        StatusPageRssFeedData {
            status_page_id: sp_id.clone(),
            title: "Acme Status".to_string(),
            is_open_to_everyone: true,
            has_read_access: Some(true),
            last_build_date: Some(now),
            ..StatusPageRssFeedData::default()
        },
    );
    let feeds = page_feeds(Arc::new(resolver), None);
    let rss_resp = send_req(
        &feeds,
        Method::GET,
        "evil.attacker.example",
        &format!("/status-page/{sp_id}/rss"),
        &[],
    )
    .await?;
    assert_eq!(rss_resp.status(), StatusCode::OK);
    assert_eq!(header_str(&rss_resp, "vary").as_deref(), Some("Host"));
    let rss_body = body_string(rss_resp).await?;
    assert!(
        rss_body.contains(PRIMARY_HOST),
        "preview RSS must link primary_host, got: {rss_body}"
    );
    assert!(
        !rss_body.contains("evil.attacker.example"),
        "preview RSS must never reflect untrusted Host header: {rss_body}"
    );

    let llms_resp = send_req(
        &feeds,
        Method::GET,
        "evil.attacker.example",
        &format!("/status-page/{sp_id}/llms.txt"),
        &[],
    )
    .await?;
    assert_eq!(llms_resp.status(), StatusCode::OK);
    assert_eq!(header_str(&llms_resp, "vary").as_deref(), Some("Host"));
    let llms_body = body_string(llms_resp).await?;
    assert!(
        llms_body.contains(PRIMARY_HOST),
        "preview llms.txt must link primary_host, got: {llms_body}"
    );
    assert!(
        !llms_body.contains("evil.attacker.example"),
        "preview llms.txt must never reflect untrusted Host header: {llms_body}"
    );

    Ok(())
}
