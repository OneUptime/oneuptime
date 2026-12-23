//! The pages of the server, asked for with a slash at the end of their address and without, and
//! with a query, through everything a request goes through: a browser that follows the redirects
//! ends on the page Express served it, and never goes round in circles (#16897).

use axum::http::header::LOCATION;
use axum::http::StatusCode;
use axum::Router;

use crate::support::{
    compose, get, image, master_admin_cookie, mounted, on_a_stack_of_its_own, write, Answer,
    Services, TestResult,
};

const HOST: &str = "oneuptime.example.com";

/// What the docs of the image hold for this test, beside [`image`]'s: a folder of files, and the
/// strings of two more languages, whose pages show the English text.
fn docs_files(root: &std::path::Path) -> TestResult {
    let docs = "app/FeatureSet/Docs";
    write(root, &format!("{docs}/Static/images/logo.svg"), "<svg/>")?;
    for language in ["fr", "zh-CN"] {
        write(
            root,
            &format!("{docs}/Locales/{language}.json"),
            r#"{"ui":{},"navSections":{},"navGroups":{},"navLinks":{}}"#,
        )?;
    }
    Ok(())
}

/// Asks for `address` as a browser does, going where each redirect says, and answers with the
/// address it ends on and what is there. A redirect to an address it was at already fails.
async fn browse(router: &Router, address: &str, cookie: &str) -> TestResult<(String, Answer)> {
    let mut visited = vec![address.to_string()];
    loop {
        let at = visited.last().cloned().unwrap_or_default();
        let answer = get(router, &at, &[("host", HOST), ("cookie", cookie)]).await?;
        if !answer.status.is_redirection() {
            return Ok((at, answer));
        }
        let next = answer.header(LOCATION.as_str()).to_string();
        if visited.contains(&next) || visited.len() > 5 {
            return Err(format!("{address} goes round in circles: {visited:?} -> {next}").into());
        }
        visited.push(next);
    }
}

#[test]
fn a_slash_at_the_end_of_an_address_leads_to_the_same_page() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        let files = image()?;
        docs_files(files.path())?;
        let env = services.env(&[
            ("HOST", HOST),
            ("ONEUPTIME_SECRET", concat!("slash-test-", "cluster-key")),
            ("ENCRYPTION_SECRET", concat!("slash-test-", "secret")),
        ]);
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let router = &server.router;
        let admin = master_admin_cookie(&pool, &env).await?;

        const STARTED: &str = "/docs/en/introduction/getting-started";
        const INTRODUCTION: &str = "/reference/en/introduction";
        // The address asked for; the page Node's Express ended on, without its query; and
        // whether that address still has the query it was asked with.
        let pages: [(&str, &str, bool); 33] = [
            ("/docs", STARTED, false),
            ("/docs/en", STARTED, false),
            (STARTED, STARTED, true),
            ("/docs/introduction", STARTED, true),
            ("/docs/en/introduction", STARTED, true),
            ("/docs/introduction/getting-started", STARTED, true),
            ("/docs/fr", "/docs/fr/introduction/getting-started", false),
            (
                "/docs/fr/introduction/getting-started",
                "/docs/fr/introduction/getting-started",
                true,
            ),
            (
                "/docs/zh",
                "/docs/zh-CN/introduction/getting-started",
                false,
            ),
            (
                "/docs/zh-CN",
                "/docs/zh-CN/introduction/getting-started",
                false,
            ),
            (
                "/docs/zh/introduction/getting-started",
                "/docs/zh-CN/introduction/getting-started",
                false,
            ),
            ("/docs/llms.txt", "/docs/llms.txt", true),
            ("/docs/llms-full.txt", "/docs/llms-full.txt", true),
            ("/docs/sitemap.xml", "/docs/sitemap.xml", true),
            ("/docs/search/en.json", "/docs/search/en.json", true),
            (
                "/docs/as-markdown/en/introduction/getting-started",
                "/docs/as-markdown/en/introduction/getting-started",
                true,
            ),
            (
                "/docs/tailwind/tailwind.0123456789ab.css",
                "/docs/tailwind/tailwind.0123456789ab.css",
                true,
            ),
            ("/reference", INTRODUCTION, false),
            ("/reference/en", INTRODUCTION, true),
            (INTRODUCTION, INTRODUCTION, true),
            ("/reference/fr", "/reference/fr/introduction", true),
            ("/reference/permissions", "/reference/en/permissions", true),
            (
                "/reference/fr/permissions",
                "/reference/fr/permissions",
                true,
            ),
            ("/reference/sitemap.xml", "/reference/sitemap.xml", true),
            (
                "/reference/search-index/en.json",
                "/reference/search-index/en.json",
                true,
            ),
            ("/dashboard", "/dashboard", true),
            ("/dashboard/settings", "/dashboard/settings", true),
            ("/accounts", "/accounts", true),
            ("/accounts/login", "/accounts/login", true),
            ("/admin", "/admin", true),
            ("/status-page", "/status-page", true),
            ("/public-dashboard", "/public-dashboard", true),
            ("/api/openapi/spec", "/api/openapi/spec", true),
        ];
        for (address, page, keeps_query) in pages {
            for asked in [address.to_string(), format!("{address}/")] {
                for query in ["", "?utm_source=mail"] {
                    let (ended_on, answer) =
                        browse(router, &format!("{asked}{query}"), &admin).await?;
                    assert_eq!(answer.status, StatusCode::OK, "{asked}{query}: {ended_on}");
                    let (path, kept) = ended_on
                        .split_once('?')
                        .map_or((ended_on.as_str(), String::new()), |(path, query)| {
                            (path, format!("?{query}"))
                        });
                    assert_eq!(path.trim_end_matches('/'), page, "{asked}{query}");
                    let query = if keeps_query { query } else { "" };
                    assert_eq!(kept, query, "{asked}: {ended_on}");
                }
            }
        }

        // A folder of the docs' files is at its address with a slash, and has no page there.
        for folder in ["/docs/static/images", "/docs/static/images/"] {
            for query in ["", "?v=1"] {
                let (ended_on, answer) = browse(router, &format!("{folder}{query}"), "").await?;
                assert_eq!(ended_on, format!("/docs/static/images/{query}"));
                assert_eq!(answer.status, StatusCode::NOT_FOUND, "{ended_on}");
            }
        }
        let logo = get(router, "/docs/static/images/logo.svg", &[("host", HOST)]).await?;
        assert_eq!(
            (logo.status, logo.body.as_str()),
            (StatusCode::OK, "<svg/>")
        );
        // What is nowhere is nowhere with a slash too.
        for nowhere in [
            "/docs/en/introduction/nothing-here",
            "/docs/static",
            "/reference/en/nothing-here",
            "/reference/nothing-here",
        ] {
            for asked in [nowhere.to_string(), format!("{nowhere}/")] {
                let (ended_on, answer) = browse(router, &asked, "").await?;
                assert_eq!(answer.status, StatusCode::NOT_FOUND, "{asked}: {ended_on}");
            }
        }
        server
            .routes
            .drain_background_tasks(std::time::Duration::from_secs(5))
            .await;
        Ok(())
    })
}
