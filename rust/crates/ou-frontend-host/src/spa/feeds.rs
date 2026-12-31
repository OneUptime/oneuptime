//! What the server answers beside the frontends' pages (`packages/App/FeatureSet/Frontend/Index.ts`):
//! a status page's RSS feed and maintenance calendar, and a status page's or public dashboard's
//! `llms.txt`, each at the page's own host and under its preview link.

use super::{
    CustomDomainKind, FrontendDomainResolver, ProductBranding, ProductBrandingProvider,
    DEFAULT_PRODUCT_NAME,
};
use crate::feeds::{
    calendar_etag, format_rfc2822_utc, if_none_match_matches, render_public_dashboard_llms_txt,
    render_status_page_llms_txt, render_status_page_maintenance_ics, render_status_page_rss_xml,
    rss_etag, LLMS_TXT_CACHE_CONTROL, MAINTENANCE_CALENDAR_CACHE_CONTROL,
    MAINTENANCE_CALENDAR_FILE_NAME, MAINTENANCE_CALENDAR_RESPONSE_MAX_AGE_SECONDS,
    PRIVATE_FEED_CACHE_CONTROL, PUBLIC_STATUS_PAGE_RSS_CACHE_CONTROL,
    STATUS_PAGE_CALENDAR_EVENT_NOT_FOUND_MESSAGE, STATUS_PAGE_CALENDAR_NOT_FOUND_MESSAGE,
    STATUS_PAGE_CALENDAR_SIGN_IN_MESSAGE,
};
use crate::ingress::is_primary_host;
use crate::public_pages::{is_uuid, request_hostname};
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use chrono::{Duration, Utc};
use ou_security::OnCallCalendarFeedRateLimit;
use sha2::{Digest as _, Sha256};
use std::net::IpAddr;
use std::sync::Arc;

