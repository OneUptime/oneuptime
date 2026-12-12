//! F3: governance routes and checks, pinned to what Node does
//! (`ee/Server/WhiteLabel`, `ee/Server/AuditLogExport`, `ee/Server/TeamCompliance`,
//! `ee/Server/SessionLength`, `ee/Server/HelpAndSupport`, `ee/Server/Backup`,
//! `ee/Server/CustomNotificationChannels`, `ee/Server/AdminHealth`).

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::Router;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use ou_ee::governance::{
    build_governance_api_router, is_safe_svg, validate_branding_image_data_url, AuditLogRecorder,
    BrandingSettings, GovernanceApiState, HelpAndSupportSettings, SniffedImageKind,
};
use ou_ee::license::{
    InMemoryLicenseInputsLoader, LicenseInputs, LicenseProvider, TrustedLicenseKeyRing,
};
use parking_lot::RwLock;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const INTERNAL_SECRET: &str = "f3-internal-service-secret";

/// A trial license: every Enterprise feature is active.
fn trial_license() -> Arc<LicenseProvider> {
    license_first_seen(Utc::now())
}

/// A trial that ended weeks ago: no Enterprise feature is active.
fn lapsed_license() -> Arc<LicenseProvider> {
    license_first_seen(Utc::now() - ChronoDuration::days(30))
}

fn license_first_seen(first_seen: chrono::DateTime<Utc>) -> Arc<LicenseProvider> {
    Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
            enterprise_edition_first_seen_at: Some(first_seen),
            ..Default::default()
        })),
        TrustedLicenseKeyRing::empty(),
    ))
}

fn gov_state(license: Arc<LicenseProvider>, is_billing_enabled: bool) -> Arc<GovernanceApiState> {
    Arc::new(GovernanceApiState {
        is_billing_enabled,
        license,
        internal_service_secret: INTERNAL_SECRET.to_string(),
        branding: RwLock::new(BrandingSettings::default()),
        audit_recorder: Arc::new(AuditLogRecorder::default()),
        teams: RwLock::new(HashMap::new()),
        active_sessions: RwLock::new(BTreeMap::new()),
        help_and_support: RwLock::new(HelpAndSupportSettings::default()),
        backup_runs: RwLock::new(Vec::new()),
        custom_channel_sends: RwLock::new(Vec::new()),
    })
}

/// Sends `request`, returning the status, headers and body (`Null` when
/// empty, a string when not JSON).
async fn send(
    router: &Router,
    request: Request<Body>,
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await?.to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    Ok((status, headers, body))
}

fn request(
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Result<Request<Body>, axum::http::Error> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder.body(Body::from(body.to_string()))
}

fn svg_data_url(svg: &str) -> String {
    format!("data:image/svg+xml;base64,{}", BASE64_STD.encode(svg))
}

/// Node's `isUnsafeSvg` (`WhiteLabelImages.ts`) refuses an SVG that declares
/// entities (`<!ENTITY`: entity expansion, external entities) or pulls in a
/// stylesheet (`<?xml-stylesheet`), besides scripts, `javascript:` URLs,
/// embedded HTML and event handlers.
#[test]
fn svgs_that_declare_entities_or_stylesheets_are_refused() -> TestResult {
    for svg in [
        "<?xml version=\"1.0\"?><!DOCTYPE svg [<!ENTITY a \"aaaaaaaaaa\"><!ENTITY b \"&a;&a;&a;\">]><svg>&b;</svg>",
        "<?xml version=\"1.0\"?><!DOCTYPE svg [<!entity x SYSTEM \"file:///etc/passwd\">]><svg>&x;</svg>",
        "<?xml version=\"1.0\"?><?xml-stylesheet type=\"text/css\" href=\"https://evil.example/x.css\"?><svg/>",
        "<?xml version=\"1.0\"?><?XML-STYLESHEET href=\"x.xsl\" type=\"text/xsl\"?><svg/>",
    ] {
        assert!(!is_safe_svg(svg.as_bytes()), "{svg}");
        assert!(validate_branding_image_data_url(&svg_data_url(svg), false).is_err(), "{svg}");
    }
    let plain = "<?xml version=\"1.0\"?><svg xmlns=\"http://www.w3.org/2000/svg\"><rect width=\"1\"/></svg>";
    assert!(is_safe_svg(plain.as_bytes()));
    assert_eq!(
        validate_branding_image_data_url(&svg_data_url(plain), false)?.kind,
        SniffedImageKind::Svg
    );
    Ok(())
}

