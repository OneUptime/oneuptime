//! Pins `PgFrontendResolver` to Node's frontend serving, over the rows Node writes: which
//! rows answer, by which columns, and what a page is shown with -
//! `CustomDomainResolutionCache.resolve`, `getStatusPageData` (`StatusPageAPI.getSeoByIdOrDomain`),
//! `getPublicDashboardData` (`DashboardAPI.getSeoByIdOrDomain`),
//! `FormService.getFormNameOnCustomDomain`, `canServeStatusPageCustomizations`,
//! `isWaitingForFirstAccount` and `readRequestSession`. Each test runs on a database of its
//! own holding Node's schema, and skips where no PostgreSQL server is set (`OU_TEST_PG_URL`).

use std::sync::Arc;

use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use ou_base_api::{PgAuthResolver, PgAuthSettings, SubscriptionPlan};
use ou_frontend_host::pg_resolver::{PgFrontendResolver, PgFrontendSettings};
use ou_frontend_host::public_pages::{request_hostname, StatusPageBootstrap};
use ou_frontend_host::spa::{
    CustomDomainKind, FrontendDomainResolver, PublicDashboardDocumentMeta, RequestSession,
    StatusPageDocumentMeta,
};
use ou_frontend_host::testing::{
    rows, sign, Dashboard, Page, Pages, Store, PRIMARY_HOST, SIGNING_KEY,
};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A database of the test's own: its pages (which drop it), its pool, and the project every
/// row is written in.
struct Db {
    _pages: Pages,
    pool: PgPool,
    project: String,
}

/// A database holding Node's schema and one project; `None` without a PostgreSQL server.
async fn db() -> Result<Option<Db>, Box<dyn std::error::Error>> {
    ou_testkit::trace_everything();
    let Some(mut pages) = Pages::new(Store::Postgres).await? else {
        return Ok(None);
    };
    let (pool, project) = pages.project().await?.ok_or("a PostgreSQL store")?;
    Ok(Some(Db {
        _pages: pages,
        pool,
        project,
    }))
}

/// The resolver over `pool`, reading sessions with `auth`, on a server whose billing is on or
/// off.
fn resolver_with(pool: &PgPool, auth: PgAuthSettings, billing_enabled: bool) -> PgFrontendResolver {
    let auth = PgAuthResolver::with_signing_key(pool.clone(), auth, SIGNING_KEY.to_string());
    let settings = PgFrontendSettings {
        billing_enabled,
        host: PRIMARY_HOST.to_string(),
    };
    PgFrontendResolver::new(pool.clone(), Arc::new(auth), settings)
}

/// The resolver over `pool` on a server without billing.
fn resolver(pool: &PgPool) -> PgFrontendResolver {
    resolver_with(pool, PgAuthSettings::default(), false)
}

