//! F3: governance routes and checks, pinned to what Node does
//! (`ee/Server/WhiteLabel`, `ee/Server/AuditLogExport`, `ee/Server/TeamCompliance`,
//! `ee/Server/SessionLength`, `ee/Server/HelpAndSupport`, `ee/Server/Backup`,
//! `ee/Server/CustomNotificationChannels`, `ee/Server/AdminHealth`).

use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use ou_ee::governance::{is_safe_svg, validate_branding_image_data_url, SniffedImageKind};

type TestResult = Result<(), Box<dyn std::error::Error>>;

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
