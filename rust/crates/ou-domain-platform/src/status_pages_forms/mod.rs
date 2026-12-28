//! Wave 5: `StatusPageAPI`, `StatusPageSubscriberAPI`, `StatusPageAnnouncementAPI`,
//! the writers of a status page's feed, `ScheduledMaintenanceAPI` (forward-only stages &
//! batched monitor pause/release), `FormAPI` (share-key & custom-domain public routes,
//! foreign-page origin guard, JSON body enforcement, separate read/submit rate limits),
//! and `FormFollowUpRecordAPI`.

mod embedded_and_maintenance;
mod follow_up_people;
mod follow_up_records;
mod follow_up_reply;
mod form_submission_automations;
mod form_submit_and_follow_up;
mod staff_follow_up;
mod status_pages;
mod status_pages_items;

pub use embedded_and_maintenance::*;
use follow_up_people::*;
use follow_up_records::*;
pub use follow_up_records::{
    notify_form_followers_of_state_change, tell_form_followers_of_state_change,
    FormFollowUpStateChangeInput, FORM_FOLLOW_UP_RECORD_GONE_MESSAGE,
};
use follow_up_reply::*;
pub use form_submission_automations::FormAutomations;
use form_submission_automations::*;
use form_submit_and_follow_up::*;
use staff_follow_up::*;
pub use status_pages::*;
pub use status_pages_items::*;

use crate::custom_domain_readiness;
use crate::state::PlatformDomainState;
use crate::status_page_content;
use crate::status_page_reach;
use crate::status_page_subscribers;
use axum::routing::{get, post, put};
use axum::Router;
use ou_config::escape::escape_xml;
use std::sync::Arc;

// ============================================================================
// Constants
// ============================================================================

/// A project attachment that is not there, or not the reader's (Node's words).
pub(super) const ATTACHMENT_NOT_FOUND: &str = "Attachment not found";

/// Exact static HTML returned by legacy `GET /status-page-subscriber/unsubscribe/:id`
/// when the subscriber ID is invalid or unknown (never echoes request input).
pub const OUT_OF_DATE_UNSUBSCRIBE_LINK_HTML: &str = "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\" /><meta name=\"robots\" content=\"noindex\" /><meta name=\"referrer\" content=\"no-referrer\" /><title>Unsubscribe link out of date</title></head><body><p>This unsubscribe link is out of date. To unsubscribe, use the unsubscribe link at the bottom of a recent message from the status page.</p></body></html>";

/// Header required on public form GET reads (`FormPublic.ts`).
pub const FORM_PAGE_HEADER: &str = "x-oneuptime-form";
/// Required value for `FORM_PAGE_HEADER`.
pub const FORM_PAGE_HEADER_VALUE: &str = "1";

// ============================================================================
// RSS / llms.txt Rendering
// ============================================================================

/// Default product name used in rendered `llms.txt` documents when unset or blank.
pub const DEFAULT_LLMS_PRODUCT_NAME: &str = "OneUptime";

/// Shared channel metadata for [`render_rss_2_0_xml`].
#[derive(Debug, Clone)]
pub struct RssChannelMeta<'a> {
    /// Channel `<title>`.
    pub title: &'a str,
    /// Channel `<link>`.
    pub link: &'a str,
    /// Channel `<description>`.
    pub description: &'a str,
    /// Optional Atom self-link (`<atom:link href="..." rel="self" ... />`).
    pub atom_self_href: Option<&'a str>,
    /// Optional RFC-2822 `<lastBuildDate>`.
    pub last_build_date: Option<&'a str>,
}

/// Shared item entry for [`render_rss_2_0_xml`].
#[derive(Debug, Clone)]
pub struct RssFeedItem {
    /// Item `<title>`.
    pub title: String,
    /// Item `<description>`.
    pub description: String,
    /// Optional item `<link>` (omitted on compact feeds).
    pub link: Option<String>,
    /// Item `<guid>`.
    pub guid: String,
    /// Optional RFC-2822 `<pubDate>`.
    pub pub_date: Option<String>,
}

