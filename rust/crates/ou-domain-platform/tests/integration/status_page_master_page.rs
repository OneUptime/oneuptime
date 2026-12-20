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
        slug: Some(format!("acme-status-{}", &id.simple().to_string()[..8])),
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
        "projectId",
        "isArchived",
        "masterPassword",
        "masterPasswordSalt",
        "forms",
        "ipWhitelist",
    ] {
        assert!(!sp.contains_key(forbidden), "must never leak {forbidden}");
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

    let mut page = sample_master_page(&project);
    page.logo_file_id = Some(logo_id.clone());
    page.logo_file = Some(StatusPageMasterPageImage {
        id: logo_id.clone(),
        project_id: Some(project.clone()),
        name: "logo.png".to_string(),
        file_type: "image/png".to_string(),
        bytes: Some(vec![1, 2, 3]),
    });
    page.dark_theme_logo_file_id = Some(dark_logo_id.clone());
    page.dark_theme_logo_file = Some(StatusPageMasterPageImage {
        id: dark_logo_id.clone(),
        project_id: Some(project.clone()),
        name: "dark.png".to_string(),
        file_type: "image/png".to_string(),
        bytes: Some(vec![4, 5]),
    });
    page.cover_image_file_id = Some(cover_id.clone());
    page.cover_image_file = Some(StatusPageMasterPageImage {
        id: cover_id.clone(),
        project_id: Some(project.clone()),
        name: "cover.png".to_string(),
        file_type: "image/png".to_string(),
        bytes: Some(vec![6, 7]),
    });
    // Favicon belongs to a DIFFERENT project -> must be stripped completely!
    page.favicon_file_id = Some(foreign_favicon_id.clone());
    page.favicon_file = Some(StatusPageMasterPageImage {
        id: foreign_favicon_id.clone(),
        project_id: Some(other_project),
        name: "stolen.ico".to_string(),
        file_type: "image/x-icon".to_string(),
        bytes: Some(vec![9, 9]),
    });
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

    // POST inlines owned image bytes as Node Buffers, omits *Url, and sets no-store Cache-Control.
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
    let post_body = post_resp.json()?;
    assert!(post_body.get("logoUrl").is_none());
    assert_eq!(
        post_body["statusPage"]["logoFile"]["file"],
        json!({ "_type": "Buffer", "value": { "type": "Buffer", "data": [1, 2, 3] } })
    );
    assert!(post_body["statusPage"].get("faviconFile").is_none());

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
            link: Some("https://docs.example.com".to_string()),
            order: Some(2),
            ..Default::default()
        },
        StatusPageMasterPageLink {
            id: Uuid::new_v4().to_string(),
            title: "Home".to_string(),
            link: Some("https://example.com".to_string()),
            order: Some(1),
            ..Default::default()
        },
    ];
    page.footer_links = vec![
        StatusPageMasterPageLink {
            id: Uuid::new_v4().to_string(),
            title: "Terms".to_string(),
            link: Some("https://example.com/terms".to_string()),
            order: Some(2),
            ..Default::default()
        },
        StatusPageMasterPageLink {
            id: Uuid::new_v4().to_string(),
            title: "Privacy".to_string(),
            link: Some("https://example.com/privacy".to_string()),
            order: Some(1),
            ..Default::default()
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

async fn returns_visible_navigation_views_without_changing_external_links() -> TwinResult {
    let (state, store) = common::twin_platform();
    let mut page = sample_master_page(&Uuid::new_v4().to_string());
    page.header_links = vec![
        StatusPageMasterPageLink {
            id: Uuid::new_v4().to_string(),
            title: "Docs".to_string(),
            link: Some("https://docs.example.com".to_string()),
            order: Some(2),
            ..Default::default()
        },
        StatusPageMasterPageLink {
            id: Uuid::new_v4().to_string(),
            title: "Security".to_string(),
            navigation_path: Some("/incidents?category=security".to_string()),
            order: Some(1),
            ..Default::default()
        },
        StatusPageMasterPageLink {
            id: Uuid::new_v4().to_string(),
            title: "Hidden updates".to_string(),
            navigation_path: Some("/announcements".to_string()),
            is_hidden: true,
            order: Some(0),
            ..Default::default()
        },
    ];
    store.seed_status_page_master_page(page.clone()).await?;
    let router = common::router(state);
    for method in [Method::GET, Method::POST] {
        let body = send(
            &router,
            method,
            &format!("/api/status-page/master-page/{}", page.id),
            &[],
            None,
        )
        .await?
        .json()?;
        let links = body["headerLinks"]
            .as_array()
            .ok_or("missing header links")?;
        assert_eq!(links.len(), 2);
        assert_eq!(links[0]["title"], "Security");
        assert_eq!(links[0]["navigationPath"], "/incidents?category=security");
        assert!(links[0]["link"].is_null());
        assert_eq!(links[1]["title"], "Docs");
        assert_eq!(
            links[1]["link"],
            json!({"_type": "URL", "value": "https://docs.example.com"})
        );
        assert!(links[1].get("navigationPath").is_none());
    }
    Ok(())
}

ou_domain_platform::twin_tests!(
    rejects_invalid_uuid_missing_archived_and_blocked_status_pages,
    isolates_custom_content_by_verified_origin_and_blocks_spoofing,
    derives_public_title_access_flags_and_never_leaks_internal_columns,
    handles_get_vs_post_images_cross_project_ownership_and_cache_headers,
    returns_ordered_links_sso_count_and_reachable_forms_flag,
    returns_visible_navigation_views_without_changing_external_links,
);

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