/// A feed, as its address names it: by the id in a preview link, or by the host it is asked for
/// at (`None`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feed<'a> {
    /// `/rss` and `/status-page/<id>/rss`.
    Rss(Option<&'a str>),
    /// `/maintenance.ics` and `/status-page/<id>/maintenance.ics`.
    MaintenanceCalendar(Option<&'a str>),
    /// `/llms.txt`: the status page's or the public dashboard's whose host it is.
    LlmsTxt,
    /// `/status-page/<id>/llms.txt`.
    StatusPageLlmsTxt(&'a str),
    /// `/public-dashboard/<id>/llms.txt`.
    PublicDashboardLlmsTxt(&'a str),
}

impl<'a> Feed<'a> {
    /// The feed at `path`; `None` where a page answers.
    pub fn at(path: &'a str) -> Option<Self> {
        match path {
            "/rss" => return Some(Self::Rss(None)),
            "/maintenance.ics" => return Some(Self::MaintenanceCalendar(None)),
            "/llms.txt" => return Some(Self::LlmsTxt),
            _ => {}
        }
        let (pages, rest) = path.strip_prefix('/')?.split_once('/')?;
        let (id, file) = rest.split_once('/').filter(|(id, _)| !id.is_empty())?;
        match (pages, file) {
            ("status-page", "rss") => Some(Self::Rss(Some(id))),
            ("status-page", "maintenance.ics") => Some(Self::MaintenanceCalendar(Some(id))),
            ("status-page", "llms.txt") => Some(Self::StatusPageLlmsTxt(id)),
            ("public-dashboard", "llms.txt") => Some(Self::PublicDashboardLlmsTxt(id)),
            _ => None,
        }
    }
}

/// The feeds of the pages a resolver finds.
#[derive(Debug, Clone)]
pub struct PageFeeds {
    /// The installation's own host (`HOST`).
    pub primary_host: String,
    /// The scheme of a feed's links where the request says none (`HTTP_PROTOCOL`).
    pub http_protocol: String,
    /// The installation's own name.
    pub branding: Arc<dyn ProductBrandingProvider>,
    /// Finds the pages and reads what their feeds hold.
    pub resolver: Arc<dyn FrontendDomainResolver>,
    /// What the requests for a page's RSS feed and for its maintenance calendar are counted by,
    /// each per page and address, with the on-call calendars' limits.
    pub limits: OnCallCalendarFeedRateLimit,
}

impl PageFeeds {
    /// What a `GET` or `HEAD` of `feed` from `client_ip` is answered.
    pub async fn answer(
        &self,
        feed: Feed<'_>,
        method: &Method,
        headers: &HeaderMap,
        uri: &Uri,
        client_ip: IpAddr,
    ) -> Response {
        let raw_host = headers
            .get(header::HOST)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        // A page that no link names is the one at the host, as Node's page data reads it.
        let response = match feed {
            Feed::Rss(id) => {
                let page = id.unwrap_or_else(|| request_hostname(raw_host));
                self.handle_rss(headers, uri, raw_host, page, id.is_some(), client_ip)
                    .await
            }
            Feed::MaintenanceCalendar(id) => {
                let page = id.unwrap_or_else(|| request_hostname(raw_host));
                self.handle_maintenance_ics(headers, uri, raw_host, page, id.is_some(), client_ip)
                    .await
            }
            Feed::LlmsTxt => self.handle_root_llms_txt(headers, raw_host).await,
            Feed::StatusPageLlmsTxt(id) => {
                self.handle_status_page_llms_txt(headers, raw_host, id, true)
                    .await
            }
            Feed::PublicDashboardLlmsTxt(id) => {
                self.handle_public_dashboard_llms_txt(headers, raw_host, id, true)
                    .await
            }
        };
        if method == Method::HEAD {
            let (parts, _) = response.into_parts();
            return Response::from_parts(parts, Body::empty());
        }
        response
    }

    async fn handle_rss(
        &self,
        headers: &HeaderMap,
        uri: &Uri,
        raw_host: &str,
        id_or_host: &str,
        is_preview: bool,
        client_ip: IpAddr,
    ) -> Response {
        let feed = feed_limit_key("r", id_or_host);
        let address = client_ip.to_string();
        if let Some(refused) = self.limits.enforce(&feed, &address).await {
            return refused;
        }
        let Some(data) = self
            .resolver
            .load_status_page_rss_data(id_or_host, is_preview, headers, Some(client_ip))
            .await
        else {
            return public_text_error_response(
                StatusCode::NOT_FOUND,
                "Status page not found",
                "noindex, nofollow",
            );
        };

        let protocol = self.request_protocol(headers);
        let host = self.safe_host_authority(raw_host, id_or_host, is_preview);
        let status_page_id = if is_preview {
            id_or_host
        } else if !data.status_page_id.is_empty() {
            data.status_page_id.as_str()
        } else {
            id_or_host
        };
        let base_url = if is_preview {
            format!("{protocol}://{host}/status-page/{status_page_id}")
        } else {
            format!("{protocol}://{host}")
        };
        let feed_url = format!("{protocol}://{host}{}", uri.path());
        let built_at = data.deterministic_build_date();
        let xml = render_status_page_rss_xml(&data, &base_url, &feed_url, built_at);
        let etag = rss_etag(&xml);

        let mut resp_headers = HeaderMap::new();
        if !data.is_search_engine_indexing_enabled || is_preview {
            resp_headers.insert(
                HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex, nofollow"),
            );
        }

        if data.is_open_to_everyone {
            resp_headers.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static(PUBLIC_STATUS_PAGE_RSS_CACHE_CONTROL),
            );
            resp_headers.insert(header::VARY, HeaderValue::from_static("Host"));
            if let Ok(etag_val) = HeaderValue::from_str(&etag) {
                resp_headers.insert(header::ETAG, etag_val);
            }
            if if_none_match_matches(headers, &etag) {
                return (StatusCode::NOT_MODIFIED, resp_headers, Body::empty()).into_response();
            }
        } else {
            resp_headers.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static(PRIVATE_FEED_CACHE_CONTROL),
            );
        }

        resp_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/rss+xml; charset=utf-8"),
        );
        (StatusCode::OK, resp_headers, xml).into_response()
    }

    async fn handle_maintenance_ics(
        &self,
        headers: &HeaderMap,
        uri: &Uri,
        raw_host: &str,
        id_or_host: &str,
        is_preview: bool,
        client_ip: IpAddr,
    ) -> Response {
        let calendar = feed_limit_key("s", id_or_host);
        let address = client_ip.to_string();
        if let Some(refused) = self.limits.enforce(&calendar, &address).await {
            return refused;
        }
        let requested_event = match parse_maintenance_event_query(uri) {
            MaintenanceEventQuery::All => None,
            MaintenanceEventQuery::Event(id) => Some(id),
            MaintenanceEventQuery::Invalid => {
                return public_text_error_response(
                    StatusCode::NOT_FOUND,
                    STATUS_PAGE_CALENDAR_EVENT_NOT_FOUND_MESSAGE,
                    "noindex",
                );
            }
        };

        let Some(mut data) = self
            .resolver
            .load_status_page_maintenance_calendar_data(
                id_or_host,
                is_preview,
                requested_event.as_deref(),
                headers,
                Some(client_ip),
            )
            .await
        else {
            return public_text_error_response(
                StatusCode::NOT_FOUND,
                STATUS_PAGE_CALENDAR_NOT_FOUND_MESSAGE,
                "noindex, nofollow",
            );
        };

        let disposition = if let Some(ref event_id) = requested_event {
            if !data.can_read() {
                return public_text_error_response(
                    StatusCode::UNAUTHORIZED,
                    STATUS_PAGE_CALENDAR_SIGN_IN_MESSAGE,
                    "noindex",
                );
            }
            if !data.shows_maintenance {
                return public_text_error_response(
                    StatusCode::NOT_FOUND,
                    STATUS_PAGE_CALENDAR_EVENT_NOT_FOUND_MESSAGE,
                    "noindex",
                );
            }
            let matched = data
                .events
                .iter()
                .find(|ev| ev.id.trim().eq_ignore_ascii_case(event_id))
                .cloned();
            let Some(event) = matched else {
                return public_text_error_response(
                    StatusCode::NOT_FOUND,
                    STATUS_PAGE_CALENDAR_EVENT_NOT_FOUND_MESSAGE,
                    "noindex",
                );
            };
            data.events = vec![event];
            data.is_truncated = false;
            data.empty_reason = None;
            format!("attachment; filename=\"scheduled-maintenance-{event_id}.ics\"")
        } else {
            format!("inline; filename=\"{MAINTENANCE_CALENDAR_FILE_NAME}\"")
        };

        let protocol = self.request_protocol(headers);
        let host = self.safe_host_authority(raw_host, id_or_host, is_preview);
        let status_page_id = if is_preview {
            id_or_host
        } else if !data.status_page_id.is_empty() {
            data.status_page_id.as_str()
        } else {
            id_or_host
        };
        let base_url = if is_preview {
            format!("{protocol}://{host}/status-page/{status_page_id}")
        } else {
            format!("{protocol}://{host}")
        };
        let product_name = self.current_product_name().await;
        let last_modified = data.deterministic_last_modified();
        let ics =
            render_status_page_maintenance_ics(&data, &base_url, &product_name, last_modified);
        let etag = calendar_etag(&ics);
        let expires_at =
            Utc::now() + Duration::seconds(MAINTENANCE_CALENDAR_RESPONSE_MAX_AGE_SECONDS);

        let mut resp_headers = HeaderMap::new();
        if let Ok(disp_val) = HeaderValue::from_str(&disposition) {
            resp_headers.insert(header::CONTENT_DISPOSITION, disp_val);
        }
        resp_headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        resp_headers.insert(
            HeaderName::from_static("x-robots-tag"),
            HeaderValue::from_static("noindex"),
        );

        if data.is_open_to_everyone {
            resp_headers.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static(MAINTENANCE_CALENDAR_CACHE_CONTROL),
            );
            resp_headers.insert(header::VARY, HeaderValue::from_static("Host"));
            if let Ok(exp_val) = HeaderValue::from_str(&format_rfc2822_utc(expires_at)) {
                resp_headers.insert(header::EXPIRES, exp_val);
            }
            if let Ok(etag_val) = HeaderValue::from_str(&etag) {
                resp_headers.insert(header::ETAG, etag_val);
            }
            if let Ok(lm_val) = HeaderValue::from_str(&format_rfc2822_utc(last_modified)) {
                resp_headers.insert(header::LAST_MODIFIED, lm_val);
            }
            if if_none_match_matches(headers, &etag) {
                return (StatusCode::NOT_MODIFIED, resp_headers, Body::empty()).into_response();
            }
        } else {
            resp_headers.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static(PRIVATE_FEED_CACHE_CONTROL),
            );
        }

        resp_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/calendar; charset=utf-8"),
        );
        (StatusCode::OK, resp_headers, ics).into_response()
    }

    async fn handle_root_llms_txt(&self, headers: &HeaderMap, raw_host: &str) -> Response {
        let hostname = request_hostname(raw_host);
        if !hostname.is_empty()
            && !is_primary_host(Some(raw_host), &self.primary_host)
            && matches!(
                self.resolver.resolve_custom_domain(raw_host).await,
                Some(CustomDomainKind::DashboardDomain { .. })
            )
        {
            return self
                .handle_public_dashboard_llms_txt(headers, raw_host, hostname, false)
                .await;
        }
        self.handle_status_page_llms_txt(headers, raw_host, hostname, false)
            .await
    }

    async fn handle_status_page_llms_txt(
        &self,
        headers: &HeaderMap,
        raw_host: &str,
        id_or_host: &str,
        is_preview: bool,
    ) -> Response {
        let Some(meta) = self
            .resolver
            .resolve_status_page(id_or_host, is_preview)
            .await
        else {
            return public_text_error_response(
                StatusCode::NOT_FOUND,
                "Status page not found",
                "noindex, nofollow",
            );
        };
        if meta.is_archived_or_missing || !meta.is_open_to_everyone {
            return public_text_error_response(
                StatusCode::NOT_FOUND,
                "Status page not found",
                "noindex, nofollow",
            );
        }

        let protocol = self.request_protocol(headers);
        let host = self.safe_host_authority(raw_host, id_or_host, is_preview);
        let status_page_id = if is_preview {
            id_or_host
        } else if !meta.id.is_empty() {
            meta.id.as_str()
        } else {
            id_or_host
        };
        let base_url = if is_preview {
            format!("{protocol}://{host}/status-page/{status_page_id}")
        } else {
            format!("{protocol}://{host}")
        };
        let rss_feed_url = format!("{base_url}/rss");
        let overview_api_url =
            format!("{protocol}://{host}/status-page-api/overview/{status_page_id}");
        let product_name = self.current_product_name().await;
        let body = render_status_page_llms_txt(
            &meta.title,
            &product_name,
            &rss_feed_url,
            &overview_api_url,
        );

        let mut resp_headers = HeaderMap::new();
        resp_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        );
        resp_headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(LLMS_TXT_CACHE_CONTROL),
        );
        resp_headers.insert(header::VARY, HeaderValue::from_static("Host"));
        if !meta.allow_search_engine_indexing || is_preview {
            resp_headers.insert(
                HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex, nofollow"),
            );
        }
        (StatusCode::OK, resp_headers, body).into_response()
    }

    async fn handle_public_dashboard_llms_txt(
        &self,
        headers: &HeaderMap,
        raw_host: &str,
        id_or_host: &str,
        is_preview: bool,
    ) -> Response {
        let Some(meta) = self
            .resolver
            .resolve_public_dashboard(id_or_host, is_preview)
            .await
        else {
            return public_text_error_response(
                StatusCode::NOT_FOUND,
                "Dashboard not found",
                "noindex, nofollow",
            );
        };
        if meta.is_private_or_missing || !meta.is_open_to_everyone {
            return public_text_error_response(
                StatusCode::NOT_FOUND,
                "Dashboard not found",
                "noindex, nofollow",
            );
        }

        let protocol = self.request_protocol(headers);
        let host = self.safe_host_authority(raw_host, id_or_host, is_preview);
        let dashboard_id = if is_preview {
            id_or_host
        } else if !meta.id.is_empty() {
            meta.id.as_str()
        } else {
            id_or_host
        };
        let overview_api_url =
            format!("{protocol}://{host}/public-dashboard-api/overview/{dashboard_id}");
        let product_name = self.current_product_name().await;
        let body = render_public_dashboard_llms_txt(&meta.title, &product_name, &overview_api_url);

        let mut resp_headers = HeaderMap::new();
        resp_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        );
        resp_headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(LLMS_TXT_CACHE_CONTROL),
        );
        resp_headers.insert(header::VARY, HeaderValue::from_static("Host"));
        (StatusCode::OK, resp_headers, body).into_response()
    }

    fn request_protocol(&self, headers: &HeaderMap) -> &str {
        match headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(',').next())
            .map(str::trim)
        {
            Some(p) if p.eq_ignore_ascii_case("https") => "https",
            Some(p) if p.eq_ignore_ascii_case("http") => "http",
            _ => self.http_protocol.as_str(),
        }
    }

    fn safe_host_authority<'a>(
        &'a self,
        raw_host: &'a str,
        resolved_domain_or_id: &'a str,
        is_preview: bool,
    ) -> &'a str {
        let primary_hostname = split_valid_host_authority(&self.primary_host)
            .map(|(h, _)| h)
            .unwrap_or_else(|| self.primary_host.as_str());
        if let Some((host_only, _port)) = split_valid_host_authority(raw_host) {
            if is_preview {
                if host_only.eq_ignore_ascii_case(primary_hostname) {
                    return raw_host.trim();
                }
                return self.primary_host.as_str();
            }
            if host_only.eq_ignore_ascii_case(resolved_domain_or_id.trim()) {
                return raw_host.trim();
            }
            return resolved_domain_or_id.trim();
        }
        if is_preview {
            self.primary_host.as_str()
        } else {
            resolved_domain_or_id.trim()
        }
    }

    async fn current_product_name(&self) -> String {
        let branding = self.branding.current_branding().await;
        branding
            .as_ref()
            .map_or(
                DEFAULT_PRODUCT_NAME,
                ProductBranding::effective_product_name,
            )
            .to_string()
    }
}

