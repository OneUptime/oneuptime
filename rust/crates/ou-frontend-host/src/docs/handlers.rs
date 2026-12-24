//! Axum HTTP handlers for `/docs` routes (HTML, raw markdown, search, glossary, feedback, static assets).

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use std::path::Path;
use std::sync::Arc;

use super::*;

/// What `encodeURIComponent` leaves as it is: letters, digits and `-_.!~*'()`.
pub(super) const URI_COMPONENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// The names of a docs address after its prefix, as Express hands them to a route: read
/// from the path as it was sent (so a `%2F` is part of a name, not a new one) and each
/// decoded as `decodeURIComponent` decodes it. `None` when one does not decode (a `%`
/// without two hex digits after it, or bytes that are no UTF-8), which Express answers
/// 400. Empty names are left out.
fn decoded_names(raw: &str) -> Option<Vec<String>> {
    raw.split('/')
        .filter(|name| !name.is_empty())
        .map(|name| {
            let well_formed = name.split('%').skip(1).all(|after| {
                after.len() >= 2 && after.as_bytes()[..2].iter().all(u8::is_ascii_hexdigit)
            });
            well_formed
                .then(|| {
                    percent_encoding::percent_decode_str(name)
                        .decode_utf8()
                        .ok()
                })
                .flatten()
                .map(std::borrow::Cow::into_owned)
        })
        .collect()
}

pub(super) fn with_query(target: &str, uri: &Uri) -> String {
    match uri.query() {
        Some(q) if !q.is_empty() => format!("{target}?{q}"),
        _ => target.to_string(),
    }
}

pub(super) fn redirect_response(
    status: StatusCode,
    location: &str,
    extra_noindex: bool,
) -> Response {
    // The addresses are the request's own path and query or names of the nav: a Location
    // that is no header value is left out.
    let mut headers: HeaderMap = HeaderValue::from_str(location)
        .into_iter()
        .map(|value| (header::LOCATION, value))
        .collect();
    if extra_noindex {
        headers.insert(
            HeaderName::from_static("x-robots-tag"),
            HeaderValue::from_static("noindex"),
        );
    }
    (status, headers).into_response()
}

pub(super) async fn docs_root_redirect(headers: HeaderMap) -> Response {
    let lang = pick_docs_language(None, accept_language_of(&headers).as_deref());
    let mut response = redirect_response(
        StatusCode::FOUND,
        &format!("/docs/{lang}/introduction/getting-started"),
        false,
    );
    response
        .headers_mut()
        .insert(header::VARY, HeaderValue::from_static("Accept-Language"));
    response
}

pub(super) async fn docs_sitemap(State(engine): State<Arc<DocsEngine>>) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/xml; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=600"),
        ],
        engine.get_sitemap_xml().await,
    )
        .into_response()
}

pub(super) async fn docs_llms_txt(State(engine): State<Arc<DocsEngine>>) -> Response {
    let text = engine.get_llms_txt().await;
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=600"),
        ],
        text,
    )
        .into_response()
}

pub(super) async fn docs_llms_full_txt(State(engine): State<Arc<DocsEngine>>) -> Response {
    let text = engine.get_llms_full_txt().await;
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=600"),
        ],
        text,
    )
        .into_response()
}

/// Whether JavaScript's `\s` (and so `String.prototype.trim`) takes `c` for white space.
pub(super) use ou_config::js::is_whitespace as is_js_space;

/// `Number(text)` as JavaScript reads a string: white space around the number, `""` is
/// `0`, `0x`/`0o`/`0b` integers and `Infinity` are numbers, anything else is `NaN`.
pub(super) fn js_number(text: &str) -> f64 {
    let trimmed = text.trim_matches(is_js_space);
    if trimmed.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        let lower = trimmed.to_ascii_lowercase();
        if let Some(digits) = lower.strip_prefix(prefix) {
            if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
                return f64::NAN;
            }
            return digits.chars().fold(0.0, |value, c| {
                value * f64::from(radix) + f64::from(c.to_digit(radix).unwrap_or(0))
            });
        }
    }
    match trimmed {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    // Rust also reads "inf" and "nan", which JavaScript does not.
    if trimmed
        .bytes()
        .any(|b| b.is_ascii_alphabetic() && !b.eq_ignore_ascii_case(&b'e'))
    {
        return f64::NAN;
    }
    trimmed.parse::<f64>().unwrap_or(f64::NAN)
}

