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
    build_admin_health_router, build_governance_api_router, is_safe_svg, redact_audit_json,
    run_audit_export_tick, select_exportable_audit_batch, validate_branding_image_data_url,
    AuditExportCursor, AuditExportDestinationKind, AuditLogEntry, AuditLogExportConfig,
    AuditLogRecorder, BrandingSettings, GovernanceApiState, HelpAndSupportSettings,
    SniffedImageKind, TeamComplianceRecord,
};
use ou_ee::license::{
    compute_ed25519_jwk_thumbprint, encode_ed25519_spki_pem, issue_license_token,
    InMemoryLicenseInputsLoader, LicenseInputs, LicenseProvider, LicenseTokenClaims,
    TrustedLicenseKeyRing, LICENSE_TOKEN_AUDIENCE, LICENSE_TOKEN_ISSUER,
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

/// A verified license that lets this installation be white-labelled.
fn white_label_license() -> Result<Arc<LicenseProvider>, Box<dyn std::error::Error>> {
    use aws_lc_rs::rand::SystemRandom;
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};

    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|_| "pkcs8")?;
    let key_pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|_| "key pair")?;
    let public: [u8; 32] = key_pair.public_key().as_ref().try_into()?;
    let mut ring = TrustedLicenseKeyRing::empty();
    ring.insert_verified_pem(
        &compute_ed25519_jwk_thumbprint(&public),
        &encode_ed25519_spki_pem(&public),
    )?;
    let now = Utc::now();
    let (_, token) = issue_license_token(
        &key_pair,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: "f3".to_string(),
            license_key: "F3-KEY".to_string(),
            company_name: "Acme".to_string(),
            user_limit: None,
            is_evaluation: false,
            features: vec!["*".to_string()],
            exp: (now + ChronoDuration::days(30)).timestamp(),
            iat: Some(now.timestamp()),
            instance_id: None,
            environment: None,
            can_be_white_labelled: Some(true),
        },
    )?;
    Ok(Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
            db_token: Some(token),
            ..Default::default()
        })),
        ring,
    )))
}

const ADMIN: (&str, &str) = ("x-master-admin", "true");

fn image_data_url(mime: &str, bytes: &[u8]) -> String {
    format!("data:{mime};base64,{}", BASE64_STD.encode(bytes))
}