/// Parses a strict `host[:port]` authority (supporting bracketed IPv6) and rejects
/// userinfo (`@`), path/query/fragment delimiters, whitespace, or non-numeric ports.
fn split_valid_host_authority(raw: &str) -> Option<(&str, Option<u16>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains(['@', '/', '\\', '?', '#', ',', ')', '(', '<', '>'])
        || trimmed.chars().any(char::is_whitespace)
    {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let close = rest.find(']')?;
        let ipv6_host = &trimmed[..=close + 1];
        let after = &rest[close + 1..];
        if after.is_empty() {
            return Some((ipv6_host, None));
        }
        let port_str = after.strip_prefix(':')?;
        let port = port_str.parse::<u16>().ok()?;
        return Some((ipv6_host, Some(port)));
    }
    if let Some((host, port_str)) = trimmed.split_once(':') {
        if host.is_empty() || port_str.contains(':') {
            return None;
        }
        let port = port_str.parse::<u16>().ok()?;
        return Some((host, Some(port)));
    }
    Some((trimmed, None))
}

/// The page a feed's request names, as the request is counted: a short hash, so a host name
/// never becomes a raw key. `feed` keeps a page's feeds apart: `s` is its maintenance calendar
/// (`StatusPageMaintenanceCalendarFeed.getRateLimitKey`), `r` its RSS feed (`rssFeedRateLimit`
/// of Node's `Frontend/Index.ts`).
fn feed_limit_key(feed: &str, id_or_host: &str) -> String {
    let page = id_or_host.trim().to_lowercase();
    if page.is_empty() {
        return format!("{feed}:none");
    }
    let digest = hex::encode(Sha256::digest(page.as_bytes()));
    format!("{feed}:{}", digest.get(..16).unwrap_or_default())
}

