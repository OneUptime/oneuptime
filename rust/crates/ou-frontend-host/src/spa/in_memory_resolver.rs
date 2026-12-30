//! The pages a test keeps in memory.

use super::{
    CustomDomainKind, FrontendDomainResolver, PublicDashboardDocumentMeta, StatusPageDocumentMeta,
};
use crate::feeds::{StatusPageMaintenanceFeedData, StatusPageRssFeedData};
use crate::tls::normalize_hostname;
use async_trait::async_trait;
use axum::http::HeaderMap;
use std::collections::HashMap;
use std::net::IpAddr;

/// A resolver over maps, for tests.
#[derive(Debug, Default)]
pub struct InMemoryFrontendResolver {
    /// Custom domain map (`lowercase host -> CustomDomainKind`).
    pub custom_domains: HashMap<String, CustomDomainKind>,
    /// Status page records (`id or host -> StatusPageDocumentMeta`).
    pub status_pages: HashMap<String, StatusPageDocumentMeta>,
    /// Public dashboard records (`id or host -> PublicDashboardDocumentMeta`).
    pub public_dashboards: HashMap<String, PublicDashboardDocumentMeta>,
    /// The names of the forms whose domains these are (`lowercase host -> name`), shown to
    /// every visitor.
    pub form_names: HashMap<String, String>,
    /// The status pages whose own code is served on these hosts (`lowercase host -> id`).
    pub customization_hosts: HashMap<String, String>,
    /// Optional explicit RSS feed datasets (`id or host -> StatusPageRssFeedData`).
    pub rss_feeds: HashMap<String, StatusPageRssFeedData>,
    /// Optional explicit maintenance calendar datasets (`id or host -> StatusPageMaintenanceFeedData`).
    pub maintenance_calendars: HashMap<String, StatusPageMaintenanceFeedData>,
}

#[async_trait]
impl FrontendDomainResolver for InMemoryFrontendResolver {
    async fn resolve_custom_domain(&self, raw_host: &str) -> Option<CustomDomainKind> {
        let host = normalize_hostname(raw_host);
        self.custom_domains.get(&host).cloned()
    }

    /// A page it knows, by its id or a host; none for an empty name; and for any other
    /// name, that no page answers.
    async fn resolve_status_page(
        &self,
        id_or_host: &str,
        _is_preview_path: bool,
    ) -> Option<StatusPageDocumentMeta> {
        let key = normalize_hostname(id_or_host);
        let known = self.status_pages.get(&key);
        let known = known.or_else(|| self.status_pages.get(id_or_host)).cloned();
        (!key.is_empty()).then(|| known.unwrap_or_else(StatusPageDocumentMeta::not_found))
    }

    /// A dashboard it knows, answered as [`Self::resolve_status_page`] answers a page.
    async fn resolve_public_dashboard(
        &self,
        id_or_host: &str,
        _is_preview_path: bool,
    ) -> Option<PublicDashboardDocumentMeta> {
        let key = normalize_hostname(id_or_host);
        let known = self.public_dashboards.get(&key);
        let known = known
            .or_else(|| self.public_dashboards.get(id_or_host))
            .cloned();
        (!key.is_empty()).then(|| known.unwrap_or_else(PublicDashboardDocumentMeta::not_found))
    }

    async fn form_name_on_custom_domain(
        &self,
        hostname: &str,
        _client_ip: Option<&str>,
    ) -> Option<String> {
        self.form_names.get(&normalize_hostname(hostname)).cloned()
    }

    async fn can_serve_status_page_customizations(
        &self,
        raw_host: &str,
        status_page_id: &str,
    ) -> bool {
        self.customization_hosts
            .get(&normalize_hostname(raw_host))
            .is_some_and(|id| id.eq_ignore_ascii_case(status_page_id))
    }

    async fn load_status_page_rss_data(
        &self,
        id_or_host: &str,
        is_preview: bool,
        _headers: &HeaderMap,
        _client_ip: Option<IpAddr>,
    ) -> Option<StatusPageRssFeedData> {
        let key = normalize_hostname(id_or_host);
        if key.is_empty() {
            return None;
        }
        let meta = self
            .status_pages
            .get(&key)
            .or_else(|| self.status_pages.get(id_or_host));
        if meta.is_some_and(|m| m.is_archived_or_missing) {
            return None;
        }
        let direct = self
            .rss_feeds
            .get(&key)
            .or_else(|| self.rss_feeds.get(id_or_host))
            .or_else(|| {
                meta.and_then(|m| {
                    let norm_id = normalize_hostname(&m.id);
                    self.rss_feeds
                        .get(&norm_id)
                        .or_else(|| self.rss_feeds.get(&m.id))
                })
            })
            .cloned();
        if let Some(mut data) = direct {
            if is_preview {
                data.is_search_engine_indexing_enabled = false;
            }
            if !data.can_read() {
                data.incidents.clear();
                data.episodes.clear();
                data.announcements.clear();
                data.scheduled_maintenances.clear();
            }
            return Some(data);
        }
        let meta = meta?;
        Some(StatusPageRssFeedData {
            status_page_id: if is_preview {
                id_or_host.to_string()
            } else {
                meta.id.clone()
            },
            title: meta.title.clone(),
            description: meta.description.clone(),
            is_search_engine_indexing_enabled: !is_preview && meta.allow_search_engine_indexing,
            is_open_to_everyone: meta.is_open_to_everyone,
            ..StatusPageRssFeedData::default()
        })
    }

    async fn load_status_page_maintenance_calendar_data(
        &self,
        id_or_host: &str,
        is_preview: bool,
        event_id: Option<&str>,
        _headers: &HeaderMap,
        _client_ip: Option<IpAddr>,
    ) -> Option<StatusPageMaintenanceFeedData> {
        let key = normalize_hostname(id_or_host);
        if key.is_empty() {
            return None;
        }
        let meta = self
            .status_pages
            .get(&key)
            .or_else(|| self.status_pages.get(id_or_host));
        if meta.is_some_and(|m| m.is_archived_or_missing) {
            return None;
        }
        let direct = self
            .maintenance_calendars
            .get(&key)
            .or_else(|| self.maintenance_calendars.get(id_or_host))
            .or_else(|| {
                meta.and_then(|m| {
                    let norm_id = normalize_hostname(&m.id);
                    self.maintenance_calendars
                        .get(&norm_id)
                        .or_else(|| self.maintenance_calendars.get(&m.id))
                })
            })
            .cloned();
        if let Some(mut data) = direct {
            if !data.can_read() || !data.shows_maintenance {
                data.events.clear();
            } else if let Some(eid) = event_id {
                let wanted = eid.trim().to_ascii_lowercase();
                data.events
                    .retain(|ev| ev.id.trim().to_ascii_lowercase() == wanted);
            }
            return Some(data);
        }
        let meta = meta?;
        Some(StatusPageMaintenanceFeedData {
            status_page_id: if is_preview {
                id_or_host.to_string()
            } else {
                meta.id.clone()
            },
            page_title: meta.title.clone(),
            is_open_to_everyone: meta.is_open_to_everyone,
            shows_maintenance: true,
            ..StatusPageMaintenanceFeedData::default()
        })
    }
}
