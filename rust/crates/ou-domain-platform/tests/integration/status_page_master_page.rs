//! Integration & twin (in-memory + PostgreSQL) tests for
//! `GET|POST /api/status-page/master-page/{statusPageId}`.
use crate::common;
use crate::common::{send, send_json, TestResult};
use axum::http::{Method, StatusCode};
use ou_domain_platform::state::{
    StatusPageMasterPageForm, StatusPageMasterPageImage, StatusPageMasterPageLink,
    StatusPageMasterPageRecord,
};
use ou_domain_platform::status_page_content::PUBLIC_STATUS_PAGE_CACHE_CONTROL;
use ou_domain_platform::testing::TwinResult;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

const CUSTOM_CSS: &str = "body { color: rebeccapurple; }";
const CUSTOM_JS: &str = "window.__probe = true;";
const HEADER_HTML: &str = "<div id=\"custom-header\">Header</div>";
const FOOTER_HTML: &str = "<div id=\"custom-footer\">Footer</div>";

fn sample_master_page(project_id: &str) -> StatusPageMasterPageRecord {
    let id = Uuid::new_v4();
    StatusPageMasterPageRecord {
        id: id.to_string(),
        project_id: project_id.to_string(),
        name: "Internal Team Name".to_string(),
        page_title: Some("Acme Status".to_string()),
        page_description: Some("Live service availability".to_string()),
        copyright_text: Some("Acme Inc.".to_string()),
        logo_alt_text: Some("Acme Logo".to_string()),
        cover_image_alt_text: Some("Acme Banner".to_string()),
        hide_powered_by_oneuptime_branding: true,
        enable_email_subscribers: true,
        enable_slack_subscribers: true,
        enable_microsoft_teams_subscribers: false,
        enable_webhook_subscribers: true,
        enable_sms_subscribers: false,
        is_public_status_page: true,
        allow_subscribers_to_choose_resources: true,
        allow_subscribers_to_choose_event_types: true,
        limit_subscribers_to_private_users: false,
        require_sso_for_login: false,
        enable_magic_link_login: true,
        show_incidents_on_status_page: true,
        show_announcements_on_status_page: true,
        show_scheduled_maintenance_events_on_status_page: true,
        show_subscriber_page_on_status_page: true,
        default_language: Some("en".to_string()),
        enabled_languages: Some(json!(["en", "de"])),
        theme: Some("Dark".to_string()),
        visual_theme: Some("Modern".to_string()),
        custom_css: Some(CUSTOM_CSS.to_string()),
        custom_javascript: Some(CUSTOM_JS.to_string()),
        header_html: Some(HEADER_HTML.to_string()),
        footer_html: Some(FOOTER_HTML.to_string()),
        ..StatusPageMasterPageRecord::default()
    }
}

async fn rejects_invalid_uuid_missing_archived_and_blocked_status_pages() -> TwinResult {
    let (state, store) = common::twin_platform();
    let project = Uuid::new_v4().to_string();
    let blocked_project = Uuid::new_v4().to_string();

    let mut archived = sample_master_page(&project);
    archived.is_archived = true;
    store.seed_status_page_master_page(archived.clone()).await?;

    let mut blocked = sample_master_page(&blocked_project);
    blocked.is_project_blocked = true;
    store.seed_status_page_master_page(blocked.clone()).await?;

    let router = common::router(Arc::clone(&state));

    // Invalid UUID -> 400 BadData.
    for method in [Method::GET, Method::POST] {
        let resp = send(
            &router,
            method,
            "/api/status-page/master-page/not-a-uuid",
            &[],
            None,
        )
        .await?;
        assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    }

    // Missing, archived, and blocked-project pages -> 400 BadData("Status Page not found").
    for id in [
        Uuid::new_v4().to_string(),
        archived.id.clone(),
        blocked.id.clone(),
    ] {
        for method in [Method::GET, Method::POST] {
            let resp = send(
                &router,
                method,
                &format!("/api/status-page/master-page/{id}"),
                &[],
                None,
            )
            .await?;
            assert_eq!(resp.status, StatusCode::BAD_REQUEST, "{id}");
            assert_eq!(resp.json()?["message"], "Status Page not found");
        }
    }
    Ok(())
}

