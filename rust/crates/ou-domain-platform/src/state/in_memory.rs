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
use std::collections::HashMap;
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
    }
}

#[async_trait]
impl PlatformStore for InMemoryPlatformStore {
    async fn get_slo(&self, project_id: &str, slo_id: &str) -> StoreResult<Option<SloRecord>> {
        Ok(self
            .slos
            .read()
            .get(&(project_id.to_string(), slo_id.to_string()))
            .cloned())
    }

    async fn list_slos(&self, project_id: &str) -> StoreResult<Vec<SloRecord>> {
        Ok(self
            .slos
            .read()
            .values()
            .filter(|s| s.project_id == project_id)
            .cloned()
            .collect())
    }

    async fn list_burn_rate_rules(&self, slo_id: &str) -> StoreResult<Vec<SloBurnRateRuleRecord>> {
        Ok(self
            .burn_rate_rules
            .read()
            .get(slo_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn add_burn_rate_rules(&self, rules: Vec<SloBurnRateRuleRecord>) -> StoreResult<()> {
        let mut guard = self.burn_rate_rules.write();
        for rule in rules {
            guard.entry(rule.slo_id.clone()).or_default().push(rule);
        }
        Ok(())
    }

    async fn list_policy_tiers(
        &self,
        slo_id: &str,
    ) -> StoreResult<Vec<SloErrorBudgetPolicyTierRecord>> {
        Ok(self
            .policy_tiers
            .read()
            .get(slo_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn add_policy_tiers(
        &self,
        tiers: Vec<SloErrorBudgetPolicyTierRecord>,
    ) -> StoreResult<()> {
        let mut guard = self.policy_tiers.write();
        for tier in tiers {
            guard.entry(tier.slo_id.clone()).or_default().push(tier);
        }
        Ok(())
    }

    async fn find_status_page(&self, id_or_domain: &str) -> StoreResult<Option<StatusPageRecord>> {
        let needle = id_or_domain.trim();
        Ok(self
            .status_pages
            .read()
            .values()
            .find(|p| {
                p.id.eq_ignore_ascii_case(needle)
                    || p.domains
                        .iter()
                        .any(|d| d.full_domain.eq_ignore_ascii_case(needle))
            })
            .cloned())
    }

    async fn status_page_content(&self, status_page_id: &str) -> StoreResult<StatusPageContent> {
        Ok(self
            .status_page_contents
            .read()
            .get(status_page_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn find_status_page_domains(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageDomainRecord>> {
        Ok(self
            .status_page_domains
            .read()
            .get(status_page_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn has_verified_status_page_custom_domain(
        &self,
        status_page_id: &str,
        normalized_host: &str,
    ) -> StoreResult<bool> {
        let key = status_page_id.to_ascii_lowercase();
        if let Some(entries) = self.status_page_verified_domains.read().get(&key) {
            return Ok(entries.iter().any(|(dom, cname, domain_ok)| {
                dom.eq_ignore_ascii_case(normalized_host) && *cname && *domain_ok
            }));
        }
        let domains_guard = self.status_page_domains.read();
        let matched = domains_guard
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(status_page_id))
            .flat_map(|(_, list)| list.iter())
            .any(|d| d.is_cname_verified && d.full_domain.eq_ignore_ascii_case(normalized_host));
        Ok(matched)
    }

    async fn get_status_page_master_page(
        &self,
        status_page_id: &str,
        include_customizations: bool,
        include_image_files: bool,
    ) -> StoreResult<Option<StatusPageMasterPageRecord>> {
        let key = status_page_id.to_ascii_lowercase();
        if let Some(mut record) = self.status_page_master_pages.read().get(&key).cloned() {
            if record.is_project_blocked {
                return Ok(None);
            }
            if !include_customizations {
                record.custom_css = None;
                record.custom_javascript = None;
                record.header_html = None;
                record.footer_html = None;
            }
            if !include_image_files {
                for img in [
                    &mut record.cover_image_file,
                    &mut record.logo_file,
                    &mut record.dark_theme_logo_file,
                    &mut record.favicon_file,
                ]
                .into_iter()
                .flatten()
                {
                    img.bytes = None;
                }
            }
            record.header_links.sort_by(|a, b| {
                (a.order.is_none(), a.order, &a.id).cmp(&(b.order.is_none(), b.order, &b.id))
            });
            record.footer_links.sort_by(|a, b| {
                (a.order.is_none(), a.order, &a.id).cmp(&(b.order.is_none(), b.order, &b.id))
            });
            return Ok(Some(record));
        }
        let page = self
            .status_pages
            .read()
            .values()
            .find(|p| p.id.eq_ignore_ascii_case(status_page_id))
            .cloned();
        let Some(page) = page else {
            return Ok(None);
        };
        let forms_guard = self.forms.read();
        let forms: Vec<StatusPageMasterPageForm> = page
            .embedded_form_ids
            .iter()
            .filter_map(|fid| {
                forms_guard
                    .values()
                    .find(|f| f.id.eq_ignore_ascii_case(fid))
                    .map(|f| StatusPageMasterPageForm {
                        id: f.id.clone(),
                        project_id: f.project_id.clone(),
                        is_enabled: f.is_enabled,
                        require_sign_in: f.require_sign_in,
                    })
            })
            .collect();
        let has_pw = page.master_password.is_some();
        Ok(Some(StatusPageMasterPageRecord {
            id: page.id,
            project_id: page.project_id,
            is_archived: page.is_archived,
            name: page.name,
            page_description: if page.description.is_empty() {
                None
            } else {
                Some(page.description)
            },
            is_public_status_page: page.is_public,
            enable_master_password: has_pw,
            has_master_password: has_pw,
            show_announcements_on_status_page: page.show_announcements,
            show_scheduled_maintenance_events_on_status_page: page
                .show_scheduled_maintenance_events,
            has_enabled_sso: u64::from(page.sso_enabled),
            forms,
            ..StatusPageMasterPageRecord::default()
        }))
    }

    async fn find_acme_challenge(&self, token: &str) -> StoreResult<Option<String>> {
        Ok(self.acme_challenges.read().get(token).cloned())
    }

    async fn find_status_page_badge(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Option<StatusPageBadgeRecord>> {
        let pages = self.status_pages.read();
        let Some(page) = pages.get(status_page_id).filter(|page| !page.is_archived) else {
            return Ok(None);
        };
        Ok(self
            .badge_tokens
            .read()
            .get(status_page_id)
            .map(|token| StatusPageBadgeRecord {
                project_id: page.project_id.clone(),
                token: token.clone(),
            }))
    }

    async fn read_content(&self, _read: &ContentRead) -> StoreResult<Vec<NodeRow>> {
        Err(crate::PlatformError::ServiceUnavailable {
            message: CONTENTS_IN_POSTGRES_ONLY.to_string(),
            retry_after_secs: None,
        })
    }

    async fn get_subscriber(
        &self,
        subscriber_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberRecord>> {
        Ok(self.subscribers.read().get(subscriber_id).cloned())
    }

    async fn list_subscribers(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageSubscriberRecord>> {
        Ok(self
            .subscribers
            .read()
            .values()
            .filter(|s| s.status_page_id == status_page_id)
            .cloned()
            .collect())
    }

    async fn upsert_subscriber(&self, subscriber: StatusPageSubscriberRecord) -> StoreResult<()> {
        let id = subscriber.id.clone();
        self.subscribers
            .write()
            .insert(id.clone(), subscriber.clone());
        let mut full_map = self.subscribers_full.write();
        if let Some(existing) = full_map.get_mut(&id) {
            existing.record = subscriber;
        } else {
            full_map.insert(id, StatusPageSubscriberFull::from_record(subscriber));
        }
        Ok(())
    }

    async fn get_subscriber_full(
        &self,
        subscriber_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberFull>> {
        if let Some(full) = self.subscribers_full.read().get(subscriber_id).cloned() {
            return Ok(Some(full));
        }
        Ok(self
            .subscribers
            .read()
            .get(subscriber_id)
            .cloned()
            .map(StatusPageSubscriberFull::from_record))
    }

    async fn list_subscribers_full(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageSubscriberFull>> {
        let full_map = self.subscribers_full.read();
        let basic_map = self.subscribers.read();
        let mut out = Vec::new();
        for (id, rec) in basic_map.iter() {
            if rec.status_page_id == status_page_id {
                if let Some(full) = full_map.get(id) {
                    out.push(full.clone());
                } else {
                    out.push(StatusPageSubscriberFull::from_record(rec.clone()));
                }
            }
        }
        Ok(out)
    }

    async fn upsert_subscriber_full(
        &self,
        subscriber: StatusPageSubscriberFull,
    ) -> StoreResult<()> {
        self.subscribers
            .write()
            .insert(subscriber.record.id.clone(), subscriber.record.clone());
        self.subscribers_full
            .write()
            .insert(subscriber.record.id.clone(), subscriber);
        Ok(())
    }

    async fn soft_delete_subscriber(&self, subscriber_id: &str) -> StoreResult<()> {
        self.subscribers.write().remove(subscriber_id);
        self.subscribers_full.write().remove(subscriber_id);
        Ok(())
    }

    async fn atomic_unsubscribe_subscriber(
        &self,
        status_page_id: &str,
        subscriber_id: &str,
        unsubscribed_at: DateTime<Utc>,
    ) -> StoreResult<Option<UnsubscribedSubscriberOutcome>> {
        let mut basic = self.subscribers.write();
        let mut full = self.subscribers_full.write();
        let Some(rec) = basic.get_mut(subscriber_id) else {
            return Ok(None);
        };
        if !rec.status_page_id.eq_ignore_ascii_case(status_page_id) || rec.is_unsubscribed {
            return Ok(None);
        }
        rec.is_unsubscribed = true;
        if let Some(f) = full.get_mut(subscriber_id) {
            f.record.is_unsubscribed = true;
            f.unsubscribed_at = Some(unsubscribed_at);
        }
        Ok(Some(UnsubscribedSubscriberOutcome {
            subscriber_id: rec.id.clone(),
            project_id: rec.project_id.clone(),
            status_page_id: rec.status_page_id.clone(),
        }))
    }

    async fn get_subscriber_message_template(
        &self,
        status_page_id: &str,
        event_type: &str,
        method: &str,
    ) -> StoreResult<Option<SubscriberMessageTemplate>> {
        Ok(self
            .subscriber_message_templates
            .read()
            .get(&(
                status_page_id.to_string(),
                event_type.to_string(),
                method.to_string(),
            ))
            .filter(|template| !template.template_body.trim().is_empty())
            .cloned())
    }

    async fn get_status_page_subscriber_policy(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberPolicy>> {
        if let Some(mut policy) = self.subscriber_policies.read().get(status_page_id).cloned() {
            let count = self
                .subscribers
                .read()
                .values()
                .filter(|s| s.project_id == policy.project_id)
                .count() as u64;
            policy.project_subscriber_count = count;
            return Ok(Some(policy));
        }
        let Some(page) = self.status_pages.read().get(status_page_id).cloned() else {
            return Ok(None);
        };
        let count = self
            .subscribers
            .read()
            .values()
            .filter(|s| s.project_id == page.project_id)
            .count() as u64;
        Ok(Some(StatusPageSubscriberPolicy {
            status_page_id: page.id.clone(),
            project_id: page.project_id.clone(),
            page_title: page
                .page_title
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| page.name.clone()),
            status_page_url: page
                .domains
                .iter()
                .find(|d| d.is_cname_verified && !d.full_domain.trim().is_empty())
                .map(|d| format!("https://{}", d.full_domain.trim()))
                .unwrap_or_default(),
            is_archived: page.is_archived,
            is_project_blocked: page.is_project_blocked,
            is_public_status_page: page.is_public,
            default_language: page.default_language.clone(),
            project_subscriber_count: count,
            ..StatusPageSubscriberPolicy::default()
        }))
    }

    async fn signed_in_status_page_reader(
        &self,
        status_page_id: &str,
        session_id: &str,
        private_user_id: &str,
    ) -> StoreResult<Option<String>> {
        Ok(self
            .status_page_private_sessions
            .read()
            .get(&(
                status_page_id.to_string(),
                session_id.to_string(),
                private_user_id.to_string(),
            ))
            .cloned())
    }

    async fn find_status_page_notice_recipients(
        &self,
        status_page_id: &str,
        _creator_user_id: Option<&str>,
    ) -> StoreResult<Vec<NoticeRecipient>> {
        Ok(self
            .status_page_notice_recipients
            .read()
            .get(status_page_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn find_status_page_name(&self, status_page_id: &str) -> StoreResult<Option<String>> {
        Ok(self
            .subscriber_policies
            .read()
            .get(status_page_id)
            .map(|policy| policy.page_title.clone()))
    }

    async fn get_scheduled_maintenance(
        &self,
        project_id: &str,
        id: &str,
    ) -> StoreResult<Option<ScheduledMaintenanceRecord>> {
        Ok(self
            .maintenances
            .read()
            .get(&(project_id.to_string(), id.to_string()))
            .cloned())
    }

    async fn list_scheduled_maintenances(
        &self,
        project_id: &str,
    ) -> StoreResult<Vec<ScheduledMaintenanceRecord>> {
        Ok(self
            .maintenances
            .read()
            .values()
            .filter(|m| m.project_id == project_id)
            .cloned()
            .collect())
    }

    async fn find_attachment_holder(
        &self,
        owner: AttachmentOwner,
        id: &str,
    ) -> StoreResult<Option<AttachmentHolder>> {
        Ok(self
            .attachment_holders
            .read()
            .get(&(owner, id.to_string()))
            .cloned())
    }

    async fn get_file(&self, file_id: &str) -> StoreResult<Option<StoredFile>> {
        Ok(self.files.read().get(file_id).cloned())
    }

    async fn find_form_by_share_key(&self, share_key: &str) -> StoreResult<Option<FormRecord>> {
        Ok(self
            .forms
            .read()
            .values()
            .find(|f| f.share_key.eq_ignore_ascii_case(share_key))
            .cloned())
    }

    async fn find_form_by_custom_domain(&self, domain: &str) -> StoreResult<Option<FormRecord>> {
        let host = domain.split(':').next().unwrap_or(domain).trim();
        Ok(self
            .forms
            .read()
            .values()
            .find(|f| {
                f.custom_domain
                    .as_deref()
                    .is_some_and(|d| d.eq_ignore_ascii_case(host))
            })
            .cloned())
    }

    async fn get_form(&self, form_id: &str) -> StoreResult<Option<FormRecord>> {
        Ok(self.forms.read().get(form_id).cloned())
    }

    async fn get_follow_up(
        &self,
        record_type: &str,
        record_id: &str,
    ) -> StoreResult<Option<FormFollowUpRecord>> {
        Ok(self
            .follow_ups
            .read()
            .get(&(record_type.to_string(), record_id.to_string()))
            .cloned())
    }

    async fn upsert_follow_up(&self, record: FormFollowUpRecord) -> StoreResult<()> {
        let key = (record.record_type.clone(), record.record_id.clone());
        self.follow_up_created_at
            .write()
            .entry(key.clone())
            .or_insert_with(Utc::now);
        self.follow_ups.write().insert(key, record);
        Ok(())
    }

    async fn set_follow_up_follower_token(
        &self,
        follower_id: &str,
        access_token: &str,
    ) -> StoreResult<()> {
        self.follower_tokens
            .write()
            .insert(follower_id.to_string(), access_token.to_string());
        Ok(())
    }

    async fn find_form_follow_up_by_id(
        &self,
        form_id: &str,
        submission_or_record_id: &str,
    ) -> StoreResult<Option<FormFollowUpDetail>> {
        let follow_ups = self.follow_ups.read();
        let tokens = self.follower_tokens.read();
        let created_map = self.follow_up_created_at.read();
        let found = follow_ups.values().find(|rec| {
            rec.form_id.eq_ignore_ascii_case(form_id)
                && rec.record_id.eq_ignore_ascii_case(submission_or_record_id)
        });
        Ok(found.map(|rec| {
            let created_at = created_map
                .get(&(rec.record_type.clone(), rec.record_id.clone()))
                .copied()
                .unwrap_or_else(Utc::now);
            in_memory_follow_up_detail(rec, &tokens, created_at)
        }))
    }

    async fn find_form_follow_up_by_follower(
        &self,
        form_id: &str,
        follower_id: &str,
    ) -> StoreResult<Option<(FormFollowUpDetail, FormFollowerRecord)>> {
        let follow_ups = self.follow_ups.read();
        let tokens = self.follower_tokens.read();
        let created_map = self.follow_up_created_at.read();
        for rec in follow_ups.values() {
            if !rec.form_id.eq_ignore_ascii_case(form_id) {
                continue;
            }
            if let Some((fid, _)) = rec
                .followers
                .iter()
                .find(|(fid, _)| fid.eq_ignore_ascii_case(follower_id))
            {
                let created_at = created_map
                    .get(&(rec.record_type.clone(), rec.record_id.clone()))
                    .copied()
                    .unwrap_or_else(Utc::now);
                let detail = in_memory_follow_up_detail(rec, &tokens, created_at);
                if let Some(follower) = detail
                    .followers
                    .iter()
                    .find(|f| f.id.eq_ignore_ascii_case(fid))
                    .cloned()
                {
                    return Ok(Some((detail, follower)));
                }
            }
        }
        Ok(None)
    }

    async fn list_form_follow_ups(&self, form_id: &str) -> StoreResult<Vec<FormFollowUpDetail>> {
        let follow_ups = self.follow_ups.read();
        let tokens = self.follower_tokens.read();
        let created_map = self.follow_up_created_at.read();
        let mut out: Vec<FormFollowUpDetail> = follow_ups
            .values()
            .filter(|rec| rec.form_id.eq_ignore_ascii_case(form_id))
            .map(|rec| {
                let created_at = created_map
                    .get(&(rec.record_type.clone(), rec.record_id.clone()))
                    .copied()
                    .unwrap_or_else(Utc::now);
                in_memory_follow_up_detail(rec, &tokens, created_at)
            })
            .collect();
        out.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        Ok(out)
    }

    async fn get_form_security_settings(&self, form_id: &str) -> StoreResult<FormSecuritySettings> {
        Ok(self
            .form_settings
            .read()
            .get(form_id)
            .copied()
            .unwrap_or_default())
    }

    async fn find_active_form_private_user_session(
        &self,
        form_id: &str,
        session_id: &str,
        private_user_id: &str,
        require_sso_for_login: bool,
        now: DateTime<Utc>,
    ) -> StoreResult<Option<ActiveFormPrivateUserSession>> {
        let sessions = self.form_sessions.read();
        let found = sessions.values().find(|s| {
            s.session_id.eq_ignore_ascii_case(session_id)
                && s.form_id.eq_ignore_ascii_case(form_id)
                && s.private_user_id.eq_ignore_ascii_case(private_user_id)
                && !s.is_revoked
                && !s.is_login_code
                && s.refresh_token_expires_at > now
                && (!require_sso_for_login || s.is_sso_session)
        });
        Ok(found.map(|s| ActiveFormPrivateUserSession {
            session_id: s.session_id.clone(),
            private_user_id: s.private_user_id.clone(),
            email: s.email.trim().to_ascii_lowercase(),
        }))
    }

    async fn get_security_case(
        &self,
        project_id: &str,
        case_id: &str,
    ) -> StoreResult<Option<SecurityCaseRecord>> {
        Ok(self
            .security_cases
            .read()
            .get(&(project_id.to_string(), case_id.to_string()))
            .cloned())
    }

    async fn list_security_cases(&self, project_id: &str) -> StoreResult<Vec<SecurityCaseRecord>> {
        Ok(self
            .security_cases
            .read()
            .values()
            .filter(|c| c.project_id == project_id)
            .cloned()
            .collect())
    }

    async fn upsert_security_case(&self, record: SecurityCaseRecord) -> StoreResult<()> {
        self.security_cases
            .write()
            .insert((record.project_id.clone(), record.id.clone()), record);
        Ok(())
    }

    async fn get_playbook_run(
        &self,
        project_id: &str,
        run_id: &str,
    ) -> StoreResult<Option<SecurityPlaybookRunRecord>> {
        Ok(self
            .playbook_runs
            .read()
            .get(&(project_id.to_string(), run_id.to_string()))
            .cloned())
    }

    async fn cas_playbook_run(
        &self,
        expected_version: u64,
        expected_status: PlaybookRunStatus,
        mut updated: SecurityPlaybookRunRecord,
    ) -> StoreResult<bool> {
        let mut guard = self.playbook_runs.write();
        let key = (updated.project_id.clone(), updated.id.clone());
        let Some(current) = guard.get(&key) else {
            return Ok(false);
        };
        if current.version != expected_version || current.status != expected_status {
            return Ok(false);
        }
        updated.version = expected_version.saturating_add(1);
        guard.insert(key, updated);
        Ok(true)
    }

    async fn upsert_playbook_run(&self, record: SecurityPlaybookRunRecord) -> StoreResult<()> {
        self.playbook_runs
            .write()
            .insert((record.project_id.clone(), record.id.clone()), record);
        Ok(())
    }

    async fn get_blocklist_feed(
        &self,
        feed_id: &str,
    ) -> StoreResult<Option<SecurityBlocklistFeedRecord>> {
        Ok(self.blocklist_feeds.read().get(feed_id).cloned())
    }

    async fn upsert_blocklist_feed(&self, record: SecurityBlocklistFeedRecord) -> StoreResult<()> {
        self.blocklist_feeds
            .write()
            .insert(record.id.clone(), record);
        Ok(())
    }

    async fn record_blocklist_feed_fetch(
        &self,
        feed_id: &str,
        fetched_at: DateTime<Utc>,
    ) -> StoreResult<()> {
        if let Some(feed) = self.blocklist_feeds.write().get_mut(feed_id) {
            feed.fetch_count = feed.fetch_count.saturating_add(1);
            feed.last_fetched_at = Some(fetched_at);
        }
        Ok(())
    }

    async fn get_data_source(
        &self,
        project_id: &str,
        id: &str,
    ) -> StoreResult<Option<DataSourceRecord>> {
        Ok(self
            .data_sources
            .read()
            .get(&(project_id.to_string(), id.to_string()))
            .cloned())
    }

    async fn find_dashboard(&self, id_or_domain: &str) -> StoreResult<Option<DashboardRecord>> {
        let needle = id_or_domain.trim().to_ascii_lowercase();
        let guard = self.dashboards.read();
        if let Some(exact) = guard.get(id_or_domain) {
            return Ok(Some(exact.clone()));
        }
        Ok(guard
            .values()
            .find(|d| {
                d.id.eq_ignore_ascii_case(&needle)
                    || d.custom_domain
                        .as_deref()
                        .is_some_and(|dom| dom.eq_ignore_ascii_case(&needle))
            })
            .cloned())
    }

    async fn update_status_page_master_password(
        &self,
        status_page_id: &str,
        secret: HashedSecret,
    ) -> StoreResult<()> {
        if let Some(page) = self.status_pages.write().get_mut(status_page_id) {
            page.master_password = Some(secret);
        }
        Ok(())
    }

    async fn update_dashboard_master_password(
        &self,
        dashboard_id: &str,
        secret: HashedSecret,
    ) -> StoreResult<()> {
        if let Some(dash) = self.dashboards.write().get_mut(dashboard_id) {
            dash.master_password = Some(secret);
        }
        Ok(())
    }

    async fn find_calendar_feed_by_token_hash(
        &self,
        kind: CalendarFeedKind,
        token_hash: &str,
    ) -> StoreResult<Option<(CalendarFeedRecord, bool)>> {
        let guard = self.calendar_feeds.read();
        for feed in guard.values().filter(|f| f.kind == kind) {
            if feed.token_hash == token_hash {
                return Ok(Some((feed.clone(), false)));
            }
            if feed.previous_token_hash.as_deref() == Some(token_hash) {
                return Ok(Some((feed.clone(), true)));
            }
        }
        Ok(None)
    }

    async fn find_calendar_feed_by_scope(
        &self,
        kind: CalendarFeedKind,
        project_id: &str,
        user_id: Option<&str>,
        schedule_id: Option<&str>,
    ) -> StoreResult<Option<CalendarFeedRecord>> {
        Ok(self
            .calendar_feeds
            .read()
            .values()
            .find(|f| {
                f.kind == kind
                    && f.project_id == project_id
                    && (user_id.is_none() || f.user_id.as_deref() == user_id)
                    && (schedule_id.is_none() || f.schedule_id.as_deref() == schedule_id)
            })
            .cloned())
    }

    async fn upsert_calendar_feed(&self, feed: CalendarFeedRecord) -> StoreResult<()> {
        self.calendar_feeds.write().insert(feed.id.clone(), feed);
        Ok(())
    }

    async fn record_calendar_feed_fetch(&self, fetched: &CalendarFeedRecord) -> StoreResult<()> {
        if let Some(kept) = self.calendar_feeds.write().get_mut(&fetched.id) {
            kept.fetch_count = fetched.fetch_count;
            kept.last_fetched_at = fetched.last_fetched_at;
            kept.last_fetched_client = fetched.last_fetched_client.clone();
            kept.last_render_truncated = fetched.last_render_truncated;
        }
        Ok(())
    }

    /// In memory nobody is a member of a project: membership is kept in the database.
    async fn list_member_project_ids(&self, _user_id: &str) -> StoreResult<Vec<String>> {
        Ok(Vec::new())
    }

    /// In memory a person can hold a shift on the seeded schedules
    /// ([`InMemoryPlatformStore::seed_calendar_schedule`]) of `project_ids` they have a shift
    /// on, and every project is nameless.
    async fn list_user_shift_schedules(
        &self,
        user_id: &str,
        project_ids: &[String],
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
    ) -> StoreResult<Vec<UserShiftSchedule>> {
        let seeded = self.calendar_schedules.read();
        Ok(project_ids
            .iter()
            .flat_map(|project_id| {
                seeded
                    .get(project_id)
                    .into_iter()
                    .flatten()
                    .filter(|segments| {
                        segments
                            .shifts
                            .iter()
                            .any(|shift| shift.user_id.eq_ignore_ascii_case(user_id))
                    })
                    .map(|segments| UserShiftSchedule {
                        project_id: project_id.clone(),
                        project_name: None,
                        schedule: CalendarFeedSchedule {
                            id: segments.schedule_id.clone(),
                            shift_config_version: segments.shift_config_version,
                            name: segments.schedule_name.clone(),
                            timezone: segments.schedule_timezone.clone(),
                        },
                    })
            })
            .collect())
    }

    /// In memory every owner and project exists, and a schedule is one seeded
    /// ([`InMemoryPlatformStore::seed_calendar_schedule`]): a personal feed's are those its
    /// owner has a shift on, a project feed's every one, by name.
    async fn read_calendar_feed_facts(
        &self,
        feed: &CalendarFeedRecord,
        schedule_filter: Option<&str>,
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
    ) -> StoreResult<CalendarFeedFacts> {
        let seeded = self
            .calendar_schedules
            .read()
            .get(&feed.project_id)
            .cloned()
            .unwrap_or_default();
        let info = |segments: &ScheduleSegments| CalendarFeedSchedule {
            id: segments.schedule_id.clone(),
            shift_config_version: segments.shift_config_version,
            name: segments.schedule_name.clone(),
            timezone: segments.schedule_timezone.clone(),
        };
        let mut schedules: Vec<CalendarFeedSchedule> = match feed.kind {
            CalendarFeedKind::ScheduledMaintenanceProject => Vec::new(),
            CalendarFeedKind::OnCallSchedule => seeded
                .iter()
                .filter(|segments| feed.schedule_id.as_deref() == Some(&segments.schedule_id))
                .map(info)
                .collect(),
            CalendarFeedKind::OnCallProject => seeded.iter().map(info).collect(),
            CalendarFeedKind::OnCallUser => {
                let owner = feed.user_id.as_deref().unwrap_or_default();
                seeded
                    .iter()
                    .filter(|segments| {
                        segments
                            .shifts
                            .iter()
                            .any(|shift| shift.user_id.eq_ignore_ascii_case(owner))
                    })
                    .filter(|segments| schedule_filter.is_none_or(|id| segments.schedule_id == id))
                    .map(info)
                    .collect()
            }
        };
        schedules.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        Ok(CalendarFeedFacts {
            owner_exists: true,
            owner_timezone: None,
            project_exists: true,
            project_name: None,
            filter_schedule_name: schedule_filter.and_then(|id| {
                seeded
                    .iter()
                    .find(|segments| segments.schedule_id == id)
                    .map(|segments| segments.schedule_name.clone())
            }),
            schedules,
        })
    }

    async fn materialize_calendar_schedules(
        &self,
        project_id: &str,
        schedules: &[CalendarFeedSchedule],
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> StoreResult<Vec<ScheduleSegments>> {
        self.calendar_materializations
            .fetch_add(1, Ordering::SeqCst);
        let seeded = self
            .calendar_schedules
            .read()
            .get(project_id)
            .cloned()
            .unwrap_or_default();
        Ok(schedules
            .iter()
            .map(|schedule| {
                seeded
                    .iter()
                    .find(|segments| segments.schedule_id == schedule.id)
                    .cloned()
                    .unwrap_or_else(|| ScheduleSegments {
                        schedule_id: schedule.id.clone(),
                        schedule_name: schedule.name.clone(),
                        schedule_timezone: schedule.timezone.clone(),
                        project_id: project_id.to_string(),
                        shift_config_version: schedule.shift_config_version,
                        last_modified_at: now,
                        truncated: false,
                        shifts: Vec::new(),
                        envelope: Vec::new(),
                        envelope_truncated: false,
                    })
            })
            .collect())
    }

    async fn read_project_name(&self, project_id: &str) -> StoreResult<Option<String>> {
        if let Some(name) = self.project_names.read().get(project_id).cloned() {
            return Ok((!name.is_empty()).then_some(name));
        }
        if let Some(cal) = self.team_maintenance_calendars.read().get(project_id) {
            if !cal.project_name.is_empty() {
                return Ok(Some(cal.project_name.clone()));
            }
        }
        Ok(None)
    }

    async fn read_team_maintenance_calendar(
        &self,
        project_id: &str,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<TeamMaintenanceCalendarData> {
        let project_name = self
            .read_project_name(project_id)
            .await?
            .unwrap_or_default();
        if let Some(seeded) = self
            .team_maintenance_calendars
            .read()
            .get(project_id)
            .cloned()
        {
            let mut events: Vec<TeamMaintenanceCalendarEvent> = seeded
                .events
                .into_iter()
                .filter(|ev| {
                    let effective_end = ev.ends_at.unwrap_or(ev.starts_at);
                    ev.starts_at <= window_end && effective_end >= window_start
                })
                .collect();
            events.sort_by(|a, b| a.starts_at.cmp(&b.starts_at).then_with(|| a.id.cmp(&b.id)));
            let is_truncated =
                seeded.is_truncated || events.len() > MAINTENANCE_CALENDAR_MAX_EVENTS;
            events.truncate(MAINTENANCE_CALENDAR_MAX_EVENTS);
            return Ok(TeamMaintenanceCalendarData {
                project_name: if seeded.project_name.is_empty() {
                    project_name
                } else {
                    seeded.project_name
                },
                events,
                is_truncated,
            });
        }
        let status_pages = self.status_pages.read();
        let mut events: Vec<TeamMaintenanceCalendarEvent> = self
            .maintenances
            .read()
            .values()
            .filter(|m| {
                m.project_id == project_id && m.starts_at <= window_end && m.ends_at >= window_start
            })
            .map(|m| TeamMaintenanceCalendarEvent {
                id: m.id.clone(),
                title: m.title.clone(),
                description: (!m.description.is_empty()).then(|| m.description.clone()),
                starts_at: m.starts_at,
                ends_at: Some(m.ends_at),
                state_name: (!m.current_state_name.is_empty())
                    .then(|| m.current_state_name.clone()),
                is_called_off: false,
                created_at: Some(m.updated_at),
                updated_at: Some(m.updated_at),
                version: Some(1),
                monitors: Vec::new(),
                status_pages: m
                    .status_page_ids
                    .iter()
                    .filter_map(|id| status_pages.get(id).map(|sp| sp.name.clone()))
                    .collect(),
                labels: Vec::new(),
            })
            .collect();
        events.sort_by(|a, b| a.starts_at.cmp(&b.starts_at).then_with(|| a.id.cmp(&b.id)));
        let is_truncated = events.len() > MAINTENANCE_CALENDAR_MAX_EVENTS;
        events.truncate(MAINTENANCE_CALENDAR_MAX_EVENTS);
        Ok(TeamMaintenanceCalendarData {
            project_name,
            events,
            is_truncated,
        })
    }

    async fn find_short_link(&self, short_id: &str) -> StoreResult<Option<ShortLinkRecord>> {
        Ok(self.short_links.read().get(short_id).cloned())
    }

    async fn delete_short_link(&self, short_id: &str) -> StoreResult<()> {
        self.short_links.write().remove(short_id);
        Ok(())
    }

    async fn topology_service_map(
        &self,
        project_id: &str,
        range_start: DateTime<Utc>,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        let rels = self.inventory_relationships.read();
        Ok(evaluate_service_map(
            &items,
            &rels,
            project_id,
            range_start,
            generated_at,
        ))
    }

    async fn topology_infrastructure(
        &self,
        project_id: &str,
        range_start: DateTime<Utc>,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        let rels = self.inventory_relationships.read();
        Ok(evaluate_infrastructure(
            &items,
            &rels,
            project_id,
            range_start,
            generated_at,
        ))
    }

    async fn topology_collection_page(
        &self,
        project_id: &str,
        req: &TopologyCollectionRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        Ok(evaluate_collection_page(
            &items,
            project_id,
            req,
            generated_at,
        ))
    }

    async fn topology_collection_search(
        &self,
        project_id: &str,
        req: &TopologyCollectionSearchRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        Ok(evaluate_collection_search(
            &items,
            project_id,
            req,
            generated_at,
        ))
    }

    async fn topology_entity(
        &self,
        project_id: &str,
        req: &TopologyEntityRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        let rels = self.inventory_relationships.read();
        Ok(evaluate_entity(
            &items,
            &rels,
            project_id,
            req,
            generated_at,
        ))
    }

    async fn topology_entity_connections(
        &self,
        project_id: &str,
        req: &TopologyEntityConnectionsRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        let rels = self.inventory_relationships.read();
        Ok(evaluate_entity_connections(
            &items,
            &rels,
            project_id,
            req,
            generated_at,
        ))
    }

    async fn topology_entity_all_time(
        &self,
        project_id: &str,
        req: &TopologyEntityAllTimeRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        let rels = self.inventory_relationships.read();
        Ok(evaluate_entity_all_time(
            &items,
            &rels,
            project_id,
            req,
            generated_at,
        ))
    }

    async fn topology_entity_all_time_connections(
        &self,
        project_id: &str,
        req: &TopologyEntityAllTimeConnectionsRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        let rels = self.inventory_relationships.read();
        Ok(evaluate_entity_all_time_connections(
            &items,
            &rels,
            project_id,
            req,
            generated_at,
        ))
    }
}

/// Reference in-memory `DataSourceExecutor`.
#[derive(Debug, Default)]
pub struct InMemoryDataSourceExecutor {
    /// Optional error message to simulate failed connectivity test.
    pub fail_test_message: RwLock<Option<String>>,
}

#[async_trait]
impl DataSourceExecutor for InMemoryDataSourceExecutor {
    async fn test_connection(&self, source: &DataSourceRecord) -> Result<(), String> {
        if let Some(msg) = self.fail_test_message.read().clone() {
            return Err(msg);
        }
        if source.endpoint.trim().is_empty() {
            return Err("Data source endpoint URL is empty.".to_string());
        }
        Ok(())
    }

    async fn execute_query(
        &self,
        req: DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        let source_name = req.source.map_or("project-metrics", |s| s.name.as_str());
        let result = if req.result_kind == "Table" {
            json!({
                "columns": [
                    { "name": "timestamp", "type": "date" },
                    { "name": "source", "type": "string" },
                    { "name": "query", "type": "string" },
                    { "name": "value", "type": "number" }
                ],
                "rows": [{
                    "timestamp": req.start_date.to_rfc3339(),
                    "source": source_name,
                    "query": req.query,
                    "value": 1.0
                }],
                "truncated": false
            })
        } else {
            json!({
                "data": [
                    {
                        "timestamp": req.start_date.to_rfc3339(),
                        "value": 1.0,
                        "attributes": { "source": source_name }
                    },
                    {
                        "timestamp": req.end_date.to_rfc3339(),
                        "value": 1.0,
                        "attributes": { "source": source_name }
                    }
                ],
                "truncated": false
            })
        };
        Ok(DataSourceQueryResult {
            result_kind: req.result_kind.to_string(),
            result,
            narrowed_service_ids: req.service_ids.map(<[String]>::to_vec),
            narrowed_series_labels: req.series_labels.cloned(),
        })
    }
}

/// Reference in-memory `OAuthProvider` for Zoom, Google Meet, and Microsoft Teams.
#[derive(Debug, Default)]
pub struct InMemoryOAuthProvider;

#[async_trait]
impl OAuthProvider for InMemoryOAuthProvider {
    async fn authorize_url(&self, provider: &str, state_token: &str) -> Result<String, String> {
        let base = match provider {
            "zoom" => "https://zoom.us/oauth/authorize",
            "google-meet" => "https://accounts.google.com/o/oauth2/v2/auth",
            "microsoft-teams" => "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
            other => return Err(format!("Unsupported video call provider: {other}")),
        };
        Ok(format!("{base}?response_type=code&state={state_token}"))
    }

    async fn handle_callback(
        &self,
        provider: &str,
        code: &str,
        state_token: Option<&str>,
    ) -> Result<Value, String> {
        if code.trim().is_empty() {
            return Err("Authorization code is required.".to_string());
        }
        Ok(json!({
            "connected": true,
            "provider": provider,
            "state": state_token,
            "connectionId": Uuid::new_v4().to_string()
        }))
    }

    async fn handle_webhook_event(&self, provider: &str, payload: &Value) -> Result<Value, String> {
        let event_type = payload
            .get("event")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        if provider == "zoom" && event_type == "endpoint.url_validation" {
            let plain_token = payload
                .pointer("/payload/plainToken")
                .and_then(Value::as_str)
                .unwrap_or("");
            return Ok(json!({
                "plainToken": plain_token,
                "encryptedToken": hex::encode(ou_crypto::derive_purpose_key("zoom-webhook-secret", plain_token))
            }));
        }
        Ok(json!({
            "received": true,
            "provider": provider,
            "event": event_type
        }))
    }
}

/// Reference in-memory `HealthProbe` with controllable latency, failures, and call counters.
#[derive(Debug, Default)]
pub struct InMemoryHealthProbe {
    /// Simulated Postgres error (`None` = healthy).
    pub postgres_error: RwLock<Option<String>>,
    /// Simulated Valkey error (`None` = healthy).
    pub valkey_error: RwLock<Option<String>>,
    /// Simulated ClickHouse error (`None` = healthy). Intentionally NOT checked by `check_ready`!
    pub clickhouse_error: RwLock<Option<String>>,
    /// Simulated live check error.
    pub live_error: RwLock<Option<String>>,
    /// Optional delay on `check_ready` (ms) to exercise single-flight and 3500ms timeout.
    pub ready_delay_ms: RwLock<u64>,
    /// Invocation counters keyed by probe name.
    pub call_counts: RwLock<HashMap<String, u64>>,
}

impl InMemoryHealthProbe {
    /// Returns how many times `probe` was executed.
    pub fn calls(&self, probe: &str) -> u64 {
        self.call_counts.read().get(probe).copied().unwrap_or(0)
    }

    pub(super) fn bump(&self, probe: &str) {
        let mut guard = self.call_counts.write();
        let entry = guard.entry(probe.to_string()).or_insert(0);
        *entry = entry.saturating_add(1);
    }
}

#[async_trait]
impl HealthProbe for InMemoryHealthProbe {
    async fn check_ready(&self) -> Result<(), String> {
        self.bump("ready");
        let delay = *self.ready_delay_ms.read();
        if delay > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        }
        // Readiness checks Postgres + Valkey, intentionally omitting ClickHouse!
        if let Some(err) = self.postgres_error.read().clone() {
            return Err(err);
        }
        if let Some(err) = self.valkey_error.read().clone() {
            return Err(err);
        }
        Ok(())
    }

    async fn check_live(&self) -> Result<(), String> {
        self.bump("live");
        if let Some(err) = self.live_error.read().clone() {
            return Err(err);
        }
        Ok(())
    }

    async fn check_database(&self) -> Result<(), String> {
        self.bump("database");
        if let Some(err) = self.postgres_error.read().clone() {
            return Err(err);
        }
        Ok(())
    }

    async fn check_global_cache(&self) -> Result<(), String> {
        self.bump("global-cache");
        if let Some(err) = self.valkey_error.read().clone() {
            return Err(err);
        }
        Ok(())
    }

    async fn check_analytics_database(&self) -> Result<(), String> {
        self.bump("analytics-database");
        if let Some(err) = self.clickhouse_error.read().clone() {
            return Err(err);
        }
        Ok(())
    }
}