/// The `q` and `limit` of a search address as Node's handler reads them from Express's
/// `req.query`: `q` only when it is one string (a repeated key is an array, which is no
/// query), and `limit` as `Number(limit)`, kept only when finite and above 0, then cut
/// to DocsSearch.rank's `min(30, max(1, floor(limit)))`.
/// The value of `key` in a request's query when it is there once: Express's
/// `req.query[key]`, which is a string only then (twice, it is an array).
fn single_query_value(uri: &Uri, key: &str) -> Option<String> {
    let mut values = url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
        .filter(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned());
    let first = values.next()?;
    values.next().is_none().then_some(first)
}

fn read_search_params(uri: &Uri) -> (String, Option<usize>) {
    let query = single_query_value(uri, "q").unwrap_or_default();
    // `Number(["1", "2"])` is `Number("1,2")`: NaN.
    let limit = single_query_value(uri, "limit").map_or(f64::NAN, |only| js_number(&only));
    let limit = (limit.is_finite() && limit > 0.0)
        .then(|| limit.floor().clamp(1.0, DOCS_SEARCH_MAX_LIMIT as f64) as usize);
    (query, limit)
}

pub(super) async fn docs_search_json(
    State(engine): State<Arc<DocsEngine>>,
    AxumPath(lang_file): AxumPath<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    // Index.ts routes only /docs/<route>/:lang.json here; any other name is a two-name
    // docs address (/docs/:categorypath/:pagepath).
    let Some(lang) = lang_file.strip_suffix(".json") else {
        return docs_wildcard_dispatch(State(engine), headers, uri).await;
    };
    if !is_supported_docs_language(lang) {
        return json_response(
            StatusCode::NOT_FOUND,
            None,
            &serde_json::json!({ "query": "", "results": [], "words": [] }),
        );
    }
    let (query, limit) = read_search_params(&uri);
    let answer = if query.trim_matches(is_js_space).is_empty() {
        Ok(DocsSearchAnswer::default())
    } else {
        engine.search(&query, lang, limit).await
    };
    docs_json(answer.as_ref(), "public, max-age=300")
}

/// What was read of the docs as JSON, kept as `cache_control` says; a read that failed is no
/// answer: the search box then keeps to the pages' titles.
fn docs_json(read: Result<&impl Serialize, &String>, cache_control: &'static str) -> Response {
    match read {
        Ok(answer) => json_response(StatusCode::OK, Some(cache_control), answer),
        Err(error) => {
            tracing::error!(%error, "the docs could not be read for a search");
            json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                None,
                &serde_json::json!({ "error": "The docs could not be searched. Try again in a moment." }),
            )
        }
    }
}

pub(super) async fn docs_search_index_json(
    State(engine): State<Arc<DocsEngine>>,
    AxumPath(lang_file): AxumPath<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    // Index.ts routes only /docs/<route>/:lang.json here; any other name is a two-name
    // docs address (/docs/:categorypath/:pagepath).
    let Some(lang) = lang_file.strip_suffix(".json") else {
        return docs_wildcard_dispatch(State(engine), headers, uri).await;
    };
    if !is_supported_docs_language(lang) {
        return json_response(StatusCode::NOT_FOUND, None, &serde_json::json!([]));
    }
    let outline = engine.search_outline_for(lang).await;
    docs_json(outline.as_deref(), "public, max-age=600")
}