async fn isolates_custom_content_by_verified_origin_and_blocks_spoofing() -> TwinResult {
    let (state, store) = common::twin_platform();
    let project = Uuid::new_v4().to_string();

    let page = sample_master_page(&project);
    let other_page = sample_master_page(&project);
    store.seed_status_page_master_page(page.clone()).await?;
    store
        .seed_status_page_master_page(other_page.clone())
        .await?;

    // Verified domain on `page`.
    store
        .seed_status_page_verified_domain(&project, &page.id, "status.customer.example", true, true)
        .await?;
    // Unverified CNAME on `page`.
    store
        .seed_status_page_verified_domain(
            &project,
            &page.id,
            "cname-pending.customer.example",
            false,
            true,
        )
        .await?;
    // Unverified Domain ownership on `page`.
    store
        .seed_status_page_verified_domain(
            &project,
            &page.id,
            "domain-pending.customer.example",
            true,
            false,
        )
        .await?;
    // Verified domain bound to `other_page` (must NOT unlock `page`).
    store
        .seed_status_page_verified_domain(
            &project,
            &other_page.id,
            "other.customer.example",
            true,
            true,
        )
        .await?;

    let router = common::router(Arc::clone(&state));
    let uri = format!("/api/status-page/master-page/{}", page.id);

    // Every denied host must yield allowStatusPageCustomizations == false and omit all 4 keys.
    for headers in [
        vec![],
        vec![("host", "oneuptime.com")],
        vec![("host", " ONEUPTIME.COM.:443 ")],
        vec![("host", "localhost:3000")],
        vec![("host", "ingress")],
        vec![("host", "oneuptime.com/path")],
        vec![("host", "unknown.customer.example")],
        vec![("host", "cname-pending.customer.example")],
        vec![("host", "domain-pending.customer.example")],
        vec![("host", "other.customer.example")],
        // Multiple Host headers must be refused.
        vec![
            ("host", "status.customer.example"),
            ("host", "status.customer.example"),
        ],
        // Spoofed X-Forwarded-Host / Origin / Referer on primary origin must be ignored.
        vec![
            ("host", "oneuptime.com"),
            ("x-forwarded-host", "status.customer.example"),
            ("origin", "https://status.customer.example"),
            ("referer", "https://status.customer.example/"),
        ],
    ] {
        let resp = send_json(
            &router,
            Method::POST,
            &uri,
            &headers,
            &json!({ "domain": "status.customer.example" }),
        )
        .await?;
        assert_eq!(resp.status, StatusCode::OK, "{headers:?}");
        let body = resp.json()?;
        assert_eq!(
            body["allowStatusPageCustomizations"],
            Value::Bool(false),
            "{headers:?}"
        );
        let sp = body["statusPage"]
            .as_object()
            .ok_or("statusPage should be an object")?;
        for field in ["customCSS", "customJavaScript", "headerHTML", "footerHTML"] {
            assert!(
                !sp.contains_key(field),
                "{field} must be omitted for {headers:?}"
            );
        }
    }

    // Verified custom host (case-insensitive, port and trailing dot stripped) unlocks customizations.
    let allowed = send(
        &router,
        Method::GET,
        &uri,
        &[("host", "STATUS.Customer.Example.:443")],
        None,
    )
    .await?;
    assert_eq!(allowed.status, StatusCode::OK);
    let body = allowed.json()?;
    assert_eq!(body["allowStatusPageCustomizations"], Value::Bool(true));
    assert_eq!(body["statusPage"]["customCSS"], CUSTOM_CSS);
    assert_eq!(body["statusPage"]["customJavaScript"], CUSTOM_JS);
    assert_eq!(body["statusPage"]["headerHTML"], HEADER_HTML);
    assert_eq!(body["statusPage"]["footerHTML"], FOOTER_HTML);

    Ok(())
}

