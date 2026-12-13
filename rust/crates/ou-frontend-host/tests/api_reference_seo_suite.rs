//! The API reference's canonical and alternate addresses, as Node's
//! `APIReference/Utils/Seo.ts` names them.

use ou_frontend_host::api_reference::{ApiReferenceEngine, TRANSLATED_REFERENCE_PAGES};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ORIGIN: &str = "https://oneuptime.test";

/// A guide written in every language is its own canonical page, with the
/// others as alternates; a resource's page names its English page and lists
/// none.
#[tokio::test]
async fn a_translated_guide_names_itself_and_a_resource_its_english_page() -> TestResult {
    let engine = ApiReferenceEngine::new(format!("{ORIGIN}/"), true, None);
    assert!(TRANSLATED_REFERENCE_PAGES.contains(&"authentication"));

    let guide = engine
        .render_page_html("de", "authentication")
        .await
        .ok_or("the guide is a page")?;
    assert!(guide.contains(&format!(
        "<link rel=\"canonical\" href=\"{ORIGIN}/reference/de/authentication\">"
    )));
    assert!(guide.contains(&format!(
        "<link rel=\"alternate\" hreflang=\"fr\" href=\"{ORIGIN}/reference/fr/authentication\">"
    )));
    assert!(guide.contains(&format!(
        "<link rel=\"alternate\" hreflang=\"x-default\" href=\"{ORIGIN}/reference/en/authentication\">"
    )));

    let resource = engine
        .render_page_html("de", "monitor")
        .await
        .ok_or("the monitor is a page")?;
    assert!(resource.contains(&format!(
        "<link rel=\"canonical\" href=\"{ORIGIN}/reference/en/monitor\">"
    )));
    assert!(!resource.contains("rel=\"alternate\""));
    Ok(())
}
