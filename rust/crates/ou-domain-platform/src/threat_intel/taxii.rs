//! A TAXII 2.1 collection's STIX objects, a page at a time (Node's `TaxiiClient`): the feed's
//! poll asks the collection's `/objects/` for its indicators added after the feed's cursor.
//!
//! A TAXII server's address is a project member's choice, so every request goes through the egress
//! guard: its addresses are checked and pinned, no redirect is followed, and the answer is capped
//! in size and time ([`ConnectorTransport`]).

use axum::http::Method;
use base64::Engine as _;
use ou_security::log_parsers::js::js_prefix;
use ou_security_connectors::transport::{HttpRequest, MAX_QUOTED_BODY_LENGTH};
use ou_security_connectors::ConnectorTransport;
use serde_json::{Map, Value};
use std::time::Duration;
use url::Url;

/// What a TAXII server is asked to answer in (`TAXII_MEDIA_TYPE`).
pub const TAXII_MEDIA_TYPE: &str = "application/taxii+json;version=2.1";
/// How long one page may take (`TAXII_REQUEST_TIMEOUT_IN_MS`).
pub const TAXII_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Where the newest object of a page was added (`TAXII_DATE_ADDED_LAST_HEADER`).
pub const DATE_ADDED_LAST_HEADER: &str = "x-taxii-date-added-last";
/// What the egress guard's refusals call the server (`targetLabel`).
const TARGET_LABEL: &str = "TAXII server";

/// One page of a collection's objects (`TaxiiObjectsPage`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ObjectsPage {
    /// Its STIX objects.
    pub objects: Vec<Map<String, Value>>,
    /// Whether more pages exist (`more`).
    pub more: bool,
    /// The token of the next page, when there is one (`next`).
    pub next: Option<String>,
    /// When the newest object of the page was added (`X-TAXII-Date-Added-Last`): the cursor the
    /// next poll reads from.
    pub date_added_last: Option<String>,
}

/// A collection the feed reads.
pub struct TaxiiClient<'a> {
    transport: &'a dyn ConnectorTransport,
    api_root_url: String,
    collection_id: String,
    api_token: Option<String>,
    basic_auth: Option<(String, String)>,
}

/// `validateApiRootUrl`.
///
/// # Errors
///
/// What is wrong with the address, in Node's words.
pub fn validate_api_root_url(url: &str) -> Result<(), String> {
    let parsed = Url::parse(url).map_err(|_| {
        "TAXII API root must be a valid URL, e.g. https://taxii.example.com/api1/".to_string()
    })?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return Err("TAXII API root must be an http(s) URL.".to_string());
    }
    if parsed.query().is_some_and(|query| !query.is_empty())
        || parsed
            .fragment()
            .is_some_and(|fragment| !fragment.is_empty())
    {
        return Err("TAXII API root must not carry a query string or fragment.".to_string());
    }
    Ok(())
}

/// `validateCollectionId`: a plain identifier, 1 to 256 of `A-Za-z0-9._~-`.
///
/// # Errors
///
/// What is wrong with it, in Node's words.
pub fn validate_collection_id(collection_id: &str) -> Result<(), String> {
    let is_plain = (1..=256).contains(&collection_id.len())
        && collection_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '~' | '-'));
    if is_plain {
        Ok(())
    } else {
        Err("Collection ID must be a plain TAXII collection identifier (letters, digits, dot, dash, underscore).".to_string())
    }
}

/// The token and the password are never printed.
impl std::fmt::Debug for TaxiiClient<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TaxiiClient")
            .field("api_root_url", &self.api_root_url)
            .field("collection_id", &self.collection_id)
            .finish_non_exhaustive()
    }
}

impl<'a> TaxiiClient<'a> {
    /// The collection `collection_id` under `api_root_url`, signed in to with the feed's token, or
    /// else its user name and password.
    ///
    /// # Errors
    ///
    /// An address or a collection that is not one.
    pub fn new(
        transport: &'a dyn ConnectorTransport,
        api_root_url: &str,
        collection_id: &str,
        api_token: Option<&str>,
        basic_auth: (Option<&str>, Option<&str>),
    ) -> Result<Self, String> {
        validate_api_root_url(api_root_url)?;
        validate_collection_id(collection_id)?;
        let api_root_url = if api_root_url.ends_with('/') {
            api_root_url.to_string()
        } else {
            format!("{api_root_url}/")
        };
        let (username, password) = basic_auth;
        let (username, password) = (username.unwrap_or_default(), password.unwrap_or_default());
        Ok(Self {
            transport,
            api_root_url,
            collection_id: collection_id.to_string(),
            api_token: api_token
                .filter(|token| !token.is_empty())
                .map(str::to_string),
            basic_auth: (!username.is_empty() || !password.is_empty())
                .then(|| (username.to_string(), password.to_string())),
        })
    }