/// Moves `table` away, so that every read of it fails, until [`restore`] puts it back.
async fn break_table(pool: &PgPool, table: &str) -> TestResult {
    let statement = format!(r#"ALTER TABLE "{table}" RENAME TO "{table}_away""#);
    sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
        .execute(pool)
        .await?;
    Ok(())
}

/// Puts `table` back.
async fn restore(pool: &PgPool, table: &str) -> TestResult {
    let statement = format!(r#"ALTER TABLE "{table}_away" RENAME TO "{table}""#);
    sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
        .execute(pool)
        .await?;
    Ok(())
}

/// A status page's domain answers on its domain's verification alone, a dashboard's and a
/// form's on none, in Node's order - a dashboard's, a form's, a status page's - by the host
/// in lower case, without its port or a trailing dot.
#[tokio::test]
async fn a_custom_domain_is_told_apart_as_node_tells_it() -> TestResult {
    let Some(Db {
        _pages,
        pool,
        project,
        ..
    }) = db().await?
    else {
        return Ok(());
    };
    let resolver = resolver(&pool);
    let page = rows::status_page(&pool, &project, &Page::titled("Acme", "")).await?;
    let verified = rows::domain(&pool, &project, "acme.test", true).await?;
    let pending = rows::domain(&pool, &project, "pending.test", false).await?;
    // The CNAME record is not asked about; the domain's verification is.
    rows::status_page_domain(&pool, &project, &verified, &page, "status.acme.test", false).await?;
    rows::status_page_domain(
        &pool,
        &project,
        &pending,
        &page,
        "status.pending.test",
        true,
    )
    .await?;
    let status_page = Some(CustomDomainKind::StatusPage {
        status_page_id: page.clone(),
    });
    for host in [
        "status.acme.test",
        "Status.Acme.Test",
        "status.acme.test:8443",
        " status.acme.test. ",
    ] {
        assert_eq!(
            resolver.resolve_custom_domain(host).await,
            status_page,
            "{host}"
        );
    }
    for host in ["status.pending.test", "acme.test", "", ":443", "[::1]:443"] {
        assert_eq!(resolver.resolve_custom_domain(host).await, None, "{host}");
    }

    // A dashboard's domain answers verified or not, and before a status page's of its name.
    let dashboard = rows::dashboard(&pool, &project, &Dashboard::titled("Metrics", "")).await?;
    rows::dashboard_domain(
        &pool,
        &project,
        &pending,
        &dashboard,
        "metrics.pending.test",
    )
    .await?;
    rows::dashboard_domain(&pool, &project, &verified, &dashboard, "both.acme.test").await?;
    rows::status_page_domain(&pool, &project, &verified, &page, "both.acme.test", true).await?;
    let on_dashboard = Some(CustomDomainKind::DashboardDomain {
        dashboard_id: dashboard.clone(),
    });
    assert_eq!(
        resolver.resolve_custom_domain("metrics.pending.test").await,
        on_dashboard
    );
    assert_eq!(
        resolver.resolve_custom_domain("both.acme.test").await,
        on_dashboard
    );
    // Its page answers only on a verified domain.
    assert_eq!(
        resolver
            .resolve_public_dashboard("metrics.pending.test", false)
            .await,
        Some(PublicDashboardDocumentMeta::not_found())
    );

    // A form's domain answers verified or not, before a status page's of its name - when its
    // name is a domain's (`Domain.isValidDomain`).
    let form = rows::form(&pool, &project, "Help", true, None).await?;
    rows::form_domain(&pool, &project, &pending, &form.id, "help.pending.test").await?;
    rows::form_domain(&pool, &project, &verified, &form.id, "form.acme.test").await?;
    rows::status_page_domain(&pool, &project, &verified, &page, "form.acme.test", true).await?;
    rows::form_domain(&pool, &project, &verified, &form.id, "help_desk.acme.test").await?;
    rows::status_page_domain(
        &pool,
        &project,
        &verified,
        &page,
        "help_desk.acme.test",
        true,
    )
    .await?;
    let on_form = Some(CustomDomainKind::FormDomain);
    assert_eq!(
        resolver.resolve_custom_domain("help.pending.test").await,
        on_form
    );
    assert_eq!(
        resolver.resolve_custom_domain("form.acme.test").await,
        on_form
    );
    assert_eq!(
        resolver.resolve_custom_domain("help_desk.acme.test").await,
        status_page
    );

    // Rows deleted - or on a domain deleted - answer nothing.
    let gone =
        rows::status_page_domain(&pool, &project, &verified, &page, "gone.acme.test", true).await?;
    rows::soft_delete(&pool, "StatusPageDomain", &gone).await?;
    let dropped = rows::domain(&pool, &project, "dropped.test", true).await?;
    rows::status_page_domain(
        &pool,
        &project,
        &dropped,
        &page,
        "status.dropped.test",
        true,
    )
    .await?;
    rows::soft_delete(&pool, "Domain", &dropped).await?;
    let old =
        rows::dashboard_domain(&pool, &project, &verified, &dashboard, "old.acme.test").await?;
    rows::soft_delete(&pool, "DashboardDomain", &old).await?;
    for host in ["gone.acme.test", "status.dropped.test", "old.acme.test"] {
        assert_eq!(resolver.resolve_custom_domain(host).await, None, "{host}");
    }

    // A table that cannot be read: a dashboard's says nothing; a form's says no form; a
    // status page's says nothing.
    break_table(&pool, "DashboardDomain").await?;
    assert_eq!(
        resolver.resolve_custom_domain("status.acme.test").await,
        None
    );
    restore(&pool, "DashboardDomain").await?;
    break_table(&pool, "FormDomain").await?;
    assert_eq!(
        resolver.resolve_custom_domain("form.acme.test").await,
        status_page
    );
    restore(&pool, "FormDomain").await?;
    break_table(&pool, "StatusPageDomain").await?;
    assert_eq!(
        resolver.resolve_custom_domain("status.acme.test").await,
        None
    );
    restore(&pool, "StatusPageDomain").await?;
    Ok(())
}

/// What a status page's HTML is rendered with: `getStatusPageData`, found by the host it was
/// asked for at (as Express's `req.hostname` gives it) or by the id a preview link names.
#[tokio::test]
async fn a_status_pages_data_is_read_as_node_reads_it() -> TestResult {
    let Some(Db {
        _pages,
        pool,
        project,
        ..
    }) = db().await?
    else {
        return Ok(());
    };
    let resolver = resolver(&pool);
    let page = Page {
        theme: "Dark".to_string(),
        visual_theme: "Compact".to_string(),
        language: "ar".to_string(),
        ..Page::titled("  Acme Status  ", "Live uptime")
    };
    let id = rows::status_page(&pool, &project, &page).await?;
    let domain = rows::domain(&pool, &project, "acme.test", true).await?;
    rows::status_page_domain(&pool, &project, &domain, &id, "status.acme.test", true).await?;

    let on_its_domain = StatusPageDocumentMeta {
        id: id.clone(),
        title: "Acme Status".to_string(),
        description: "Live uptime".to_string(),
        favicon_url: "/status-page-api/favicon/status.acme.test".to_string(),
        allow_search_engine_indexing: true,
        theme: "dark".to_string(),
        visual_theme: "compact".to_string(),
        lang: "ar".to_string(),
        dir: "rtl".to_string(),
        bootstrap: Some(StatusPageBootstrap {
            status_page_id: id.clone(),
            host: "status.acme.test".to_string(),
            is_open_to_everyone: true,
        }),
        has_custom_code: false,
        custom_code_classes: Some(Vec::new()),
        host: Some("status.acme.test".to_string()),
        is_open_to_everyone: true,
        is_archived_or_missing: false,
    };
    // The host as Node's page data reads it (`req.hostname`): without its port.
    for host in ["status.acme.test", "status.acme.test:8443"] {
        let meta = resolver
            .resolve_status_page(request_hostname(host), false)
            .await;
        assert_eq!(meta.as_ref(), Some(&on_its_domain), "{host}");
    }
    // Express keeps the host's case, and the page is looked up by it as it is.
    assert_eq!(
        resolver
            .resolve_status_page("Status.Acme.Test", false)
            .await,
        Some(StatusPageDocumentMeta::not_found())
    );

    // A preview link: the page as its id is written, never indexed, with no bootstrap.
    let asked = id.to_uppercase();
    let preview = StatusPageDocumentMeta {
        id: asked.clone(),
        favicon_url: format!("/status-page-api/favicon/{asked}"),
        allow_search_engine_indexing: false,
        bootstrap: None,
        host: None,
        ..on_its_domain.clone()
    };
    assert_eq!(
        resolver.resolve_status_page(&asked, true).await,
        Some(preview)
    );

    // The title is the page's, trimmed, else its name's; then Node's default. So is the
    // description. An unknown language, theme or style is the first page's.
    rows::set(&pool, "StatusPage", &id, "pageTitle", "   ").await?;
    rows::set(&pool, "StatusPage", &id, "name", " Acme ").await?;
    rows::set(&pool, "StatusPage", &id, "pageDescription", None::<String>).await?;
    rows::set(&pool, "StatusPage", &id, "defaultLanguage", "xx").await?;
    rows::set(&pool, "StatusPage", &id, "theme", "Sepia").await?;
    rows::set(&pool, "StatusPage", &id, "visualTheme", "Retro").await?;
    rows::set(
        &pool,
        "StatusPage",
        &id,
        "enableSearchEngineIndexing",
        false,
    )
    .await?;
    let renamed = resolver
        .resolve_status_page("status.acme.test", false)
        .await;
    let renamed = renamed.ok_or("a page")?;
    assert_eq!(
        (renamed.title.as_str(), renamed.description.as_str()),
        (
            "Acme",
            "Status Page lets you see real-time information about the status of our services."
        )
    );
    assert_eq!(
        (
            renamed.lang.as_str(),
            renamed.dir.as_str(),
            renamed.theme.as_str()
        ),
        ("en", "ltr", "light")
    );
    assert_eq!(renamed.visual_theme, "modern");
    assert!(!renamed.allow_search_engine_indexing);
    rows::set(&pool, "StatusPage", &id, "name", "").await?;
    rows::set(&pool, "StatusPage", &id, "pageTitle", None::<String>).await?;
    rows::set(&pool, "StatusPage", &id, "defaultLanguage", None::<String>).await?;
    let unnamed = resolver
        .resolve_status_page(&id, true)
        .await
        .ok_or("a page")?;
    assert_eq!(
        (unnamed.title.as_str(), unnamed.lang.as_str()),
        ("Status Page", "en")
    );

    // No page answers: none by that name or id, or none any more.
    let archived = rows::status_page(&pool, &project, &Page::titled("Old", "")).await?;
    rows::set(&pool, "StatusPage", &archived, "isArchived", true).await?;
    let deleted = rows::status_page(&pool, &project, &Page::titled("Gone", "")).await?;
    rows::soft_delete(&pool, "StatusPage", &deleted).await?;
    let blocked_project = rows::project(&pool, "Blocked").await?;
    let blocked = rows::status_page(&pool, &blocked_project, &Page::titled("Blocked", "")).await?;
    rows::set(&pool, "Project", &blocked_project, "isBlocked", true).await?;
    let unverified = rows::domain(&pool, &project, "pending.test", false).await?;
    rows::status_page_domain(
        &pool,
        &project,
        &unverified,
        &id,
        "status.pending.test",
        true,
    )
    .await?;
    let unknown = "0d3c5a54-6a3f-4c49-9e4b-1f2a3b4c5d6e";
    for (asked, is_preview) in [
        (archived.as_str(), true),
        (deleted.as_str(), true),
        (blocked.as_str(), true),
        (unknown, true),
        ("not-a-page", true),
        ("status.pending.test", false),
        ("nobody.acme.test", false),
        ("localhost", false),
    ] {
        assert_eq!(
            resolver.resolve_status_page(asked, is_preview).await,
            Some(StatusPageDocumentMeta::not_found()),
            "{asked}"
        );
    }
    // A `Host` whose hostname Express reads as empty is looked up as it is: no page.
    assert_eq!(
        resolver
            .resolve_status_page(request_hostname(":8443"), false)
            .await,
        Some(StatusPageDocumentMeta::not_found())
    );
    // Nothing names a page; or it cannot be read.
    assert_eq!(resolver.resolve_status_page("", true).await, None);
    assert_eq!(resolver.resolve_status_page("", false).await, None);
    break_table(&pool, "StatusPage").await?;
    assert_eq!(resolver.resolve_status_page(&id, true).await, None);
    restore(&pool, "StatusPage").await?;
    Ok(())
}

/// `isOpenToEveryone` (`StatusPageAPI.readSeoEntry`): public, with no IP allowlist, no single
/// sign-on and no master password set - and the classes the page's own code writes.
#[tokio::test]
async fn whether_anyone_may_read_a_status_page_is_told_as_node_tells_it() -> TestResult {
    let Some(Db {
        _pages,
        pool,
        project,
        ..
    }) = db().await?
    else {
        return Ok(());
    };
    let resolver = resolver(&pool);
    let open = |id: String| {
        let resolver = &resolver;
        async move {
            let meta = resolver.resolve_status_page(&id, true).await;
            meta.map(|meta| meta.is_open_to_everyone)
        }
    };
    let page = |pool: PgPool, project: String| async move {
        rows::status_page(&pool, &project, &Page::titled("Acme", "")).await
    };

    let public = page(pool.clone(), project.clone()).await?;
    assert_eq!(open(public.clone()).await, Some(true));
    let private = page(pool.clone(), project.clone()).await?;
    rows::set(&pool, "StatusPage", &private, "isPublicStatusPage", false).await?;
    assert_eq!(open(private).await, Some(false));
    let blank_list = page(pool.clone(), project.clone()).await?;
    rows::set(&pool, "StatusPage", &blank_list, "ipWhitelist", " \n ").await?;
    assert_eq!(open(blank_list).await, Some(true));
    let listed = page(pool.clone(), project.clone()).await?;
    rows::set(&pool, "StatusPage", &listed, "ipWhitelist", "192.0.2.1").await?;
    assert_eq!(open(listed).await, Some(false));
    let sso = page(pool.clone(), project.clone()).await?;
    rows::set(&pool, "StatusPage", &sso, "requireSsoForLogin", true).await?;
    assert_eq!(open(sso).await, Some(false));
    let locked = page(pool.clone(), project.clone()).await?;
    rows::set(&pool, "StatusPage", &locked, "enableMasterPassword", true).await?;
    // Locked without a password set: anyone may read it.
    assert_eq!(open(locked.clone()).await, Some(true));
    let password = concat!("pass", "phrase");
    rows::set(&pool, "StatusPage", &locked, "masterPassword", password).await?;
    assert_eq!(open(locked).await, Some(false));

    // The page's own code: the classes its HTML writes; none to tell where it runs a script.
    rows::set(
        &pool,
        "StatusPage",
        &public,
        "headerHTML",
        r#"<div class="banner  wide"><p class='wide note'>Hi</p></div>"#,
    )
    .await?;
    let meta = resolver
        .resolve_status_page(&public, true)
        .await
        .ok_or("a page")?;
    assert!(meta.has_custom_code);
    let classes = ["banner", "note", "wide"].map(String::from).to_vec();
    assert_eq!(meta.custom_code_classes, Some(classes));
    rows::set(
        &pool,
        "StatusPage",
        &public,
        "footerHTML",
        "<script>go()</script>",
    )
    .await?;
    let meta = resolver
        .resolve_status_page(&public, true)
        .await
        .ok_or("a page")?;
    assert_eq!(meta.custom_code_classes, None);
    let scripted = page(pool.clone(), project.clone()).await?;
    rows::set(&pool, "StatusPage", &scripted, "customJavaScript", "go()").await?;
    let meta = resolver
        .resolve_status_page(&scripted, true)
        .await
        .ok_or("a page")?;
    assert!(meta.has_custom_code);
    assert_eq!(meta.custom_code_classes, None);
    let empty_code = page(pool.clone(), project.clone()).await?;
    rows::set(&pool, "StatusPage", &empty_code, "headerHTML", "").await?;
    let meta = resolver
        .resolve_status_page(&empty_code, true)
        .await
        .ok_or("a page")?;
    assert!(!meta.has_custom_code);
    Ok(())
}

/// What a public dashboard's HTML is rendered with (`getPublicDashboardData`), as an unknown
/// visitor is answered (`PublicDashboardAccessPolicy`): a dashboard anyone may see shows its
/// own title and description; one locked behind a sign-in or a password, its title only; one
/// whose IP allowlist refuses the visitor, nothing of it.
#[tokio::test]
async fn a_public_dashboards_data_is_read_as_node_reads_it() -> TestResult {
    let Some(Db {
        _pages,
        pool,
        project,
        ..
    }) = db().await?
    else {
        return Ok(());
    };
    let resolver = resolver(&pool);
    let dashboard = |title: &'static str| {
        let (pool, project) = (pool.clone(), project.clone());
        async move {
            let dashboard = Dashboard {
                theme: "Dark".to_string(),
                ..Dashboard::titled(title, "Latency and errors")
            };
            rows::dashboard(&pool, &project, &dashboard).await
        }
    };
    let id = dashboard("Public Metrics").await?;
    let domain = rows::domain(&pool, &project, "acme.test", true).await?;
    rows::dashboard_domain(&pool, &project, &domain, &id, "metrics.acme.test").await?;
    let shown = PublicDashboardDocumentMeta {
        id: id.clone(),
        title: "Public Metrics".to_string(),
        description: "Latency and errors".to_string(),
        theme: "dark".to_string(),
        is_private_or_missing: false,
    };
    assert_eq!(
        resolver
            .resolve_public_dashboard(request_hostname("metrics.acme.test:443"), false)
            .await,
        Some(shown.clone())
    );
    let asked = id.to_uppercase();
    assert_eq!(
        resolver.resolve_public_dashboard(&asked, true).await,
        Some(PublicDashboardDocumentMeta {
            id: asked.clone(),
            ..shown.clone()
        })
    );

    // Its title is its page title, else its name, else Node's; its description its page
    // description, else its description, else Node's. None is trimmed.
    rows::set(&pool, "Dashboard", &id, "pageTitle", "").await?;
    rows::set(&pool, "Dashboard", &id, "name", " Metrics ").await?;
    rows::set(&pool, "Dashboard", &id, "pageDescription", None::<String>).await?;
    rows::set(&pool, "Dashboard", &id, "description", " About ").await?;
    rows::set(&pool, "Dashboard", &id, "theme", "Sepia").await?;
    let meta = resolver
        .resolve_public_dashboard(&id, true)
        .await
        .ok_or("a dashboard")?;
    assert_eq!(
        (
            meta.title.as_str(),
            meta.description.as_str(),
            meta.theme.as_str()
        ),
        (" Metrics ", " About ", "light")
    );
    rows::set(&pool, "Dashboard", &id, "name", "").await?;
    rows::set(&pool, "Dashboard", &id, "pageTitle", None::<String>).await?;
    rows::set(&pool, "Dashboard", &id, "description", "").await?;
    rows::set(&pool, "Dashboard", &id, "theme", "System").await?;
    let meta = resolver
        .resolve_public_dashboard(&id, true)
        .await
        .ok_or("a dashboard")?;
    assert_eq!(
        (
            meta.title.as_str(),
            meta.description.as_str(),
            meta.theme.as_str()
        ),
        (
            "Dashboard",
            "View dashboard metrics and insights.",
            "system"
        )
    );

    // Locked: its title and theme, not its description.
    let sign_in = dashboard("Members").await?;
    rows::set(&pool, "Dashboard", &sign_in, "requireSignIn", true).await?;
    let password = dashboard("Locked").await?;
    rows::set(&pool, "Dashboard", &password, "enableMasterPassword", true).await?;
    for (locked, title) in [(&sign_in, "Members"), (&password, "Locked")] {
        let meta = resolver.resolve_public_dashboard(locked, true).await;
        let meta = meta.ok_or("a dashboard")?;
        assert_eq!(
            (
                meta.title.as_str(),
                meta.description.as_str(),
                meta.theme.as_str()
            ),
            (title, "View dashboard metrics and insights.", "dark")
        );
    }
    // An IP allowlist refuses a visitor whose address is not known: Node's placeholders.
    let listed = dashboard("Office only").await?;
    rows::set(&pool, "Dashboard", &listed, "ipWhitelist", "192.0.2.0/24").await?;
    assert_eq!(
        resolver.resolve_public_dashboard(&listed, true).await,
        Some(PublicDashboardDocumentMeta {
            id: listed.clone(),
            title: "Dashboard".to_string(),
            description: "View dashboard metrics and insights.".to_string(),
            theme: "system".to_string(),
            is_private_or_missing: false,
        })
    );

    // No dashboard answers: private, archived, deleted, a blocked project's, or no such one.
    let private = dashboard("Private").await?;
    rows::set(&pool, "Dashboard", &private, "isPublicDashboard", false).await?;
    let archived = dashboard("Archived").await?;
    rows::set(&pool, "Dashboard", &archived, "isArchived", true).await?;
    let deleted = dashboard("Deleted").await?;
    rows::soft_delete(&pool, "Dashboard", &deleted).await?;
    let blocked_project = rows::project(&pool, "Blocked").await?;
    let blocked = rows::dashboard(&pool, &blocked_project, &Dashboard::titled("B", "")).await?;
    rows::set(&pool, "Project", &blocked_project, "isBlocked", true).await?;
    for asked in [
        &private,
        &archived,
        &deleted,
        &blocked,
        &"dash-1".to_string(),
    ] {
        assert_eq!(
            resolver.resolve_public_dashboard(asked, true).await,
            Some(PublicDashboardDocumentMeta::not_found()),
            "{asked}"
        );
    }
    assert_eq!(
        resolver
            .resolve_public_dashboard("nobody.acme.test", false)
            .await,
        Some(PublicDashboardDocumentMeta::not_found())
    );
    assert_eq!(resolver.resolve_public_dashboard("", true).await, None);
    break_table(&pool, "Dashboard").await?;
    assert_eq!(resolver.resolve_public_dashboard(&id, true).await, None);
    restore(&pool, "Dashboard").await?;
    break_table(&pool, "DashboardDomain").await?;
    assert_eq!(
        resolver
            .resolve_public_dashboard("metrics.acme.test", false)
            .await,
        None
    );
    restore(&pool, "DashboardDomain").await?;
    Ok(())
}

/// The title of a form's page on its own domain (`getFormNameOnCustomDomain`): the form's
/// name, trimmed, where its domain is verified and the visitor would be shown it - the form
/// on, its project on a plan with forms, the visitor's address on its allowlist.
#[tokio::test]
async fn a_forms_page_is_titled_as_node_titles_it() -> TestResult {
    let Some(Db {
        _pages,
        pool,
        project,
        ..
    }) = db().await?
    else {
        return Ok(());
    };
    let resolver = resolver(&pool);
    let verified = rows::domain(&pool, &project, "acme.test", true).await?;
    let pending = rows::domain(&pool, &project, "pending.test", false).await?;
    let on_domain = |name: &'static str,
                     enabled: bool,
                     list: Option<&'static str>,
                     host: &'static str,
                     domain: String| {
        let (pool, project) = (pool.clone(), project.clone());
        async move {
            let form = rows::form(&pool, &project, name, enabled, list).await?;
            rows::form_domain(&pool, &project, &domain, &form.id, host).await?;
            Ok::<_, Box<dyn std::error::Error>>(form)
        }
    };
    let visitor = Some("192.0.2.1");
    let contact = on_domain(
        "  Contact us  ",
        true,
        None,
        "contact.acme.test",
        verified.clone(),
    )
    .await?;
    let name = resolver
        .form_name_on_custom_domain("contact.acme.test", visitor)
        .await;
    assert_eq!(name.as_deref(), Some("Contact us"));
    assert_eq!(
        resolver
            .form_name_on_custom_domain(" Contact.Acme.Test ", None)
            .await
            .as_deref(),
        Some("Contact us")
    );

    on_domain("Pending", true, None, "form.pending.test", pending).await?;
    on_domain("Off", false, None, "off.acme.test", verified.clone()).await?;
    on_domain("   ", true, None, "blank.acme.test", verified.clone()).await?;
    let listed = "10.0.0.0/8\r\n 192.0.2.1 \n\n";
    on_domain(
        "Office",
        true,
        Some(listed),
        "office.acme.test",
        verified.clone(),
    )
    .await?;
    for (host, client_ip) in [
        ("form.pending.test", visitor),
        ("off.acme.test", visitor),
        ("blank.acme.test", visitor),
        ("office.acme.test", Some("198.51.100.7")),
        ("office.acme.test", None),
        ("nobody.acme.test", visitor),
        ("localhost", visitor),
    ] {
        assert_eq!(
            resolver.form_name_on_custom_domain(host, client_ip).await,
            None,
            "{host}"
        );
    }
    assert_eq!(
        resolver
            .form_name_on_custom_domain("office.acme.test", visitor)
            .await
            .as_deref(),
        Some("Office")
    );
    assert_eq!(
        resolver
            .form_name_on_custom_domain("office.acme.test", Some("10.1.2.3"))
            .await
            .as_deref(),
        Some("Office")
    );
    // A deleted form is found by its share key no more.
    rows::soft_delete(&pool, "Form", &contact.id).await?;
    assert_eq!(
        resolver
            .form_name_on_custom_domain("contact.acme.test", visitor)
            .await,
        None
    );
    break_table(&pool, "Form").await?;
    assert_eq!(
        resolver
            .form_name_on_custom_domain("office.acme.test", visitor)
            .await,
        None
    );
    restore(&pool, "Form").await?;
    assert!(!contact.share_key.is_empty());
    Ok(())
}

/// With billing on, a form's page is titled only for a project on a paid plan with forms
/// (Growth and above): `FormService.isProjectOnPlan`.
#[tokio::test]
async fn a_forms_page_is_titled_only_for_a_project_on_a_plan_with_forms() -> TestResult {
    let Some(Db { _pages, pool, .. }) = db().await? else {
        return Ok(());
    };
    let plan = |name: &str| SubscriptionPlan {
        name: name.to_string(),
        monthly_plan_id: format!("{name}-monthly"),
        yearly_plan_id: format!("{name}-yearly"),
    };
    let auth = PgAuthSettings {
        billing_enabled: true,
        subscription_plans: vec![plan("Free"), plan("Growth"), plan("Scale")],
        ..PgAuthSettings::default()
    };
    let billed = resolver_with(&pool, auth, true);
    // A server billing nobody, whose sessions are read without billing.
    let unbilled = resolver_with(&pool, PgAuthSettings::default(), true);
    let mut titled = Vec::new();
    for (host, plan_id, status) in [
        ("growth.acme.test", Some("Growth-monthly"), Some("active")),
        ("scale.acme.test", Some("Scale-yearly"), None),
        ("free.acme.test", Some("Free-monthly"), Some("active")),
        ("unpaid.acme.test", Some("Growth-monthly"), Some("unpaid")),
        ("none.acme.test", None, None),
    ] {
        let project = rows::project(&pool, host).await?;
        rows::set(&pool, "Project", &project, "paymentProviderPlanId", plan_id).await?;
        rows::set(
            &pool,
            "Project",
            &project,
            "paymentProviderSubscriptionStatus",
            status,
        )
        .await?;
        let form = rows::form(&pool, &project, "Contact", true, None).await?;
        let domain = rows::domain(&pool, &project, rows::apex_of(host), true).await?;
        rows::form_domain(&pool, &project, &domain, &form.id, host).await?;
        let name = billed.form_name_on_custom_domain(host, None).await;
        titled.push((host, name.is_some()));
        let without = unbilled.form_name_on_custom_domain(host, None).await;
        assert_eq!(without.as_deref(), Some("Contact"), "{host}");
    }
    assert_eq!(
        titled,
        [
            ("growth.acme.test", true),
            ("scale.acme.test", true),
            ("free.acme.test", false),
            ("unpaid.acme.test", false),
            ("none.acme.test", false),
        ]
    );
    Ok(())
}

/// A status page's own header, footer and JavaScript are served only on a domain of its own,
/// its CNAME record and its domain verified - never on the installation's own hosts
/// (`canServeStatusPageCustomizations`).
#[tokio::test]
async fn a_pages_own_code_is_served_only_on_its_verified_domain() -> TestResult {
    let Some(Db {
        _pages,
        pool,
        project,
        ..
    }) = db().await?
    else {
        return Ok(());
    };
    let resolver = resolver(&pool);
    let page = rows::status_page(&pool, &project, &Page::titled("Acme", "")).await?;
    let other = rows::status_page(&pool, &project, &Page::titled("Other", "")).await?;
    let verified = rows::domain(&pool, &project, "acme.test", true).await?;
    let pending = rows::domain(&pool, &project, "pending.test", false).await?;
    rows::status_page_domain(&pool, &project, &verified, &page, "status.acme.test", true).await?;
    rows::status_page_domain(&pool, &project, &verified, &page, "cname.acme.test", false).await?;
    rows::status_page_domain(
        &pool,
        &project,
        &pending,
        &page,
        "status.pending.test",
        true,
    )
    .await?;
    // The installation's own host, in a row of its own: still never served.
    rows::status_page_domain(&pool, &project, &verified, &page, PRIMARY_HOST, true).await?;
    rows::status_page_domain(&pool, &project, &verified, &page, "localhost", true).await?;
    for host in ["status.acme.test", "Status.Acme.Test.:443"] {
        assert!(
            resolver
                .can_serve_status_page_customizations(host, &page)
                .await,
            "{host}"
        );
    }
    let upper = page.to_uppercase();
    assert!(
        resolver
            .can_serve_status_page_customizations("status.acme.test", &upper)
            .await
    );
    for (host, id) in [
        ("status.acme.test", other.as_str()),
        ("status.acme.test", "not-a-page"),
        ("cname.acme.test", page.as_str()),
        ("status.pending.test", page.as_str()),
        (PRIMARY_HOST, page.as_str()),
        ("localhost:3000", page.as_str()),
        ("ingress", page.as_str()),
        ("status acme", page.as_str()),
        ("status.acme.test:99999", page.as_str()),
        ("", page.as_str()),
    ] {
        assert!(
            !resolver
                .can_serve_status_page_customizations(host, id)
                .await,
            "{host} {id}"
        );
    }
    break_table(&pool, "StatusPageDomain").await?;
    assert!(
        !resolver
            .can_serve_status_page_customizations("status.acme.test", &page)
            .await
    );
    restore(&pool, "StatusPageDomain").await?;
    Ok(())
}

/// `isWaitingForFirstAccount`: a server without billing, with no person and no project yet -
/// and once it has had one, it waits no more.
#[tokio::test]
async fn the_first_account_is_waited_for_as_node_waits_for_it() -> TestResult {
    ou_testkit::trace_everything();
    let Some(mut pages) = Pages::new(Store::Postgres).await? else {
        return Ok(());
    };
    let pool = pages.pool().ok_or("a PostgreSQL store")?;
    let waiting = resolver(&pool);
    let billed = resolver_with(&pool, PgAuthSettings::default(), true);
    assert!(waiting.needs_first_account_setup().await);
    assert!(!billed.needs_first_account_setup().await);
    // Rows deleted are no account.
    let project = rows::project(&pool, "Deleted").await?;
    rows::soft_delete(&pool, "Project", &project).await?;
    let user = rows::user(&pool, false, false).await?;
    rows::soft_delete(&pool, "User", &user).await?;
    assert!(waiting.needs_first_account_setup().await);
    // A table that cannot be read: the usual sign-in page, and asked again.
    break_table(&pool, "User").await?;
    assert!(!waiting.needs_first_account_setup().await);
    restore(&pool, "User").await?;
    assert!(waiting.needs_first_account_setup().await);
    // A project alone is an account.
    let (_, project) = pages.project().await?.ok_or("a PostgreSQL store")?;
    assert!(!waiting.needs_first_account_setup().await);
    // Once it has had one, it waits no more, though the account goes.
    rows::soft_delete(&pool, "Project", &project).await?;
    assert!(!waiting.needs_first_account_setup().await);
    assert!(resolver(&pool).needs_first_account_setup().await);
    assert_eq!(pages.store(), Store::Postgres);
    Ok(())
}

/// The headers of a request carrying `token` in the `user-token` cookie.
fn with_token(token: &str) -> Result<HeaderMap, Box<dyn std::error::Error>> {
    let mut headers = HeaderMap::new();
    let cookie = format!("user-token={token}");
    headers.insert(header::COOKIE, HeaderValue::from_str(&cookie)?);
    Ok(headers)
}

/// `readRequestSession`: no token; one that does not verify or whose session has ended; a
/// live session, a master admin's only while the account still is one; and a blocked
/// person's, what their token says.
#[tokio::test]
async fn a_session_is_read_as_every_route_reads_it() -> TestResult {
    let Some(Db { _pages, pool, .. }) = db().await? else {
        return Ok(());
    };
    let resolver = resolver(&pool);
    let read = |headers: HeaderMap| {
        let resolver = &resolver;
        async move { resolver.read_session(&headers).await }
    };
    assert_eq!(read(HeaderMap::new()).await, Ok(RequestSession::None));
    assert_eq!(
        read(with_token("not-a-token")?).await,
        Ok(RequestSession::Invalid)
    );

    let signed = |is_master_admin| Ok(RequestSession::Signed { is_master_admin });
    let admin = rows::user(&pool, true, false).await?;
    let admin_session = rows::user_session(&pool, &admin, false).await?;
    assert_eq!(
        read(with_token(&sign(&admin, &admin_session, true))?).await,
        signed(true)
    );
    // A token signed before the account stopped being a master admin's.
    let member = rows::user(&pool, false, false).await?;
    let member_session = rows::user_session(&pool, &member, false).await?;
    assert_eq!(
        read(with_token(&sign(&member, &member_session, true))?).await,
        signed(false)
    );
    // A token of the right person, for a session ended or deleted, or someone else's.
    let revoked = rows::user_session(&pool, &member, true).await?;
    let deleted = rows::user_session(&pool, &member, false).await?;
    rows::soft_delete(&pool, "UserSession", &deleted).await?;
    for token in [
        sign(&member, &revoked, false),
        sign(&member, &deleted, false),
        sign(&admin, &member_session, true),
        sign(&member, "6b1f0f43-1d64-4c8c-8b8f-4f1ac0bf5e61", false),
    ] {
        assert_eq!(read(with_token(&token)?).await, Ok(RequestSession::Invalid));
    }
    // A blocked person's session is what their token says, ended or not.
    let blocked = rows::user(&pool, false, true).await?;
    let blocked_session = rows::user_session(&pool, &blocked, true).await?;
    assert_eq!(
        read(with_token(&sign(&blocked, &blocked_session, true))?).await,
        signed(true)
    );
    assert_eq!(
        read(with_token(&sign(&blocked, &blocked_session, false))?).await,
        signed(false)
    );

    // Sessions that cannot be read: the page is refused with why.
    pool.close().await;
    let unread = resolver_with(&pool, PgAuthSettings::default(), false);
    let token = sign(&admin, &admin_session, true);
    let refused = unread.read_session(&with_token(&token)?).await;
    let refused = refused.err().ok_or("a refusal")?;
    assert_eq!(refused.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!refused.message.is_empty());
    Ok(())
}

#[tokio::test]
async fn feed_resolver_handles_monitor_groups_hidden_maintenance_invalid_ids_and_fallbacks(
) -> TestResult {
    let Some(Db {
        _pages,
        pool,
        project,
    }) = db().await?
    else {
        return Ok(());
    };
    let project_uuid = Uuid::parse_str(&project)?;
    let res = resolver(&pool);
    let headers = HeaderMap::new();

    // Non-UUID and nonexistent status-page IDs return None for RSS & maintenance feeds.
    assert!(res
        .load_status_page_rss_data("not-a-uuid", true, &headers, None)
        .await
        .is_none());
    let missing_id = Uuid::new_v4().to_string();
    assert!(res
        .load_status_page_rss_data(&missing_id, true, &headers, None)
        .await
        .is_none());

    // Blank pageTitle + blank name + monitor group resource + showScheduledMaintenance=false.
    let status_page_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" (
             "_id", "projectId", "name", "slug", "pageTitle", "pageDescription",
             "isPublicStatusPage", "isArchived", "showIncidentsOnStatusPage",
             "showEpisodesOnStatusPage", "showAnnouncementsOnStatusPage",
             "showScheduledMaintenanceEventsOnStatusPage", "privateUserSessionLengthInHours",
             "version", "createdAt", "updatedAt"
           ) VALUES ($1, $2, '', $3, '', NULL, true, false, true, true, true, false, 24, 1, now(), now())"#,
    )
    .bind(status_page_id)
    .bind(project_uuid)
    .bind(format!("sp-{status_page_id}"))
    .execute(&pool)
    .await?;

    let monitor_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (
             "_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState",
             "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Operational', $3, '#00ff00', 1, true, now(), now())"#,
    )
    .bind(monitor_status_id)
    .bind(project_uuid)
    .bind(format!("op-{monitor_status_id}"))
    .execute(&pool)
    .await?;

    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" (
             "_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "isArchived",
             "version", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'API Monitor', $3, 'Manual', $4, false, 1, now(), now())"#,
    )
    .bind(monitor_id)
    .bind(project_uuid)
    .bind(format!("mon-{monitor_id}"))
    .bind(monitor_status_id)
    .execute(&pool)
    .await?;

    let group_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorGroup" (
             "_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Core Group', $3, 1, now(), now())"#,
    )
    .bind(group_id)
    .bind(project_uuid)
    .bind(format!("grp-{group_id}"))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorGroupResource" (
             "_id", "projectId", "monitorGroupId", "monitorId", "version", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, 1, now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_uuid)
    .bind(group_id)
    .bind(monitor_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "StatusPageResource" (
             "_id", "projectId", "statusPageId", "monitorGroupId", "displayName", "order",
             "version", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, 'Core API Group', 1, 1, now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_uuid)
    .bind(status_page_id)
    .bind(group_id)
    .execute(&pool)
    .await?;

    let sp_id_str = status_page_id.to_string();
    let rss = res
        .load_status_page_rss_data(&sp_id_str, true, &headers, None)
        .await
        .ok_or("rss data")?;
    assert_eq!(rss.title, "Status Page");

    // showScheduledMaintenance=false returns shows_maintenance=false.
    let cal_off = res
        .load_status_page_maintenance_calendar_data(&sp_id_str, true, None, &headers, None)
        .await
        .ok_or("cal off")?;
    assert!(!cal_off.shows_maintenance);

    // Enable maintenance and pass a non-UUID event_id -> empty events without error.
    sqlx::query(
        r#"UPDATE "StatusPage" SET "showScheduledMaintenanceEventsOnStatusPage" = true WHERE "_id" = $1"#,
    )
    .bind(status_page_id)
    .execute(&pool)
    .await?;
    let cal_bad_ev = res
        .load_status_page_maintenance_calendar_data(
            &sp_id_str,
            true,
            Some("not-a-uuid"),
            &headers,
            None,
        )
        .await
        .ok_or("cal bad ev")?;
    assert!(cal_bad_ev.shows_maintenance);
    assert!(cal_bad_ev.events.is_empty());

    // Archive status page -> returns None.
    sqlx::query(r#"UPDATE "StatusPage" SET "isArchived" = true WHERE "_id" = $1"#)
        .bind(status_page_id)
        .execute(&pool)
        .await?;
    assert!(res
        .load_status_page_rss_data(&sp_id_str, true, &headers, None)
        .await
        .is_none());

    Ok(())
}