/// Branding is invisible (404) without a white-label license, to everyone;
/// with one, only master admins read or change the settings, every image is
/// checked again when stored and when served, and each image route serves
/// its own image.
#[tokio::test]
async fn branding_routes_hide_check_and_serve() -> TestResult {
    let png = b"\x89PNG\r\n\x1a\nrest";
    let jpeg = b"\xff\xd8\xffrest";
    let gif = b"GIF89arest";
    let webp = b"RIFF\x00\x00\x00\x00WEBPrest";
    for (bytes, mime) in [
        (&png[..], "image/png"),
        (jpeg, "image/jpeg"),
        (gif, "image/gif"),
        (webp, "image/webp"),
    ] {
        let image = validate_branding_image_data_url(
            &image_data_url("application/octet-stream", bytes),
            false,
        )?;
        assert_eq!(image.canonical_data_url, image_data_url(mime, bytes));
        assert_eq!(image.kind.content_disposition(), "inline");
    }
    for refused in [
        "data:image/png;base64",
        "data:image/png;base64,*not base64*",
    ] {
        assert!(
            validate_branding_image_data_url(refused, false).is_err(),
            "{refused}"
        );
    }

    // Without a white-label license every branding route is a plain 404.
    let hidden = build_governance_api_router(gov_state(trial_license(), false));
    for (method, uri) in [
        (Method::GET, "/branding/settings"),
        (Method::PUT, "/branding/settings"),
        (Method::GET, "/branding/logo"),
    ] {
        let (status, _, body) = send(&hidden, request(method, uri, &[ADMIN], "{}")?).await?;
        assert_eq!(
            (status, body),
            (StatusCode::NOT_FOUND, json!("Not Found")),
            "{uri}"
        );
    }

    let state = gov_state(white_label_license()?, false);
    let router = build_governance_api_router(Arc::clone(&state));
    let (status, _, _) = send(&router, request(Method::GET, "/branding/logo", &[], "")?).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    for method in [Method::GET, Method::PUT] {
        let (status, _, _) =
            send(&router, request(method, "/branding/settings", &[], "{}")?).await?;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    let (status, _, body) = send(
        &router,
        request(Method::PUT, "/branding/settings", &[ADMIN], "not json")?,
    )
    .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid branding settings JSON" })
        )
    );
    for field in ["logoDataUrl", "darkLogoDataUrl", "faviconDataUrl"] {
        let body = json!({ field: "data:image/png;base64,AAAA" }).to_string();
        let (status, _, answer) = send(
            &router,
            request(Method::PUT, "/branding/settings", &[ADMIN], &body)?,
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}");
        assert_eq!(
            answer["error"],
            json!("invalid branding image: unrecognized image magic bytes"),
            "{field}"
        );
    }
    let (status, _, saved) = send(
        &router,
        request(
            Method::PUT,
            "/branding/settings",
            &[ADMIN],
            &json!({ "productName": "Acme" }).to_string(),
        )?,
    )
    .await?;
    assert_eq!(
        (status, &saved["productName"], &saved["logoDataUrl"]),
        (StatusCode::OK, &json!("Acme"), &Value::Null)
    );
    let (status, _, _) = send(&router, request(Method::GET, "/branding/logo", &[], "")?).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let ico = b"\x00\x00\x01\x00\x01\x00rest";
    let settings = json!({
        "productName": "Acme",
        "logoDataUrl": image_data_url("image/png", png),
        "darkLogoDataUrl": image_data_url("image/gif", gif),
        "faviconDataUrl": image_data_url("image/x-icon", ico),
    });
    let (status, _, _) = send(
        &router,
        request(
            Method::PUT,
            "/branding/settings",
            &[ADMIN],
            &settings.to_string(),
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _, read) = send(
        &router,
        request(Method::GET, "/branding/settings", &[ADMIN], "")?,
    )
    .await?;
    assert_eq!((status, read), (StatusCode::OK, settings));
    for (uri, mime, bytes) in [
        ("/branding/logo", "image/png", &png[..]),
        ("/branding/dark-logo", "image/gif", gif),
        ("/branding/favicon", "image/x-icon", ico),
    ] {
        let response = router
            .clone()
            .oneshot(request(Method::GET, uri, &[], "")?)
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some(mime)
        );
        assert_eq!(
            response.into_body().collect().await?.to_bytes().as_ref(),
            bytes,
            "{uri}"
        );
    }
    // A stored image that no longer passes the checks is not served.
    state.branding.write().logo_data_url = Some("data:image/png;base64,AAAA".to_string());
    let (status, _, _) = send(&router, request(Method::GET, "/branding/logo", &[], "")?).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    Ok(())
}

/// The audit export routes: project routes need the Audit Logs feature and a
/// project; instance routes need a master admin (and, to test, the feature).
#[tokio::test]
async fn audit_export_routes_check_feature_project_and_admin() -> TestResult {
    let router = build_governance_api_router(gov_state(trial_license(), false));
    let lapsed = build_governance_api_router(gov_state(lapsed_license(), false));
    let project = ("projectid", "project-a");
    for (router, uri, headers, status) in [
        (
            &lapsed,
            "/audit-log-export/test",
            &[project][..],
            StatusCode::FORBIDDEN,
        ),
        (
            &router,
            "/audit-log-export/test",
            &[],
            StatusCode::UNAUTHORIZED,
        ),
        (
            &router,
            "/audit-log-export/test",
            &[project],
            StatusCode::OK,
        ),
        (
            &lapsed,
            "/audit-log-export/entries-lost-at",
            &[project],
            StatusCode::FORBIDDEN,
        ),
        (
            &router,
            "/audit-log-export/instance/test",
            &[],
            StatusCode::FORBIDDEN,
        ),
        (
            &lapsed,
            "/audit-log-export/instance/test",
            &[ADMIN],
            StatusCode::FORBIDDEN,
        ),
        (
            &router,
            "/audit-log-export/instance/test",
            &[ADMIN],
            StatusCode::OK,
        ),
        (
            &router,
            "/audit-log-export/instance/entries-lost-at",
            &[],
            StatusCode::FORBIDDEN,
        ),
    ] {
        let (got, _, _) = send(router, request(Method::POST, uri, headers, "{}")?).await?;
        assert_eq!(got, status, "{uri} {headers:?}");
    }
    Ok(())
}

