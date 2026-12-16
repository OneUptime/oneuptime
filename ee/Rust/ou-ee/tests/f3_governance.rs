//! F3: governance routes and checks, pinned to what Node does
//! (`ee/Server/WhiteLabel`, `ee/Server/AuditLogExport`, `ee/Server/TeamCompliance`,
//! `ee/Server/SessionLength`, `ee/Server/HelpAndSupport`, `ee/Server/Backup`,
//! `ee/Server/CustomNotificationChannels`, `ee/Server/AdminHealth`).

#[path = "support/identity.rs"]
mod identity;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::Router;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::{tenant, Header, Identities};
use ou_ee::governance::{
    build_admin_health_router, build_governance_api_router, is_safe_svg, redact_audit_json,
    run_audit_export_tick, select_exportable_audit_batch, validate_branding_image_data_url,
    validate_readonly_query, AuditExportCursor, AuditExportDestinationKind, AuditLogEntry,
    AuditLogExportConfig, AuditLogRecorder, BrandingSettings, GovernanceApiState,
    HelpAndSupportSettings, SniffedImageKind, TeamComplianceRecord,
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

/// `getUserMiddleware`, `requireUserAuthentication` and
/// `UserMiddleware.AUTHENTICATION_REQUIRED_MESSAGE`: the refusal of nobody.
const AUTHENTICATION_REQUIRED: &str =
    "Authentication required. Please sign in to access this resource.";
/// `CommonAPI`: the refusal of someone who is no member of the project named.
const NOT_YOUR_PROJECTS_DATA: &str = "You are not authorized to access this project's data.";
/// `isAuthorizedMasterAdminMiddleware`'s refusals.
const ACCESS_TOKEN_REQUIRED: &str = "Unauthorized: Access token is required.";
const ONLY_MASTER_ADMINS: &str = "Unauthorized: Only master admins can perform this action.";
/// `getUserMiddleware`'s refusal of a session token it cannot use.
const INVALID_ACCESS_TOKEN: &str = "AccessToken is invalid or expired. Please refresh your token.";
/// A bearer token that is no session of anyone's.
const STALE_SESSION: Header = ("authorization", "Bearer no-longer-a-session");

/// The headers ou-ee once read as its caller, all claiming the most they can.
fn forged(project: &'static str) -> [Header; 4] {
    [
        ("x-master-admin", "true"),
        ("x-user-id", "a-user"),
        ("x-project-permissions", "ProjectOwner"),
        ("projectid", project),
    ]
}

/// Node reads a project export's `entriesLostAt` from that project's export
/// alone (`AuditLogExportEntriesLostAt.readProjectExport`), for a signed-in
/// member of it (`requireUserAuthentication`, `assertAuthenticatedProjectMember`):
/// a project never learns anything of another project's audit log, and nobody
/// learns anything. The instance route, for master admins, covers every entry.
#[tokio::test]
async fn entries_lost_at_reads_only_the_callers_project() -> TestResult {
    let state = gov_state(trial_license(), false);
    let ids = Identities::new();
    let (project_a, project_b, project_c) = (ids.project(), ids.project(), ids.project());
    let recorder = &state.audit_recorder;
    let now = Utc::now();
    recorder.set_project_retention_days(project_a, 30);
    recorder.set_project_retention_days(project_b, 1);
    let a = recorder.record(Some(project_a.into()), "create", "Monitor", &json!({}), now);
    let b = recorder.record(Some(project_b.into()), "create", "Monitor", &json!({}), now);
    recorder.record(None, "update", "GlobalConfig", &json!({}), now);
    let router = build_governance_api_router(Arc::clone(&state), ids.auth());
    let lost_at = "/audit-log-export/entries-lost-at";
    let member_of_a = ids.member(project_a, &[])?;
    let member_of_c = ids.member(project_c, &["ProjectOwner"])?;

    let (status, _, body) = send(
        &router,
        request(
            Method::POST,
            lost_at,
            &[member_of_a, tenant(project_a)],
            "{}",
        )?,
    )
    .await?;
    assert_eq!(
        (status, &body["entriesLostAt"]),
        (StatusCode::OK, &json!(a.retention_date))
    );
    let (status, _, body) = send(
        &router,
        request(
            Method::POST,
            lost_at,
            &[member_of_c, tenant(project_c)],
            "{}",
        )?,
    )
    .await?;
    assert_eq!(
        (status, &body["entriesLostAt"]),
        (StatusCode::OK, &Value::Null)
    );
    // Nobody is told anything, whatever headers they write.
    for headers in [&[tenant(project_a)][..], &forged(project_a)[..]] {
        let (status, _, body) =
            send(&router, request(Method::POST, lost_at, headers, "{}")?).await?;
        assert_eq!(
            (status, body),
            (
                StatusCode::UNAUTHORIZED,
                json!({ "message": AUTHENTICATION_REQUIRED })
            ),
            "{headers:?}"
        );
    }
    // A member of one project asks of another's in vain.
    let (status, _, body) = send(
        &router,
        request(
            Method::POST,
            lost_at,
            &[member_of_a, tenant(project_b)],
            "{}",
        )?,
    )
    .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "error": NOT_YOUR_PROJECTS_DATA })
        )
    );
    // A project's API key is no member: the route is a person's.
    let key = ids.project_api_key(project_a, &["ProjectOwner"])?;
    let (status, _, _) = send(
        &router,
        request(Method::POST, lost_at, &[key, tenant(project_a)], "{}")?,
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _, body) = send(
        &router,
        request(Method::POST, lost_at, &[member_of_a], "{}")?,
    )
    .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "Project ID is required" })
        )
    );

    let instance = "/audit-log-export/instance/entries-lost-at";
    let (status, _, body) = send(
        &router,
        request(Method::POST, instance, &[ids.master_admin()?], "{}")?,
    )
    .await?;
    assert_eq!(
        (status, &body["entriesLostAt"]),
        (StatusCode::OK, &json!(b.retention_date))
    );
    let (status, _, body) = send(
        &router,
        request(Method::POST, instance, &forged(project_a), "{}")?,
    )
    .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::UNAUTHORIZED,
            json!({ "message": ACCESS_TOKEN_REQUIRED })
        )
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