pub(super) async fn docs_glossary_json(
    State(engine): State<Arc<DocsEngine>>,
    AxumPath(lang_file): AxumPath<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    // Index.ts routes only /docs/<route>/:lang.json here; any other name is a two-name
    // docs address (/docs/:categorypath/:pagepath).
    let Some(lang) = lang_file.strip_suffix(".json") else {
        return docs_wildcard_dispatch(State(engine), headers, uri).await;
    };
    if !is_supported_docs_language(lang) {
        return json_response(
            StatusCode::NOT_FOUND,
            None,
            &serde_json::json!({ "lang": lang, "entries": [] }),
        );
    }
    json_response(
        StatusCode::OK,
        Some("public, max-age=600"),
        &engine.glossary_for(lang),
    )
}

/// Node's `res.status(status).json(value)`, with its Cache-Control when it sets one. The
/// docs' answers are plain data, which always serialises.
fn json_response(
    status: StatusCode,
    cache_control: Option<&'static str>,
    value: &impl Serialize,
) -> Response {
    json_text_response(
        status,
        cache_control,
        serde_json::to_string(value).unwrap_or_default(),
    )
}

/// [`json_response`] for a body already written: one copy for every answer.
fn json_text_response(
    status: StatusCode,
    cache_control: Option<&'static str>,
    body: String,
) -> Response {
    let mut response = (
        status,
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        body,
    )
        .into_response();
    if let Some(cache) = cache_control {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    }
    response
}

/// Node's `res.status(status).json({})`: how the report handlers refuse a body.
fn empty_json(status: StatusCode) -> Response {
    json_response(status, None, &serde_json::json!({}))
}

pub(super) async fn docs_post_feedback(
    State(engine): State<Arc<DocsEngine>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let bytes = match read_bounded_report_body(&headers, &raw_body) {
        Ok(b) => b,
        Err(code) => {
            return empty_json(code);
        }
    };
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return empty_json(StatusCode::BAD_REQUEST);
    };
    let Some(obj) = val.as_object() else {
        return empty_json(StatusCode::BAD_REQUEST);
    };
    let Some(page) = obj.get("page").and_then(|v| v.as_str()) else {
        return empty_json(StatusCode::BAD_REQUEST);
    };
    let Some(is_helpful) = obj.get("isHelpful").and_then(|v| v.as_bool()) else {
        return empty_json(StatusCode::BAD_REQUEST);
    };
    if !engine.all_nav_page_keys().contains(page) {
        return empty_json(StatusCode::BAD_REQUEST);
    }
    let reason = match obj.get("reason") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(r)) => {
            if is_helpful || !DOCS_FEEDBACK_REASONS.contains(&r.as_str()) {
                return empty_json(StatusCode::BAD_REQUEST);
            }
            Some(r.clone())
        }
        Some(_) => return empty_json(StatusCode::BAD_REQUEST),
    };
    let language = obj
        .get("language")
        .and_then(|v| v.as_str())
        .filter(|l| is_supported_docs_language(l))
        .unwrap_or(DEFAULT_DOCS_LANGUAGE)
        .to_string();

    let answer = DocsFeedbackAnswer {
        page: page.to_string(),
        is_helpful,
        reason,
        language,
    };

    // Dispatched concurrently to product analytics (when configured) and the server's
    // own feedback store (`DocsFeedback.take` -> `Promise.all([DocsFeedback.send, DocsFeedbackStore.keep])`).
    let send_analytics = async {
        if engine.analytics_configured {
            if let Some(sink) = &engine.analytics_sink {
                sink.capture(DocsAnalyticsEvent::feedback_given(&answer, engine.edition))
                    .await;
            }
        }
    };
    let keep_in_store = async {
        if let Some(store) = &engine.feedback_store {
            store.keep(&answer).await;
        }
    };
    tokio::join!(send_analytics, keep_in_store);
    StatusCode::NO_CONTENT.into_response()
}

