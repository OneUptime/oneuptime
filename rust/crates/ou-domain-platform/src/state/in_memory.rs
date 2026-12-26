mod services;
mod store_impl;

pub use services::*;

use super::*;
use crate::maintenance_calendar::{
    TeamMaintenanceCalendarData, TeamMaintenanceCalendarEvent, MAINTENANCE_CALENDAR_MAX_EVENTS,
};
use crate::node_rows::{ContentRead, NodeRow};
use crate::oncall_calendar_feed::ScheduleSegments;
use crate::topology::{
    evaluate_collection_page, evaluate_collection_search, evaluate_entity,
    evaluate_entity_all_time, evaluate_entity_all_time_connections, evaluate_entity_connections,
    evaluate_infrastructure, evaluate_service_map, TopologyCollectionRequest,
    TopologyCollectionSearchRequest, TopologyEntityAllTimeConnectionsRequest,
    TopologyEntityAllTimeRequest, TopologyEntityConnectionsRequest, TopologyEntityRequest,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use parking_lot::RwLock;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use uuid::Uuid;

// ============================================================================
// Complete In-Memory Reference Implementations
// ============================================================================

pub(super) type VerifiedDomainEntry = (String, bool, bool);

/// Thread-safe in-memory reference `PlatformStore`.
#[derive(Debug, Default)]
pub struct InMemoryPlatformStore {
    pub(super) slos: RwLock<HashMap<(String, String), SloRecord>>,
    pub(super) burn_rate_rules: RwLock<HashMap<String, Vec<SloBurnRateRuleRecord>>>,
    pub(super) policy_tiers: RwLock<HashMap<String, Vec<SloErrorBudgetPolicyTierRecord>>>,
    pub(super) status_pages: RwLock<HashMap<String, StatusPageRecord>>,
    pub(super) status_page_master_pages: RwLock<HashMap<String, StatusPageMasterPageRecord>>,
    pub(super) status_page_verified_domains: RwLock<HashMap<String, Vec<VerifiedDomainEntry>>>,
    pub(super) status_page_contents: RwLock<HashMap<String, StatusPageContent>>,
    pub(super) status_page_domains: RwLock<HashMap<String, Vec<StatusPageDomainRecord>>>,
    pub(super) acme_challenges: RwLock<HashMap<String, String>>,
    pub(super) badge_tokens: RwLock<HashMap<String, Option<String>>>,
    pub(super) subscribers: RwLock<HashMap<String, StatusPageSubscriberRecord>>,
    pub(super) subscribers_full: RwLock<HashMap<String, StatusPageSubscriberFull>>,
    pub(super) subscriber_policies: RwLock<HashMap<String, StatusPageSubscriberPolicy>>,
    /// The pages' own subscriber message templates, by page, event type and method.
    pub(super) subscriber_message_templates:
        RwLock<HashMap<(String, String, String), SubscriberMessageTemplate>>,
    pub(super) status_page_private_sessions: RwLock<HashMap<(String, String, String), String>>,
    pub(super) status_page_notice_recipients: RwLock<HashMap<String, Vec<NoticeRecipient>>>,
    pub(super) maintenances: RwLock<HashMap<(String, String), ScheduledMaintenanceRecord>>,
    pub(super) project_names: RwLock<HashMap<String, String>>,
    pub(super) team_maintenance_calendars: RwLock<HashMap<String, TeamMaintenanceCalendarData>>,
    pub(super) attachment_holders: RwLock<HashMap<(AttachmentOwner, String), AttachmentHolder>>,
    pub(super) files: RwLock<HashMap<String, StoredFile>>,
    pub(super) forms: RwLock<HashMap<String, FormRecord>>,
    pub(super) form_settings: RwLock<HashMap<String, FormSecuritySettings>>,
    pub(super) form_sessions: RwLock<HashMap<String, FormPrivateUserSessionRecord>>,
    pub(super) follow_ups: RwLock<HashMap<(String, String), FormFollowUpRecord>>,
    pub(super) follower_tokens: RwLock<HashMap<String, String>>,
    pub(super) follow_up_created_at: RwLock<HashMap<(String, String), DateTime<Utc>>>,
    pub(super) security_cases: RwLock<HashMap<(String, String), SecurityCaseRecord>>,
    pub(super) playbook_runs: RwLock<HashMap<(String, String), SecurityPlaybookRunRecord>>,
    pub(super) blocklist_feeds: RwLock<HashMap<String, SecurityBlocklistFeedRecord>>,
    pub(super) data_sources: RwLock<HashMap<(String, String), DataSourceRecord>>,
    pub(super) dashboards: RwLock<HashMap<String, DashboardRecord>>,
    pub(super) calendar_feeds: RwLock<HashMap<String, CalendarFeedRecord>>,
    pub(super) calendar_schedules: RwLock<HashMap<String, Vec<ScheduleSegments>>>,
    pub(super) calendar_materializations: AtomicUsize,
    pub(super) short_links: RwLock<HashMap<String, ShortLinkRecord>>,
    pub(super) inventory_items: RwLock<Vec<TopologyInventoryItemRecord>>,
    pub(super) inventory_relationships: RwLock<Vec<TopologyInventoryRelationshipRecord>>,
}

impl InMemoryPlatformStore {
    /// Creates an empty in-memory store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Keeps a status page, its domains with it (as a page's `StatusPageDomain` rows).
    pub fn seed_status_page(&self, page: StatusPageRecord) {
        self.status_page_domains
            .write()
            .insert(page.id.clone(), page.domains.clone());
        self.status_pages.write().insert(page.id.clone(), page);
    }

    /// Seeds a full master-page settings record for in-memory tests.
    pub fn seed_status_page_master_page(&self, record: StatusPageMasterPageRecord) {
        self.status_page_master_pages
            .write()
            .insert(record.id.to_ascii_lowercase(), record);
    }

    /// Seeds an explicit custom-domain verification entry (`isCnameVerified`, `Domain.isVerified`)
    /// for a status page in memory.
    pub fn seed_status_page_verified_domain(
        &self,
        status_page_id: &str,
        full_domain: &str,
        is_cname_verified: bool,
        is_domain_verified: bool,
    ) {
        self.status_page_verified_domains
            .write()
            .entry(status_page_id.to_ascii_lowercase())
            .or_default()
            .push((
                full_domain.to_ascii_lowercase(),
                is_cname_verified,
                is_domain_verified,
            ));
    }

    /// Seeds an `InventoryItem` record for in-memory Topology tests.
    pub fn seed_inventory_item(&self, item: TopologyInventoryItemRecord) {
        self.inventory_items.write().push(item);
    }

    /// Seeds an `InventoryItemRelationship` record for in-memory Topology tests.
    pub fn seed_inventory_relationship(&self, rel: TopologyInventoryRelationshipRecord) {
        self.inventory_relationships.write().push(rel);
    }

    /// Keeps what a status page shows.
    pub fn seed_status_page_content(&self, status_page_id: &str, content: StatusPageContent) {
        self.status_page_contents
            .write()
            .insert(status_page_id.to_string(), content);
    }

    /// Keeps an ACME challenge's answer (`AcmeChallenge`).
    pub fn seed_acme_challenge(&self, token: &str, challenge: &str) {
        self.acme_challenges
            .write()
            .insert(token.to_string(), challenge.to_string());
    }

    /// Turns a status page's overall status badge on, with its token.
    pub fn seed_status_page_badge(&self, status_page_id: &str, token: Option<&str>) {
        self.badge_tokens
            .write()
            .insert(status_page_id.to_string(), token.map(str::to_string));
    }

    /// Seeds additional form sign-in & follow-up security flags (`requireSsoForLogin`,
    /// `enableFollowUps`, `allowSignedInVisitorsToSeeAllRequests`).
    pub fn seed_form_security_settings(&self, form_id: &str, settings: FormSecuritySettings) {
        self.form_settings
            .write()
            .insert(form_id.to_string(), settings);
    }

    /// Seeds a form private-user session for in-memory sign-in tests.
    pub fn seed_form_private_user_session(&self, session: FormPrivateUserSessionRecord) {
        self.form_sessions
            .write()
            .insert(session.session_id.clone(), session);
    }

    /// Seeds subscriber validation policy for a status page in memory.
    pub fn seed_subscriber_policy(&self, policy: StatusPageSubscriberPolicy) {
        self.subscriber_policies
            .write()
            .insert(policy.status_page_id.clone(), policy);
    }

    /// Seeds a page's own template of a subscriber message, for `event_type` on `method`.
    pub fn seed_subscriber_message_template(
        &self,
        status_page_id: &str,
        event_type: &str,
        method: &str,
        template: SubscriberMessageTemplate,
    ) {
        self.subscriber_message_templates.write().insert(
            (
                status_page_id.to_string(),
                event_type.to_string(),
                method.to_string(),
            ),
            template,
        );
    }

    /// Seeds a full subscriber record in memory.
    pub fn seed_subscriber_full(&self, sub: StatusPageSubscriberFull) {
        self.subscribers
            .write()
            .insert(sub.record.id.clone(), sub.record.clone());
        self.subscribers_full
            .write()
            .insert(sub.record.id.clone(), sub);
    }

    /// Seeds an active private user session `(status_page_id, session_id, private_user_id)`
    /// on a status page in memory, of a reader who signs in with `email`.
    pub fn seed_status_page_private_session(
        &self,
        status_page_id: &str,
        session_id: &str,
        private_user_id: &str,
        email: &str,
    ) {
        self.status_page_private_sessions.write().insert(
            (
                status_page_id.to_string(),
                session_id.to_string(),
                private_user_id.to_string(),
            ),
            email.to_string(),
        );
    }

    /// Seeds the teammates told about a status page's subscriber unsubscribing (for
    /// `notifyTeamOfUnsubscribe` tests).
    pub fn seed_status_page_notice_recipients(
        &self,
        status_page_id: &str,
        recipients: Vec<NoticeRecipient>,
    ) {
        self.status_page_notice_recipients
            .write()
            .insert(status_page_id.to_string(), recipients);
    }

    /// Seeds a scheduled maintenance event.
    pub fn seed_scheduled_maintenance(&self, record: ScheduledMaintenanceRecord) {
        self.maintenances
            .write()
            .insert((record.project_id.clone(), record.id.clone()), record);
    }

    /// Seeds a project's display name (used by maintenance calendar rendering in tests).
    pub fn seed_project_name(&self, project_id: impl Into<String>, name: impl Into<String>) {
        self.project_names
            .write()
            .insert(project_id.into(), name.into());
    }

    /// Seeds rich team maintenance calendar data for a project (monitors, status pages, labels,
    /// versions, called-off flags).
    pub fn seed_team_maintenance_calendar(
        &self,
        project_id: impl Into<String>,
        data: TeamMaintenanceCalendarData,
    ) {
        self.team_maintenance_calendars
            .write()
            .insert(project_id.into(), data);
    }

    /// Keeps an announcement or a note with its attached files.
    pub fn seed_attachment_holder(&self, holder: AttachmentHolder) {
        self.attachment_holders
            .write()
            .insert((holder.owner, holder.id.clone()), holder);
    }

    /// Keeps a file.
    pub fn seed_file(&self, file: StoredFile) {
        self.files.write().insert(file.id.clone(), file);
    }

    /// Keeps an SLO.
    pub fn seed_slo(&self, slo: SloRecord) {
        self.slos
            .write()
            .insert((slo.project_id.clone(), slo.id.clone()), slo);
    }

    /// Keeps a form.
    pub fn seed_form(&self, form: FormRecord) {
        self.forms.write().insert(form.id.clone(), form);
    }

    /// Keeps a data source.
    pub fn seed_data_source(&self, record: DataSourceRecord) {
        self.data_sources
            .write()
            .insert((record.project_id.clone(), record.id.clone()), record);
    }

    /// Keeps a dashboard.
    pub fn seed_dashboard(&self, record: DashboardRecord) {
        self.dashboards.write().insert(record.id.clone(), record);
    }

    /// Keeps an on-call schedule of `project_id`, its shifts as worked out over any window:
    /// a personal feed is rendered from the schedules its owner has a shift on, a project
    /// feed from all, by name.
    pub fn seed_calendar_schedule(&self, project_id: &str, segments: ScheduleSegments) {
        let mut schedules = self.calendar_schedules.write();
        let kept = schedules.entry(project_id.to_string()).or_default();
        kept.retain(|schedule| schedule.schedule_id != segments.schedule_id);
        kept.push(segments);
    }

    /// How many times schedules were worked out for a feed.
    pub fn calendar_materializations(&self) -> usize {
        self.calendar_materializations.load(Ordering::SeqCst)
    }

    /// Keeps a short link.
    pub fn seed_short_link(&self, record: ShortLinkRecord) {
        self.short_links
            .write()
            .insert(record.short_id.clone(), record);
    }

    /// Changes the stored conversation of the submission `detail` is of.
    pub(super) fn change_follow_up(
        &self,
        detail: &FormFollowUpDetail,
        change: impl FnOnce(&mut FormFollowUpRecord),
    ) {
        let record = &detail.record;
        let key = (record.record_type.clone(), record.record_id.clone());
        if let Some(stored) = self.follow_ups.write().get_mut(&key) {
            change(stored);
        }
    }
}

pub(super) fn in_memory_follow_up_detail(
    rec: &FormFollowUpRecord,
    tokens: &HashMap<String, String>,
    created_at: DateTime<Utc>,
) -> FormFollowUpDetail {
    let followers = rec
        .followers
        .iter()
        .map(|(fid, email)| FormFollowerRecord {
            id: fid.clone(),
            email: email.clone(),
            name: None,
            is_submitter: email.eq_ignore_ascii_case(&rec.submitter_email),
            access_token: tokens.get(fid).cloned(),
            created_at,
        })
        .collect();
    FormFollowUpDetail {
        submission_id: rec.record_id.clone(),
        record: rec.clone(),
        followers,
        created_at,
        title: None,
        status_page_id: None,
    }
}
