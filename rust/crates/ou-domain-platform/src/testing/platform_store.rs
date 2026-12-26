//! `PlatformStore` delegation implementation for `TwinStore`.

use super::*;
use crate::maintenance_calendar::TeamMaintenanceCalendarData;
use crate::node_rows::{ContentRead, NodeRow};
use crate::oncall_calendar_feed::ScheduleSegments;
use crate::state::{
    ActiveFormPrivateUserSession, AttachmentHolder, AttachmentOwner, CalendarFeedFacts,
    CalendarFeedKind, CalendarFeedRecord, CalendarFeedSchedule, DashboardRecord, DataSourceRecord,
    FormFollowUpDetail, FormFollowUpRecord, FormFollowerRecord, FormRecord, FormSecuritySettings,
    HashedSecret, ImageOwner, NoticeRecipient, PlatformStore, PlaybookRunStatus,
    ScheduledMaintenanceRecord, SecurityBlocklistFeedRecord, SecurityCaseRecord,
    SecurityPlaybookRunRecord, ShortLinkRecord, SloBurnRateRuleRecord,
    SloErrorBudgetPolicyTierRecord, SloRecord, StatusPageBadgeRecord, StatusPageContent,
    StatusPageDomainRecord, StatusPageMasterPageRecord, StatusPageRecord, StatusPageSubscriberFull,
    StatusPageSubscriberPolicy, StatusPageSubscriberRecord, StoreResult, StoredFile,
    SubscriberMessageTemplate, UnsubscribedSubscriberOutcome, UserShiftSchedule, VisitorRequests,
};
use crate::topology::{
    TopologyCollectionRequest, TopologyCollectionSearchRequest,
    TopologyEntityAllTimeConnectionsRequest, TopologyEntityAllTimeRequest,
    TopologyEntityConnectionsRequest, TopologyEntityRequest,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::hooks::create_limit::CreateLimit;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::ReadCondition;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

#[async_trait]
impl PlatformStore for TwinStore {
    fn pg_pool(&self) -> Option<&PgPool> {
        self.postgres.as_ref().and_then(|store| store.pg_pool())
    }

    fn clickhouse_client(&self) -> Option<&ou_db_ch::ClickHouseClient> {
        self.postgres
            .as_ref()
            .and_then(|store| store.clickhouse_client())
    }

    async fn get_slo(&self, project_id: &str, slo_id: &str) -> StoreResult<Option<SloRecord>> {
        match &self.postgres {
            Some(store) => store.get_slo(project_id, slo_id).await,
            None => self.memory.get_slo(project_id, slo_id).await,
        }
    }

    async fn list_slos(&self, project_id: &str) -> StoreResult<Vec<SloRecord>> {
        match &self.postgres {
            Some(store) => store.list_slos(project_id).await,
            None => self.memory.list_slos(project_id).await,
        }
    }

    async fn list_burn_rate_rules(&self, slo_id: &str) -> StoreResult<Vec<SloBurnRateRuleRecord>> {
        match &self.postgres {
            Some(store) => store.list_burn_rate_rules(slo_id).await,
            None => self.memory.list_burn_rate_rules(slo_id).await,
        }
    }

    async fn add_burn_rate_rules(&self, rules: Vec<SloBurnRateRuleRecord>) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.add_burn_rate_rules(rules).await,
            None => self.memory.add_burn_rate_rules(rules).await,
        }
    }

    async fn list_policy_tiers(
        &self,
        slo_id: &str,
    ) -> StoreResult<Vec<SloErrorBudgetPolicyTierRecord>> {
        match &self.postgres {
            Some(store) => store.list_policy_tiers(slo_id).await,
            None => self.memory.list_policy_tiers(slo_id).await,
        }
    }

    async fn add_policy_tiers(
        &self,
        tiers: Vec<SloErrorBudgetPolicyTierRecord>,
    ) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.add_policy_tiers(tiers).await,
            None => self.memory.add_policy_tiers(tiers).await,
        }
    }

    async fn find_status_page(&self, id_or_domain: &str) -> StoreResult<Option<StatusPageRecord>> {
        match &self.postgres {
            Some(store) => store.find_status_page(id_or_domain).await,
            None => self.memory.find_status_page(id_or_domain).await,
        }
    }

    async fn status_page_content(&self, status_page_id: &str) -> StoreResult<StatusPageContent> {
        match &self.postgres {
            Some(store) => store.status_page_content(status_page_id).await,
            None => self.memory.status_page_content(status_page_id).await,
        }
    }

    async fn find_status_page_domains(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageDomainRecord>> {
        match &self.postgres {
            Some(store) => store.find_status_page_domains(status_page_id).await,
            None => self.memory.find_status_page_domains(status_page_id).await,
        }
    }

    async fn has_verified_status_page_custom_domain(
        &self,
        status_page_id: &str,
        normalized_host: &str,
    ) -> StoreResult<bool> {
        match &self.postgres {
            Some(store) => {
                store
                    .has_verified_status_page_custom_domain(status_page_id, normalized_host)
                    .await
            }
            None => {
                self.memory
                    .has_verified_status_page_custom_domain(status_page_id, normalized_host)
                    .await
            }
        }
    }

    async fn get_status_page_master_page(
        &self,
        status_page_id: &str,
        include_customizations: bool,
    ) -> StoreResult<Option<StatusPageMasterPageRecord>> {
        match &self.postgres {
            Some(store) => {
                store
                    .get_status_page_master_page(status_page_id, include_customizations)
                    .await
            }
            None => {
                self.memory
                    .get_status_page_master_page(status_page_id, include_customizations)
                    .await
            }
        }
    }

    async fn find_acme_challenge(&self, token: &str) -> StoreResult<Option<String>> {
        match &self.postgres {
            Some(store) => store.find_acme_challenge(token).await,
            None => self.memory.find_acme_challenge(token).await,
        }
    }

    async fn read_content(&self, read: &ContentRead) -> StoreResult<Vec<NodeRow>> {
        match &self.postgres {
            Some(store) => store.read_content(read).await,
            None => self.memory.read_content(read).await,
        }
    }

    async fn find_status_page_badge(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Option<StatusPageBadgeRecord>> {
        match &self.postgres {
            Some(store) => store.find_status_page_badge(status_page_id).await,
            None => self.memory.find_status_page_badge(status_page_id).await,
        }
    }

    async fn get_subscriber(
        &self,
        subscriber_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberRecord>> {
        match &self.postgres {
            Some(store) => store.get_subscriber(subscriber_id).await,
            None => self.memory.get_subscriber(subscriber_id).await,
        }
    }

    async fn list_subscribers(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageSubscriberRecord>> {
        match &self.postgres {
            Some(store) => store.list_subscribers(status_page_id).await,
            None => self.memory.list_subscribers(status_page_id).await,
        }
    }

    async fn upsert_subscriber(&self, subscriber: StatusPageSubscriberRecord) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.upsert_subscriber(subscriber).await,
            None => self.memory.upsert_subscriber(subscriber).await,
        }
    }

    async fn get_subscriber_full(
        &self,
        subscriber_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberFull>> {
        match &self.postgres {
            Some(store) => store.get_subscriber_full(subscriber_id).await,
            None => self.memory.get_subscriber_full(subscriber_id).await,
        }
    }

    async fn list_subscribers_with(
        &self,
        status_page_id: &str,
        column: &str,
        contact: &str,
    ) -> StoreResult<Vec<StatusPageSubscriberFull>> {
        let store: &dyn PlatformStore = match &self.postgres {
            Some(store) => store,
            None => &self.memory,
        };
        store
            .list_subscribers_with(status_page_id, column, contact)
            .await
    }

    async fn upsert_subscriber_full(
        &self,
        subscriber: StatusPageSubscriberFull,
    ) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.upsert_subscriber_full(subscriber).await,
            None => self.memory.upsert_subscriber_full(subscriber).await,
        }
    }

    async fn update_subscriber(
        &self,
        subscriber: StatusPageSubscriberFull,
        changed: &Map<String, Value>,
    ) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.update_subscriber(subscriber, changed).await,
            None => self.memory.update_subscriber(subscriber, changed).await,
        }
    }

    async fn add_subscriber(
        &self,
        subscriber: StatusPageSubscriberFull,
        limits: Vec<Arc<dyn CreateLimit>>,
        jobs: Vec<JobWithRecord>,
    ) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.add_subscriber(subscriber, limits, jobs).await,
            None => self.memory.add_subscriber(subscriber, limits, jobs).await,
        }
    }

    async fn soft_delete_subscriber(&self, subscriber_id: &str) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.soft_delete_subscriber(subscriber_id).await,
            None => self.memory.soft_delete_subscriber(subscriber_id).await,
        }
    }

    async fn confirm_subscriber(&self, subscriber_id: &str, code: &str) -> StoreResult<bool> {
        match &self.postgres {
            Some(store) => store.confirm_subscriber(subscriber_id, code).await,
            None => self.memory.confirm_subscriber(subscriber_id, code).await,
        }
    }

    async fn give_up_confirmation_code(&self, subscriber_id: &str, code: &str) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.give_up_confirmation_code(subscriber_id, code).await,
            None => {
                self.memory
                    .give_up_confirmation_code(subscriber_id, code)
                    .await
            }
        }
    }

    async fn atomic_unsubscribe_subscriber(
        &self,
        status_page_id: &str,
        subscriber_id: &str,
        unsubscribed_at: DateTime<Utc>,
    ) -> StoreResult<Option<UnsubscribedSubscriberOutcome>> {
        match &self.postgres {
            Some(store) => {
                store
                    .atomic_unsubscribe_subscriber(status_page_id, subscriber_id, unsubscribed_at)
                    .await
            }
            None => {
                self.memory
                    .atomic_unsubscribe_subscriber(status_page_id, subscriber_id, unsubscribed_at)
                    .await
            }
        }
    }

    async fn get_status_page_subscriber_policy(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberPolicy>> {
        match &self.postgres {
            Some(store) => {
                store
                    .get_status_page_subscriber_policy(status_page_id)
                    .await
            }
            None => {
                self.memory
                    .get_status_page_subscriber_policy(status_page_id)
                    .await
            }
        }
    }

    async fn get_subscriber_message_template(
        &self,
        status_page_id: &str,
        event_type: &str,
        method: &str,
    ) -> StoreResult<Option<SubscriberMessageTemplate>> {
        match &self.postgres {
            Some(store) => {
                store
                    .get_subscriber_message_template(status_page_id, event_type, method)
                    .await
            }
            None => {
                self.memory
                    .get_subscriber_message_template(status_page_id, event_type, method)
                    .await
            }
        }
    }

    async fn signed_in_status_page_reader(
        &self,
        status_page_id: &str,
        session_id: &str,
        private_user_id: &str,
    ) -> StoreResult<Option<String>> {
        match &self.postgres {
            Some(store) => {
                store
                    .signed_in_status_page_reader(status_page_id, session_id, private_user_id)
                    .await
            }
            None => {
                self.memory
                    .signed_in_status_page_reader(status_page_id, session_id, private_user_id)
                    .await
            }
        }
    }

    async fn resources_shown_to_visitors(
        &self,
        status_page_id: &str,
        resource_ids: &[String],
    ) -> StoreResult<HashSet<String>> {
        match &self.postgres {
            Some(store) => {
                store
                    .resources_shown_to_visitors(status_page_id, resource_ids)
                    .await
            }
            None => {
                self.memory
                    .resources_shown_to_visitors(status_page_id, resource_ids)
                    .await
            }
        }
    }

    async fn find_status_page_notice_recipients(
        &self,
        status_page_id: &str,
        creator_user_id: Option<&str>,
    ) -> StoreResult<Vec<NoticeRecipient>> {
        match &self.postgres {
            Some(store) => {
                store
                    .find_status_page_notice_recipients(status_page_id, creator_user_id)
                    .await
            }
            None => {
                self.memory
                    .find_status_page_notice_recipients(status_page_id, creator_user_id)
                    .await
            }
        }
    }

    async fn find_user_name_or_email(&self, user_id: &str) -> StoreResult<Option<String>> {
        match &self.postgres {
            Some(store) => store.find_user_name_or_email(user_id).await,
            None => self.memory.find_user_name_or_email(user_id).await,
        }
    }

    async fn find_status_page_name(&self, status_page_id: &str) -> StoreResult<Option<String>> {
        match &self.postgres {
            Some(store) => store.find_status_page_name(status_page_id).await,
            None => self.memory.find_status_page_name(status_page_id).await,
        }
    }

    async fn get_scheduled_maintenance(
        &self,
        project_id: &str,
        id: &str,
    ) -> StoreResult<Option<ScheduledMaintenanceRecord>> {
        match &self.postgres {
            Some(store) => store.get_scheduled_maintenance(project_id, id).await,
            None => self.memory.get_scheduled_maintenance(project_id, id).await,
        }
    }

    async fn list_scheduled_maintenances(
        &self,
        project_id: &str,
    ) -> StoreResult<Vec<ScheduledMaintenanceRecord>> {
        match &self.postgres {
            Some(store) => store.list_scheduled_maintenances(project_id).await,
            None => self.memory.list_scheduled_maintenances(project_id).await,
        }
    }

    async fn find_attachment_holder(
        &self,
        owner: AttachmentOwner,
        id: &str,
    ) -> StoreResult<Option<AttachmentHolder>> {
        match &self.postgres {
            Some(store) => store.find_attachment_holder(owner, id).await,
            None => self.memory.find_attachment_holder(owner, id).await,
        }
    }

    async fn get_file(&self, file_id: &str) -> StoreResult<Option<StoredFile>> {
        match &self.postgres {
            Some(store) => store.get_file(file_id).await,
            None => self.memory.get_file(file_id).await,
        }
    }

    async fn images_of(
        &self,
        owner: ImageOwner,
        owner_id: &str,
        names: &[&str],
    ) -> StoreResult<BTreeMap<String, StoredFile>> {
        match &self.postgres {
            Some(store) => store.images_of(owner, owner_id, names).await,
            None => self.memory.images_of(owner, owner_id, names).await,
        }
    }

    async fn find_form_by_share_key(&self, share_key: &str) -> StoreResult<Option<FormRecord>> {
        match &self.postgres {
            Some(store) => store.find_form_by_share_key(share_key).await,
            None => self.memory.find_form_by_share_key(share_key).await,
        }
    }

    async fn find_form_by_custom_domain(&self, domain: &str) -> StoreResult<Option<FormRecord>> {
        match &self.postgres {
            Some(store) => store.find_form_by_custom_domain(domain).await,
            None => self.memory.find_form_by_custom_domain(domain).await,
        }
    }

    async fn get_form(&self, form_id: &str) -> StoreResult<Option<FormRecord>> {
        match &self.postgres {
            Some(store) => store.get_form(form_id).await,
            None => self.memory.get_form(form_id).await,
        }
    }

    async fn get_follow_up(
        &self,
        record_type: &str,
        record_id: &str,
    ) -> StoreResult<Option<FormFollowUpRecord>> {
        match &self.postgres {
            Some(store) => store.get_follow_up(record_type, record_id).await,
            None => self.memory.get_follow_up(record_type, record_id).await,
        }
    }

    async fn create_follow_up(&self, record: FormFollowUpRecord) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.create_follow_up(record).await,
            None => self.memory.create_follow_up(record).await,
        }
    }

    async fn add_follow_up_follower(
        &self,
        detail: &FormFollowUpDetail,
        follower: &FormFollowerRecord,
    ) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.add_follow_up_follower(detail, follower).await,
            None => self.memory.add_follow_up_follower(detail, follower).await,
        }
    }

    async fn remove_follow_up_follower(
        &self,
        detail: &FormFollowUpDetail,
        follower: &FormFollowerRecord,
    ) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.remove_follow_up_follower(detail, follower).await,
            None => {
                self.memory
                    .remove_follow_up_follower(detail, follower)
                    .await
            }
        }
    }

    async fn add_follow_up_message(
        &self,
        detail: &FormFollowUpDetail,
        message: &Value,
    ) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.add_follow_up_message(detail, message).await,
            None => self.memory.add_follow_up_message(detail, message).await,
        }
    }

    async fn set_follow_up_follower_token(
        &self,
        follower_id: &str,
        access_token: &str,
    ) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => {
                store
                    .set_follow_up_follower_token(follower_id, access_token)
                    .await
            }
            None => {
                self.memory
                    .set_follow_up_follower_token(follower_id, access_token)
                    .await
            }
        }
    }

    async fn find_form_follow_up_by_id(
        &self,
        form_id: &str,
        submission_or_record_id: &str,
    ) -> StoreResult<Option<FormFollowUpDetail>> {
        match &self.postgres {
            Some(store) => {
                store
                    .find_form_follow_up_by_id(form_id, submission_or_record_id)
                    .await
            }
            None => {
                self.memory
                    .find_form_follow_up_by_id(form_id, submission_or_record_id)
                    .await
            }
        }
    }

    async fn find_form_follow_up_by_follower(
        &self,
        form_id: &str,
        follower_id: &str,
    ) -> StoreResult<Option<(FormFollowUpDetail, FormFollowerRecord)>> {
        match &self.postgres {
            Some(store) => {
                store
                    .find_form_follow_up_by_follower(form_id, follower_id)
                    .await
            }
            None => {
                self.memory
                    .find_form_follow_up_by_follower(form_id, follower_id)
                    .await
            }
        }
    }

    async fn list_requests_of_visitor(
        &self,
        form_id: &str,
        email: &str,
        all: bool,
    ) -> StoreResult<VisitorRequests> {
        match &self.postgres {
            Some(store) => store.list_requests_of_visitor(form_id, email, all).await,
            None => {
                self.memory
                    .list_requests_of_visitor(form_id, email, all)
                    .await
            }
        }
    }

    async fn get_form_security_settings(&self, form_id: &str) -> StoreResult<FormSecuritySettings> {
        match &self.postgres {
            Some(store) => store.get_form_security_settings(form_id).await,
            None => self.memory.get_form_security_settings(form_id).await,
        }
    }

    async fn find_active_form_private_user_session(
        &self,
        form_id: &str,
        session_id: &str,
        private_user_id: &str,
        require_sso_for_login: bool,
        now: DateTime<Utc>,
    ) -> StoreResult<Option<ActiveFormPrivateUserSession>> {
        match &self.postgres {
            Some(store) => {
                store
                    .find_active_form_private_user_session(
                        form_id,
                        session_id,
                        private_user_id,
                        require_sso_for_login,
                        now,
                    )
                    .await
            }
            None => {
                self.memory
                    .find_active_form_private_user_session(
                        form_id,
                        session_id,
                        private_user_id,
                        require_sso_for_login,
                        now,
                    )
                    .await
            }
        }
    }

    async fn get_security_case(
        &self,
        project_id: &str,
        case_id: &str,
    ) -> StoreResult<Option<SecurityCaseRecord>> {
        match &self.postgres {
            Some(store) => store.get_security_case(project_id, case_id).await,
            None => self.memory.get_security_case(project_id, case_id).await,
        }
    }

    async fn list_security_cases(&self, project_id: &str) -> StoreResult<Vec<SecurityCaseRecord>> {
        match &self.postgres {
            Some(store) => store.list_security_cases(project_id).await,
            None => self.memory.list_security_cases(project_id).await,
        }
    }

    async fn upsert_security_case(&self, record: SecurityCaseRecord) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.upsert_security_case(record).await,
            None => self.memory.upsert_security_case(record).await,
        }
    }

    async fn get_playbook_run(
        &self,
        project_id: &str,
        run_id: &str,
    ) -> StoreResult<Option<SecurityPlaybookRunRecord>> {
        match &self.postgres {
            Some(store) => store.get_playbook_run(project_id, run_id).await,
            None => self.memory.get_playbook_run(project_id, run_id).await,
        }
    }

    async fn cas_playbook_run(
        &self,
        expected_version: u64,
        expected_status: PlaybookRunStatus,
        updated: SecurityPlaybookRunRecord,
    ) -> StoreResult<bool> {
        match &self.postgres {
            Some(store) => {
                store
                    .cas_playbook_run(expected_version, expected_status, updated)
                    .await
            }
            None => {
                self.memory
                    .cas_playbook_run(expected_version, expected_status, updated)
                    .await
            }
        }
    }

    async fn upsert_playbook_run(&self, record: SecurityPlaybookRunRecord) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.upsert_playbook_run(record).await,
            None => self.memory.upsert_playbook_run(record).await,
        }
    }

    async fn get_blocklist_feed(
        &self,
        feed_id: &str,
    ) -> StoreResult<Option<SecurityBlocklistFeedRecord>> {
        match &self.postgres {
            Some(store) => store.get_blocklist_feed(feed_id).await,
            None => self.memory.get_blocklist_feed(feed_id).await,
        }
    }

    async fn hold_blocklist_feed_to_protections(
        &self,
        feed: SecurityBlocklistFeedRecord,
    ) -> StoreResult<SecurityBlocklistFeedRecord> {
        match &self.postgres {
            Some(store) => store.hold_blocklist_feed_to_protections(feed).await,
            None => self.memory.hold_blocklist_feed_to_protections(feed).await,
        }
    }

    fn protected_addresses(
        &self,
    ) -> Option<Arc<crate::security_protected_addresses::ProtectedAddresses>> {
        self.postgres
            .as_ref()
            .and_then(crate::state::PlatformStore::protected_addresses)
    }

    async fn list_automatic_protections(
        &self,
        project_id: &str,
        props: &ou_db_pg::InteractionProps,
    ) -> StoreResult<Option<Vec<crate::security_protected_addresses::ProtectedAddressGroup>>> {
        match &self.postgres {
            Some(store) => store.list_automatic_protections(project_id, props).await,
            None => {
                self.memory
                    .list_automatic_protections(project_id, props)
                    .await
            }
        }
    }

    async fn upsert_blocklist_feed(&self, record: SecurityBlocklistFeedRecord) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.upsert_blocklist_feed(record).await,
            None => self.memory.upsert_blocklist_feed(record).await,
        }
    }

    async fn record_blocklist_feed_fetch(
        &self,
        feed_id: &str,
        fetched_at: DateTime<Utc>,
    ) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.record_blocklist_feed_fetch(feed_id, fetched_at).await,
            None => {
                self.memory
                    .record_blocklist_feed_fetch(feed_id, fetched_at)
                    .await
            }
        }
    }

    async fn get_data_source(
        &self,
        project_id: &str,
        id: &str,
    ) -> StoreResult<Option<DataSourceRecord>> {
        match &self.postgres {
            Some(store) => store.get_data_source(project_id, id).await,
            None => self.memory.get_data_source(project_id, id).await,
        }
    }

    async fn find_dashboard(&self, id_or_domain: &str) -> StoreResult<Option<DashboardRecord>> {
        match &self.postgres {
            Some(store) => store.find_dashboard(id_or_domain).await,
            None => self.memory.find_dashboard(id_or_domain).await,
        }
    }

    async fn update_status_page_master_password(
        &self,
        status_page_id: &str,
        secret: HashedSecret,
    ) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => {
                store
                    .update_status_page_master_password(status_page_id, secret)
                    .await
            }
            None => {
                self.memory
                    .update_status_page_master_password(status_page_id, secret)
                    .await
            }
        }
    }

    async fn update_dashboard_master_password(
        &self,
        dashboard_id: &str,
        secret: HashedSecret,
    ) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => {
                store
                    .update_dashboard_master_password(dashboard_id, secret)
                    .await
            }
            None => {
                self.memory
                    .update_dashboard_master_password(dashboard_id, secret)
                    .await
            }
        }
    }

    async fn find_calendar_feed_by_token_hash(
        &self,
        kind: CalendarFeedKind,
        token_hash: &str,
    ) -> StoreResult<Option<(CalendarFeedRecord, bool)>> {
        match &self.postgres {
            Some(store) => {
                store
                    .find_calendar_feed_by_token_hash(kind, token_hash)
                    .await
            }
            None => {
                self.memory
                    .find_calendar_feed_by_token_hash(kind, token_hash)
                    .await
            }
        }
    }

    async fn find_calendar_feed_by_scope(
        &self,
        kind: CalendarFeedKind,
        project_id: &str,
        user_id: Option<&str>,
        schedule_id: Option<&str>,
    ) -> StoreResult<Option<CalendarFeedRecord>> {
        match &self.postgres {
            Some(store) => {
                store
                    .find_calendar_feed_by_scope(kind, project_id, user_id, schedule_id)
                    .await
            }
            None => {
                self.memory
                    .find_calendar_feed_by_scope(kind, project_id, user_id, schedule_id)
                    .await
            }
        }
    }

    async fn upsert_calendar_feed(&self, feed: CalendarFeedRecord) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.upsert_calendar_feed(feed).await,
            None => self.memory.upsert_calendar_feed(feed).await,
        }
    }

    async fn record_calendar_feed_fetch(&self, fetched: &CalendarFeedRecord) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.record_calendar_feed_fetch(fetched).await,
            None => self.memory.record_calendar_feed_fetch(fetched).await,
        }
    }

    async fn list_member_project_ids(&self, user_id: &str) -> StoreResult<Vec<String>> {
        match &self.postgres {
            Some(store) => store.list_member_project_ids(user_id).await,
            None => self.memory.list_member_project_ids(user_id).await,
        }
    }

    async fn list_user_shift_schedules(
        &self,
        user_id: &str,
        project_ids: &[String],
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<Vec<UserShiftSchedule>> {
        match &self.postgres {
            Some(store) => {
                store
                    .list_user_shift_schedules(user_id, project_ids, window_start, window_end)
                    .await
            }
            None => {
                self.memory
                    .list_user_shift_schedules(user_id, project_ids, window_start, window_end)
                    .await
            }
        }
    }

    async fn read_calendar_feed_facts(
        &self,
        feed: &CalendarFeedRecord,
        schedule_filter: Option<&str>,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<CalendarFeedFacts> {
        match &self.postgres {
            Some(store) => {
                store
                    .read_calendar_feed_facts(feed, schedule_filter, window_start, window_end)
                    .await
            }
            None => {
                self.memory
                    .read_calendar_feed_facts(feed, schedule_filter, window_start, window_end)
                    .await
            }
        }
    }

    async fn materialize_calendar_schedules(
        &self,
        project_id: &str,
        schedules: &[CalendarFeedSchedule],
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> StoreResult<Vec<ScheduleSegments>> {
        match &self.postgres {
            Some(store) => {
                store
                    .materialize_calendar_schedules(
                        project_id,
                        schedules,
                        window_start,
                        window_end,
                        now,
                    )
                    .await
            }
            None => {
                self.memory
                    .materialize_calendar_schedules(
                        project_id,
                        schedules,
                        window_start,
                        window_end,
                        now,
                    )
                    .await
            }
        }
    }

    async fn read_project_name(&self, project_id: &str) -> StoreResult<Option<String>> {
        match &self.postgres {
            Some(store) => store.read_project_name(project_id).await,
            None => self.memory.read_project_name(project_id).await,
        }
    }

    async fn read_team_maintenance_calendar(
        &self,
        project_id: &str,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<TeamMaintenanceCalendarData> {
        match &self.postgres {
            Some(store) => {
                store
                    .read_team_maintenance_calendar(project_id, window_start, window_end)
                    .await
            }
            None => {
                self.memory
                    .read_team_maintenance_calendar(project_id, window_start, window_end)
                    .await
            }
        }
    }

    async fn find_short_link(&self, short_id: &str) -> StoreResult<Option<ShortLinkRecord>> {
        match &self.postgres {
            Some(store) => store.find_short_link(short_id).await,
            None => self.memory.find_short_link(short_id).await,
        }
    }

    async fn delete_short_link(&self, short_id: &str) -> StoreResult<()> {
        match &self.postgres {
            Some(store) => store.delete_short_link(short_id).await,
            None => self.memory.delete_short_link(short_id).await,
        }
    }

    fn topology_for(&self, read: ReadCondition) -> Option<Arc<dyn PlatformStore>> {
        self.postgres.as_ref()?.topology_for(read)
    }

    async fn topology_service_map(
        &self,
        project_id: &str,
        range_start: DateTime<Utc>,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<serde_json::Value> {
        match &self.postgres {
            Some(store) => {
                store
                    .topology_service_map(project_id, range_start, generated_at)
                    .await
            }
            None => {
                self.memory
                    .topology_service_map(project_id, range_start, generated_at)
                    .await
            }
        }
    }

    async fn topology_infrastructure(
        &self,
        project_id: &str,
        range_start: DateTime<Utc>,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<serde_json::Value> {
        match &self.postgres {
            Some(store) => {
                store
                    .topology_infrastructure(project_id, range_start, generated_at)
                    .await
            }
            None => {
                self.memory
                    .topology_infrastructure(project_id, range_start, generated_at)
                    .await
            }
        }
    }

    async fn topology_collection_page(
        &self,
        project_id: &str,
        req: &TopologyCollectionRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<serde_json::Value> {
        match &self.postgres {
            Some(store) => {
                store
                    .topology_collection_page(project_id, req, generated_at)
                    .await
            }
            None => {
                self.memory
                    .topology_collection_page(project_id, req, generated_at)
                    .await
            }
        }
    }

    async fn topology_collection_search(
        &self,
        project_id: &str,
        req: &TopologyCollectionSearchRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<serde_json::Value> {
        match &self.postgres {
            Some(store) => {
                store
                    .topology_collection_search(project_id, req, generated_at)
                    .await
            }
            None => {
                self.memory
                    .topology_collection_search(project_id, req, generated_at)
                    .await
            }
        }
    }

    async fn topology_entity(
        &self,
        project_id: &str,
        req: &TopologyEntityRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<serde_json::Value> {
        match &self.postgres {
            Some(store) => store.topology_entity(project_id, req, generated_at).await,
            None => {
                self.memory
                    .topology_entity(project_id, req, generated_at)
                    .await
            }
        }
    }

    async fn topology_entity_connections(
        &self,
        project_id: &str,
        req: &TopologyEntityConnectionsRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<serde_json::Value> {
        match &self.postgres {
            Some(store) => {
                store
                    .topology_entity_connections(project_id, req, generated_at)
                    .await
            }
            None => {
                self.memory
                    .topology_entity_connections(project_id, req, generated_at)
                    .await
            }
        }
    }

    async fn topology_entity_all_time(
        &self,
        project_id: &str,
        req: &TopologyEntityAllTimeRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<serde_json::Value> {
        match &self.postgres {
            Some(store) => {
                store
                    .topology_entity_all_time(project_id, req, generated_at)
                    .await
            }
            None => {
                self.memory
                    .topology_entity_all_time(project_id, req, generated_at)
                    .await
            }
        }
    }

    async fn topology_entity_all_time_connections(
        &self,
        project_id: &str,
        req: &TopologyEntityAllTimeConnectionsRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<serde_json::Value> {
        match &self.postgres {
            Some(store) => {
                store
                    .topology_entity_all_time_connections(project_id, req, generated_at)
                    .await
            }
            None => {
                self.memory
                    .topology_entity_all_time_connections(project_id, req, generated_at)
                    .await
            }
        }
    }
}