fn public_text_error_response(
    status: StatusCode,
    message: &'static str,
    robots_directive: &'static str,
) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    headers.insert(
        HeaderName::from_static("x-robots-tag"),
        HeaderValue::from_static(robots_directive),
    );
    (status, headers, message).into_response()
}

enum MaintenanceEventQuery {
    All,
    Event(String),
    Invalid,
}

fn parse_maintenance_event_query(uri: &Uri) -> MaintenanceEventQuery {
    let Some(query) = uri.query() else {
        return MaintenanceEventQuery::All;
    };
    let Some((_, raw_val)) =
        url::form_urlencoded::parse(query.as_bytes()).find(|(k, _)| k == "event")
    else {
        return MaintenanceEventQuery::All;
    };
    let trimmed = raw_val.trim();
    if trimmed.is_empty() {
        return MaintenanceEventQuery::All;
    }
    if is_uuid(trimmed) {
        MaintenanceEventQuery::Event(trimmed.to_ascii_lowercase())
    } else {
        MaintenanceEventQuery::Invalid
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_maintenance_event_query_handles_unrelated_and_empty_params(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let no_query: Uri = "/maintenance.ics".parse()?;
        assert!(matches!(
            parse_maintenance_event_query(&no_query),
            MaintenanceEventQuery::All
        ));
        let unrelated: Uri = "/maintenance.ics?foo=bar".parse()?;
        assert!(matches!(
            parse_maintenance_event_query(&unrelated),
            MaintenanceEventQuery::All
        ));
        let blank_event: Uri = "/maintenance.ics?event=%20%20".parse()?;
        assert!(matches!(
            parse_maintenance_event_query(&blank_event),
            MaintenanceEventQuery::All
        ));
        let invalid: Uri = "/maintenance.ics?event=not-a-uuid".parse()?;
        assert!(matches!(
            parse_maintenance_event_query(&invalid),
            MaintenanceEventQuery::Invalid
        ));
        Ok(())
    }

    /// The addresses `Frontend/Index.ts` registers its feeds at; any other is a page's.
    #[test]
    fn a_feed_is_told_by_its_address() {
        for (path, feed) in [
            ("/rss", Feed::Rss(None)),
            ("/maintenance.ics", Feed::MaintenanceCalendar(None)),
            ("/llms.txt", Feed::LlmsTxt),
            ("/status-page/a/rss", Feed::Rss(Some("a"))),
            (
                "/status-page/a/maintenance.ics",
                Feed::MaintenanceCalendar(Some("a")),
            ),
            ("/status-page/a/llms.txt", Feed::StatusPageLlmsTxt("a")),
            (
                "/public-dashboard/a/llms.txt",
                Feed::PublicDashboardLlmsTxt("a"),
            ),
        ] {
            assert_eq!(Feed::at(path), Some(feed), "{path}");
        }
        for path in [
            "",
            "/",
            "/rss/",
            "/x/rss",
            "/status-page/rss",
            "/status-page//rss",
            "/status-page/a",
            "/status-page/a/b/rss",
            "/status-page/a/b/maintenance.ics",
            "/status-page/a/b/llms.txt",
            "/public-dashboard/a/rss",
            "/public-dashboard/a/b/llms.txt",
        ] {
            assert_eq!(Feed::at(path), None, "{path}");
        }
    }
}
