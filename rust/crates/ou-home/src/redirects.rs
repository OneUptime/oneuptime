//! Explicit 301 marketing short-path redirects and retired legacy URL redirects
//! (`packages/Home/Utils/Redirect.ts` + `LegacyRedirects.ts`, `#13771`).

use axum::http::{header, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};

/// Explicit 301 short-path redirects registered ahead of fallback in `Routes.ts`.
pub const EXPLICIT_REDIRECTS: &[(&str, &str)] = &[
    // Demo short paths (`Utils/DemoPage.ts`)
    ("/demo", "/enterprise/demo"),
    ("/request-demo", "/enterprise/demo"),
    ("/request-a-demo", "/enterprise/demo"),
    ("/book-demo", "/enterprise/demo"),
    ("/book-a-demo", "/enterprise/demo"),
    ("/schedule-demo", "/enterprise/demo"),
    ("/schedule-a-demo", "/enterprise/demo"),
    ("/get-demo", "/enterprise/demo"),
    ("/get-a-demo", "/enterprise/demo"),
    ("/contact-sales", "/enterprise/demo"),
    ("/enterprise/request-demo", "/enterprise/demo"),
    // Product short paths
    ("/status-page", "/product/status-page"),
    ("/logs-management", "/product/logs-management"),
    ("/product/logs", "/product/logs-management"),
    ("/workflows", "/product/workflows"),
    ("/runbooks", "/product/runbooks"),
    ("/on-call", "/product/on-call"),
    ("/scheduled-maintenance", "/product/scheduled-maintenance"),
    ("/incident-management", "/product/incident-management"),
    ("/ai-agent", "/product/ai-agent"),
    // Self-hosted & air-gapped short paths
    ("/self-hosted", "/enterprise/self-hosted"),
    ("/self-hosting", "/enterprise/self-hosted"),
    ("/on-premise", "/enterprise/self-hosted"),
    ("/air-gapped", "/enterprise/air-gapped"),
    ("/airgapped", "/enterprise/air-gapped"),
    // Legal & Trust short paths
    ("/legal", "/legal/terms"),
    ("/security", "/trust"),
    ("/security-center", "/trust"),
    ("/trust-center", "/trust"),
    // Integrations folder redirect
    ("/integrations/opentelemetry", "/integrations"),
];

/// Retired exact legacy URLs (`packages/Home/Utils/LegacyRedirects.ts`), matched case-insensitively.
pub const LEGACY_REDIRECTS: &[(&str, &str)] = &[
    ("/product/api-monitoring", "/product/monitoring"),
    ("/product/uptime-monitoring", "/product/monitoring"),
    ("/product/server-monitoring", "/product/host"),
    ("/product/oncall-management", "/product/on-call"),
    ("/product/public-statuspage", "/product/status-page"),
    ("/product/private-statuspage", "/product/status-page"),
    ("/product/app-security", "/product/security-events"),
    (
        "/product/docker-container-security",
        "/product/security-events",
    ),
    ("/product/mcp", "/tool/mcp-server"),
    ("/contact", "/legal/contact"),
    ("/table/pagerduty", "/compare/pagerduty"),
    ("/table/pingdom", "/compare/pingdom"),
    ("/table/statuspage.io", "/compare/statuspage.io"),
    ("/files/soc-3.pdf", "/legal/soc-3"),
    ("/files/pci.pdf", "/legal/pci"),
    ("/files/iso-27001.pdf", "/legal/iso-27001"),
    ("/files/iso-27017.pdf", "/legal/iso-27017"),
    ("/files/iso-27018.pdf", "/legal/iso-27018"),
    ("/enterprise/resources", "/enterprise/overview"),
    ("/pricing-1", "/pricing"),
    ("/pricing-14", "/pricing"),
    ("/rss", "/blog/rss.xml"),
    ("/customers", "/"),
];

/// Retired legacy prefix sections (`packages/Home/Utils/LegacyRedirects.ts`).
pub const LEGACY_REDIRECT_SECTIONS: &[(&str, &str)] =
    &[("/enterprise/download-resource", "/enterprise/overview")];

/// Normalizes a path for case-insensitive, trailing-slash-tolerant comparison.
fn normalize_path(path: &str) -> String {
    let lower = path.to_ascii_lowercase();
    if lower.len() > 1 && lower.ends_with('/') {
        lower[..lower.len() - 1].to_string()
    } else {
        lower
    }
}