/// Node's `isUnsafeSvg` (`WhiteLabelImages.ts`, #13906) reads an element by
/// its name after any namespace prefix, and a value with its character
/// references read as the characters they stand for, a link without the tabs
/// and line breaks a URL parser drops: the same SVGs as Node's tests.
#[test]
fn svgs_that_hide_a_script_behind_a_prefix_or_references_are_refused() -> TestResult {
    let svg = |inside: &str| {
        format!("<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:svg=\"http://www.w3.org/2000/svg\">{inside}</svg>")
    };
    for refused in [
        svg("<svg:script>alert(1)</svg:script>"),
        svg("<s:foreignObject><div>x</div></s:foreignObject>"),
        svg("<h:IFRAME src=\"x\"/>"),
        svg("<a href=\"jav&#x61;script:alert(1)\"><rect/></a>"),
        svg("<a href=\"&#106;&#0000097;vascript:alert(1)\"><rect/></a>"),
        svg("<a href=\"JAVASCRIPT&#X3A;alert(1)\"><rect/></a>"),
        svg("<a href=\"jav&#x61script:alert(1)\"><rect/></a>"),
        svg("<a href=\"java&#9;script:alert(1)\"><rect/></a>"),
        svg("<a href=\"java\nscript:alert(1)\"><rect/></a>"),
        svg("<a href=\"data&#58;text/html,x\"/>"),
    ] {
        assert!(!is_safe_svg(refused.as_bytes()), "{refused}");
        assert!(
            validate_branding_image_data_url(&svg_data_url(&refused), false).is_err(),
            "{refused}"
        );
    }
    for taken in [
        "<svg><text>&#169; 2026 &#x41;cme&#160;on top</text></svg>",
        "<svg><text>&#xD800; &#1114112; &#; &#x; &#xffffffffff;</text></svg>",
        "<svg><text>a</text></svg:text></svg>",
        "<svg xmlns:svg=\"http://www.w3.org/2000/svg\"><svg:rect width=\"1\"/></svg>",
    ] {
        assert!(is_safe_svg(taken.as_bytes()), "{taken}");
    }
    assert_eq!(
        validate_branding_image_data_url(
            &svg_data_url("<svg><text>&#169; Acme</text></svg>"),
            false
        )?
        .kind,
        SniffedImageKind::Svg
    );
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
    let ids = Identities::new();
    let admin = ids.master_admin()?;
    let hidden = build_governance_api_router(gov_state(trial_license(), false), ids.auth());
    for (method, uri) in [
        (Method::GET, "/branding/settings"),
        (Method::PUT, "/branding/settings"),
        (Method::GET, "/branding/logo"),
    ] {
        let (status, _, body) = send(&hidden, request(method, uri, &[admin], "{}")?).await?;
        assert_eq!(
            (status, body),
            (StatusCode::NOT_FOUND, json!("Not Found")),
            "{uri}"
        );
    }

    let state = gov_state(white_label_license()?, false);
    let router = build_governance_api_router(Arc::clone(&state), ids.auth());
    let (status, _, _) = send(&router, request(Method::GET, "/branding/logo", &[], "")?).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // The settings are a signed-in master admin's (`isAuthorizedMasterAdminMiddleware`).
    let user = ids.user()?;
    for method in [Method::GET, Method::PUT] {
        for (headers, status, message) in [
            (&[][..], StatusCode::UNAUTHORIZED, ACCESS_TOKEN_REQUIRED),
            (
                &forged("a")[..],
                StatusCode::UNAUTHORIZED,
                ACCESS_TOKEN_REQUIRED,
            ),
            (
                &[user][..],
                StatusCode::UNPROCESSABLE_ENTITY,
                ONLY_MASTER_ADMINS,
            ),
        ] {
            let (got, _, body) = send(
                &router,
                request(method.clone(), "/branding/settings", headers, "{}")?,
            )
            .await?;
            assert_eq!((got, body), (status, json!({ "message": message })));
        }
    }
    let (status, _, body) = send(
        &router,
        request(Method::PUT, "/branding/settings", &[admin], "not json")?,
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
            request(Method::PUT, "/branding/settings", &[admin], &body)?,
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
            &[admin],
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
            &[admin],
            &settings.to_string(),
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _, read) = send(
        &router,
        request(Method::GET, "/branding/settings", &[admin], "")?,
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

/// The audit export routes: project routes need a signed-in member of the project
/// and, the Audit Logs feature; instance routes need a signed-in master admin (and,
/// to test, the feature).
#[tokio::test]
async fn audit_export_routes_check_feature_project_and_admin() -> TestResult {
    let ids = Identities::new();
    let router = build_governance_api_router(gov_state(trial_license(), false), ids.auth());
    let lapsed = build_governance_api_router(gov_state(lapsed_license(), false), ids.auth());
    let project = ids.project();
    let member = ids.member(project, &[])?;
    let admin = ids.master_admin()?;
    let user = ids.user()?;
    let forged = forged(project);
    for (router, uri, headers, status) in [
        (
            &lapsed,
            "/audit-log-export/test",
            &[member, tenant(project)][..],
            StatusCode::PAYMENT_REQUIRED,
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
            &forged,
            StatusCode::UNAUTHORIZED,
        ),
        (
            &router,
            "/audit-log-export/test",
            &[user, tenant(project)],
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            &router,
            "/audit-log-export/test",
            &[member, tenant(project)],
            StatusCode::OK,
        ),
        (
            &lapsed,
            "/audit-log-export/entries-lost-at",
            &[member, tenant(project)],
            StatusCode::PAYMENT_REQUIRED,
        ),
        (
            &router,
            "/audit-log-export/instance/test",
            &[],
            StatusCode::UNAUTHORIZED,
        ),
        (
            &router,
            "/audit-log-export/instance/test",
            &forged,
            StatusCode::UNAUTHORIZED,
        ),
        (
            &router,
            "/audit-log-export/instance/test",
            &[user],
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            &lapsed,
            "/audit-log-export/instance/test",
            &[admin],
            StatusCode::PAYMENT_REQUIRED,
        ),
        (
            &router,
            "/audit-log-export/instance/test",
            &[admin],
            StatusCode::OK,
        ),
        (
            &router,
            "/audit-log-export/instance/entries-lost-at",
            &[],
            StatusCode::UNAUTHORIZED,
        ),
        // The admin's request is then read as any request is (`getUserMiddleware`).
        (
            &router,
            "/audit-log-export/instance/entries-lost-at",
            &[admin, ("tenantid", "not-a-project")],
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (got, _, _) = send(router, request(Method::POST, uri, headers, "{}")?).await?;
        assert_eq!(got, status, "{uri} {headers:?}");
    }
    Ok(())
}

/// Team compliance answers only the caller's own project's teams, to a signed-in
/// member of the project (`getUserMiddleware`, `assertAuthenticatedProjectMember`),
/// whatever the license says: reading it is runtime behaviour, not configuration.
#[tokio::test]
async fn team_compliance_answers_only_the_callers_team() -> TestResult {
    let ids = Identities::new();
    let (project_a, project_b) = (ids.project(), ids.project());
    let team = uuid::Uuid::new_v4();
    let record = TeamComplianceRecord {
        team_id: team,
        project_id: project_a.to_string(),
        compliant: false,
        non_compliant_members: 2,
    };
    let state = gov_state(trial_license(), false);
    state.teams.write().insert(team, record.clone());
    let lapsed_state = gov_state(lapsed_license(), false);
    lapsed_state.teams.write().insert(team, record);
    let router = build_governance_api_router(state, ids.auth());
    let lapsed = build_governance_api_router(lapsed_state, ids.auth());
    let uri = format!("/team/compliance-status/{team}");
    let member_of_a = ids.member(project_a, &[])?;
    let member_of_b = ids.member(project_b, &["ProjectOwner"])?;
    let expected =
        json!({ "teamId": team.to_string(), "compliant": false, "nonCompliantMembers": 2 });
    for router in [&router, &lapsed] {
        let (status, _, body) = send(
            router,
            request(Method::GET, &uri, &[member_of_a, tenant(project_a)], "")?,
        )
        .await?;
        assert_eq!((status, body), (StatusCode::OK, expected.clone()));
    }
    let long = "x".repeat(79) + "\u{1F600}" + "tail";
    let unknown = format!("/team/compliance-status/{}", uuid::Uuid::new_v4());
    for (uri, headers, status, body) in [
        (
            uri.as_str(),
            &[tenant(project_a)][..],
            StatusCode::UNAUTHORIZED,
            json!({ "error": AUTHENTICATION_REQUIRED }),
        ),
        (
            uri.as_str(),
            &forged(project_a)[..],
            StatusCode::UNAUTHORIZED,
            json!({ "error": AUTHENTICATION_REQUIRED }),
        ),
        // A session token that no longer works is refused as the middleware refuses it.
        (
            uri.as_str(),
            &[STALE_SESSION, tenant(project_a)],
            StatusCode::UNAUTHORIZED,
            json!({ "message": INVALID_ACCESS_TOKEN }),
        ),
        (
            uri.as_str(),
            &[member_of_a],
            StatusCode::BAD_REQUEST,
            json!({ "error": "Project ID is required" }),
        ),
        (
            "/team/compliance-status/not-a-uuid",
            &[member_of_a, tenant(project_a)],
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid ID format: \"not-a-uuid\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\")." }),
        ),
        (
            &format!("/team/compliance-status/{long}"),
            &[member_of_a, tenant(project_a)],
            StatusCode::BAD_REQUEST,
            json!({ "error": format!("Invalid ID format: \"{}…\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\").", "x".repeat(79)) }),
        ),
        // Another project's team and a team that does not exist are refused alike.
        (
            uri.as_str(),
            &[member_of_b, tenant(project_b)],
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "error": NOT_YOUR_PROJECTS_DATA }),
        ),
        (
            unknown.as_str(),
            &[member_of_a, tenant(project_a)],
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "error": NOT_YOUR_PROJECTS_DATA }),
        ),
        // A member of B who names A is no member of A.
        (
            uri.as_str(),
            &[member_of_b, tenant(project_a)],
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "error": NOT_YOUR_PROJECTS_DATA }),
        ),
    ] {
        let (got, _, answer) = send(&router, request(Method::GET, uri, headers, "")?).await?;
        assert_eq!((got, answer), (status, body), "{uri} {headers:?}");
    }
    // A value of 80 units or fewer is repeated whole.
    let eighty = "y".repeat(80);
    let (_, _, answer) = send(
        &router,
        request(
            Method::GET,
            &format!("/team/compliance-status/{eighty}"),
            &[member_of_a, tenant(project_a)],
            "",
        )?,
    )
    .await?;
    assert_eq!(
        answer["error"],
        json!(format!("Invalid ID format: \"{eighty}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\")."))
    );
    Ok(())
}