/// Team compliance answers only the caller's own project's teams, to a
/// signed-in user, and only while the feature is licensed.
#[tokio::test]
async fn team_compliance_answers_only_the_callers_team() -> TestResult {
    let state = gov_state(trial_license(), false);
    let team = uuid::Uuid::new_v4();
    state.teams.write().insert(
        team,
        TeamComplianceRecord {
            team_id: team,
            project_id: "project-a".to_string(),
            compliant: false,
            non_compliant_members: 2,
        },
    );
    let router = build_governance_api_router(state);
    let lapsed = build_governance_api_router(gov_state(lapsed_license(), false));
    let uri = format!("/team/compliance-status/{team}");
    let user = ("x-user-id", "user-1");
    for (router, uri, headers, status) in [
        (
            &lapsed,
            uri.as_str(),
            &[("projectid", "project-a"), user][..],
            StatusCode::FORBIDDEN,
        ),
        (&router, uri.as_str(), &[user], StatusCode::UNAUTHORIZED),
        (
            &router,
            uri.as_str(),
            &[("projectid", "project-a")],
            StatusCode::UNAUTHORIZED,
        ),
        (
            &router,
            "/team/compliance-status/not-a-uuid",
            &[("projectid", "project-a"), user],
            StatusCode::BAD_REQUEST,
        ),
        (
            &router,
            uri.as_str(),
            &[("projectid", "project-b"), user],
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (got, _, _) = send(router, request(Method::GET, uri, headers, "")?).await?;
        assert_eq!(got, status, "{uri} {headers:?}");
    }
    let (status, _, body) = send(
        &router,
        request(Method::GET, &uri, &[("projectid", "project-a"), user], "")?,
    )
    .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::OK,
            json!({ "teamId": team.to_string(), "compliant": false, "nonCompliantMembers": 2 })
        )
    );
    Ok(())
}

