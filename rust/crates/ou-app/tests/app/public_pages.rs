//! Status pages', public dashboards' and forms' own pages, as Node's
//! Frontend feature set renders them: the rules on their own, and the pages
//! served over each resolver - in memory, and on PostgreSQL over the rows
//! Node writes (`ou_frontend_host::testing`).

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use axum::http::{HeaderMap, HeaderValue, Method, Uri};
use http_body_util::BodyExt;
use ou_app::frontend::env::FrontendEnvironment;
use ou_app::frontend::page::{
    write_escaped, Page, PageVariant, Slot, ThemeHead, DARK_THEME_COLOR, FORM_DOMAIN_PAGE_FILE,
    LIGHT_THEME_COLOR,
};
use ou_app::frontend::public_pages::{
    form_domain_page_answer, form_domain_page_location, form_domain_page_title, named_in_path,
    status_page_rss_feed_path, FormDomainPageAnswer, PublicDashboardHead, StatusPageHead,
    FORM_DOMAIN_PAGE_CACHE_CONTROL, PUBLIC_DASHBOARD_PREVIEW_SEGMENT, STATUS_PAGE_PREVIEW_SEGMENT,
};
use ou_app::frontend::{
    FirstAccount, FrontendHost, FrontendSettings, PublicPages, NOINDEX_ROBOTS_DIRECTIVE,
};
use ou_config::EnvSource;
use ou_frontend_host::public_pages::StatusPageBootstrap;
use ou_frontend_host::spa::{
    CustomDomainKind, FrontendDomainResolver, InMemoryFrontendResolver,
    PublicDashboardDocumentMeta, StatusPageDocumentMeta,
};
use ou_frontend_host::testing::{rows, Dashboard, Page as TestPage, Pages, PRIMARY_HOST, STORES};
use ou_security::ClientIpResolver;
use sqlx::PgPool;

use crate::support::{admin_access, image, unreachable_pool, write, TestResult, PLACEHOLDER};

/// A test's error, as `ou_frontend_host::testing` gives it.
fn plain<T>(result: Result<T, Box<dyn std::error::Error>>) -> TestResult<T> {
    result.map_err(|error| error.to_string().into())
}

#[test]
fn the_markers_are_the_ones_the_images_pages_hold() {
    let markers: Vec<&str> = Slot::ALL.iter().map(|slot| slot.marker()).collect();
    assert_eq!(
        markers,
        [
            PLACEHOLDER,
            "__OU_PAGE_TITLE__",
            "__OU_PAGE_DESCRIPTION__",
            "__OU_PAGE_FAVICON_URL__",
            "__OU_PAGE_LANG__",
            "__OU_PAGE_DIR__",
            "__OU_PAGE_RSS_FEED_PATH__",
            "__OU_PAGE_THEME_SETTING__",
            "__OU_PAGE_THEME_CLASS_ATTRIBUTE__",
            "__OU_PAGE_COLOR_SCHEME__",
            "__OU_PAGE_THEME_COLOR__",
            "__OU_PAGE_STYLE__",
            "__OU_PAGE_BOOTSTRAP__",
            "__OU_FORM_DOMAIN_PAGE_TITLE__",
            "__OU_PRODUCT_NAME__",
            "__OU_PRODUCT_DESCRIPTION__",
            "__OU_PRODUCT_FAVICON_URL__",
        ]
    );
    for slot in Slot::ALL {
        for other in Slot::ALL.into_iter().filter(|other| *other != slot) {
            assert!(!slot.marker().contains(other.marker()), "{slot:?}");
        }
    }
}

#[test]
fn a_page_is_written_in_one_pass_over_its_markers() {
    let page = Page::new(format!(
        "<title>{}</title>{}{}<p>{}</p>",
        Slot::Title.marker(),
        Slot::Dir.marker(),
        Slot::Dir.marker(),
        Slot::Description.marker()
    ));
    let html = page.render(|slot, html| match slot {
        // A value holding a marker is written as it is.
        Slot::Title => html.push_str(Slot::Description.marker()),
        Slot::Dir => html.push('|'),
        _ => html.push_str("text"),
    });
    assert_eq!(html, "<title>__OU_PAGE_DESCRIPTION__</title>||<p>text</p>");
    assert!(page.has(Slot::Title) && !page.has(Slot::Environment));
    let plain_page = Page::new("<html></html>".to_string());
    assert_eq!(plain_page.render(|_, html| html.push('x')), "<html></html>");
    assert_eq!(
        Page::new(String::new()).render(|_, html| html.push('x')),
        ""
    );
    let whole = Page::new(Slot::Lang.marker().to_string());
    assert_eq!(whole.render(|_, html| html.push_str("en")), "en");
    assert_eq!(Page::read(Path::new("/nonexistent/index.html")), None);
    // The markers end as they begin, with `__`: one that starts inside
    // the one before is text.
    let overlapping = Page::new("__OU_PAGE_TITLE__OU_PAGE_DESCRIPTION__".to_string());
    assert!(overlapping.has(Slot::Title) && !overlapping.has(Slot::Description));
    assert_eq!(
        overlapping.render(|slot, html| html.push_str(&format!("[{slot:?}]"))),
        "[Title]OU_PAGE_DESCRIPTION__"
    );
}

