//! Manifest, service worker, RSS, maintenance calendar ICS, and `llms.txt` handlers for `SpaHostState`.

use crate::feeds::{
    calendar_etag, format_rfc2822_utc, if_none_match_matches, render_public_dashboard_llms_txt,
    render_status_page_llms_txt, render_status_page_maintenance_ics, render_status_page_rss_xml,
    rss_etag, LLMS_TXT_CACHE_CONTROL, MAINTENANCE_CALENDAR_CACHE_CONTROL,
    MAINTENANCE_CALENDAR_FILE_NAME, MAINTENANCE_CALENDAR_RESPONSE_MAX_AGE_SECONDS,
    PRIVATE_FEED_CACHE_CONTROL, PUBLIC_STATUS_PAGE_RSS_CACHE_CONTROL,
    STATUS_PAGE_CALENDAR_EVENT_NOT_FOUND_MESSAGE, STATUS_PAGE_CALENDAR_NOT_FOUND_MESSAGE,
    STATUS_PAGE_CALENDAR_SIGN_IN_MESSAGE,
};
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use chrono::{Duration, Utc};
use std::net::IpAddr;

use super::*;

impl SpaHostState {
    pub(super) async fn handle_manifest(&self) -> Response {
        let branding = self.branding.current_branding().await;
        if let Some(branded) =
            apply_product_branding_to_manifest(&self.config.base_manifest, branding.as_ref())
        {
            let body = branded.to_string();
            return (
                StatusCode::OK,
                [
                    (
                        header::CONTENT_TYPE,
                        "application/manifest+json; charset=utf-8",
                    ),
                    (header::CACHE_CONTROL, "private, no-store, max-age=0"),
                ],
                body,
            )
                .into_response();
        }
        let body = self.config.base_manifest.to_string();
        (
            StatusCode::OK,
            [
                (
                    header::CONTENT_TYPE,
                    "application/manifest+json; charset=utf-8",
                ),
                (header::CACHE_CONTROL, "public, max-age=3600"),
            ],
            body,
        )
            .into_response()
    }

    pub(super) fn handle_service_worker(&self) -> Response {
        (
            StatusCode::OK,
            [
                (
                    header::CONTENT_TYPE,
                    "application/javascript; charset=utf-8",
                ),
                (header::CACHE_CONTROL, "no-store"),
            ],
            self.config.service_worker_js.clone(),
        )
            .into_response()
    }

    pub(super) fn handle_browserconfig(&self) -> Response {
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/xml; charset=utf-8"),
                (header::CACHE_CONTROL, "public, max-age=3600"),
            ],
            self.config.browserconfig_xml.clone(),
        )
            .into_response()
    }

    pub(super) async fn handle_rss(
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
        if let Some(refused) = self.calendar_limits.enforce(&feed, &address).await {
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
        let host = self.request_host_authority(raw_host);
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

    pub(super) async fn handle_maintenance_ics(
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
        if let Some(refused) = self.calendar_limits.enforce(&calendar, &address).await {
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
        let host = self.request_host_authority(raw_host);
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

    pub(super) async fn handle_root_llms_txt(
        &self,
        headers: &HeaderMap,
        raw_host: &str,
        is_primary: bool,
    ) -> Response {
        let hostname = crate::public_pages::request_hostname(raw_host);
        if !hostname.is_empty()
            && !is_primary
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

    pub(super) async fn handle_status_page_llms_txt(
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
        if meta.is_archived_or_missing {
            return public_text_error_response(
                StatusCode::NOT_FOUND,
                "Status page not found",
                "noindex, nofollow",
            );
        }

        let protocol = self.request_protocol(headers);
        let host = self.request_host_authority(raw_host);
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
        if !meta.allow_search_engine_indexing || is_preview {
            resp_headers.insert(
                HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex, nofollow"),
            );
        }
        (StatusCode::OK, resp_headers, body).into_response()
    }

    pub(super) async fn handle_public_dashboard_llms_txt(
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
        if meta.is_private_or_missing {
            return public_text_error_response(
                StatusCode::NOT_FOUND,
                "Dashboard not found",
                "noindex, nofollow",
            );
        }

        let protocol = self.request_protocol(headers);
        let host = self.request_host_authority(raw_host);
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
        (StatusCode::OK, resp_headers, body).into_response()
    }
}