async fn derives_public_title_access_flags_and_never_leaks_internal_columns() -> TwinResult {
    let (state, store) = common::twin_platform();
    let project = Uuid::new_v4().to_string();
    let router = common::router(Arc::clone(&state));

    // Page with blank pageTitle falls back to `name`, without ever leaking `name` or sensitive keys.
    let mut fallback_title = sample_master_page(&project);
    fallback_title.name = "Fallback Display Name".to_string();
    fallback_title.page_title = Some("   ".to_string());
    fallback_title.is_public_status_page = true;
    fallback_title.enable_master_password = true;
    fallback_title.has_master_password = true;
    fallback_title.enable_magic_link_login = true;
    store
        .seed_status_page_master_page(fallback_title.clone())
        .await?;

    let resp = send(
        &router,
        Method::GET,
        &format!("/api/status-page/master-page/{}", fallback_title.id),
        &[("host", "oneuptime.com")],
        None,
    )
    .await?;
    assert_eq!(resp.status, StatusCode::OK);
    let body = resp.json()?;
    let sp = body["statusPage"]
        .as_object()
        .ok_or("statusPage should be an object")?;
    assert_eq!(sp.get("pageTitle"), Some(&json!("Fallback Display Name")));
    assert_eq!(sp.get("enableMasterPassword"), Some(&Value::Bool(false)));
    assert_eq!(sp.get("enableMagicLinkLogin"), Some(&Value::Bool(false)));
    for forbidden in [
        "name",
        "slug",
        "projectId",
        "isArchived",
        "masterPassword",
        "masterPasswordSalt",
        "forms",
        "ipWhitelist",
    ] {
        assert!(!sp.contains_key(forbidden), "must never leak {forbidden}");
    }

    // A page with a title of its own tells nobody its internal name, in no spelling of it: a
    // private page answers its settings to everyone.
    let mut titled = sample_master_page(&project);
    titled.is_public_status_page = false;
    store.seed_status_page_master_page(titled.clone()).await?;
    let uri = format!("/api/status-page/master-page/{}", titled.id);
    for method in [Method::GET, Method::POST] {
        let answer = send(&router, method, &uri, &[], None).await?;
        assert_eq!(answer.status, StatusCode::OK);
        let said = answer.text()?.to_lowercase();
        assert!(said.contains("acme status"), "{said}");
        for spelling in [
            "internal team name",
            "internal-team-name",
            "internalteamname",
        ] {
            assert!(!said.contains(spelling), "{spelling}: {said}");
        }
    }

    // Private sign-in page (no master password, SSO not required, magic link on):
    // enableMasterPassword = false, enableMagicLinkLogin = true.
    let mut sign_in_page = sample_master_page(&project);
    sign_in_page.is_public_status_page = false;
    sign_in_page.enable_master_password = true;
    sign_in_page.has_master_password = false;
    sign_in_page.require_sso_for_login = false;
    sign_in_page.enable_magic_link_login = true;
    store
        .seed_status_page_master_page(sign_in_page.clone())
        .await?;
    let body = send(
        &router,
        Method::GET,
        &format!("/api/status-page/master-page/{}", sign_in_page.id),
        &[],
        None,
    )
    .await?
    .json()?;
    assert_eq!(
        body["statusPage"]["enableMasterPassword"],
        Value::Bool(false)
    );
    assert_eq!(
        body["statusPage"]["enableMagicLinkLogin"],
        Value::Bool(true)
    );

    // Private page requiring SSO disables magic link login.
    let mut sso_page = sample_master_page(&project);
    sso_page.is_public_status_page = false;
    sso_page.require_sso_for_login = true;
    sso_page.enable_magic_link_login = true;
    store.seed_status_page_master_page(sso_page.clone()).await?;
    let body = send(
        &router,
        Method::GET,
        &format!("/api/status-page/master-page/{}", sso_page.id),
        &[],
        None,
    )
    .await?
    .json()?;
    assert_eq!(
        body["statusPage"]["enableMagicLinkLogin"],
        Value::Bool(false)
    );

    // Private page with master password enabled & set:
    // enableMasterPassword = true, enableMagicLinkLogin = false.
    let mut pw_page = sample_master_page(&project);
    pw_page.is_public_status_page = false;
    pw_page.enable_master_password = true;
    pw_page.has_master_password = true;
    pw_page.enable_magic_link_login = true;
    store.seed_status_page_master_page(pw_page.clone()).await?;
    let body = send(
        &router,
        Method::GET,
        &format!("/api/status-page/master-page/{}", pw_page.id),
        &[],
        None,
    )
    .await?
    .json()?;
    assert_eq!(
        body["statusPage"]["enableMasterPassword"],
        Value::Bool(true)
    );
    assert_eq!(
        body["statusPage"]["enableMagicLinkLogin"],
        Value::Bool(false)
    );

    Ok(())
}