pub(super) async fn docs_post_found_nothing(
    State(engine): State<Arc<DocsEngine>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let bytes = match read_bounded_report_body(&headers, &raw_body) {
        Ok(b) => b,
        Err(code) => {
            return empty_json(code);
        }
    };
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return empty_json(StatusCode::BAD_REQUEST);
    };
    let Some(query_str) = val.get("query").and_then(|v| v.as_str()) else {
        return empty_json(StatusCode::BAD_REQUEST);
    };
    // DocsSearchReport.read: `query.slice(0, 500).trim()`, at least 2 long, measured in
    // UTF-16 units as JavaScript measures text.
    let trimmed = js_prefix(query_str, 500)
        .trim_matches(is_js_space)
        .to_string();
    let query_length = trimmed.encode_utf16().count();
    if query_length < 2 {
        return empty_json(StatusCode::BAD_REQUEST);
    }
    let language = val
        .get("language")
        .and_then(|v| v.as_str())
        .filter(|l| is_supported_docs_language(l))
        .unwrap_or(DEFAULT_DOCS_LANGUAGE)
        .to_string();

    if engine.analytics_configured {
        if let Some(sink) = &engine.analytics_sink {
            sink.capture(DocsAnalyticsEvent::search_found_nothing(
                &trimmed,
                query_length,
                &language,
                engine.edition,
            ))
            .await;
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

/// DocsStaticAssets.ts getDocsStaticCacheControl: a year, immutable, for a file of `css/`,
/// `fonts/`, `images/` or `js/` asked for by its current content (`?v=`, the first twelve
/// hex digits of its SHA-256); a day for a picture (`images/`) at its plain address; else
/// serve-static's own `public, max-age=0`.
fn docs_static_cache_control(
    static_urls: &DocsStaticUrls,
    file: &Path,
    folder: &str,
    version: Option<&str>,
) -> &'static str {
    if !["css", "fonts", "images", "js"].contains(&folder) {
        return "public, max-age=0";
    }
    let is_current = version.is_some_and(|v| {
        v.len() == 12
            && static_urls
                .version_of(file)
                .is_some_and(|cached| cached == v)
    });
    match (is_current, folder) {
        (true, _) => "public, max-age=31536000, immutable",
        (false, "images") => "public, max-age=86400",
        (false, _) => "public, max-age=0",
    }
}

/// The docs' own files (`/docs/static`), as Index.ts serves them: each script, stylesheet
/// and drawing as the image compressed it to a browser that takes it, the rest as it is,
/// with DocsStaticAssets.ts's Cache-Control, `ETag`, `Last-Modified`, conditional `304`,
/// byte `Range` requests (`206` / `416`), directory trailing-slash `301` redirect, and
/// installers (`.ps1`, `.sh`) as `text/plain; charset=utf-8`; a dotfile, a path that
/// steps out, and a missing file return `404`.
pub(super) async fn docs_static_asset(
    State(engine): State<Arc<DocsEngine>>,
    AxumPath(rel): AxumPath<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let Some(ref root) = engine.content.static_root else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let segments: Vec<&str> = rel.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if rel.contains('\0') || segments.iter().any(|s| s.starts_with('.')) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let file = segments.iter().fold(root.clone(), |path, s| path.join(s));
    let folder = segments.first().copied().unwrap_or("");
    let version = single_query_value(&uri, "v");
    let cache_control =
        docs_static_cache_control(&engine.static_urls, &file, folder, version.as_deref());
    if file.is_dir() {
        if !uri.path().ends_with('/') {
            let target = with_query(&format!("{}/", uri.path()), &uri);
            return redirect_response(StatusCode::MOVED_PERMANENTLY, &target, false);
        }
        let index_rel = format!("{}/index.html", segments.join("/"));
        return serve_static_file_with_headers(root, &index_rel, &headers, cache_control, None)
            .unwrap_or_else(|| StatusCode::NOT_FOUND.into_response());
    }
    let content_type_override =
        (rel.ends_with(".ps1") || rel.ends_with(".sh")).then_some("text/plain; charset=utf-8");
    serve_static_file_with_headers(root, &rel, &headers, cache_control, content_type_override)
        .unwrap_or_else(|| StatusCode::NOT_FOUND.into_response())
}

pub(super) async fn docs_as_markdown_dispatch(
    State(engine): State<Arc<DocsEngine>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let raw_path = uri.path();
    // Index.ts's routes for moved pages send the new address alone, without the query.
    if let Some(target) = resolve_docs_permanent_redirect(raw_path) {
        return redirect_response(StatusCode::MOVED_PERMANENTLY, &target, true);
    }

    let Some(names) = decoded_names(raw_path.strip_prefix("/docs/as-markdown/").unwrap_or(""))
    else {
        return (
            StatusCode::BAD_REQUEST,
            [(HeaderName::from_static("x-robots-tag"), "noindex")],
        )
            .into_response();
    };
    let segments: Vec<&str> = names.iter().map(String::as_str).collect();
    let (lang, category, page) = match segments.as_slice() {
        // Index.ts: /docs/as-markdown/:lang/:category/:page answers in pickLanguage's
        // language, the reader's when :lang is none.
        [lang, cat, page] => (
            pick_docs_language(Some(lang), accept_language_of(&headers).as_deref()),
            *cat,
            *page,
        ),
        [cat, page] => (DEFAULT_DOCS_LANGUAGE, *cat, *page),
        _ => {
            return (
                StatusCode::NOT_FOUND,
                [(HeaderName::from_static("x-robots-tag"), "noindex")],
                "",
            )
                .into_response();
        }
    };

    let page_key = format!("{category}/{page}").to_lowercase();
    let Some((md, content_lang)) = engine.content.read_page(lang, &page_key) else {
        // Index.ts: res.status(404); res.send(""), which Express sends as HTML.
        return (
            StatusCode::NOT_FOUND,
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (HeaderName::from_static("x-robots-tag"), "noindex"),
            ],
            "",
        )
            .into_response();
    };
    let expanded = expand_screen_addresses_in_markdown(
        &engine
            .placeholders
            .render_placeholders_for_locale(&md, engine.locales.get(content_lang)),
        content_lang,
        &engine.screens,
    );
    (
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/markdown; charset=utf-8"),
            ),
            (
                HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex"),
            ),
        ],
        expanded,
    )
        .into_response()
}

