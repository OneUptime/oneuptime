//! A SAML answer is read however its sender writes the base64 it travels in: in lines, as SAML's
//! bindings let it (3.5.4), without the padding at its end, or in the alphabet of addresses.
//! Whoever changes it is refused all the same.

use crate::common::{App, Idp, TestResult};
use axum::http::StatusCode;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE};
use base64::Engine as _;
use serde_json::Value;

/// `text` in lines of `width` characters, each but the last followed by `end`.
fn in_lines(text: &str, width: usize, end: &str) -> String {
    let lines: Vec<String> = text
        .as_bytes()
        .chunks(width)
        .map(|line| String::from_utf8_lossy(line).into_owned())
        .collect();
    lines.join(end)
}

/// The ways of writing an answer's base64 that identity providers use.
fn ways(xml: &str) -> [(&'static str, String); 7] {
    let line = STANDARD.encode(xml);
    [
        ("lines of 76 characters", in_lines(&line, 76, "\r\n")),
        ("lines of 64 characters", in_lines(&line, 64, "\n")),
        ("lines set in with tabs", in_lines(&line, 64, "\n\t\t")),
        ("a line break at its end", format!("{line}\r\n")),
        ("no padding", STANDARD_NO_PAD.encode(xml)),
        ("the alphabet of addresses", URL_SAFE.encode(xml)),
        ("one line", line),
    ]
}

/// Every kind of provider signs a person in with an answer written in each of these ways, and with
/// none that was changed on its way.
async fn an_answer_is_read_however_its_base64_is_written() -> TestResult {
    let app = App::new()?;
    app.knows("ada@example.com").await?;
    let idp = Idp::new()?;
    for place in app.seed_saml_of_every_kind(&idp) {
        let acs = &place.acs;
        for number in 0..7 {
            // An answer signs in once, so each way has one of its own. A line break behind the
            // document makes it a length that base64 pads.
            let mut xml = idp.response(&place.sp, "ada@example.com")?;
            while xml.len() % 3 != 1 {
                xml.push('\n');
            }
            let changed = xml.replacen("ada@example.com", "eve@example.com", 1);
            assert_ne!(changed, xml);
            let (way, text) = ways(&changed)[number].clone();
            let (status, _, _) = app.post_form(acs, &[("SAMLResponse", &text)]).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{acs}, changed, {way}");
            let (way, text) = ways(&xml)[number].clone();
            let (status, _, body) = app.post_form(acs, &[("SAMLResponse", &text)]).await?;
            let body = String::from_utf8_lossy(&body);
            assert_eq!(status, StatusCode::FOUND, "{acs}, {way}: {body}");
        }
        let (status, _, body) = app
            .post_form(acs, &[("SAMLResponse", "This is no base64!")])
            .await?;
        let body: Value = serde_json::from_slice(&body)?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{acs}");
        assert_eq!(body["message"], "Invalid base64 SAMLResponse.", "{acs}");
    }
    Ok(())
}

ou_auth::twin_tests!(an_answer_is_read_however_its_base64_is_written,);