async fn handles_get_vs_post_images_cross_project_ownership_and_cache_headers() -> TwinResult {
    let (state, store) = common::twin_platform();
    let project = Uuid::new_v4().to_string();
    let other_project = Uuid::new_v4().to_string();

    let logo_id = Uuid::new_v4().to_string();
    let dark_logo_id = Uuid::new_v4().to_string();
    let cover_id = Uuid::new_v4().to_string();
    let foreign_favicon_id = Uuid::new_v4().to_string();

    let image_of = |id: &str, project_id: &str| {
        Some(StatusPageMasterPageImage {
            id: id.to_string(),
            project_id: Some(project_id.to_string()),
        })
    };
    let mut page = sample_master_page(&project);
    page.logo_file_id = Some(logo_id.clone());
    page.logo_file = image_of(&logo_id, &project);
    page.dark_theme_logo_file_id = Some(dark_logo_id.clone());
    page.dark_theme_logo_file = image_of(&dark_logo_id, &project);
    page.cover_image_file_id = Some(cover_id.clone());
    page.cover_image_file = image_of(&cover_id, &project);
    // Favicon belongs to a DIFFERENT project -> must be stripped completely!
    page.favicon_file_id = Some(foreign_favicon_id.clone());
    page.favicon_file = image_of(&foreign_favicon_id, &other_project);
    store.seed_status_page_master_page(page.clone()).await?;

    let router = common::router(Arc::clone(&state));
    let uri = format!("/api/status-page/master-page/{}", page.id);

    // GET on open-to-everyone page: public Cache-Control, ETag + 304, image URLs, no inline bytes.
    let get_resp = send(
        &router,
        Method::GET,
        &uri,
        &[("host", "oneuptime.com")],
        None,
    )
    .await?;
    assert_eq!(get_resp.status, StatusCode::OK);
    assert_eq!(
        get_resp.header("cache-control"),
        Some(PUBLIC_STATUS_PAGE_CACHE_CONTROL)
    );
    let etag = get_resp
        .header("etag")
        .ok_or("GET on public page must emit ETag")?
        .to_string();

    let body = get_resp.json()?;
    assert_eq!(
        body["logoUrl"],
        format!("/status-page-api/logo/{}", page.id)
    );
    assert_eq!(
        body["darkThemeLogoUrl"],
        format!("/status-page-api/dark-theme-logo/{}", page.id)
    );
    assert_eq!(
        body["coverImageUrl"],
        format!("/status-page-api/cover-image/{}", page.id)
    );
    assert!(body.get("faviconUrl").is_none());

    let sp = body["statusPage"]
        .as_object()
        .ok_or("statusPage should be an object")?;
    assert_eq!(
        sp.get("logoFileId"),
        Some(&json!({ "_type": "ObjectID", "value": logo_id }))
    );
    assert!(!sp.contains_key("logoFile"));
    assert!(!sp.contains_key("faviconFileId"));
    assert!(!sp.contains_key("faviconFile"));

    // Conditional GET with matching ETag returns 304 Not Modified.
    let not_mod = send(
        &router,
        Method::GET,
        &uri,
        &[("host", "oneuptime.com"), ("if-none-match", &etag)],
        None,
    )
    .await?;
    assert_eq!(not_mod.status, StatusCode::NOT_MODIFIED);

    // POST names the images as GET does, without their bytes, and sets no-store Cache-Control.
    let post_resp = send(
        &router,
        Method::POST,
        &uri,
        &[("host", "oneuptime.com")],
        None,
    )
    .await?;
    assert_eq!(post_resp.status, StatusCode::OK);
    assert_eq!(
        post_resp.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );
    assert!(post_resp.header("etag").is_none());
    assert_eq!(post_resp.json()?, body);

    // GET on an IP-allowlisted public page is NOT open to everyone -> no-store Cache-Control.
    let mut ip_page = sample_master_page(&project);
    ip_page.ip_whitelist = Some("203.0.113.1".to_string());
    store.seed_status_page_master_page(ip_page.clone()).await?;
    let ip_resp = send(
        &router,
        Method::GET,
        &format!("/api/status-page/master-page/{}", ip_page.id),
        &[],
        None,
    )
    .await?;
    assert_eq!(ip_resp.status, StatusCode::OK);
    assert_eq!(
        ip_resp.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );
    assert!(ip_resp.header("etag").is_none());

    Ok(())
}