pub(super) async fn docs_wildcard_dispatch(
    State(engine): State<Arc<DocsEngine>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let raw_path = uri.path();

    // 1. All 9 permanent 301 redirects, matched on the path as it was sent, as Express
    // matches its routes (/docs/zh/* keeps the rest of it as it came: req.path), to the
    // new address alone, without the query, as Index.ts sends them.
    if let Some(target) = resolve_docs_permanent_redirect(raw_path) {
        return redirect_response(StatusCode::MOVED_PERMANENTLY, &target, false);
    }

    let Some(names) = decoded_names(raw_path.strip_prefix("/docs/").unwrap_or("")) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let segments: Vec<&str> = names.iter().map(String::as_str).collect();
    match segments.as_slice() {
        // GET /docs/:lang (or /docs/:category)
        [single] => {
            if is_supported_docs_language(single) {
                return redirect_response(
                    StatusCode::FOUND,
                    &format!("/docs/{single}/introduction/getting-started"),
                    false,
                );
            }
            if let Some(first_page) = engine.first_page_in_category(single) {
                let target = format!("/docs/{DEFAULT_DOCS_LANGUAGE}/{first_page}");
                return redirect_response(
                    StatusCode::MOVED_PERMANENTLY,
                    &with_query(&target, &uri),
                    false,
                );
            }
            docs_not_found(&engine, DEFAULT_DOCS_LANGUAGE, &uri, &headers).await
        }
        // GET /docs/:lang/:category OR legacy GET /docs/:category/:page
        [first, second] => {
            if is_supported_docs_language(first) {
                if let Some(first_page) = engine.first_page_in_category(second) {
                    let target = format!("/docs/{first}/{first_page}");
                    return redirect_response(
                        StatusCode::MOVED_PERMANENTLY,
                        &with_query(&target, &uri),
                        false,
                    );
                }
                return docs_not_found(&engine, first, &uri, &headers).await;
            }
            let cat_lower = first.to_lowercase();
            let page_lower = second.to_lowercase();
            if NOT_PAGE_CATEGORIES.contains(&cat_lower.as_str())
                || matches!(cat_lower.as_str(), "." | "..")
                || matches!(page_lower.as_str(), "." | "..")
            {
                return docs_not_found(&engine, DEFAULT_DOCS_LANGUAGE, &uri, &headers).await;
            }
            // Redirects.ts getLegacyDocsPageTarget: each name encodeURIComponent'd.
            let target = format!(
                "/docs/{DEFAULT_DOCS_LANGUAGE}/{}/{}",
                percent_encoding::utf8_percent_encode(&cat_lower, URI_COMPONENT),
                percent_encoding::utf8_percent_encode(&page_lower, URI_COMPONENT)
            );
            redirect_response(
                StatusCode::MOVED_PERMANENTLY,
                &with_query(&target, &uri),
                false,
            )
        }
        // GET /docs/:lang/:category/:page
        [lang, category, page] if is_supported_docs_language(lang) => {
            let page_key = format!("{category}/{page}").to_lowercase();
            let links = engine.site_links(&headers).await;
            match engine
                .render_html_page(lang, &page_key, links.as_ref())
                .await
            {
                Some(html) => (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    html,
                )
                    .into_response(),
                None => docs_not_found(&engine, lang, &uri, &headers).await,
            }
        }
        _ => docs_not_found(&engine, DEFAULT_DOCS_LANGUAGE, &uri, &headers).await,
    }
}

