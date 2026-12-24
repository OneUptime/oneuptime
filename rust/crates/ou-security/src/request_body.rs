//! A request's body as Node's App hands it to a route (`req.body`), its fields in the order they
//! were sent.
//!
//! [`read_body`] is what StartServer reads for every route: `application/json`, which is an object
//! or a list, and a form, its names read as qs reads them (`alert[name]=CPU`). A body of any other
//! type is `{}`. [`read_webhook_body`] is what the addresses that take whatever a team points at
//! them read besides (`WebhookRequestBody`): text, and JSON of an `application/*+json` type.

use crate::http_guards::{count_json_values, GzipBodyError, RequestBodyLimit};
use crate::qs::{parse_form, FormRefusal};
use axum::response::{IntoResponse, Response};
use axum::Json;
use encoding_rs::{Encoding, UTF_8};
use http::{header::CONTENT_TYPE, HeaderMap, StatusCode};
use ou_config::js;
use ou_config::js_json::{self, JsObject, JsValue};
use serde_json::json;
use std::borrow::Cow;
use thiserror::Error;

/// How many levels of objects and lists a body may nest: as many as `serde_json` reads of it
/// again, wherever it is handed on.
const JSON_LEVELS: usize = 127;

/// Why a body is refused, in the words its sender is told (`REQUEST_BODY_REFUSAL_MESSAGES`).
#[derive(Debug, Error, PartialEq, Eq)]
pub enum BodyRefusal {
    /// Not JSON, or JSON that is neither an object nor a list.
    #[error("The request body is not valid JSON, so this did not finish. Check the JSON, and that the Content-Type header names what the body is, then send the request again.")]
    NotJson,
    /// JSON of more values than the route reads.
    #[error(transparent)]
    TooManyValues(#[from] GzipBodyError),
    /// A form of more than 1,000 fields.
    #[error("The form sent has more fields than OneUptime reads in one request, so this did not finish. Send fewer fields at once, or send the body as JSON.")]
    TooManyFields,
    /// A form whose names nest deeper than 32 groups.
    #[error("The form sent nests its fields deeper than OneUptime reads, so this did not finish. Send it with fewer levels of nesting.")]
    TooDeep,
    /// JSON in a character set that is not known, or a form that is not in UTF-8.
    #[error("The request body is in a character set OneUptime does not read, so this did not finish. Send it in UTF-8.")]
    CharacterSet,
}

impl BodyRefusal {
    /// The status it is answered with.
    pub fn status(&self) -> StatusCode {
        match self {
            Self::NotJson | Self::TooDeep => StatusCode::BAD_REQUEST,
            Self::TooManyValues(_) | Self::TooManyFields => StatusCode::PAYLOAD_TOO_LARGE,
            Self::CharacterSet => StatusCode::UNSUPPORTED_MEDIA_TYPE,
        }
    }
}

impl From<FormRefusal> for BodyRefusal {
    fn from(refusal: FormRefusal) -> Self {
        match refusal {
            FormRefusal::TooManyFields => Self::TooManyFields,
            FormRefusal::TooDeep => Self::TooDeep,
        }
    }
}

impl IntoResponse for BodyRefusal {
    fn into_response(self) -> Response {
        let answer = Json(json!({ "error": self.to_string() }));
        (self.status(), answer).into_response()
    }
}

/// The `charset` a `Content-Type` names, in lower case (body-parser's `getCharset`).
pub fn charset_of(content_type: &str) -> Option<String> {
    content_type.split(';').skip(1).find_map(|parameter| {
        let (name, value) = parameter.split_once('=')?;
        name.trim().eq_ignore_ascii_case("charset").then(|| {
            let value = value.trim();
            let unquoted = value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .unwrap_or(value);
            unquoted.to_ascii_lowercase()
        })
    })
}

/// `text`, which its sender says is in `charset`. One in UTF-8 is often labelled `us-ascii` or
/// `iso-8859-1` all the same, and is read as what it is.
pub fn text_in(charset: Option<&str>, text: &[u8]) -> String {
    let named = charset.and_then(|charset| Encoding::for_label_no_replacement(charset.as_bytes()));
    let is_utf8 = std::str::from_utf8(text).is_ok();
    let encoding = match named {
        Some(encoding) if !(is_utf8 && encoding.is_single_byte()) => encoding,
        _ => UTF_8,
    };
    encoding.decode(text).0.into_owned()
}

/// What a `Content-Type` says of a body.
struct ContentType {
    media_type: String,
    /// The character set the body is in, `None` for one that is not known.
    encoding: Option<&'static Encoding>,
}

impl ContentType {
    fn of(headers: &HeaderMap) -> Self {
        let named = headers
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok());
        let named = named.unwrap_or_default();
        let media_type = named.split(';').next().unwrap_or_default();
        Self {
            media_type: media_type.trim().to_ascii_lowercase(),
            encoding: match charset_of(named).filter(|charset| !charset.is_empty()) {
                Some(charset) => Encoding::for_label_no_replacement(charset.as_bytes()),
                None => Some(UTF_8),
            },
        }
    }

