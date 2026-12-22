//! The installation's own name in what the jobs write, as Node's
//! `ProductBrandingText.brandText` writes it.

use crate::support::Named;
use ou_domain_core::infra_jobs::brand_text;

const REASON: &str = "Lost its connection to OneUptime, a OneUptimes fork, or oneuptime.com.";

#[tokio::test]
async fn an_installation_that_kept_oneuptime_s_name_keeps_the_text() {
    for name in [
        None,
        Some(""),
        Some(" \t\u{FEFF}"),
        Some("OneUptime"),
        Some(" OneUptime "),
    ] {
        assert_eq!(brand_text(REASON, &Named(name)).await, REASON, "{name:?}");
    }
}

#[tokio::test]
async fn a_renamed_installation_s_name_takes_the_product_s_place_trimmed() {
    assert_eq!(
        brand_text(REASON, &Named(Some("\u{FEFF} Acme Watch "))).await,
        "Lost its connection to Acme Watch, a Acme Watchs fork, or oneuptime.com."
    );
}
