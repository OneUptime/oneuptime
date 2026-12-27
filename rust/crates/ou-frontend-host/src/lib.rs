//! What the frontends' pages are served with, ACME/X.509 certificate helpers, 17-locale `/docs`
//! engine, and `ou-schema-ir`-powered `/reference` APIReference
//! (`#13756`, `#13767`, `#14410`).

pub mod acme;
pub mod acme_order_error;
#[cfg(feature = "testing")]
pub mod acme_testing;
pub mod api_reference;
pub mod dns01;
pub mod docs;
pub mod feeds;
pub mod ingress;
pub mod pg_resolver;
pub mod public_pages;
pub mod repo_docs;
pub mod site_links;
pub mod spa;
#[cfg(feature = "testing")]
pub mod testing;
pub mod tls;
pub mod uploaded_certificates;

#[cfg(any(test, feature = "testing"))]
pub use feeds::unfold_ical;
pub use feeds::{
    calendar_etag, escape_ical_text, fold_ical_line, if_none_match_matches,
    maintenance_description_to_plain_text, render_public_dashboard_llms_txt,
    render_status_page_llms_txt, render_status_page_maintenance_ics, render_status_page_rss_xml,
    rss_etag, IncidentDisplayMode, MaintenanceCalendarEvent, StatusPageMaintenanceFeedData,
    StatusPageRssAnnouncement, StatusPageRssEpisode, StatusPageRssFeedData, StatusPageRssIncident,
    StatusPageRssMaintenance, MAINTENANCE_CALENDAR_MAX_EVENTS,
};
pub use public_pages::{
    read_frontend_tailwind_classes, read_stylesheet_classes, status_page_loads_tailwind_runtime,
    stylesheet_holds_custom_code_classes,
};

use ou_security::{
    InMemoryRateLimitStore, OnCallCalendarFeedRateLimit, OnCallCalendarFeedRateLimitConfig,
};
use std::sync::Arc;

/// The limits of the status pages' feeds, counted in this process: for callers that do not
/// mount a Valkey-backed `OnCallCalendarFeedRateLimit`.
pub fn in_process_calendar_limits() -> OnCallCalendarFeedRateLimit {
    OnCallCalendarFeedRateLimit::new(
        Arc::new(InMemoryRateLimitStore::new()),
        OnCallCalendarFeedRateLimitConfig::default(),
    )
}
