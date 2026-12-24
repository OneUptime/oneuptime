//! What is drawn once and kept: the pages and the search indexes. A page is the same for every
//! reader of its language, but for the links of its top bar, and its navigation makes it a
//! megabyte. It is kept gzipped, a tenth of that, and sent as it is kept to a browser that takes
//! gzip, which every browser does.

use super::catalog::REFERENCE_SEARCH_INDEX_CACHE_CONTROL;
use super::request_is_fresh;
use crate::ingress::{accepted_encodings, gzip_bytes_level5, PrecompressedEncoding};
use crate::site_links::DocsSiteLinks;
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use flate2::read::GzDecoder;
use ou_http_kit::content_negotiation::etag_for_encoding;
use sha2::{Digest, Sha256};
use std::io::Read;

/// How many bytes the kept pages have together, at most.
pub(super) const KEPT_PAGES_BYTES: u64 = 64 * 1024 * 1024;

/// Anybody may keep a page for five minutes, then show it for a day while a fresh one is fetched.
const SHARED: &str = "public, max-age=300, stale-while-revalidate=86400";
/// Its reader alone may keep a page, and asks for it each time.
const OF_ITS_READER: &str = "private, no-cache";

/// A page or a search index, gzipped once.
#[derive(Debug)]
pub struct Kept {
    gzip: Bytes,
    /// The hash of the body, which its ETag is made of.
    hash: String,
    content_type: &'static str,
    cache_control: &'static str,
}

impl Kept {
    fn new(body: &[u8], content_type: &'static str, cache_control: &'static str) -> Self {
        Self {
            gzip: gzip_bytes_level5(body).unwrap_or_default().into(),
            hash: hex::encode(Sha256::digest(body)),
            content_type,
            cache_control,
        }
    }

    /// The page `html`. The server's own chat is linked for a signed-in reader alone, so nobody
    /// else may get a page that shows it.
    pub(super) fn page(html: &str, links: Option<&DocsSiteLinks>) -> Self {
        let chat = links.and_then(|links| links.chat.as_ref());
        let cache_control = if chat.is_some_and(|chat| !chat.is_one_uptime) {
            OF_ITS_READER
        } else {
            SHARED
        };
        Self::new(html.as_bytes(), "text/html; charset=utf-8", cache_control)
    }

    /// The search index `json`.
    pub(super) fn search_index(json: &[u8]) -> Self {
        Self::new(
            json,
            "application/json; charset=utf-8",
            REFERENCE_SEARCH_INDEX_CACHE_CONTROL,
        )
    }

    /// The body as it was before it was gzipped.
    pub fn body(&self) -> Vec<u8> {
        let mut body = Vec::new();
        // The bytes are this process's own.
        let _ = GzDecoder::new(self.gzip.as_ref()).read_to_end(&mut body);
        body
    }

    /// Its ETag: of the body as it is, or as it is sent gzipped.
    pub fn etag(&self, is_gzipped: bool) -> String {
        etag_for_encoding(&self.hash, is_gzipped)
    }

    /// How much room it takes.
    pub(super) fn size(&self) -> u32 {
        u32::try_from(self.gzip.len() + self.hash.len()).unwrap_or(u32::MAX)
    }

    /// Answers `request` with `status`: with the body, or with 304 where the reader has it.
    pub(super) fn answer(&self, status: StatusCode, request: &HeaderMap) -> Response {
        let accepted = request
            .get(header::ACCEPT_ENCODING)
            .and_then(|value| value.to_str().ok());
        let is_gzipped = accepted_encodings(accepted).contains(&PrecompressedEncoding::Gzip);
        let mut headers = HeaderMap::new();
        headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
        // Nobody keeps a page that says there is none.
        if status.is_success() {
            let etag = self.etag(is_gzipped);
            // A hex digest, with a suffix of its own: always a header value.
            let named = HeaderValue::from_str(&etag).ok();
            headers.extend(named.map(|etag| (header::ETAG, etag)));
            headers.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static(self.cache_control),
            );
            if request_is_fresh(request, &etag) {
                return (StatusCode::NOT_MODIFIED, headers).into_response();
            }
        }
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(self.content_type),
        );
        let body = if is_gzipped {
            headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
            Body::from(self.gzip.clone())
        } else {
            Body::from(self.body())
        };
        (status, headers, body).into_response()
    }
}