    /// `buildHeaders`: TAXII's media type, and a bearer token, else HTTP basic.
    fn headers(&self) -> Vec<(&'static str, String)> {
        let mut headers = vec![("Accept", TAXII_MEDIA_TYPE.to_string())];
        if let Some(token) = &self.api_token {
            headers.push(("Authorization", format!("Bearer {token}")));
        } else if let Some((username, password)) = &self.basic_auth {
            let encoded =
                base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"));
            headers.push(("Authorization", format!("Basic {encoded}")));
        }
        headers
    }

    /// `buildObjectsUrl`: the collection's indicators, `limit` a page, added after the cursor,
    /// from the page token.
    pub fn objects_url(
        &self,
        limit: usize,
        added_after: Option<&str>,
        next: Option<&str>,
    ) -> String {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("match[type]", "indicator");
        query.append_pair("limit", &limit.to_string());
        if let Some(added_after) = added_after.filter(|value| !value.is_empty()) {
            query.append_pair("added_after", added_after);
        }
        if let Some(next) = next.filter(|value| !value.is_empty()) {
            query.append_pair("next", next);
        }
        format!(
            "{}collections/{}/objects/?{}",
            self.api_root_url,
            self.collection_id,
            query.finish()
        )
    }

    /// `fetchIndicatorObjects`: one page.
    ///
    /// # Errors
    ///
    /// The server did not answer, answered with an error, or answered with no envelope.
    pub async fn fetch_indicator_objects(
        &self,
        limit: usize,
        added_after: Option<&str>,
        next: Option<&str>,
    ) -> Result<ObjectsPage, String> {
        let mut request = HttpRequest::new(
            Method::GET,
            self.objects_url(limit, added_after, next),
            TAXII_REQUEST_TIMEOUT,
        )
        .labelled(TARGET_LABEL);
        for (name, value) in self.headers() {
            request = request.header(name, value);
        }
        let response = self
            .transport
            .send(request)
            .await
            .map_err(|error| error.message)?;
        if !response.is_success() {
            return Err(format!(
                "Data source responded with HTTP {}: {}",
                response.status,
                js_prefix(&response.body_text, MAX_QUOTED_BODY_LENGTH)
            ));
        }
        let Ok(Value::Object(envelope)) = serde_json::from_str::<Value>(&response.body_text) else {
            return Err(
                "TAXII server returned a non-envelope body from the objects endpoint.".to_string(),
            );
        };
        let objects = envelope
            .get("objects")
            .and_then(Value::as_array)
            .map(|objects| {
                objects
                    .iter()
                    .filter_map(Value::as_object)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        Ok(ObjectsPage {
            objects,
            more: envelope.get("more") == Some(&Value::Bool(true)),
            next: envelope
                .get("next")
                .and_then(Value::as_str)
                .filter(|next| !next.is_empty())
                .map(str::to_string),
            date_added_last: response
                .header(DATE_ADDED_LAST_HEADER)
                .filter(|value| !value.is_empty())
                .map(str::to_string),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security_connectors::testing::FakeApi;

    #[test]
    fn a_collection_is_asked_for_its_indicators_from_the_cursor() -> Result<(), String> {
        let api = FakeApi::new(|_, _| Err(ou_security_connectors::testing::timed_out()));
        let client = TaxiiClient::new(
            api.as_ref(),
            "https://taxii.example.com/api1",
            "c-1.x",
            Some("t"),
            (None, None),
        )?;
        assert_eq!(
            client.objects_url(500, Some("2026-12-01T00:00:00.000Z"), Some("p 2")),
            "https://taxii.example.com/api1/collections/c-1.x/objects/?match%5Btype%5D=indicator&limit=500&added_after=2026-12-01T00%3A00%3A00.000Z&next=p+2"
        );
        assert_eq!(
            client.headers(),
            vec![
                ("Accept", TAXII_MEDIA_TYPE.to_string()),
                ("Authorization", "Bearer t".to_string()),
            ]
        );
        let basic = TaxiiClient::new(
            api.as_ref(),
            "https://taxii.example.com/api1/",
            "c",
            None,
            (Some("u"), Some("p")),
        )?;
        assert_eq!(
            basic.headers()[1],
            ("Authorization", "Basic dTpw".to_string())
        );
        Ok(())
    }

    #[test]
    fn an_address_or_a_collection_that_is_not_one_is_refused() {
        assert!(validate_api_root_url("ftp://taxii.example.com/").is_err());
        assert!(validate_api_root_url("https://taxii.example.com/api1/?x=1").is_err());
        assert!(validate_api_root_url("not a url").is_err());
        assert!(validate_api_root_url("http://taxii.example.com/api1/").is_ok());
        assert!(validate_collection_id("a/b").is_err());
        assert!(validate_collection_id("").is_err());
        assert!(validate_collection_id(&"a".repeat(257)).is_err());
        assert!(validate_collection_id("91a7b528-80eb-42ed-a74d-c6fbd5a26116").is_ok());
    }
}