/// Looks up a legacy redirect destination for `path` (exact or section prefix).
pub fn legacy_redirect_target(path: &str) -> Option<&'static str> {
    let norm = normalize_path(path);
    for (from, to) in LEGACY_REDIRECTS {
        if *from == norm {
            return Some(to);
        }
    }
    for (prefix, to) in LEGACY_REDIRECT_SECTIONS {
        if norm == *prefix || norm.starts_with(&format!("{prefix}/")) {
            return Some(to);
        }
    }
    None
}

/// Builds a destination URL preserving the query string of `uri`.
pub fn location_preserving_query(uri: &Uri, target: &str) -> String {
    match uri.query() {
        Some(q) if !q.is_empty() => {
            if target.contains('?') {
                format!("{target}&{q}")
            } else {
                format!("{target}?{q}")
            }
        }
        _ => target.to_string(),
    }
}

/// Builds an HTTP redirect response (`301` or `302`) preserving the original query string.
pub fn redirect_preserving_query(uri: &Uri, target: &str, status: StatusCode) -> Response {
    let location = location_preserving_query(uri, target);
    let mut resp = status.into_response();
    if let Ok(val) = HeaderValue::from_str(&location) {
        resp.headers_mut().insert(header::LOCATION, val);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks whether `path` is one of the 29 explicit redirect paths.
    fn is_explicit_redirect_path(path: &str) -> bool {
        let norm = normalize_path(path);
        EXPLICIT_REDIRECTS.iter().any(|(from, _)| *from == norm)
    }

    #[test]
    fn explicit_and_legacy_redirects_preserve_query_and_case_insensitivity(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(EXPLICIT_REDIRECTS.len(), 30);
        assert_eq!(LEGACY_REDIRECTS.len(), 23);
        assert!(is_explicit_redirect_path("/demo"));
        assert!(is_explicit_redirect_path("/DEMO/"));
        assert!(is_explicit_redirect_path("/product/logs"));
        assert!(!is_explicit_redirect_path("/pricing"));

        assert_eq!(
            legacy_redirect_target("/product/public-StatusPage"),
            Some("/product/status-page")
        );
        assert_eq!(
            legacy_redirect_target("/product/mcp"),
            Some("/tool/mcp-server")
        );
        assert_eq!(legacy_redirect_target("/contact"), Some("/legal/contact"));
        assert_eq!(
            legacy_redirect_target("/files/soc-3.pdf/"),
            Some("/legal/soc-3")
        );
        assert_eq!(
            legacy_redirect_target("/enterprise/download-resource"),
            Some("/enterprise/overview")
        );
        assert_eq!(
            legacy_redirect_target("/enterprise/download-resource/whitepaper-1"),
            Some("/enterprise/overview")
        );
        assert_eq!(legacy_redirect_target("/unknown/page"), None);

        let uri_with_q: Uri = "/demo?utm_source=ads&gclid=123".parse()?;
        assert_eq!(
            location_preserving_query(&uri_with_q, "/enterprise/demo"),
            "/enterprise/demo?utm_source=ads&gclid=123"
        );
        assert_eq!(
            location_preserving_query(&uri_with_q, "/enterprise/demo?tab=1"),
            "/enterprise/demo?tab=1&utm_source=ads&gclid=123"
        );
        let uri_plain: Uri = "/demo".parse()?;
        assert_eq!(
            location_preserving_query(&uri_plain, "/enterprise/demo"),
            "/enterprise/demo"
        );

        let resp = redirect_preserving_query(
            &uri_with_q,
            "/enterprise/demo",
            StatusCode::MOVED_PERMANENTLY,
        );
        assert_eq!(resp.status(), StatusCode::MOVED_PERMANENTLY);
        assert_eq!(
            resp.headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("/enterprise/demo?utm_source=ads&gclid=123")
        );
        // Header value containing CR/LF is safely omitted without failing
        let bad_loc = redirect_preserving_query(&uri_plain, "/bad\r\nheader", StatusCode::FOUND);
        assert_eq!(bad_loc.status(), StatusCode::FOUND);
        assert!(bad_loc.headers().get(header::LOCATION).is_none());
        Ok(())
    }
}