/// The RSS 2.0 document of a feed.
pub fn render_rss_2_0_xml(channel: &RssChannelMeta<'_>, items: &[RssFeedItem]) -> String {
    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    if channel.atom_self_href.is_some() {
        xml.push_str("<rss version=\"2.0\" xmlns:atom=\"http://www.w3.org/2005/Atom\">\n");
    } else {
        xml.push_str("<rss version=\"2.0\">\n");
    }
    xml.push_str("<channel>\n");
    xml.push_str(&format!("<title>{}</title>\n", escape_xml(channel.title)));
    xml.push_str(&format!("<link>{}</link>\n", escape_xml(channel.link)));
    xml.push_str(&format!(
        "<description>{}</description>\n",
        escape_xml(channel.description)
    ));
    if let Some(self_href) = channel.atom_self_href {
        xml.push_str(&format!(
            "<atom:link href=\"{}\" rel=\"self\" type=\"application/rss+xml\" />\n",
            escape_xml(self_href)
        ));
    }
    if let Some(last_build) = channel.last_build_date {
        xml.push_str(&format!("<lastBuildDate>{last_build}</lastBuildDate>\n"));
    }

    for item in items {
        if channel.atom_self_href.is_some() {
            xml.push_str("\n<item>\n");
            xml.push_str(&format!("<title>{}</title>\n", escape_xml(&item.title)));
            xml.push_str(&format!(
                "<description>{}</description>\n",
                escape_xml(&item.description)
            ));
            if let Some(link) = item.link.as_deref() {
                xml.push_str(&format!("<link>{}</link>\n", escape_xml(link)));
            }
            xml.push_str(&format!("<guid>{}</guid>", escape_xml(&item.guid)));
            if let Some(pub_date) = item.pub_date.as_deref() {
                xml.push_str(&format!("\n<pubDate>{pub_date}</pubDate>"));
            }
            xml.push_str("\n</item>");
        } else {
            xml.push_str(&format!(
                "<item><title>{}</title><description>{}</description><guid>{}</guid></item>\n",
                escape_xml(&item.title),
                escape_xml(&item.description),
                escape_xml(&item.guid)
            ));
        }
    }

    if channel.atom_self_href.is_some() {
        xml.push_str("\n</channel>\n</rss>");
    } else {
        xml.push_str("</channel>\n</rss>\n");
    }
    xml
}

/// What a status page's `/llms.txt` says.
pub fn render_status_page_llms_txt_with_product(
    title: &str,
    product_name: &str,
    rss_feed_url: &str,
    overview_api_url: &str,
) -> String {
    let product = if product_name.trim().is_empty() {
        DEFAULT_LLMS_PRODUCT_NAME
    } else {
        product_name.trim()
    };
    format!(
        "# {title} Status\n\n\
> This is a service status page powered by {product}. It shows real-time status, incidents, announcements, and maintenance events.\n\n\
- [RSS Feed]({rss_feed_url}): RSS feed of incidents, announcements, and maintenance events.\n\
- [Status Overview JSON]({overview_api_url}): Machine-readable JSON overview of the current status, resources, active incidents, announcements, and maintenance events (HTTP GET).\n"
    )
}

/// What a public dashboard's `/llms.txt` says.
pub fn render_public_dashboard_llms_txt_with_product(
    title: &str,
    product_name: &str,
    overview_api_url: &str,
) -> String {
    let product = if product_name.trim().is_empty() {
        DEFAULT_LLMS_PRODUCT_NAME
    } else {
        product_name.trim()
    };
    format!(
        "# {title}\n\n\
> This is a public dashboard powered by {product}. It shows real-time charts, metrics, and monitoring data.\n\n\
- [Dashboard Overview JSON]({overview_api_url}): Machine-readable JSON overview of this dashboard — its title, description, widgets, and the metric names it displays (HTTP GET).\n"
    )
}

// ============================================================================
// Router Mounting
// ============================================================================

/// Builds all `/api` routes for Status Pages, Scheduled Maintenance, and Forms.
pub fn api_routes() -> Router<Arc<PlatformDomainState>> {
    status_page_api_routes().merge(maintenance_and_form_api_routes())
}