async fn returns_ordered_links_sso_count_and_reachable_forms_flag() -> TwinResult {
    let (state, store) = common::twin_platform();
    let project = Uuid::new_v4().to_string();
    let other_project = Uuid::new_v4().to_string();
    let router = common::router(Arc::clone(&state));

    // Public page with links inserted out of order, 2 enabled SSOs, and an anonymous-compatible form.
    let mut page = sample_master_page(&project);
    page.has_enabled_sso = 2;
    page.header_links = vec![
        StatusPageMasterPageLink {
            id: Uuid::new_v4().to_string(),
            title: "Docs".to_string(),
            link: "https://docs.example.com".to_string(),
            order: Some(2),
        },
        StatusPageMasterPageLink {
            id: Uuid::new_v4().to_string(),
            title: "Home".to_string(),
            link: "https://example.com".to_string(),
            order: Some(1),
        },
    ];
    page.footer_links = vec![
        StatusPageMasterPageLink {
            id: Uuid::new_v4().to_string(),
            title: "Terms".to_string(),
            link: "https://example.com/terms".to_string(),
            order: Some(2),
        },
        StatusPageMasterPageLink {
            id: Uuid::new_v4().to_string(),
            title: "Privacy".to_string(),
            link: "https://example.com/privacy".to_string(),
            order: Some(1),
        },
    ];
    page.forms = vec![StatusPageMasterPageForm {
        id: Uuid::new_v4().to_string(),
        project_id: project.clone(),
        is_enabled: true,
        require_sign_in: false,
    }];
    store.seed_status_page_master_page(page.clone()).await?;

    let body = send(
        &router,
        Method::GET,
        &format!("/api/status-page/master-page/{}", page.id),
        &[],
        None,
    )
    .await?
    .json()?;
    assert_eq!(body["hasEnabledSSO"], json!(2));
    assert_eq!(body["hasForms"], Value::Bool(true));

    // Verify link URLs use Node's tagged URL wire format and are ordered by order ASC.
    let header_links = body["headerLinks"]
        .as_array()
        .ok_or("headerLinks should be array")?;
    assert_eq!(header_links.len(), 2);
    for link in header_links {
        assert_eq!(link["link"]["_type"], "URL");
    }
    assert_eq!(header_links[0]["title"], "Home");
    assert_eq!(header_links[1]["title"], "Docs");
    let footer_links = body["footerLinks"]
        .as_array()
        .ok_or("footerLinks should be array")?;
    assert_eq!(footer_links[0]["title"], "Privacy");
    assert_eq!(footer_links[1]["title"], "Terms");

    // Public page with only a sign-in-required form or foreign-project form -> hasForms == false.
    let mut public_unreach = sample_master_page(&project);
    public_unreach.is_public_status_page = true;
    public_unreach.forms = vec![
        StatusPageMasterPageForm {
            id: Uuid::new_v4().to_string(),
            project_id: project.clone(),
            is_enabled: true,
            require_sign_in: true,
        },
        StatusPageMasterPageForm {
            id: Uuid::new_v4().to_string(),
            project_id: other_project,
            is_enabled: true,
            require_sign_in: false,
        },
    ];
    store
        .seed_status_page_master_page(public_unreach.clone())
        .await?;
    let body = send(
        &router,
        Method::GET,
        &format!("/api/status-page/master-page/{}", public_unreach.id),
        &[],
        None,
    )
    .await?
    .json()?;
    assert_eq!(body["hasForms"], Value::Bool(false));

    // Private sign-in page with a sign-in-required form -> hasForms == true.
    let mut private_reach = sample_master_page(&project);
    private_reach.is_public_status_page = false;
    private_reach.forms = vec![StatusPageMasterPageForm {
        id: Uuid::new_v4().to_string(),
        project_id: project.clone(),
        is_enabled: true,
        require_sign_in: true,
    }];
    store
        .seed_status_page_master_page(private_reach.clone())
        .await?;
    let body = send(
        &router,
        Method::GET,
        &format!("/api/status-page/master-page/{}", private_reach.id),
        &[],
        None,
    )
    .await?
    .json()?;
    assert_eq!(body["hasForms"], Value::Bool(true));

    Ok(())
}