    /// Whether [`read_webhook_body`] reads the body as text.
    fn is_text(&self) -> bool {
        self.media_type == "text/plain"
            || (self.media_type.starts_with("application/") && self.media_type.ends_with("+json"))
    }

    /// The body's text, without a byte order mark, `None` in a character set that is not known.
    fn text<'b>(&self, body: &'b [u8]) -> Option<Cow<'b, str>> {
        self.encoding.map(|encoding| encoding.decode(body).0)
    }
}

/// The type a request says its body is of, in lower case and without its parameters.
pub fn media_type_of(headers: &HeaderMap) -> String {
    ContentType::of(headers).media_type
}

/// The body of a request with these headers, of at most `limit`'s JSON values: `application/json`
/// and forms are read, a body of any other type is `{}`.
pub fn read_body(
    headers: &HeaderMap,
    body: &[u8],
    limit: RequestBodyLimit,
) -> Result<JsValue, BodyRefusal> {
    let sent = ContentType::of(headers);
    if body.is_empty() {
        return Ok(nothing());
    }
    match sent.media_type.as_str() {
        "application/json" => {
            let text = sent.text(body).ok_or(BodyRefusal::CharacterSet)?;
            count_json_values(text.as_bytes(), limit)?;
            object_or_list(&text).ok_or(BodyRefusal::NotJson)
        }
        "application/x-www-form-urlencoded" if sent.encoding == Some(UTF_8) => {
            Ok(JsValue::Object(parse_form(&String::from_utf8_lossy(body))?))
        }
        "application/x-www-form-urlencoded" => Err(BodyRefusal::CharacterSet),
        _ => Ok(nothing()),
    }
}

/// [`read_body`], for an address that takes whatever is sent to it: a body of `text/plain` or
/// `application/*+json` is the JSON object or list its text holds (how Amazon SNS posts JSON),
/// `{}` when it is blank or in a character set that is not known, or else the text.
pub fn read_webhook_body(
    headers: &HeaderMap,
    body: &[u8],
    limit: RequestBodyLimit,
) -> Result<JsValue, BodyRefusal> {
    let sent = ContentType::of(headers);
    if !sent.is_text() {
        return read_body(headers, body, limit);
    }
    let text = sent.text(body).unwrap_or_default();
    if js::trim(&text).is_empty() {
        return Ok(nothing());
    }
    let is_read = count_json_values(text.as_bytes(), limit).is_ok();
    let read = is_read.then(|| object_or_list(&text)).flatten();
    Ok(read.unwrap_or_else(|| JsValue::String(text.into_owned())))
}

fn nothing() -> JsValue {
    JsValue::Object(JsObject::new())
}