#[test]
fn values_are_escaped_as_ejs_escapes_them() {
    let mut html = String::new();
    write_escaped(&mut html, r#"<a href="x">Tom & 'Jerry'</a> ✓"#);
    assert_eq!(
        html,
        "&lt;a href=&#34;x&#34;&gt;Tom &amp; &#39;Jerry&#39;&lt;/a&gt; ✓"
    );
}

/// What `write` writes for each of `slots`.
fn written(slots: &[Slot], write: impl Fn(Slot, &mut String)) -> Vec<String> {
    slots
        .iter()
        .map(|&slot| {
            let mut html = String::new();
            write(slot, &mut html);
            html
        })
        .collect()
}

const THEME_SLOTS: [Slot; 4] = [
    Slot::ThemeSetting,
    Slot::ThemeClassAttribute,
    Slot::ColorScheme,
    Slot::ThemeColor,
];

#[test]
fn a_theme_is_written_as_node_writes_its_head() {
    let dark = ThemeHead::of("dark");
    assert_eq!(
        written(&THEME_SLOTS, |slot, html| dark.write(slot, html)),
        ["dark", r#" class="dark""#, "dark", DARK_THEME_COLOR]
    );
    let system = ThemeHead::of("system");
    assert_eq!(
        written(&THEME_SLOTS, |slot, html| system.write(slot, html)),
        ["system", "", "light dark", LIGHT_THEME_COLOR]
    );
    for setting in ["light", "Dark", ""] {
        let light = ThemeHead::of(setting);
        assert_eq!(
            written(&THEME_SLOTS, |slot, html| light.write(slot, html)),
            ["light", "", "light", LIGHT_THEME_COLOR],
            "{setting}"
        );
    }
    assert_eq!(
        written(&[Slot::Title], |slot, html| dark.write(slot, html)),
        [""]
    );
}

#[test]
fn a_missing_variant_falls_back_to_the_nearest() {
    let order: Vec<String> = PageVariant::new(true, true, true)
        .fallbacks()
        .map(PageVariant::file)
        .collect();
    assert_eq!(
        order,
        [
            "index.gtm.noindex.bootstrap.html",
            "index.noindex.bootstrap.html",
            "index.gtm.noindex.html",
            "index.noindex.html",
            "index.gtm.html",
            "index.html",
        ]
    );
    assert_eq!(
        PageVariant::default(),
        PageVariant::new(false, false, false)
    );
}

#[test]
fn the_page_a_path_names_is_read_as_node_reads_it() {
    let status = |path| named_in_path(path, STATUS_PAGE_PREVIEW_SEGMENT);
    assert_eq!(status("/status-page/abc/incidents/1"), Some("abc"));
    assert_eq!(status("/status-page/"), Some(""));
    assert_eq!(status("/status-page"), None);
    assert_eq!(status("/"), None);
    assert_eq!(status("/x/status-page/y/z"), Some("y"));
    let dashboard = |path| named_in_path(path, PUBLIC_DASHBOARD_PREVIEW_SEGMENT);
    assert_eq!(dashboard("/public-dashboard/d"), Some("d"));
    assert_eq!(
        status_page_rss_feed_path(Some("abc")),
        "/status-page/abc/rss"
    );
    assert_eq!(status_page_rss_feed_path(Some("")), "/rss");
    assert_eq!(status_page_rss_feed_path(None), "/rss");
}

#[test]
fn a_forms_own_domain_answers_as_node_answers_it() {
    assert_eq!(form_domain_page_answer("/"), FormDomainPageAnswer::Page);
    for path in ["/api", "/api/form/1"] {
        assert_eq!(
            form_domain_page_answer(path),
            FormDomainPageAnswer::NotAPage
        );
    }
    for path in ["/apis", "/thanks", "/accounts/login"] {
        assert_eq!(
            form_domain_page_answer(path),
            FormDomainPageAnswer::RedirectToPage
        );
    }
    assert_eq!(form_domain_page_location(None), "/");
    assert_eq!(form_domain_page_location(Some("")), "/");
    assert_eq!(form_domain_page_location(Some("a=1&b")), "/?a=1&b");
    let host = "forms.acme.test";
    assert_eq!(
        form_domain_page_title(host, Some("  Feedback\t")),
        "Feedback"
    );
    assert_eq!(form_domain_page_title(host, Some(" \u{feff} ")), host);
    assert_eq!(form_domain_page_title(host, None), host);
}

const STATUS_PAGE_SLOTS: [Slot; 13] = [
    Slot::Title,
    Slot::Description,
    Slot::FaviconUrl,
    Slot::Lang,
    Slot::Dir,
    Slot::RssFeedPath,
    Slot::ThemeSetting,
    Slot::ThemeClassAttribute,
    Slot::ColorScheme,
    Slot::ThemeColor,
    Slot::Style,
    Slot::Bootstrap,
    Slot::FormDomainPageTitle,
];

#[test]
fn a_status_pages_head_is_what_node_renders_it_with() {
    let id = "8b8b2a32-1b1f-4a52-9a36-3d0c5c5f6c11";
    let meta = StatusPageDocumentMeta {
        id: id.to_string(),
        title: "Acme <Status>".to_string(),
        description: "Up & running".to_string(),
        favicon_url: "/status-page-api/favicon/status.acme.test".to_string(),
        allow_search_engine_indexing: false,
        theme: "dark".to_string(),
        visual_theme: "bold".to_string(),
        lang: "ar".to_string(),
        dir: "rtl".to_string(),
        bootstrap: StatusPageBootstrap::for_page(id, "status.acme.test", true),
        host: Some("status.acme.test".to_string()),
        ..StatusPageDocumentMeta::default()
    };
    let head = StatusPageHead::of(meta.clone(), "/rss".to_string(), false);
    assert_eq!(head.variant(true), PageVariant::new(true, true, true));
    let bootstrap =
        format!(r#"{{"statusPageId":"{id}","host":"status.acme.test","isOpenToEveryone":true}}"#);
    assert_eq!(
        written(&STATUS_PAGE_SLOTS, |slot, html| head.write(slot, html)),
        [
            "Acme &lt;Status&gt;",
            "Up &amp; running",
            "/status-page-api/favicon/status.acme.test",
            "ar",
            "rtl",
            "/rss",
            "dark",
            r#" class="dark""#,
            "dark",
            DARK_THEME_COLOR,
            "bold",
            bootstrap.as_str(),
            "",
        ]
    );
    // A preview link names its page: no bootstrap.
    let preview = StatusPageHead::of(meta, "/status-page/x/rss".to_string(), true);
    assert_eq!(
        (preview.bootstrap.as_deref(), preview.variant(false)),
        (None, PageVariant::new(false, true, false))
    );

    // Node's defaults, and what the views write for a value left empty.
    let fallback = StatusPageHead::fallback("/rss".to_string(), true);
    assert_eq!(fallback.variant(false), PageVariant::default());
    let empty = StatusPageHead {
        lang: String::new(),
        dir: "sideways".to_string(),
        rss_feed_path: String::new(),
        style: String::new(),
        ..fallback.clone()
    };
    assert_eq!(
        written(&STATUS_PAGE_SLOTS, |slot, html| empty.write(slot, html)),
        [
            "Status Page",
            "Status Page lets you see real-time information about the status of our services.",
            "/status-page-api/favicon/00000000-0000-0000-0000-000000000000",
            "en",
            "ltr",
            "/rss",
            "light",
            "",
            "light",
            LIGHT_THEME_COLOR,
            "modern",
            "null",
            "",
        ]
    );
}

#[test]
fn a_public_dashboards_head_is_what_node_renders_it_with() {
    let slots = [
        Slot::Title,
        Slot::Description,
        Slot::ThemeSetting,
        Slot::ThemeClassAttribute,
        Slot::ColorScheme,
        Slot::ThemeColor,
        Slot::Lang,
    ];
    let head = PublicDashboardHead::of(PublicDashboardDocumentMeta {
        id: "d".to_string(),
        title: "Board 'One'".to_string(),
        description: "Numbers".to_string(),
        theme: "dark".to_string(),
        is_private_or_missing: false,
        is_open_to_everyone: true,
    });
    assert!(head.indexable);
    assert_eq!(
        written(&slots, |slot, html| head.write(slot, html)),
        [
            "Board &#39;One&#39;",
            "Numbers",
            "dark",
            r#" class="dark""#,
            "dark",
            DARK_THEME_COLOR,
            "",
        ]
    );
    let missing = PublicDashboardHead::fallback(false);
    assert!(!missing.indexable);
    assert_eq!(
        written(&slots, |slot, html| missing.write(slot, html)),
        [
            "Dashboard",
            "View dashboard metrics and insights.",
            "system",
            "",
            "light dark",
            LIGHT_THEME_COLOR,
            "",
        ]
    );
}

/// A status page's view, rendered as the image's build renders it: with a
/// marker where each request's value goes.
fn status_page_view(noindex: bool, bootstrap: bool) -> String {
    [
        r#"<!DOCTYPE html><html lang="__OU_PAGE_LANG__" dir="__OU_PAGE_DIR__"__OU_PAGE_THEME_CLASS_ATTRIBUTE__ data-status-page-theme="__OU_PAGE_THEME_SETTING__" data-status-page-style="__OU_PAGE_STYLE__">"#,
        r#"<head><meta name="color-scheme" content="__OU_PAGE_COLOR_SCHEME__"><meta name="theme-color" content="__OU_PAGE_THEME_COLOR__">"#,
        r#"<meta name="description" content="__OU_PAGE_DESCRIPTION__">"#,
        if noindex {
            r#"<meta name="robots" content="noindex, nofollow">"#
        } else {
            ""
        },
        "<script>",
        PLACEHOLDER,
        "</script>",
        if bootstrap {
            "<script>window.__ONEUPTIME_STATUS_PAGE__ = __OU_PAGE_BOOTSTRAP__;</script>"
        } else {
            ""
        },
        r#"<link rel="icon" href="__OU_PAGE_FAVICON_URL__"><link rel="alternate" href="__OU_PAGE_RSS_FEED_PATH__">"#,
        "<title>__OU_PAGE_TITLE__</title></head><body></body></html>",
    ]
    .concat()
}

/// A public dashboard's view, rendered as the image's build renders it.
fn public_dashboard_view(noindex: bool) -> String {
    [
        r#"<!DOCTYPE html><html lang="en"__OU_PAGE_THEME_CLASS_ATTRIBUTE__ data-public-dashboard-theme="__OU_PAGE_THEME_SETTING__">"#,
        r#"<head><meta name="color-scheme" content="__OU_PAGE_COLOR_SCHEME__"><meta name="theme-color" content="__OU_PAGE_THEME_COLOR__">"#,
        r#"<meta name="description" content="__OU_PAGE_DESCRIPTION__">"#,
        if noindex {
            r#"<meta name="robots" content="noindex, nofollow">"#
        } else {
            ""
        },
        "<script>",
        PLACEHOLDER,
        "</script><title>__OU_PAGE_TITLE__</title></head><body></body></html>",
    ]
    .concat()
}

/// The sign-in app's view for a form on its own domain.
fn form_domain_view() -> String {
    [
        r#"<!DOCTYPE html><html><head><meta name="oneuptime-form-domain" content="true"><script>"#,
        PLACEHOLDER,
        "</script><title>__OU_FORM_DOMAIN_PAGE_TITLE__</title></head><body></body></html>",
    ]
    .concat()
}

/// Writes the views of an image the build rendered with markers.
fn write_public_page_views(root: &Path) -> TestResult {
    for noindex in [false, true] {
        for bootstrap in [false, true] {
            let file = PageVariant::new(false, noindex, bootstrap).file();
            write(
                root,
                &format!("app/FeatureSet/StatusPage/views/{file}"),
                status_page_view(noindex, bootstrap),
            )?;
        }
        let file = PageVariant::new(false, noindex, false).file();
        write(
            root,
            &format!("app/FeatureSet/PublicDashboard/views/{file}"),
            public_dashboard_view(noindex),
        )?;
    }
    write(
        root,
        &format!("app/FeatureSet/Accounts/views/{FORM_DOMAIN_PAGE_FILE}"),
        form_domain_view(),
    )
}

/// What a request was answered.
#[derive(Debug)]
struct Sent {
    status: u16,
    headers: HeaderMap,
    body: String,
}

impl Sent {
    fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
    }
}

/// The frontends of a test image, on `PRIMARY_HOST`, reading pages from `pages`.
struct Host {
    frontends: FrontendHost,
    /// The environment every page carries.
    environment: String,
}

impl Host {
    async fn new(root: &Path, pool: PgPool, pages: PublicPages) -> Self {
        let environment = || {
            FrontendEnvironment::new(
                &EnvSource::from_pairs([("HOST", PRIMARY_HOST)]),
                &["HOST".to_string()],
                pool.clone(),
            )
        };
        let frontends = FrontendHost::new(
            FrontendSettings {
                app_root: root.join("app"),
                host: PRIMARY_HOST.into(),
                billing_enabled: false,
                tag_manager: false,
            },
            environment(),
            FirstAccount::new(pool.clone(), false),
            admin_access(pool.clone()),
            pages,
        );
        Self {
            frontends,
            environment: environment().inline_script_for(false).await,
        }
    }

    async fn ask(
        &self,
        method: Method,
        uri: &str,
        on: &str,
        headers: &[(&'static str, &str)],
    ) -> TestResult<Option<Sent>> {
        let mut request = HeaderMap::new();
        request.insert("host", HeaderValue::from_str(on)?);
        for (name, value) in headers {
            request.insert(*name, HeaderValue::from_str(value)?);
        }
        let uri: Uri = uri.parse()?;
        let Some(response) = self.frontends.answer(&method, &uri, &request, None).await else {
            return Ok(None);
        };
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let body = response.into_body().collect().await?.to_bytes();
        Ok(Some(Sent {
            status,
            headers,
            body: String::from_utf8_lossy(&body).to_string(),
        }))
    }

    async fn get(&self, uri: &str, on: &str) -> TestResult<Sent> {
        self.ask(Method::GET, uri, on, &[])
            .await?
            .ok_or_else(|| format!("{on}{uri} was not answered").into())
    }

    async fn unanswered(&self, method: Method, uri: &str, on: &str) -> TestResult<bool> {
        Ok(self.ask(method, uri, on, &[]).await?.is_none())
    }
}

const DARK_HOST: &str = "status.acme-one.test";
const LIGHT_HOST: &str = "light.acme-two.test";
const DASHBOARD_HOST: &str = "dash.acme-three.test";
const SECRET_DASHBOARD_HOST: &str = "dash.acme-seven.test";
const DELETED_DASHBOARD_HOST: &str = "dash.acme-eight.test";
const FORM_HOST: &str = "forms.acme-four.test";
const GUARDED_FORM_HOST: &str = "guarded.acme-six.test";

#[tokio::test]
async fn status_pages_dashboards_and_forms_are_served_with_their_own_pages() -> TestResult {
    let files = image()?;
    let root = files.path();
    write_public_page_views(root)?;
    for store in STORES {
        let Some(mut pages) = plain(Pages::new(store).await)? else {
            continue;
        };
        let dark = plain(
            pages
                .status_page(TestPage {
                    theme: "Dark".to_string(),
                    visual_theme: "Bold".to_string(),
                    language: "ar".to_string(),
                    indexing: false,
                    ..TestPage::titled(r#"Acme "Status" <live>"#, "Up & running <always>")
                })
                .await,
        )?;
        plain(pages.status_page_domain(&dark, DARK_HOST).await)?;
        let light = plain(pages.status_page(TestPage::titled("Plain", "Quiet")).await)?;
        plain(pages.status_page_domain(&light, LIGHT_HOST).await)?;
        let archived = plain(
            pages
                .status_page(TestPage {
                    archived: true,
                    ..TestPage::titled("Old", "Gone")
                })
                .await,
        )?;
        let board = plain(
            pages
                .dashboard(Dashboard {
                    theme: "Dark".to_string(),
                    ..Dashboard::titled("Board <One>", "Numbers & more")
                })
                .await,
        )?;
        plain(pages.dashboard_domain(&board, DASHBOARD_HOST).await)?;
        let secret = plain(
            pages
                .dashboard(Dashboard {
                    public: false,
                    ..Dashboard::titled("Secret", "Hidden")
                })
                .await,
        )?;
        plain(pages.dashboard_domain(&secret, SECRET_DASHBOARD_HOST).await)?;
        let deleted = plain(pages.dashboard(Dashboard::titled("Gone", "Deleted")).await)?;
        plain(
            pages
                .dashboard_domain(&deleted, DELETED_DASHBOARD_HOST)
                .await,
        )?;
        plain(pages.delete_dashboard(&deleted).await)?;
        plain(pages.form_domain(FORM_HOST, "  Feedback <form>  ").await)?;
        // On PostgreSQL, a form shown only to one address.
        if let Some((pool, project)) = plain(pages.project().await)? {
            let form =
                plain(rows::form(&pool, &project, "Guarded", true, Some("203.0.113.7")).await)?;
            let apex = rows::apex_of(GUARDED_FORM_HOST);
            let domain = plain(rows::domain(&pool, &project, apex, true).await)?;
            plain(rows::form_domain(&pool, &project, &domain, &form.id, GUARDED_FORM_HOST).await)?;
        }
        let pool = match pages.pool() {
            Some(pool) => pool,
            None => unreachable_pool()?,
        };
        let resolver = plain(pages.resolver().await)?;
        let host = Host::new(
            root,
            pool,
            PublicPages {
                resolver,
                client_ip: ClientIpResolver::default(),
            },
        )
        .await;
        let env = &host.environment;
        let store = format!("{store:?}");

        // A page on its own domain: its own head, its bootstrap, kept out of
        // search results as its owner asked, and no fallback policy.
        let own = host.get("/", DARK_HOST).await?;
        let expected = format!(
            concat!(
                r#"<!DOCTYPE html><html lang="ar" dir="rtl" class="dark" data-status-page-theme="dark" data-status-page-style="bold">"#,
                r##"<head><meta name="color-scheme" content="dark"><meta name="theme-color" content="#0f172a">"##,
                r#"<meta name="description" content="Up &amp; running &lt;always&gt;"><meta name="robots" content="noindex, nofollow">"#,
                r#"<script>{env}</script><script>window.__ONEUPTIME_STATUS_PAGE__ = {{"statusPageId":"{id}","host":"{host}","isOpenToEveryone":true}};</script>"#,
                r#"<link rel="icon" href="/status-page-api/favicon/{host}"><link rel="alternate" href="/rss">"#,
                "<title>Acme &#34;Status&#34; &lt;live&gt;</title></head><body></body></html>",
            ),
            env = env,
            id = dark,
            host = DARK_HOST,
        );
        assert_eq!(own.body, expected, "{store}");
        assert_eq!(own.status, 200, "{store}");
        assert_eq!(own.header("x-robots-tag"), NOINDEX_ROBOTS_DIRECTIVE);
        assert_eq!(own.header("content-security-policy"), "");
        assert_eq!(own.header("content-type"), "text/html; charset=utf-8");
        assert!(own.header("cache-control").contains("no-store"), "{store}");

        // Its preview link: the same head, never indexed, without a bootstrap,
        // under the fallback policy, with the preview's own feed.
        let preview = host
            .get(&format!("/status-page/{dark}/incidents"), PRIMARY_HOST)
            .await?;
        assert_eq!(preview.status, 200, "{store}");
        assert_eq!(preview.header("x-robots-tag"), NOINDEX_ROBOTS_DIRECTIVE);
        assert!(!preview.header("content-security-policy").is_empty());
        for part in [
            r#"<html lang="ar" dir="rtl" class="dark""#.to_string(),
            format!(r#"href="/status-page-api/favicon/{dark}""#),
            format!(r#"href="/status-page/{dark}/rss""#),
            r#"<meta name="robots" content="noindex, nofollow">"#.to_string(),
        ] {
            assert!(preview.body.contains(&part), "{store}: {part}");
        }
        assert!(
            !preview.body.contains("__ONEUPTIME_STATUS_PAGE__"),
            "{store}"
        );

        // A light page anyone may index, on its own domain, at any address.
        let light_page = host.get("/incidents/1", LIGHT_HOST).await?;
        assert_eq!(
            (light_page.status, light_page.header("x-robots-tag")),
            (200, ""),
            "{store}"
        );
        for part in [
            r#"<html lang="en" dir="ltr" data-status-page-theme="light" data-status-page-style="modern">"#.to_string(),
            r#"<meta name="color-scheme" content="light">"#.to_string(),
            format!(r#""statusPageId":"{light}","host":"{LIGHT_HOST}""#),
            "<title>Plain</title>".to_string(),
        ] {
            assert!(light_page.body.contains(&part), "{store}: {part}");
        }
        assert!(!light_page.body.contains("robots"), "{store}");
        // The installation's own apps are not served there: the page answers their addresses
        // too, all but the files a form's page loads.
        for uri in ["/dashboard", "/dashboard/env.js", "/admin/users"] {
            let answer = host.get(uri, LIGHT_HOST).await?;
            assert_eq!(answer.status, 200, "{store}: {uri}");
            assert!(
                answer.body.contains("<title>Plain</title>"),
                "{store}: {uri}"
            );
        }
        let accounts = host.get("/accounts/env.js", LIGHT_HOST).await?;
        assert_eq!(
            (accounts.status, accounts.header("content-type")),
            (200, "text/javascript"),
            "{store}"
        );
        let head = host
            .ask(Method::HEAD, "/", LIGHT_HOST, &[])
            .await?
            .ok_or("answered")?;
        assert_eq!(head.status, 200, "{store}");

        // No such page: Node's defaults, as a 404 kept out of search results.
        let gone = host
            .get(&format!("/status-page/{archived}"), PRIMARY_HOST)
            .await?;
        assert_eq!(gone.status, 404, "{store}");
        assert_eq!(gone.header("x-robots-tag"), NOINDEX_ROBOTS_DIRECTIVE);
        for part in [
            "<title>Status Page</title>".to_string(),
            r#"href="/status-page-api/favicon/00000000-0000-0000-0000-000000000000""#.to_string(),
            format!(r#"href="/status-page/{archived}/rss""#),
            r#"<meta name="robots" content="noindex, nofollow">"#.to_string(),
        ] {
            assert!(gone.body.contains(&part), "{store}: {part}");
        }
        let nobody = host.get("/", "nobody.acme-five.test").await?;
        assert_eq!(nobody.status, 404, "{store}");
        // A preview link that names no page: Node's defaults, never indexed.
        let unnamed = host.get("/status-page/", PRIMARY_HOST).await?;
        assert_eq!(
            (unnamed.status, unnamed.header("x-robots-tag")),
            (200, NOINDEX_ROBOTS_DIRECTIVE),
            "{store}"
        );
        assert!(unnamed.body.contains(r#"href="/rss""#), "{store}");
        // Another page's domain still shows a preview link's page.
        let across = host
            .get(&format!("/status-page/{light}"), DARK_HOST)
            .await?;
        assert!(across.body.contains("<title>Plain</title>"), "{store}");

        // A public dashboard, on its own domain and by its link.
        let expected = format!(
            concat!(
                r#"<!DOCTYPE html><html lang="en" class="dark" data-public-dashboard-theme="dark">"#,
                r##"<head><meta name="color-scheme" content="dark"><meta name="theme-color" content="#0f172a">"##,
                r#"<meta name="description" content="Numbers &amp; more"><script>{env}</script>"#,
                "<title>Board &lt;One&gt;</title></head><body></body></html>",
            ),
            env = env,
        );
        let dashboard = host.get("/", DASHBOARD_HOST).await?;
        assert_eq!(
            (dashboard.status, dashboard.body.as_str()),
            (200, expected.as_str()),
            "{store}"
        );
        assert_eq!(dashboard.header("x-robots-tag"), "");
        let linked = host
            .get(&format!("/public-dashboard/{board}"), PRIMARY_HOST)
            .await?;
        assert_eq!(linked.body, expected, "{store}");
        for (uri, on) in [
            (format!("/public-dashboard/{secret}"), PRIMARY_HOST),
            ("/".to_string(), SECRET_DASHBOARD_HOST),
            ("/".to_string(), DELETED_DASHBOARD_HOST),
        ] {
            let hidden = host.get(&uri, on).await?;
            assert_eq!(hidden.status, 404, "{store}: {on}{uri}");
            assert_eq!(hidden.header("x-robots-tag"), NOINDEX_ROBOTS_DIRECTIVE);
            for part in [
                r#"<html lang="en" data-public-dashboard-theme="system">"#,
                r#"<meta name="color-scheme" content="light dark">"#,
                r#"<meta name="robots" content="noindex, nofollow">"#,
                "<title>Dashboard</title>",
            ] {
                assert!(hidden.body.contains(part), "{store}: {on}{uri}: {part}");
            }
        }
        // A link that names no dashboard — with or without a trailing slash,
        // including on `localhost` (checked by `Tests/Scripts/status-check.sh`)
        // — renders Node's defaults as HTTP 200, indexed, without falling back
        // to custom-domain lookup on the request Host.
        for (req_path, req_host) in [
            ("/public-dashboard/", PRIMARY_HOST),
            ("/public-dashboard", PRIMARY_HOST),
            ("/public-dashboard", "localhost"),
        ] {
            let unnamed = host.get(req_path, req_host).await?;
            assert_eq!(
                (unnamed.status, unnamed.header("x-robots-tag")),
                (200, ""),
                "{store} {req_host}{req_path}"
            );
            for part in [
                r#"<html lang="en" data-public-dashboard-theme="system">"#,
                r#"<meta name="description" content="View dashboard metrics and insights.">"#,
                "<title>Dashboard</title>",
            ] {
                assert!(
                    unnamed.body.contains(part),
                    "{store} {req_host}{req_path}: {part}"
                );
            }
            assert!(
                !unnamed.body.contains("noindex"),
                "{store} {req_host}{req_path}"
            );
        }
        // Same for bare `/status-page` (without a trailing slash): serves the
        // default noindex preview shell as HTTP 200 rather than looking up the
        // request Host as a custom domain.
        for (req_path, req_host) in [
            ("/status-page/", PRIMARY_HOST),
            ("/status-page", PRIMARY_HOST),
            ("/status-page", "localhost"),
        ] {
            let unnamed_sp = host.get(req_path, req_host).await?;
            assert_eq!(
                (unnamed_sp.status, unnamed_sp.header("x-robots-tag")),
                (200, NOINDEX_ROBOTS_DIRECTIVE),
                "{store} {req_host}{req_path}"
            );
            assert!(
                unnamed_sp.body.contains("<title>Status Page</title>"),
                "{store} {req_host}{req_path}"
            );
        }

        // A form's own domain: its page at the root, titled with its name.
        let expected = format!(
            concat!(
                r#"<!DOCTYPE html><html><head><meta name="oneuptime-form-domain" content="true"><script>{env}</script>"#,
                "<title>Feedback &lt;form&gt;</title></head><body></body></html>",
            ),
            env = env,
        );
        let form = host.get("/", FORM_HOST).await?;
        assert_eq!(
            (form.status, form.body.as_str()),
            (200, expected.as_str()),
            "{store}"
        );
        assert_eq!(
            (
                form.header("x-content-type-options"),
                form.header("x-frame-options")
            ),
            ("nosniff", "DENY")
        );
        assert!(form.header("cache-control").contains("no-store"), "{store}");
        let sent_on = host.get("/thanks?x=1&y=%zz", FORM_HOST).await?;
        assert_eq!(
            (sent_on.status, sent_on.header("location")),
            (302, "/?x=1&y=%25zz"),
            "{store}"
        );
        assert_eq!(sent_on.body, "Found. Redirecting to /?x=1&y=%25zz");
        assert!(host.unanswered(Method::GET, "/api/form", FORM_HOST).await?);
        // On a port no host has, the form's domain names no host its form
        // is found by (`normalizeRequestHost`): the status page answers.
        let out_of_range = host.get("/", &format!("{FORM_HOST}:99999")).await?;
        assert_eq!(out_of_range.status, 404, "{store}");
        assert!(
            !out_of_range.body.contains("oneuptime-form-domain"),
            "{store}"
        );
        if store == "Postgres" {
            let let_in = [("x-forwarded-for", "203.0.113.7")];
            let shown = host
                .ask(Method::GET, "/", GUARDED_FORM_HOST, &let_in)
                .await?
                .ok_or("answered")?;
            assert!(shown.body.contains("<title>Guarded</title>"));
            let kept_out = [("x-forwarded-for", "198.51.100.9")];
            let unshown = host
                .ask(Method::GET, "/", GUARDED_FORM_HOST, &kept_out)
                .await?
                .ok_or("answered")?;
            let title = format!("<title>{GUARDED_FORM_HOST}</title>");
            assert!(unshown.body.contains(&title));
        }

        // The feeds and llms.txt are served by FrontendHost (RSS, maintenance.ics,
        // and llms.txt on both custom domains and preview links); routes that
        // belong to the API remain unanswered by the frontend host.
        let dark_feed = format!("/status-page/{dark}/rss");
        let dark_ics = format!("/status-page/{dark}/maintenance.ics");
        let dark_llms = format!("/status-page/{dark}/llms.txt");
        let board_llms = format!("/public-dashboard/{board}/llms.txt");

        // llms.txt works across both Memory and Postgres resolvers.
        let board_root_llms = host.get("/llms.txt", DASHBOARD_HOST).await?;
        assert_eq!(board_root_llms.status, 200, "{store}");
        assert!(
            board_root_llms
                .header("content-type")
                .contains("text/plain"),
            "{store}"
        );
        assert!(board_root_llms.body.contains("Board <One>"), "{store}");

        let dark_preview_llms = host.get(&dark_llms, PRIMARY_HOST).await?;
        assert_eq!(dark_preview_llms.status, 200, "{store}");
        assert_eq!(
            dark_preview_llms.header("x-robots-tag"),
            NOINDEX_ROBOTS_DIRECTIVE,
            "{store}"
        );
        assert!(
            dark_preview_llms.body.contains("Acme \"Status\" <live>"),
            "{store}: {}",
            dark_preview_llms.body
        );

        let board_preview_llms = host.get(&board_llms, PRIMARY_HOST).await?;
        assert_eq!(board_preview_llms.status, 200, "{store}");
        assert!(board_preview_llms.body.contains("Board <One>"), "{store}");

        // RSS and maintenance.ics are served on both custom domains and preview links.
        for (uri, on, expected_ct, expected_marker) in [
            ("/rss", DARK_HOST, "application/rss+xml", "<rss"),
            (
                dark_feed.as_str(),
                PRIMARY_HOST,
                "application/rss+xml",
                "<rss",
            ),
            (
                "/maintenance.ics",
                DARK_HOST,
                "text/calendar",
                "BEGIN:VCALENDAR",
            ),
            (
                dark_ics.as_str(),
                PRIMARY_HOST,
                "text/calendar",
                "BEGIN:VCALENDAR",
            ),
        ] {
            let answer = host.get(uri, on).await?;
            assert_eq!(answer.status, 200, "{store}: {on}{uri}");
            assert!(
                answer.header("content-type").contains(expected_ct),
                "{store}: {on}{uri} ct={}",
                answer.header("content-type")
            );
            assert!(
                answer.body.contains(expected_marker),
                "{store}: {on}{uri} body={}",
                answer.body
            );
        }

        // API routes and non-GET requests remain left to the API router / 404.
        assert!(
            host.unanswered(Method::GET, "/status-page-api/overview", DASHBOARD_HOST)
                .await?,
            "{store}: /status-page-api/overview"
        );
        assert!(host.unanswered(Method::POST, "/", DARK_HOST).await?);
    }
    Ok(())
}

/// A resolver whose reads fail: it can say nothing of any page.
#[derive(Debug)]
struct CannotTell;

#[async_trait]
impl FrontendDomainResolver for CannotTell {
    async fn resolve_custom_domain(&self, _raw_host: &str) -> Option<CustomDomainKind> {
        None
    }

    async fn resolve_status_page(
        &self,
        _id_or_host: &str,
        _is_preview_path: bool,
    ) -> Option<StatusPageDocumentMeta> {
        None
    }

    async fn resolve_public_dashboard(
        &self,
        _id_or_host: &str,
        _is_preview_path: bool,
    ) -> Option<PublicDashboardDocumentMeta> {
        None
    }
}

/// A page whose data cannot be read just now is served all the same, from Node's defaults;
/// under a preview link it is never indexed.
#[tokio::test]
async fn a_page_whose_data_cannot_be_read_is_served_from_nodes_defaults() -> TestResult {
    let files = image()?;
    write_public_page_views(files.path())?;
    let host = Host::new(
        files.path(),
        unreachable_pool()?,
        PublicPages {
            resolver: Arc::new(CannotTell),
            client_ip: ClientIpResolver::default(),
        },
    )
    .await;
    let id = "5f3c3b2a-1d4e-4f6a-8b7c-9d0e1f2a3b4c";
    for (uri, on, robots, title) in [
        (
            format!("/status-page/{id}"),
            PRIMARY_HOST,
            NOINDEX_ROBOTS_DIRECTIVE,
            "<title>Status Page</title>",
        ),
        (
            "/".to_string(),
            LIGHT_HOST,
            "",
            "<title>Status Page</title>",
        ),
        (
            format!("/public-dashboard/{id}"),
            PRIMARY_HOST,
            "",
            "<title>Dashboard</title>",
        ),
    ] {
        let answer = host.get(&uri, on).await?;
        assert_eq!(
            (answer.status, answer.header("x-robots-tag")),
            (200, robots),
            "{on}{uri}"
        );
        assert!(answer.body.contains(title), "{on}{uri}");
    }
    Ok(())
}

#[tokio::test]
async fn status_page_loads_tailwind_runtime_only_when_custom_code_needs_uncompiled_classes(
) -> TestResult {
    let files = image()?;
    let root = files.path();
    // Compiled Tailwind stylesheet containing only `bg-gray-50` and `text-red-500`.
    write(
        root,
        "app/FeatureSet/StatusPage/public/dist/tailwind-0123456789AB.css",
        ".bg-gray-50{background:#f9fafb}.text-red-500{color:#ef4444}",
    )?;
    write(
        root,
        "app/FeatureSet/StatusPage/views/index.html",
        format!(
            "<!DOCTYPE html><html><head><link rel=\"stylesheet\" href=\"/status-page/dist/tailwind-0123456789AB.css\" data-oneuptime-tailwind><title>{}</title></head><body></body></html>",
            Slot::Title.marker()
        ),
    )?;
    write(
        root,
        "app/FeatureSet/StatusPage/views/index.tailwind.html",
        format!(
            "<!DOCTYPE html><html><head><script src=\"/status-page/assets/js/tailwind-3.4.5.js\"></script><title>{}</title></head><body></body></html>",
            Slot::Title.marker()
        ),
    )?;

    let custom_host = "custom-tw.acme.test";
    let compiled_host = "compiled-tw.acme.test";
    let mut resolver = InMemoryFrontendResolver::default();
    resolver.custom_domains.insert(
        custom_host.to_string(),
        CustomDomainKind::StatusPage {
            status_page_id: "page-custom".to_string(),
        },
    );
    resolver.custom_domains.insert(
        compiled_host.to_string(),
        CustomDomainKind::StatusPage {
            status_page_id: "page-compiled".to_string(),
        },
    );
    resolver
        .customization_hosts
        .insert(custom_host.to_string(), "page-custom".to_string());
    resolver
        .customization_hosts
        .insert(compiled_host.to_string(), "page-compiled".to_string());

    // Page whose custom HTML uses `bg-purple-900` (NOT in compiled CSS) -> loads runtime.
    resolver.status_pages.insert(
        custom_host.to_string(),
        StatusPageDocumentMeta {
            id: "page-custom".to_string(),
            title: "Custom TW".to_string(),
            allow_search_engine_indexing: true,
            has_custom_code: true,
            custom_code_classes: Some(vec!["bg-purple-900".to_string()]),
            is_archived_or_missing: false,
            ..StatusPageDocumentMeta::not_found()
        },
    );

    // Page whose custom HTML uses only `bg-gray-50` (already in compiled CSS) -> links stylesheet.
    resolver.status_pages.insert(
        compiled_host.to_string(),
        StatusPageDocumentMeta {
            id: "page-compiled".to_string(),
            title: "Compiled TW".to_string(),
            allow_search_engine_indexing: true,
            has_custom_code: true,
            custom_code_classes: Some(vec!["bg-gray-50".to_string()]),
            is_archived_or_missing: false,
            ..StatusPageDocumentMeta::not_found()
        },
    );

    let host = Host::new(
        root,
        unreachable_pool()?,
        PublicPages {
            resolver: Arc::new(resolver),
            client_ip: ClientIpResolver::default(),
        },
    )
    .await;

    let custom_resp = host.get("/", custom_host).await?;
    assert_eq!(custom_resp.status, 200);
    assert!(
        custom_resp
            .body
            .contains("/status-page/assets/js/tailwind-3.4.5.js"),
        "expected Tailwind runtime for uncompiled custom class: {}",
        custom_resp.body
    );
    assert!(!custom_resp.body.contains("data-oneuptime-tailwind"));

    let compiled_resp = host.get("/", compiled_host).await?;
    assert_eq!(compiled_resp.status, 200);
    assert!(
        compiled_resp.body.contains("data-oneuptime-tailwind"),
        "expected compiled stylesheet when all custom classes exist: {}",
        compiled_resp.body
    );
    assert!(
        !compiled_resp
            .body
            .contains("/status-page/assets/js/tailwind-3.4.5.js"),
        "should not load Tailwind runtime when compiled CSS already covers custom classes"
    );

    Ok(())
}

#[tokio::test]
async fn an_image_without_a_pages_variant_sends_the_nearest_it_has() -> TestResult {
    let files = image()?;
    let root = files.path();
    // Only the status page's plain page; no form page.
    let Some(mut pages) = plain(Pages::new(STORES[0]).await)? else {
        return Ok(());
    };
    let dark = plain(
        pages
            .status_page(TestPage {
                indexing: false,
                ..TestPage::titled("Dark", "Page")
            })
            .await,
    )?;
    plain(pages.status_page_domain(&dark, DARK_HOST).await)?;
    plain(pages.form_domain(FORM_HOST, "Feedback").await)?;
    write(
        root,
        "app/FeatureSet/StatusPage/views/index.html",
        status_page_view(false, false),
    )?;
    let resolver = plain(pages.resolver().await)?;
    let host = Host::new(
        root,
        unreachable_pool()?,
        PublicPages {
            resolver,
            client_ip: ClientIpResolver::default(),
        },
    )
    .await;
    let own = host.get("/", DARK_HOST).await?;
    // The robots header still keeps it out of search results.
    assert_eq!(own.header("x-robots-tag"), NOINDEX_ROBOTS_DIRECTIVE);
    assert!(own.body.contains("StatusPage noindex"));
    assert!(host.unanswered(Method::GET, "/", FORM_HOST).await?);
    Ok(())
}

#[tokio::test]
async fn a_form_page_without_the_environment_goes_out_as_nodes_does() -> TestResult {
    let files = image()?;
    let root = files.path();
    let Some(mut pages) = plain(Pages::new(STORES[0]).await)? else {
        return Ok(());
    };
    plain(pages.form_domain(FORM_HOST, "Feedback").await)?;
    // A form page that carries no environment, and holds a marker of
    // another page's.
    write(
        root,
        &format!("app/FeatureSet/Accounts/views/{FORM_DOMAIN_PAGE_FILE}"),
        format!(
            "<html><head><title>{}</title></head><body>{}</body></html>",
            Slot::FormDomainPageTitle.marker(),
            Slot::Lang.marker()
        ),
    )?;
    let resolver = plain(pages.resolver().await)?;
    let host = Host::new(
        root,
        unreachable_pool()?,
        PublicPages {
            resolver,
            client_ip: ClientIpResolver::default(),
        },
    )
    .await;
    let form = host.get("/", FORM_HOST).await?;
    // Sent with the form page's own headers (`FORM_DOMAIN_PAGE_HEADERS`),
    // env.js's cache policy being for a page that carries the environment;
    // the marker it has no value for is written as nothing.
    assert_eq!(
        (
            form.status,
            form.header("cache-control"),
            form.header("x-content-type-options"),
            form.header("x-frame-options")
        ),
        (200, FORM_DOMAIN_PAGE_CACHE_CONTROL, "nosniff", "DENY")
    );
    assert_eq!(
        form.body,
        "<html><head><title>Feedback</title></head><body></body></html>"
    );
    Ok(())
}