/// A page that emails its subscribers a report says how: its Subscribe pages offer the report as a
/// choice, with its schedule beside it (#12474). One that sends none says nothing, and offers none.
async fn tells_of_the_reports_it_sends_and_of_none_when_it_sends_none() -> TwinResult {
    let (state, store) = common::twin_platform();
    let project = Uuid::new_v4().to_string();
    let router = common::router(Arc::clone(&state));
    let reports_of = |id: String| {
        let router = router.clone();
        async move {
            let resp = send(
                &router,
                Method::GET,
                &format!("/api/status-page/master-page/{id}"),
                &[],
                None,
            )
            .await?;
            assert_eq!(resp.status, StatusCode::OK);
            let body = resp.json()?;
            let page = body["statusPage"].as_object().ok_or("no page")?.clone();
            TestResult::Ok(page.get("reports").cloned())
        }
    };

    let quiet = sample_master_page(&project);
    store.seed_status_page_master_page(quiet.clone()).await?;
    assert_eq!(reports_of(quiet.id).await?, Some(Value::Null));

    let mut monthly = sample_master_page(&project);
    monthly.reports = Some(json!({
        "sendReportsToNewSubscribers": false,
        "sendNextReportBy": "2126-11-01T09:00:00+00:00",
        "reportStartDateTime": "2126-11-01T09:00:00+00:00",
        "reportRecurringInterval": {
            "_type": "Recurring",
            "value": {
                "intervalType": "Month",
                "intervalCount": { "_type": "PositiveNumber", "value": 1 },
            },
        },
        "reportTimezone": "Asia/Kolkata",
        "reportPeriodType": "Previous Calendar Period",
        "reportDataInDays": 30,
    }));
    store.seed_status_page_master_page(monthly.clone()).await?;
    assert_eq!(reports_of(monthly.id).await?, monthly.reports);
    Ok(())
}