/// Session length preview, help and support, backups and the custom
/// channel: each refuses who may not use it and answers who may.
#[tokio::test]
async fn admin_routes_refuse_and_answer() -> TestResult {
    let ids = Identities::new();
    let me = uuid::Uuid::new_v4().to_string();
    let admin = ids.session_of(&me, true)?;
    let user = ids.user()?;
    let master_key = ids.master_api_key();
    let project = ids.project();
    let project_key = ids.project_api_key(project, &["ProjectOwner"])?;
    let state = gov_state(trial_license(), false);
    state.active_sessions.write().extend([
        (me.clone(), 600),
        ("other".to_string(), 900),
        ("new".to_string(), 5),
    ]);
    let router = build_governance_api_router(Arc::clone(&state), ids.auth());
    let lapsed = build_governance_api_router(gov_state(lapsed_license(), false), ids.auth());
    let preview = json!({ "sessionLengthInMinutes": 60 }).to_string();
    let forged = forged(project);
    for (router, method, uri, headers, body, status) in [
        (
            &router,
            Method::POST,
            "/session-length/preview",
            &[][..],
            preview.as_str(),
            StatusCode::UNAUTHORIZED,
        ),
        (
            &router,
            Method::POST,
            "/session-length/preview",
            &forged,
            preview.as_str(),
            StatusCode::UNAUTHORIZED,
        ),
        (
            &router,
            Method::POST,
            "/session-length/preview",
            &[user],
            preview.as_str(),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            &lapsed,
            Method::POST,
            "/session-length/preview",
            &[admin],
            preview.as_str(),
            StatusCode::PAYMENT_REQUIRED,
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
            "/global-config/help-and-support/links",
            &forged,
            "",
            StatusCode::UNAUTHORIZED,
        ),
        (
            &router,
            Method::GET,
            "/global-config/help-and-support",
            &[],
            "",
            StatusCode::UNAUTHORIZED,
        ),
        (
            &router,
            Method::GET,
            "/global-config/help-and-support",
            &forged,
            "",
            StatusCode::UNAUTHORIZED,
        ),
        (
            &router,
            Method::GET,
            "/global-config/help-and-support",
            &[user],
            "",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        // The master API key reads the settings; a project's key is no master key.
        (
            &router,
            Method::GET,
            "/global-config/help-and-support",
            &[master_key],
            "",
            StatusCode::OK,
        ),
        (
            &router,
            Method::GET,
            "/global-config/help-and-support",
            &[project_key],
            "",
            StatusCode::UNAUTHORIZED,
        ),
        (
            &router,
            Method::GET,
            "/global-config/help-and-support",
            &[admin],
            "",
            StatusCode::OK,
        ),
        (
            &router,
            Method::POST,
            "/global-config/help-and-support",
            &[],
            "{}",
            StatusCode::UNAUTHORIZED,
        ),
        // Changing them takes a master admin's session: never the key.
        (
            &router,
            Method::POST,
            "/global-config/help-and-support",
            &[master_key],
            "{}",
            StatusCode::UNAUTHORIZED,
        ),
        (
            &router,
            Method::POST,
            "/global-config/help-and-support",
            &forged,
            "{}",
            StatusCode::UNAUTHORIZED,
        ),
        (
            &lapsed,
            Method::POST,
            "/global-config/help-and-support",
            &[admin],
            "{}",
            StatusCode::PAYMENT_REQUIRED,
        ),
        (
            &router,
            Method::GET,
            "/backup/overview",
            &[],
            "",
            StatusCode::UNAUTHORIZED,
        ),
        (
            &router,
            Method::GET,
            "/backup/overview",
            &forged,
            "",
            StatusCode::UNAUTHORIZED,
        ),
        (
            &router,
            Method::GET,
            "/backup/overview",
            &[user],
            "",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            &router,
            Method::GET,
            "/backup/overview",
            &[admin],
            "",
            StatusCode::OK,
        ),
        (
            &router,
            Method::POST,
            "/backup/run-now",
            &forged,
            "",
            StatusCode::UNAUTHORIZED,
        ),
        (
            &lapsed,
            Method::POST,
            "/backup/run-now",
            &[admin],
            "",
            StatusCode::PAYMENT_REQUIRED,
        ),
        (
            &router,
            Method::POST,
            "/backup/test",
            &forged,
            "",
            StatusCode::UNAUTHORIZED,
        ),
        (
            &router,
            Method::POST,
            "/backup/test",
            &[admin],
            "",
            StatusCode::OK,
        ),
        (
            &lapsed,
            Method::POST,
            "/backup/restore",
            &[admin],
            "",
            StatusCode::PAYMENT_REQUIRED,
        ),
        (
            &router,
            Method::POST,
            "/backup/find",
            &forged,
            "",
            StatusCode::UNAUTHORIZED,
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
        let mut all: Vec<Header> = headers.to_vec();
        all.push(("content-type", "application/json"));
        let (got, _, _) = send(router, request(method.clone(), uri, &all, body)?).await?;
        assert_eq!(got, status, "{method} {uri} {headers:?}");
    }

    // The preview counts the admin's own session among those it would end.
    let json_admin = [admin, ("content-type", "application/json")];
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
    let (_, _, previewed) = send(
        &router,
        request(
            Method::POST,
            "/session-length/preview",
            &[ids.master_admin()?, ("content-type", "application/json")],
            &preview,
        )?,
    )
    .await?;
    assert_eq!(
        previewed,
        json!({ "peopleSignedOut": 2, "includesYou": false })
    );
    // The help links are a person's: never an API key's, and nobody's.
    let (status, _, body) = send(
        &router,
        request(
            Method::GET,
            "/global-config/help-and-support/links",
            &[project_key, tenant(project)],
            "",
        )?,
    )
    .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "error": "Sign in to OneUptime as yourself to see where to get help." })
        )
    );
    let (status, _, body) = send(
        &router,
        request(
            Method::GET,
            "/global-config/help-and-support/links",
            &[],
            "",
        )?,
    )
    .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::UNAUTHORIZED,
            json!({ "error": AUTHENTICATION_REQUIRED })
        )
    );
    let (status, _, body) = send(
        &router,
        request(
            Method::GET,
            "/global-config/help-and-support/links",
            &[STALE_SESSION],
            "",
        )?,
    )
    .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::UNAUTHORIZED,
            json!({ "message": INVALID_ACCESS_TOKEN })
        )
    );
    let (status, _, links) = send(
        &router,
        request(
            Method::GET,
            "/global-config/help-and-support/links",
            &[user],
            "",
        )?,
    )
    .await?;
    assert_eq!(
        (status, links),
        (
            StatusCode::OK,
            json!({ "docsUrl": null, "supportUrl": null, "supportEmail": null })
        )
    );
    let (_, _, links) = send(
        &lapsed,
        request(
            Method::GET,
            "/global-config/help-and-support/links",
            &[user],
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
        &build_governance_api_router(shipped, ids.auth()),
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

/// Every AdminHealth dashboard answers master admins and the master API key while
/// Instance Health is licensed, and nobody else; the query console answers a
/// master admin's session only.
#[tokio::test]
async fn admin_health_routes_need_an_admin_and_the_feature() -> TestResult {
    let ids = Identities::new();
    let router = build_admin_health_router(gov_state(trial_license(), false), ids.auth());
    let lapsed = build_admin_health_router(gov_state(lapsed_license(), false), ids.auth());
    let admin = ids.master_admin()?;
    let user = ids.user()?;
    let master_key = ids.master_api_key();
    let project = ids.project();
    let project_key = ids.project_api_key(project, &["ProjectOwner"])?;
    let json = ("content-type", "application/json");
    let query = json!({ "query": "SELECT 1" }).to_string();
    for (method, uri, takes_the_key) in [
        (Method::GET, "/overview", true),
        (Method::GET, "/queues", true),
        (Method::GET, "/redis", true),
        (Method::GET, "/queues/email/failed-jobs", true),
        (Method::GET, "/clickhouse-cluster", true),
        (Method::GET, "/clickhouse-telemetry-ingestion", true),
        (
            Method::GET,
            "/clickhouse-telemetry-ingestion-by-project",
            true,
        ),
        (Method::GET, "/postgres-cluster", true),
        (Method::GET, "/postgres-activity", false),
        (Method::POST, "/query/postgres", false),
    ] {
        let key_answer = if takes_the_key {
            StatusCode::OK
        } else {
            StatusCode::UNAUTHORIZED
        };
        for (router, headers, status) in [
            (&router, &[json][..], StatusCode::UNAUTHORIZED),
            (
                &router,
                &[forged(project).as_slice(), &[json]].concat(),
                StatusCode::UNAUTHORIZED,
            ),
            (&router, &[user, json], StatusCode::UNPROCESSABLE_ENTITY),
            (&router, &[project_key, json], StatusCode::UNAUTHORIZED),
            // Repeated `apikey` lines name no key at all.
            (
                &router,
                &[master_key, master_key, json],
                StatusCode::UNAUTHORIZED,
            ),
            (
                &router,
                &[("apikey", "not-a-key"), json],
                StatusCode::UNAUTHORIZED,
            ),
            (
                &router,
                &[("apikey", "5a4e3c2b1d0f4e9a8b7c6d5e4f3a2b1c"), json],
                StatusCode::UNAUTHORIZED,
            ),
            (&router, &[master_key, json], key_answer),
            (&lapsed, &[admin, json], StatusCode::PAYMENT_REQUIRED),
            (&router, &[admin, json], StatusCode::OK),
        ] {
            let (got, _, _) = send(router, request(method.clone(), uri, headers, &query)?).await?;
            assert_eq!(got, status, "{uri} {headers:?}");
        }
    }

    // Defense-in-depth SQL validator covers comments (including PostgreSQL nested block comments),
    // quotes, quoted identifiers, escape strings, EXPLAIN ANALYZE, writable CTEs, stacked queries,
    // and side-effecting PG functions.
    assert!(validate_readonly_query("SELECT 'it''s fine' AS txt;").is_ok());
    assert!(validate_readonly_query("SELECT \"id\", \"a\"\"b\" FROM \"User\"").is_ok());
    assert!(validate_readonly_query("-- ok\n/* safe */ EXPLAIN SELECT 1").is_ok());
    assert!(validate_readonly_query("-- ok\rSELECT 1").is_ok());
    assert!(validate_readonly_query("SELECT 1 /* outer /* inner */ outer */").is_ok());
    assert!(validate_readonly_query("SELECT 4 / 2 /* nested /* a / b * c */ end */").is_ok());
    assert!(validate_readonly_query("SHOW server_version").is_ok());
    for bad in [
        "",
        "   -- comment only",
        "SELECT 1 --\r, pg_terminate_backend(1234)",
        "SELECT 1 --\r, pg_read_file('/etc/passwd')",
        "/* unterminated",
        "SELECT 1 /* outer /* inner */",
        "SELECT 1 /* /* */ ' */ , pg_terminate_backend(1234) -- '",
        "SELECT 1 /* /* */ ' */ , pg_read_file(chr(47)) -- '",
        "SELECT 'unterminated",
        "SELECT \"unterminated",
        "SELECT $$dollar$$",
        "SELECT 1; DROP TABLE \"User\"",
        "DELETE FROM \"User\"",
        "EXPLAIN ANALYZE SELECT 1",
        "EXPLAIN (ANALYSE) SELECT 1",
        "EXPLAIN ANALYZE DELETE FROM \"User\"",
        "EXPLAIN WITH d AS (DELETE FROM \"User\" RETURNING *) SELECT * FROM d",
        "SELECT pg_terminate_backend(1)",
        "SELECT \"pg_terminate_backend\"(1)",
        "SELECT \"PG_READ_FILE\"('/etc/passwd')",
        "SELECT setval('seq', 1)",
        "SELECT \"setval\"('seq', 1)",
        "SELECT E'a\\'', pg_terminate_backend(1), E'\\''",
        "SELECT e'escaped'",
        "SELECT U&\"\\0070g_terminate_backend\"(1)",
        "SELECT u&'unicode'",
    ] {
        assert!(
            validate_readonly_query(bad).is_err(),
            "should reject: {bad}"
        );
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