fn status_page_api_routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        // -- StatusPage Assets / SEO / Badges / Attachments --
        .route("/status-page/seo/{statusPageIdOrDomain}", get(status_page_seo))
        .route(
            "/status-page/favicon/{statusPageIdOrDomain}",
            get(status_page_favicon),
        )
        .route(
            "/status-page/logo/{statusPageIdOrDomain}",
            get(status_page_logo),
        )
        .route(
            "/status-page/dark-theme-logo/{statusPageIdOrDomain}",
            get(status_page_dark_logo),
        )
        .route(
            "/status-page/cover-image/{statusPageIdOrDomain}",
            get(status_page_cover_image),
        )
        .route("/status-page/badge/{statusPageId}", get(status_page_badge))
        .route(
            "/status-page/incident-public-note/attachment/{statusPageId}/{incidentId}/{noteId}/{fileId}",
            get(status_page_content::incident_public_note_attachment),
        )
        .route(
            "/status-page/incident-episode-public-note/attachment/{statusPageId}/{episodeId}/{noteId}/{fileId}",
            get(status_page_content::incident_episode_public_note_attachment),
        )
        .route(
            "/status-page/incident/postmortem/attachment/{statusPageId}/{incidentId}/{fileId}",
            get(status_page_content::incident_postmortem_attachment),
        )
        .route(
            "/status-page/scheduled-maintenance-public-note/attachment/{statusPageId}/{scheduledMaintenanceId}/{noteId}/{fileId}",
            get(status_page_maintenance_note_attachment),
        )
        .route(
            "/status-page/status-page-announcement/attachment/{statusPageId}/{announcementId}/{fileId}",
            get(status_page_announcement_attachment),
        )
        // -- StatusPage Public / Private Data (GET & POST) --
        .route(
            "/status-page/overview/{statusPageIdOrDomain}",
            get(status_page_overview).post(status_page_overview),
        )
        .route(
            "/status-page/summary/{statusPageIdOrDomain}",
            get(status_page_summary).post(status_page_summary),
        )
        .route(
            "/status-page/incidents/{statusPageIdOrDomain}",
            get(status_page_incidents).post(status_page_incidents),
        )
        .route(
            "/status-page/incidents/{statusPageIdOrDomain}/{incidentId}",
            get(status_page_incident_item).post(status_page_incident_item),
        )
        .route(
            "/status-page/episodes/{statusPageIdOrDomain}",
            get(status_page_episodes).post(status_page_episodes),
        )
        .route(
            "/status-page/episodes/{statusPageIdOrDomain}/{episodeId}",
            get(status_page_episode_item).post(status_page_episode_item),
        )
        .route(
            "/status-page/scheduled-maintenance-events/{statusPageIdOrDomain}",
            get(status_page_maintenances).post(status_page_maintenances),
        )
        .route(
            "/status-page/scheduled-maintenance-events/{statusPageIdOrDomain}/{scheduledMaintenanceId}",
            get(status_page_maintenance_item).post(status_page_maintenance_item),
        )
        .route(
            "/status-page/announcements/{statusPageIdOrDomain}",
            get(status_page_content::announcements).post(status_page_content::announcements),
        )
        .route(
            "/status-page/announcements/{statusPageIdOrDomain}/{announcementId}",
            get(status_page_content::announcement).post(status_page_content::announcement),
        )
        .route(
            "/status-page/resources/{statusPageId}",
            post(status_page_resources),
        )
        .route(
            "/status-page/resources/{statusPageId}/{subscriberId}/{token}",
            post(status_page_subscriber_resources),
        )
        .route(
            "/status-page/uptime/{statusPageId}",
            post(status_page_uptime),
        )
        // -- StatusPage Auth & Domains --
        .route("/status-page/domain", post(status_page_domain_lookup))
        .route(
            "/status-page/master-page/{statusPageId}",
            get(status_page_master_page).post(status_page_master_page),
        )
        .route(
            "/status-page/master-password/{statusPageId}",
            post(status_page_master_password),
        )
        .route("/status-page/sso/{statusPageId}", post(status_page_sso))
        .route("/status-page/oidc/{statusPageId}", post(status_page_oidc))
        .route(
            "/status-page/cname-verification/{token}",
            get(status_page_cname_verification),
        )
        .route(
            "/status-page/custom-domain-readiness/{proof}",
            get(custom_domain_readiness::readiness_get)
                .post(custom_domain_readiness::readiness_post),
        )
        .route(
            "/status-page/.well-known/acme-challenge/{token}",
            get(status_page_acme_challenge),
        )
        .route(
            "/status-page/listing-monitors",
            post(crate::status_page_listing_monitors::post_status_pages_listing_monitors),
        )
        .route(
            "/status-page/test-email-report",
            post(crate::status_page_test_report::post_status_page_test_email_report),
        )
        .route(
            "/status-page/undelivered-report/{statusPageId}",
            get(crate::status_page_undelivered_report::get_status_page_undelivered_report),
        )
        // -- StatusPage Subscribers --
        .route(
            "/status-page/subscribe/{statusPageId}",
            post(status_page_subscribers::subscribe),
        )
        .route(
            "/status-page/manage-subscription/{statusPageId}",
            post(status_page_subscribers::manage_subscription),
        )
        .route(
            "/status-page/confirm-subscription/{statusPageSubscriberId}",
            get(status_page_subscribers::confirm_subscription),
        )
        .route(
            "/status-page/unsubscribe/{statusPageId}/{subscriberId}/{token}",
            get(status_page_subscribers::get_unsubscribe_link_details)
                .post(status_page_subscribers::unsubscribe_with_link),
        )
        .route(
            "/status-page/update-subscription/{statusPageId}/{subscriberId}/{token}",
            put(status_page_subscribers::update_subscription),
        )
        .route(
            "/status-page/get-subscription/{statusPageId}/{subscriberId}/{token}",
            post(status_page_subscribers::get_subscription),
        )
        // -- Legacy StatusPageSubscriberAPI (non-mutating redirect without exposing token) --
        .route(
            "/status-page-subscriber/unsubscribe/{id}",
            get(legacy_status_page_unsubscribe),
        )
        // -- StatusPageAnnouncementAPI --
        .route(
            "/status-page-announcement/attachment/{projectId}/{announcementId}/{fileId}",
            get(announcement_attachment),
        )
        .route(
            "/status-page-announcement/reach",
            post(status_page_reach::announcement),
        )
        // -- Embedded Forms on Status Page --
        .route(
            "/status-page/forms/{statusPageId}",
            get(status_page_list_forms),
        )
        .route(
            "/status-page/forms/{statusPageId}/{formId}",
            get(status_page_get_form),
        )
        .route(
            "/status-page/forms/{statusPageId}/{formId}/submit",
            post(status_page_submit_form),
        )
        .route(
            "/status-page/forms/{statusPageId}/{formId}/follow-up",
            post(status_page_form_follow_up),
        )
        .route(
            "/status-page/forms/{statusPageId}/{formId}/follow-up/reply",
            post(status_page_form_follow_up_reply),
        )
        .route(
            "/status-page/forms/{statusPageId}/{formId}/follow-up/people",
            post(status_page_form_follow_up_people),
        )
        .route(
            "/status-page/forms/{statusPageId}/{formId}/follow-up/stop",
            post(status_page_form_follow_up_stop),
        )
}