/// What a page must have to send a report: the switch, a report that is due, and its subscribers
/// not muted. The worker that sends them asks for the same three.
async fn a_page_offers_a_report_only_when_one_is_to_be_sent() -> TwinResult {
    let (state, store) = common::twin_platform();
    let router = common::router(Arc::clone(&state));
    let pool = store.pool().ok_or("no database")?;
    let page = sample_master_page(&Uuid::new_v4().to_string());
    store.seed_status_page_master_page(page.clone()).await?;
    let id = Uuid::parse_str(&page.id)?;

    for (is_enabled, sends_messages, next_one, offers) in [
        (true, true, Some("2126-11-01T09:00:00Z"), true),
        (false, true, Some("2126-11-01T09:00:00Z"), false),
        (true, false, Some("2126-11-01T09:00:00Z"), false),
        (true, true, None, false),
    ] {
        sqlx::query(
            r#"UPDATE "StatusPage"
               SET "isReportEnabled" = $2, "sendSubscriberNotifications" = $3,
                   "sendNextReportBy" = $4::text::timestamptz
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(is_enabled)
        .bind(sends_messages)
        .bind(next_one)
        .execute(pool)
        .await?;
        let resp = send(
            &router,
            Method::GET,
            &format!("/api/status-page/master-page/{id}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(resp.status, StatusCode::OK);
        let reports = resp.json()?["statusPage"]["reports"].clone();
        assert_eq!(
            reports.is_object(),
            offers,
            "enabled={is_enabled} messages={sends_messages} next={next_one:?}: {reports}"
        );
        if offers {
            // New subscribers of a page that never said otherwise get them.
            assert_eq!(reports["sendReportsToNewSubscribers"], json!(true));
        } else {
            assert_eq!(reports, Value::Null);
        }
    }
    Ok(())
}

ou_domain_platform::twin_tests!(
    rejects_invalid_uuid_missing_archived_and_blocked_status_pages,
    isolates_custom_content_by_verified_origin_and_blocks_spoofing,
    derives_public_title_access_flags_and_never_leaks_internal_columns,
    handles_get_vs_post_images_cross_project_ownership_and_cache_headers,
    returns_ordered_links_sso_count_and_reachable_forms_flag,
    tells_of_the_reports_it_sends_and_of_none_when_it_sends_none,
);

ou_domain_platform::postgres_tests!(a_page_offers_a_report_only_when_one_is_to_be_sent);

#[tokio::test]
async fn domain_lookup_failure_fails_closed_but_serves_safe_master_page() -> TestResult {
    let store = Arc::new(common::ScriptedStore::default());
    let project = Uuid::new_v4().to_string();
    let page = sample_master_page(&project);
    store.inner.seed_status_page_master_page(page.clone());
    store
        .inner
        .seed_status_page_verified_domain(&page.id, "status.customer.example", true, true);
    let router = common::router(common::state_over(store.clone()));

    store.fail("has_verified_status_page_custom_domain");
    let resp = send(
        &router,
        Method::POST,
        &format!("/api/status-page/master-page/{}", page.id),
        &[("host", "status.customer.example")],
        None,
    )
    .await?;
    assert_eq!(resp.status, StatusCode::OK);
    let body = resp.json()?;
    assert_eq!(body["allowStatusPageCustomizations"], Value::Bool(false));
    let sp = body["statusPage"]
        .as_object()
        .ok_or("statusPage should be an object")?;
    assert_eq!(sp.get("pageTitle"), Some(&json!("Acme Status")));
    for field in ["customCSS", "customJavaScript", "headerHTML", "footerHTML"] {
        assert!(!sp.contains_key(field), "{field} must be omitted on error");
    }
    Ok(())
}

#[derive(Debug)]
struct StaticEnterpriseFeatures {
    active_feature: &'static str,
}

impl ou_db_pg::enterprise_features::EnterpriseFeatures for StaticEnterpriseFeatures {
    fn is_feature_active(&self, feature: &str) -> bool {
        feature == self.active_feature
    }
}

#[tokio::test]
async fn a4_t3_06_07_08_overview_get_ignores_body_tz_seo_contract_and_enterprise_branding_gate(
) -> TestResult {
    // 1. A4-T3-07: GET /status-page/seo emits `enableSearchEngineIndexing` and only public
    //    `pageDescription` (never falling back to internal team `description`).
    let (state, store) = common::platform_parts();
    let project_id = Uuid::new_v4().to_string();
    let page_no_public_desc = Uuid::new_v4().to_string();
    store.seed_status_page(ou_domain_platform::state::StatusPageRecord {
        id: page_no_public_desc.clone(),
        project_id: project_id.clone(),
        name: "Acme Core".to_string(),
        page_title: Some("Acme Status".to_string()),
        description: "INTERNAL ONLY TEAM NOTES".to_string(),
        page_description: None,
        is_public: true,
        is_search_engine_indexing_enabled: false,
        ..ou_domain_platform::state::StatusPageRecord::default()
    });
    let mut mp = sample_master_page(&project_id);
    mp.hide_powered_by_oneuptime_branding = true;
    let mp_id = mp.id.clone();
    store.seed_status_page_master_page(mp);

    // Default state uses CommunityEditionFeatures: hidePoweredByOneUptimeBranding MUST be false (A4-T3-08).
    let community_router = common::router(Arc::new(state));
    let seo_resp = send(
        &community_router,
        Method::GET,
        &format!("/api/status-page/seo/{page_no_public_desc}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(seo_resp.status, StatusCode::OK);
    let seo_json = seo_resp.json()?;
    assert_eq!(seo_json["enableSearchEngineIndexing"], json!(false));
    assert!(
        seo_json.get("isSearchEngineIndexingEnabled").is_none(),
        "must emit enableSearchEngineIndexing, not legacy typo key"
    );
    assert!(
        seo_json["description"].is_null(),
        "must not leak internal StatusPage.description when pageDescription is unset: {seo_json}"
    );

    let mp_comm = send(
        &community_router,
        Method::GET,
        &format!("/api/status-page/master-page/{mp_id}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(mp_comm.status, StatusCode::OK);
    assert_eq!(
        mp_comm.json()?["statusPage"]["hidePoweredByOneUptimeBranding"],
        json!(false),
        "Community Edition must not hide Powered by OneUptime branding on read"
    );

    // With Enterprise `status-page-branding` active, hidePoweredByOneUptimeBranding takes effect (A4-T3-08).
    let (ent_state, ent_store) = common::platform_parts();
    let mut mp2 = sample_master_page(&project_id);
    mp2.hide_powered_by_oneuptime_branding = true;
    let mp2_id = mp2.id.clone();
    ent_store.seed_status_page_master_page(mp2);
    let ent_state = ent_state.with_enterprise_features(Arc::new(StaticEnterpriseFeatures {
        active_feature: "status-page-branding",
    }));
    let ent_router = common::router(Arc::new(ent_state));
    let mp_ent = send(
        &ent_router,
        Method::GET,
        &format!("/api/status-page/master-page/{mp2_id}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(mp_ent.status, StatusCode::OK);
    assert_eq!(
        mp_ent.json()?["statusPage"]["hidePoweredByOneUptimeBranding"],
        json!(true)
    );

    // 2. A4-T3-06: GET /status-page/overview ignores JSON body timezone (only honors query param),
    //    preventing CDN cache poisoning by body on GET.
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pg_proj = Uuid::new_v4();
    let pg_page = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'A4T306 Proj', $2, NOW(), NOW(), 1)"#,
    )
    .bind(pg_proj)
    .bind(format!("a4t306-{}", pg_proj.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPage" (
               "_id", "projectId", "name", "slug", "isPublicStatusPage",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'A4T306 Page', $3, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(pg_page)
    .bind(pg_proj)
    .bind(format!("sp-a4t306-{}", pg_page.simple()))
    .execute(&pool)
    .await?;
    let pg_cfg = ou_domain_platform::state::PlatformConfig::default();
    let pg_store = Arc::new(ou_domain_platform::pg_store::PgPlatformStore::new(
        pool.clone(),
        &pg_cfg,
    ));
    let mut pg_state = ou_domain_platform::state::PlatformDomainState::in_memory();
    pg_state.config = pg_cfg;
    pg_state.store = pg_store;
    let pg_router = common::router(Arc::new(pg_state));
    let get_with_body_tz = send_json(
        &pg_router,
        Method::GET,
        &format!("/api/status-page/overview/{pg_page}"),
        &[],
        &json!({ "timezone": "Asia/Tokyo" }),
    )
    .await?;
    assert_eq!(get_with_body_tz.status, StatusCode::OK);
    let get_tz = get_with_body_tz.json()?["uptimeDailyAggregate"]["timezone"]
        .as_str()
        .unwrap_or("")
        .to_string();
    assert_ne!(
        get_tz, "Asia/Tokyo",
        "GET /status-page/overview must ignore JSON request body timezone"
    );

    let post_with_body_tz = send_json(
        &pg_router,
        Method::POST,
        &format!("/api/status-page/overview/{pg_page}"),
        &[],
        &json!({ "timezone": "Asia/Tokyo" }),
    )
    .await?;
    assert_eq!(post_with_body_tz.status, StatusCode::OK);
    assert_eq!(
        post_with_body_tz.json()?["uptimeDailyAggregate"]["timezone"],
        json!("Asia/Tokyo")
    );
    Ok(())
}