/// Session length preview, help and support, backups and the custom
/// channel: each refuses who may not use it and answers who may.
#[tokio::test]
async fn admin_routes_refuse_and_answer() -> TestResult {
    let state = gov_state(trial_license(), false);
    state.active_sessions.write().extend([
        ("me".to_string(), 600),
        ("other".to_string(), 900),
        ("new".to_string(), 5),
    ]);
    let router = build_governance_api_router(Arc::clone(&state));
    let lapsed = build_governance_api_router(gov_state(lapsed_license(), false));
    let preview = json!({ "sessionLengthInMinutes": 60 }).to_string();
    for (router, method, uri, headers, body, status) in [
        (
            &router,
            Method::POST,
            "/session-length/preview",
            &[][..],
            preview.as_str(),
            StatusCode::FORBIDDEN,
        ),
        (
            &lapsed,
            Method::POST,
            "/session-length/preview",
            &[ADMIN],
            preview.as_str(),
            StatusCode::FORBIDDEN,
        ),
        (
            &router,
            Method::GET,
            "/global-config/help-and-support/links",
            &[],
            "",
            StatusCode::UNAUTHORIZED,
        ),
        (
            &router,
            Method::GET,
            "/global-config/help-and-support",
            &[],
            "",
            StatusCode::FORBIDDEN,
        ),
        (
            &router,
            Method::POST,
            "/global-config/help-and-support",
            &[],
            "{}",
            StatusCode::FORBIDDEN,
        ),
        (
            &lapsed,
            Method::POST,
            "/global-config/help-and-support",
            &[ADMIN],
            "{}",
            StatusCode::FORBIDDEN,
        ),
        (
            &router,
            Method::GET,
            "/backup/overview",
            &[],
            "",
            StatusCode::FORBIDDEN,
        ),
        (
            &router,
            Method::POST,
            "/backup/run-now",
            &[],
            "",
            StatusCode::FORBIDDEN,
        ),
        (
            &lapsed,
            Method::POST,
            "/backup/run-now",
            &[ADMIN],
            "",
            StatusCode::FORBIDDEN,
        ),
        (
            &router,
            Method::POST,
            "/backup/test",
            &[],
            "",
            StatusCode::FORBIDDEN,
        ),
        (
            &lapsed,
            Method::POST,
            "/backup/restore",
            &[ADMIN],
            "",
            StatusCode::FORBIDDEN,
        ),
        (
            &router,
            Method::POST,
            "/backup/find",
            &[],
            "",
            StatusCode::FORBIDDEN,
        ),
        (
            &router,
            Method::POST,
            "/custom-channel/send",
            &[("clusterkey", "wrong")],
            "{}",
            StatusCode::UNAUTHORIZED,
        ),
    ] {
        let mut all: Vec<(&str, &str)> = headers.to_vec();
        all.push(("content-type", "application/json"));
        let (got, _, _) = send(router, request(method.clone(), uri, &all, body)?).await?;
        assert_eq!(got, status, "{method} {uri} {headers:?}");
    }

    let json_admin = [
        ADMIN,
        ("content-type", "application/json"),
        ("x-user-id", "me"),
    ];
    let (_, _, previewed) = send(
        &router,
        request(
            Method::POST,
            "/session-length/preview",
            &json_admin,
            &preview,
        )?,
    )
    .await?;
    assert_eq!(
        previewed,
        json!({ "peopleSignedOut": 2, "includesYou": true })
    );
    let (_, _, links) = send(
        &lapsed,
        request(
            Method::GET,
            "/global-config/help-and-support/links",
            &[("x-user-id", "me")],
            "",
        )?,
    )
    .await?;
    assert_eq!(links, json!({}));
    let (_, _, run) = send(
        &router,
        request(Method::POST, "/backup/run-now", &json_admin, "")?,
    )
    .await?;
    let (_, _, found) = send(
        &router,
        request(Method::POST, "/backup/find", &json_admin, "")?,
    )
    .await?;
    assert_eq!(found, json!({ "backups": [run] }));

    // A shipped secret authenticates nobody, even when presented.
    let mut shipped = gov_state(trial_license(), false);
    if let Some(s) = Arc::get_mut(&mut shipped) {
        s.internal_service_secret = "please-change-this-secret".to_string();
    }
    let (status, _, _) = send(
        &build_governance_api_router(shipped),
        request(
            Method::POST,
            "/custom-channel/send",
            &[
                ("clusterkey", "please-change-this-secret"),
                ("content-type", "application/json"),
            ],
            "{}",
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    Ok(())
}

/// Every AdminHealth route answers master admins while Instance Health is
/// licensed, and nobody else.
#[tokio::test]
async fn admin_health_routes_need_an_admin_and_the_feature() -> TestResult {
    let router = build_admin_health_router(gov_state(trial_license(), false));
    let lapsed = build_admin_health_router(gov_state(lapsed_license(), false));
    for (method, uri) in [
        (Method::GET, "/overview"),
        (Method::GET, "/queues"),
        (Method::GET, "/redis"),
        (Method::GET, "/queues/email/failed-jobs"),
        (Method::GET, "/clickhouse-cluster"),
        (Method::GET, "/clickhouse-telemetry-ingestion"),
        (Method::GET, "/clickhouse-telemetry-ingestion-by-project"),
        (Method::GET, "/postgres-cluster"),
        (Method::POST, "/query/postgres"),
    ] {
        let json = ("content-type", "application/json");
        let query = json!({ "query": "SELECT 1" }).to_string();
        let (status, _, _) = send(&router, request(method.clone(), uri, &[json], &query)?).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
        let (status, _, _) = send(
            &lapsed,
            request(method.clone(), uri, &[ADMIN, json], &query)?,
        )
        .await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
    }
    Ok(())
}

struct BrokenLock;

#[async_trait::async_trait]
impl ou_cache::DistributedLock for BrokenLock {
    async fn acquire(
        &self,
        _: &str,
        _: std::time::Duration,
    ) -> Result<Option<ou_cache::LockLease>, ou_cache::CacheError> {
        Err(ou_cache::CacheError::Backend("valkey is down".to_string()))
    }
    async fn release(&self, _: &ou_cache::LockLease) -> Result<bool, ou_cache::CacheError> {
        Ok(false)
    }
}

fn entry(id: &str, created_at: chrono::DateTime<Utc>) -> AuditLogEntry {
    AuditLogEntry {
        id: id.to_string(),
        project_id: Some("project-a".to_string()),
        action: "create".to_string(),
        table_name: "Monitor".to_string(),
        payload: json!({}),
        created_at,
        retention_date: created_at + ChronoDuration::days(90),
    }
}

/// An export tick: nothing while another node holds the lock or the lock
/// store is down; nothing when no entry has settled; a delivery that keeps
/// failing counts as one failure and starts (once) the failing streak; one
/// that succeeds ends it and moves the cursor past what it sent.
#[tokio::test]
async fn audit_export_ticks_deliver_retry_and_move_on() -> TestResult {
    let now = Utc::now();
    let older = now - ChronoDuration::minutes(10);
    let entries = vec![entry("b", older), entry("a", older), entry("c", now)];
    let mut cfg = AuditLogExportConfig {
        id: "export-1".to_string(),
        destination: AuditExportDestinationKind::Webhook,
        batch_size: 10,
        cursor: None,
        cursor_generation: 0,
        consecutive_failures: 0,
        failing_since: None,
    };
    assert_eq!(cfg.retry_backoff_minutes(), 0);
    let fail = std::cell::Cell::new(true);
    let sent = std::cell::RefCell::new(Vec::new());
    let mut deliver = |batch_id: &str, batch: &[AuditLogEntry]| {
        sent.borrow_mut().push((
            batch_id.to_string(),
            batch.iter().map(|e| e.id.clone()).collect::<Vec<_>>(),
        ));
        if fail.get() {
            Err("503".to_string())
        } else {
            Ok(())
        }
    };

    let error = run_audit_export_tick(&BrokenLock, &mut cfg, &entries, now, &mut deliver).await;
    assert_eq!(
        error,
        Err("cache backend error: valkey is down".to_string())
    );
    let lock = ou_cache::LocalCacheBackend::new(16);
    let held = ou_cache::DistributedLock::acquire(
        &lock,
        "audit-log-export:export-1",
        std::time::Duration::from_secs(60),
    )
    .await?
    .ok_or("lease")?;
    assert_eq!(
        run_audit_export_tick(&lock, &mut cfg, &entries, now, &mut deliver).await,
        Ok(None)
    );
    ou_cache::DistributedLock::release(&lock, &held).await?;
    assert_eq!(
        run_audit_export_tick(&lock, &mut cfg, &entries, older, &mut deliver).await,
        Ok(None)
    );
    assert!(sent.borrow().is_empty());

    for _ in 0..2 {
        assert_eq!(
            run_audit_export_tick(&lock, &mut cfg, &entries, now, &mut deliver).await,
            Err("503".to_string())
        );
    }
    assert_eq!(
        (cfg.consecutive_failures, cfg.failing_since),
        (2, Some(now))
    );
    assert_eq!(sent.borrow().len(), 6);
    fail.set(false);
    let batch_id = run_audit_export_tick(&lock, &mut cfg, &entries, now, &mut deliver).await?;
    assert_eq!(
        sent.borrow().last().map(|(_, ids)| ids.clone()),
        Some(vec!["a".to_string(), "b".to_string()])
    );
    assert_eq!(batch_id, sent.borrow().last().map(|(id, _)| id.clone()));
    assert_eq!((cfg.consecutive_failures, cfg.failing_since), (0, None));
    assert_eq!(
        cfg.cursor,
        Some(AuditExportCursor {
            created_at: older,
            id: "b".to_string()
        })
    );
    // The cursor only moves forward.
    assert!(!cfg.advance_cursor_cas(
        0,
        AuditExportCursor {
            created_at: older,
            id: "a".to_string()
        }
    ));
    assert!(cfg.advance_cursor_cas(
        0,
        AuditExportCursor {
            created_at: now,
            id: "c".to_string()
        }
    ));
    assert!(
        select_exportable_audit_batch(&entries, &cfg, now + ChronoDuration::minutes(5)).is_empty()
    );
    Ok(())
}

/// Secrets are redacted inside arrays too; Debug output names no secret.
#[test]
fn audit_payloads_and_state_keep_secrets_out() {
    assert_eq!(
        redact_audit_json(&json!([{ "password": "hunter2", "name": "a" }, 1])),
        json!([{ "password": "[REDACTED]", "name": "a" }, 1])
    );
    let state = gov_state(trial_license(), true);
    assert_eq!(
        format!("{state:?}"),
        "GovernanceApiState { is_billing_enabled: true }"
    );
}

/// Event handlers count with spaces before `=`; an `on…` word with no `=`
/// after it is no handler.
#[test]
fn event_handlers_are_found_with_spaces_before_the_equals() {
    assert!(!is_safe_svg(b"<svg onload  =\"x\"/>"));
    assert!(is_safe_svg(b"<svg><text> once upon a time</text></svg>"));
}