fn maintenance_and_form_api_routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        // -- ScheduledMaintenanceAPI & Companions --
        // (`/scheduled-maintenance/generate-note-from-ai/:id`, which drafts a note with
        // OneUptime AI, is served by `ou-domain-incidents` with the other "Generate with AI"
        // routes.)
        .route(
            "/scheduled-maintenance/public-note-reach",
            post(status_page_reach::maintenance_public_note),
        )
        .route(
            "/scheduled-maintenance/reach",
            post(status_page_reach::maintenance_event),
        )
        .route(
            "/scheduled-maintenance-template/reach",
            post(status_page_reach::maintenance_template),
        )
        .route(
            "/scheduled-maintenance-external-calendar/{id}/read-now",
            post(crate::external_calendar_read_now::post_external_calendar_read_now),
        )
        .route(
            "/scheduled-maintenance-public-note/attachment/{projectId}/{noteId}/{fileId}",
            get(maintenance_public_note_attachment),
        )
        .route(
            "/scheduled-maintenance-internal-note/attachment/{projectId}/{noteId}/{fileId}",
            get(maintenance_internal_note_attachment),
        )
        // -- FormAPI (Share-Key Public Routes) --
        .route(
            "/form/public/{shareKey}/sign-in-state",
            get(form_public_sign_in_state),
        )
        .route("/form/public/{shareKey}", get(form_public_get))
        .route("/form/public/{shareKey}/submit", post(form_public_submit))
        .route(
            "/form/public/{shareKey}/follow-up",
            post(form_public_follow_up),
        )
        .route(
            "/form/public/{shareKey}/follow-up/reply",
            post(form_public_follow_up_reply),
        )
        .route(
            "/form/public/{shareKey}/follow-up/people",
            post(form_public_follow_up_people),
        )
        .route(
            "/form/public/{shareKey}/follow-up/stop",
            post(form_public_follow_up_stop),
        )
        .route(
            "/form/public/{shareKey}/follow-up/mine",
            get(form_public_follow_up_mine),
        )
        // -- FormAPI (Custom-Domain Public Routes) --
        .route(
            "/form/custom-domain/sign-in-state",
            get(form_custom_domain_sign_in_state),
        )
        .route("/form/custom-domain", get(form_custom_domain_get))
        .route(
            "/form/custom-domain/submit",
            post(form_custom_domain_submit),
        )
        .route(
            "/form/custom-domain/follow-up",
            post(form_custom_domain_follow_up),
        )
        .route(
            "/form/custom-domain/follow-up/reply",
            post(form_custom_domain_follow_up_reply),
        )
        .route(
            "/form/custom-domain/follow-up/people",
            post(form_custom_domain_follow_up_people),
        )
        .route(
            "/form/custom-domain/follow-up/stop",
            post(form_custom_domain_follow_up_stop),
        )
        .route(
            "/form/custom-domain/follow-up/mine",
            get(form_custom_domain_follow_up_mine),
        )
        .route(
            "/form/custom-domain/cname-verification/{token}",
            get(form_custom_domain_cname_verification),
        )
        // -- FormFollowUpRecordAPI (Staff Routes) --
        .route(
            "/form-follow-up/{recordType}/{recordId}",
            get(staff_follow_up_get),
        )
        .route(
            "/form-follow-up/{recordType}/{recordId}/reply",
            post(staff_follow_up_reply),
        )
        .route(
            "/form-follow-up/{recordType}/{recordId}/people",
            post(staff_follow_up_add_person),
        )
        .route(
            "/form-follow-up/{recordType}/{recordId}/people/{followerId}/remove",
            post(staff_follow_up_remove_person),
        )
}