/// Node reads a project export's `entriesLostAt` from that project's export
/// alone (`AuditLogExportEntriesLostAt.readProjectExport`): a project never
/// learns anything of another project's audit log. The instance route, for
/// master admins, covers every entry.
#[tokio::test]
async fn entries_lost_at_reads_only_the_callers_project() -> TestResult {
    let state = gov_state(trial_license(), false);
    let recorder = &state.audit_recorder;
    let now = Utc::now();
    recorder.set_project_retention_days("project-a", 30);
    recorder.set_project_retention_days("project-b", 1);
    let a = recorder.record(
        Some("project-a".into()),
        "create",
        "Monitor",
        &json!({}),
        now,
    );
    let b = recorder.record(
        Some("project-b".into()),
        "create",
        "Monitor",
        &json!({}),
        now,
    );
    recorder.record(None, "update", "GlobalConfig", &json!({}), now);
    let router = build_governance_api_router(Arc::clone(&state));

    let lost_at = |headers: &'static [(&'static str, &'static str)], uri: &'static str| {
        request(Method::POST, uri, headers, "{}")
    };
    let (status, _, body) = send(
        &router,
        lost_at(
            &[("projectid", "project-a")],
            "/audit-log-export/entries-lost-at",
        )?,
    )
    .await?;
    assert_eq!(
        (status, &body["entriesLostAt"]),
        (StatusCode::OK, &json!(a.retention_date))
    );
    let (status, _, body) = send(
        &router,
        lost_at(
            &[("projectid", "project-c")],
            "/audit-log-export/entries-lost-at",
        )?,
    )
    .await?;
    assert_eq!(
        (status, &body["entriesLostAt"]),
        (StatusCode::OK, &Value::Null)
    );
    let (status, _, _) = send(
        &router,
        lost_at(&[("projectid", "  ")], "/audit-log-export/entries-lost-at")?,
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, body) = send(
        &router,
        lost_at(
            &[("x-master-admin", "true")],
            "/audit-log-export/instance/entries-lost-at",
        )?,
    )
    .await?;
    assert_eq!(
        (status, &body["entriesLostAt"]),
        (StatusCode::OK, &json!(b.retention_date))
    );
    Ok(())
}

/// Node's `sniffImageType` and `readSvgText` (`WhiteLabelImages.ts`): an SVG
/// is UTF-8 text (bytes that are not, replaced) that, after one byte-order
/// mark and leading whitespace, starts with `<` and has an `<svg` in it: a
/// comment, a doctype or an XML declaration may come first, and a Latin-1
/// byte does not make it unreadable. An ICO names at least one image.
#[test]
fn branding_images_are_recognised_as_node_recognises_them() -> TestResult {
    use ou_ee::governance::sniff_image_magic;

    let svg = |bytes: &[u8]| format!("data:image/svg+xml;base64,{}", BASE64_STD.encode(bytes));
    for accepted in [
        &b"<!-- Generator: Illustrator --><svg xmlns=\"http://www.w3.org/2000/svg\"/>"[..],
        b"<!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd\">\n<SVG/>",
        b"\xef\xbb\xbf \n<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><svg><title>\xa9 Acme</title></svg>",
    ] {
        assert_eq!(sniff_image_magic(accepted), Some(SniffedImageKind::Svg), "{accepted:?}");
        assert!(is_safe_svg(accepted), "{accepted:?}");
        let image = validate_branding_image_data_url(&svg(accepted), false)?;
        assert_eq!((image.kind, image.bytes.as_slice()), (SniffedImageKind::Svg, accepted));
    }
    // `trimStart` takes byte-order marks too, but not U+0085.
    let two_marks = b"\xef\xbb\xbf\xef\xbb\xbf\t<svg/>";
    assert_eq!(sniff_image_magic(two_marks), Some(SniffedImageKind::Svg));
    for refused in [&b"hello <svg/>"[..], b"<html></html>", b"\xc2\x85<svg/>"] {
        assert_eq!(sniff_image_magic(refused), None, "{refused:?}");
    }

    let ico = |bytes: &[u8]| format!("data:image/x-icon;base64,{}", BASE64_STD.encode(bytes));
    let one_image = b"\x00\x00\x01\x00\x01\x00\x10\x10";
    assert_eq!(sniff_image_magic(one_image), Some(SniffedImageKind::Ico));
    assert_eq!(
        validate_branding_image_data_url(&ico(one_image), true)?.kind,
        SniffedImageKind::Ico
    );
    for no_image in [
        &b"\x00\x00\x01\x00"[..],
        b"\x00\x00\x01\x00\x00",
        b"\x00\x00\x01\x00\x00\x00\x10\x10",
    ] {
        assert_eq!(sniff_image_magic(no_image), None, "{no_image:?}");
        assert!(validate_branding_image_data_url(&ico(no_image), true).is_err());
    }
    Ok(())
}

/// Where the SVG check refuses more than Node's `isUnsafeSvg`, deliberately:
/// a NUL (an SVG in UTF-16 hides its markup from a check that reads UTF-8,
/// and XML allows no NUL at all), embedded HTML (`<html`, `<body`,
/// `data:text/html`), and an event handler after a form feed or at the start.
#[test]
fn svg_check_refuses_more_than_node_where_it_is_safer() -> TestResult {
    let utf16: Vec<u8> =
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?><svg><script>alert(1)</script></svg>"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .chain(*b"<svg")
            .collect();
    assert!(!is_safe_svg(&utf16));
    assert!(validate_branding_image_data_url(&svg_data_url_bytes(&utf16), false).is_err());
    for refused in [
        "<svg><html/></svg>",
        "<svg><BODY/></svg>",
        "<svg><a href=\"data:text/html,x\"/></svg>",
        "<svg\x0conload=\"x\"/>",
        "onload=\"x\" <svg/>",
    ] {
        assert!(!is_safe_svg(refused.as_bytes()), "{refused}");
    }
    // "on" that starts no attribute is fine.
    assert!(is_safe_svg(
        b"<svg><text x=\"1\">turn on = off</text><g id=\"online\" class=\"x-onload\"/></svg>"
    ));
    Ok(())
}

fn svg_data_url_bytes(bytes: &[u8]) -> String {
    format!("data:image/svg+xml;base64,{}", BASE64_STD.encode(bytes))
}