/// The docs' 404 page in `lang`, for the request at `uri` (its `req.originalUrl`), its header
/// following the server's Help and Support settings as every docs page's does.
pub(super) async fn docs_not_found(
    engine: &DocsEngine,
    lang: &str,
    uri: &Uri,
    headers: &HeaderMap,
) -> Response {
    let current_path = uri
        .path_and_query()
        .map_or(uri.path(), |path| path.as_str());
    let links = engine.site_links(headers).await;
    (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        engine.render_not_found_page(lang, current_path, links.as_ref()),
    )
        .into_response()
}

impl DocsTailwindStylesheet {
    /// What a request for `name` is answered with: the stylesheet, which a browser keeps for good
    /// under its own name, and not at all under another build's. None for a name no build gives.
    pub(crate) fn answer(&self, name: &str, headers: &HeaderMap) -> Option<Response> {
        if !views::is_tailwind_stylesheet_name(name) {
            return None;
        }
        let cache_control = if name == self.name {
            "public, max-age=31536000, immutable"
        } else {
            "no-store"
        };
        let accept_encoding = headers
            .get(header::ACCEPT_ENCODING)
            .and_then(|v| v.to_str().ok());
        let file =
            serve_precompressed_file(&self.directory, &self.name, accept_encoding, cache_control);
        Some(file.unwrap_or(StatusCode::NOT_FOUND.into_response()))
    }
}

/// The docs' compiled Tailwind stylesheet (TailwindStylesheet.ts serveTailwindStylesheet):
/// the current build's address for a year, another build's (a page a browser kept from
/// before a deploy) with the current file and no caching. Any other address under the
/// prefix is the docs' to answer.
pub(super) async fn docs_tailwind_stylesheet(
    State(engine): State<Arc<DocsEngine>>,
    AxumPath(name): AxumPath<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let sheet = engine.tailwind.as_ref();
    match sheet.and_then(|sheet| sheet.answer(&name, &headers)) {
        Some(answer) => answer,
        None => docs_wildcard_dispatch(State(engine.clone()), headers, uri).await,
    }
}