fn object_or_list(json: &str) -> Option<JsValue> {
    js_json::parse_levels(json, JSON_LEVELS).filter(JsValue::is_object_like)
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    const LIMIT: RequestBodyLimit = RequestBodyLimit::large();

    /// What a webhook's address reads of `body`, written as JSON, or the status and the words it
    /// is refused with.
    fn read(content_type: &'static str, body: &[u8]) -> Result<String, (u16, String)> {
        let named = HeaderValue::from_static(content_type);
        let headers = HeaderMap::from_iter([(CONTENT_TYPE, named)]);
        read_webhook_body(&headers, body, LIMIT)
            .map(|read| js_json::stringify(&read))
            .map_err(|refusal| (refusal.status().as_u16(), refusal.to_string()))
    }

    #[test]
    fn a_text_is_read_in_the_character_set_that_its_sender_names() {
        for (charset, text, expected) in [
            (None, "Störung".as_bytes(), "Störung"),
            (Some("utf-8"), b"St\xF6rung".as_slice(), "St\u{fffd}rung"),
            (Some("ISO-8859-1"), b"St\xF6rung".as_slice(), "Störung"),
            (Some("us-ascii"), "Störung".as_bytes(), "Störung"),
            (Some("iso-2022-jp"), b"\x1B$B>c32\x1B(B".as_slice(), "障害"),
            (Some("no-such-set"), b"down".as_slice(), "down"),
        ] {
            assert_eq!(text_in(charset, text), expected, "{charset:?}");
        }
    }

    #[test]
    fn a_body_is_read_as_its_content_type_says() {
        let form = "application/x-www-form-urlencoded";
        for (content_type, body, expected) in [
            (
                "application/json",
                r#"{"b":1.0,"a":[2]}"#,
                r#"{"b":1,"a":[2]}"#,
            ),
            ("Application/JSON; charset=UTF-8", "\u{feff}[1]", "[1]"),
            ("application/json", "", "{}"),
            (
                form,
                "alert[name]=CPU&alert[host]=web-1&tags[]=a&tags[]=b&x=1&x=2",
                r#"{"alert":{"name":"CPU","host":"web-1"},"tags":["a","b"],"x":["1","2"]}"#,
            ),
            (
                form,
                "a[__proto__][b]=1&__proto__=2&c=3",
                r#"{"a":{},"c":"3"}"#,
            ),
            (form, "", "{}"),
            (
                "text/plain",
                r#" {"Type":"Notification","A":1} "#,
                r#"{"Type":"Notification","A":1}"#,
            ),
            (
                "application/cloudevents+json",
                r#"{"id":"1"}"#,
                r#"{"id":"1"}"#,
            ),
            ("application/cloudevents+json", "42", r#""42""#),
            ("text/plain", "backup failed", r#""backup failed""#),
            ("text/plain", " \n", "{}"),
            ("text/html", "<p>hello</p>", "{}"),
            ("", r#"{"a":1}"#, "{}"),
        ] {
            assert_eq!(
                read(content_type, body.as_bytes()),
                Ok(expected.to_string()),
                "{content_type}: {body}"
            );
        }
    }

    #[test]
    fn a_body_is_read_in_its_character_set() {
        for (content_type, body, expected) in [
            (
                "text/plain; charset=iso-8859-1",
                b"caf\xe9".as_slice(),
                r#""café""#,
            ),
            (
                "text/plain;charset=\"ISO-8859-1\"",
                b"[\"caf\xe9\"]",
                r#"["café"]"#,
            ),
            (
                "application/x+json; charset=windows-1251",
                b"\xc4\xe0",
                r#""Да""#,
            ),
            (
                "application/json; charset=iso-8859-1",
                b"[\"caf\xe9\"]",
                r#"["café"]"#,
            ),
            // One that is not known: as an empty body, as before.
            ("text/plain; charset=klingon", b"backup failed", "{}"),
        ] {
            assert_eq!(
                read(content_type, body),
                Ok(expected.to_string()),
                "{content_type}"
            );
        }
        let status = |read: Result<String, (u16, String)>| read.map_err(|(status, _)| status);
        assert_eq!(
            status(read("application/json; charset=klingon", b"{}")),
            Err(415)
        );
        let form = "application/x-www-form-urlencoded; charset=iso-8859-1";
        assert_eq!(status(read(form, b"a=caf%E9")), Err(415));
    }

    #[test]
    fn what_cannot_be_read_is_refused_in_nodes_words() {
        let not_json = "The request body is not valid JSON, so this did not finish. Check the JSON, and that the Content-Type header names what the body is, then send the request again.";
        for body in ["{bad", "42", "\"text\"", "null", "  ", "{} {}"] {
            assert_eq!(
                read("application/json", body.as_bytes()),
                Err((400, not_json.to_string())),
                "{body}"
            );
        }
        let nested = |levels: usize| "[".repeat(levels) + &"]".repeat(levels);
        assert!(serde_json::from_str::<serde_json::Value>(&nested(JSON_LEVELS)).is_ok());
        assert_eq!(
            read("application/json", nested(JSON_LEVELS).as_bytes()),
            Ok(nested(JSON_LEVELS))
        );
        assert!(read("application/json", nested(JSON_LEVELS + 1).as_bytes()).is_err());
        let form = "application/x-www-form-urlencoded";
        let refused = |body: &str| read(form, body.as_bytes()).map_err(|(status, _)| status);
        assert_eq!(refused(&"a=1&".repeat(1000)), Err(413));
        assert_eq!(refused(&format!("a{}=1", "[b]".repeat(33))), Err(400));
    }

    /// Counted before it is parsed: JSON past the limit is refused, and a text past it stays text.
    #[test]
    fn json_of_more_values_than_are_read_is_not_parsed() {
        let few = RequestBodyLimit { values: 3, ..LIMIT };
        let of = |content_type| {
            HeaderMap::from_iter([(CONTENT_TYPE, HeaderValue::from_static(content_type))])
        };
        let refusal = read_webhook_body(&of("application/json"), b"[1,2,3]", few);
        assert_eq!(
            refusal.map_err(|refusal| refusal.status().as_u16()),
            Err(413)
        );
        assert_eq!(
            read_webhook_body(&of("text/plain"), b"[1,2,3]", few),
            Ok(JsValue::String("[1,2,3]".to_string()))
        );
        assert!(read_webhook_body(&of("application/json"), b"[1,2]", few).is_ok());
    }
}
