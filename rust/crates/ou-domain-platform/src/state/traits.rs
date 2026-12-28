use super::*;
use crate::maintenance_calendar::TeamMaintenanceCalendarData;
use crate::node_rows::{ContentRead, NodeRow};
use crate::oncall_calendar_feed::ScheduleSegments;
use crate::topology::{
    TopologyCollectionRequest, TopologyCollectionSearchRequest,
    TopologyEntityAllTimeConnectionsRequest, TopologyEntityAllTimeRequest,
    TopologyEntityConnectionsRequest, TopologyEntityRequest,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_config::js_json::JsValue;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::hooks::create_limit::CreateLimit;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::ReadCondition;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

// ============================================================================
// Provider & Storage Traits
// ============================================================================

/// Result of querying a data source (`DataSourceAPI`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataSourceQueryResult {
    /// `"TimeSeries"` or `"Table"`.
    pub result_kind: String,
    /// Returned `AggregatedResult` (`{ data, truncated }`) for `TimeSeries`, or
    /// `DataSourceTableResult` (`{ columns, rows, truncated }`) for `Table`. The labels of a
    /// series keep their order, as a chart names the series by them.
    pub result: JsValue,
    /// Applied service narrowing IDs (if any).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub narrowed_service_ids: Option<Vec<String>>,
    /// Applied series labels (if any).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub narrowed_series_labels: Option<Map<String, Value>>,
}

/// Validated query input passed to `DataSourceExecutor::execute_query`.
#[derive(Debug, Clone)]
pub struct DataSourceQueryRequest<'a> {
    /// Owning project UUID (scopes built-in project metrics PromQL queries).
    pub project_id: &'a str,
    /// Target external data source (`None` for built-in project metrics).
    pub source: Option<&'a DataSourceRecord>,
    /// Query text (already validated `1..=100_000` chars).
    pub query: &'a str,
    /// `"TimeSeries"` or `"Table"`.
    pub result_kind: &'a str,
    /// Inclusive window start.
    pub start_date: DateTime<Utc>,
    /// Exclusive window end.
    pub end_date: DateTime<Utc>,
    /// Optional positive step in seconds.
    pub step_in_seconds: Option<u64>,
    /// Only these services of the built-in project metrics: those the caller may read, of
    /// those the request names (`None` reads every service).
    pub service_ids: Option<&'a [String]>,
    /// The services of the built-in project metrics the caller is blocked from.
    pub excluded_service_ids: Option<&'a [String]>,
    /// Optional validated narrowing series labels (`<= 100`).
    pub series_labels: Option<&'a Map<String, Value>>,
}

/// Pluggable data source connection tester & query executor.
#[async_trait]
pub trait DataSourceExecutor: Send + Sync + fmt::Debug {
    /// Tests connectivity to a configured `DataSourceRecord`.
    async fn test_connection(&self, source: &DataSourceRecord) -> Result<(), String>;

    /// Executes a validated query against a configured or built-in data source.
    async fn execute_query(
        &self,
        req: DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String>;
}

/// Pluggable Video Call OAuth provider (Zoom, Google Meet, Microsoft Teams).
#[async_trait]
pub trait OAuthProvider: Send + Sync + fmt::Debug {
    /// Returns the production [`crate::video_call_oauth::LiveVideoCallOAuthProvider`]
    /// when backed by real Zoom/Google Meet/Microsoft Teams OAuth rather than a test mock.
    fn as_video_call_oauth(&self) -> Option<&crate::video_call_oauth::LiveVideoCallOAuthProvider> {
        None
    }

    /// Builds the provider's OAuth authorization URL.
    async fn authorize_url(&self, provider: &str, state_token: &str) -> Result<String, String>;

    /// Exchanges an authorization code in the OAuth callback.
    async fn handle_callback(
        &self,
        provider: &str,
        code: &str,
        state_token: Option<&str>,
    ) -> Result<Value, String>;

    /// Processes a provider webhook event (e.g., Zoom `endpoint.url_validation` / meeting events).
    async fn handle_webhook_event(&self, provider: &str, payload: &Value) -> Result<Value, String>;
}

/// Pluggable dependency health probes behind `StatusAPI`.
#[async_trait]
pub trait HealthProbe: Send + Sync + fmt::Debug {
    /// Readiness probe: checks Postgres + Valkey, intentionally omitting ClickHouse.
    async fn check_ready(&self) -> Result<(), String>;
    /// Process liveness probe: process state only, NEVER datastores.
    async fn check_live(&self) -> Result<(), String>;
    /// Postgres probe (`/status/database`).
    async fn check_database(&self) -> Result<(), String>;
    /// Valkey global cache probe (`/status/global-cache`).
    async fn check_global_cache(&self) -> Result<(), String>;
    /// ClickHouse analytics probe (`/status/analytics-database`).
    async fn check_analytics_database(&self) -> Result<(), String>;
}

/// Trait-based persistence store backing all Wave 5, Wave 6, and Phase 5.9 engines.
/// What a store answers: its value, or why it could not give one (Node's
/// database being unreachable answers as Node's does when it is).
pub type StoreResult<T> = Result<T, crate::PlatformError>;

#[async_trait]
pub trait PlatformStore: Send + Sync + fmt::Debug {
    /// Underlying PostgreSQL pool when backed by PostgreSQL (`PgPlatformStore`).
    fn pg_pool(&self) -> Option<&sqlx::PgPool> {
        None
    }

    /// Underlying ClickHouse client when backed by PostgreSQL + ClickHouse (`PgPlatformStore`).
    fn clickhouse_client(&self) -> Option<&ClickHouseClient> {
        None
    }

    // -- SLOs ---------------------------------------------------------------
    /// Loads an SLO by project & ID.
    async fn get_slo(&self, project_id: &str, slo_id: &str) -> StoreResult<Option<SloRecord>>;
    /// Lists all SLOs for a project.
    async fn list_slos(&self, project_id: &str) -> StoreResult<Vec<SloRecord>>;
    /// Lists burn rate rules for an SLO.
    async fn list_burn_rate_rules(&self, slo_id: &str) -> StoreResult<Vec<SloBurnRateRuleRecord>>;
    /// Adds burn rate rules to an SLO.
    async fn add_burn_rate_rules(&self, rules: Vec<SloBurnRateRuleRecord>) -> StoreResult<()>;
    /// Lists error budget policy tiers for an SLO.
    async fn list_policy_tiers(
        &self,
        slo_id: &str,
    ) -> StoreResult<Vec<SloErrorBudgetPolicyTierRecord>>;
    /// Adds error budget policy tiers to an SLO kept in memory. The database's are created
    /// through its service (`slo::recommended_policy`), so that the table's hooks, the audit log
    /// and the workflows hear of each: a store over it has no way round them.
    async fn add_policy_tiers(
        &self,
        _tiers: Vec<SloErrorBudgetPolicyTierRecord>,
    ) -> StoreResult<()> {
        Err(crate::PlatformError::Internal(
            "Error budget policy tiers are created through the database service.".to_string(),
        ))
    }

    // -- Status Pages & Subscribers -----------------------------------------
    /// Looks up a status page by UUID or custom domain.
    async fn find_status_page(&self, id_or_domain: &str) -> StoreResult<Option<StatusPageRecord>>;
    /// What a status page shows (its overview's content).
    async fn status_page_content(&self, status_page_id: &str) -> StoreResult<StatusPageContent>;
    /// The custom domains of a status page, whether or not the page is
    /// still there (`StatusPageDomain` rows by `statusPageId`).
    async fn find_status_page_domains(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageDomainRecord>>;
    /// Whether `normalized_host` is a verified custom domain bound to `status_page_id`
    /// (`StatusPageDomain.isCnameVerified = true` AND `Domain.isVerified = true`, non-deleted).
    async fn has_verified_status_page_custom_domain(
        &self,
        status_page_id: &str,
        normalized_host: &str,
    ) -> StoreResult<bool>;
    /// Loads the full master-page settings, header/footer links, SSO count,
    /// attached forms, and image ownership for `status_page_id`. The images
    /// themselves are read for the answers that send them (`image_of`).
    async fn get_status_page_master_page(
        &self,
        status_page_id: &str,
        include_customizations: bool,
    ) -> StoreResult<Option<StatusPageMasterPageRecord>>;
    /// The answer to an ACME HTTP-01 challenge (`AcmeChallenge.challenge`
    /// by its `token`).
    async fn find_acme_challenge(&self, token: &str) -> StoreResult<Option<String>>;
    /// A status page by its id, when it shows its overall status badge: there,
    /// `enableEmbeddedOverallStatus`, and not archived.
    async fn find_status_page_badge(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Option<StatusPageBadgeRecord>>;
    /// Rows of Node's tables a status page's contents are read from
    /// (#14031), as Node's services read them as root. Only PostgreSQL
    /// holds them.
    async fn read_content(&self, read: &ContentRead) -> StoreResult<Vec<NodeRow>>;
    /// Looks up a subscriber by ID.
    async fn get_subscriber(
        &self,
        subscriber_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberRecord>>;
    /// Lists subscribers for a status page.
    async fn list_subscribers(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageSubscriberRecord>>;
    /// Upserts a subscriber.
    async fn upsert_subscriber(&self, subscriber: StatusPageSubscriberRecord) -> StoreResult<()>;

    /// Loads the full subscriber record (all channels, confirmation code, team flag, timestamps).
    async fn get_subscriber_full(
        &self,
        subscriber_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberFull>> {
        Ok(self
            .get_subscriber(subscriber_id)
            .await?
            .map(StatusPageSubscriberFull::from_record))
    }

    /// The subscriptions of a status page that can be `contact`'s, the oldest first: those whose
    /// `column` holds it, however it is written, and of a webhook, which is kept encrypted, all
    /// that have one. The caller compares them.
    async fn list_subscribers_with(
        &self,
        status_page_id: &str,
        _column: &str,
        _contact: &str,
    ) -> StoreResult<Vec<StatusPageSubscriberFull>> {
        Ok(self
            .list_subscribers(status_page_id)
            .await?
            .into_iter()
            .map(StatusPageSubscriberFull::from_record)
            .collect())
    }

    /// Persists a full subscriber record (including encrypted webhooks/token & resource joins).
    async fn upsert_subscriber_full(
        &self,
        subscriber: StatusPageSubscriberFull,
    ) -> StoreResult<()> {
        self.upsert_subscriber(subscriber.record).await
    }

    /// Saves of `subscriber` what `changed` holds, by the names of the columns: what else was saved
    /// about the subscription since it was read stays. A store in memory takes all of it.
    async fn update_subscriber(
        &self,
        subscriber: StatusPageSubscriberFull,
        _changed: &Map<String, Value>,
    ) -> StoreResult<()> {
        self.upsert_subscriber_full(subscriber).await
    }

    /// Confirms the subscription that waits with `code` and was not cancelled, in a single
    /// statement: whether this call did it.
    async fn confirm_subscriber(&self, subscriber_id: &str, code: &str) -> StoreResult<bool> {
        let Some(mut sub) = self.get_subscriber_full(subscriber_id).await? else {
            return Ok(false);
        };
        let waits = !sub.record.is_confirmed && !sub.record.is_unsubscribed;
        if !waits || sub.subscription_confirmation_token.as_deref() != Some(code) {
            return Ok(false);
        }
        sub.record.is_confirmed = true;
        self.upsert_subscriber_full(sub).await?;
        Ok(true)
    }

    /// Takes `code` away from the subscription that waits with it: nothing confirms it any more.
    async fn give_up_confirmation_code(&self, subscriber_id: &str, code: &str) -> StoreResult<()> {
        let Some(mut sub) = self.get_subscriber_full(subscriber_id).await? else {
            return Ok(());
        };
        if !sub.record.is_confirmed && sub.subscription_confirmation_token.as_deref() == Some(code)
        {
            sub.subscription_confirmation_token = None;
            self.upsert_subscriber_full(sub).await?;
        }
        Ok(())
    }

    /// Saves the subscriber of a visitor who signs up, unless one of `limits` has no room for it:
    /// they are asked with its `INSERT`, and `jobs` are queued with it. A store without
    /// transactions leaves the limits at what the sign-up counted before, and has no queue.
    async fn add_subscriber(
        &self,
        subscriber: StatusPageSubscriberFull,
        _limits: Vec<Arc<dyn CreateLimit>>,
        _jobs: Vec<JobWithRecord>,
    ) -> StoreResult<()> {
        self.upsert_subscriber_full(subscriber).await
    }

    /// Soft-deletes a replaced subscriber row (`deletedAt = now()`).
    async fn soft_delete_subscriber(&self, _subscriber_id: &str) -> StoreResult<()> {
        Ok(())
    }

    /// Atomically transitions a subscriber from `isUnsubscribed = false` to `true` in a
    /// single statement, returning `Some(...)` ONLY when the transition occurred (idempotent).
    async fn atomic_unsubscribe_subscriber(
        &self,
        status_page_id: &str,
        subscriber_id: &str,
        _unsubscribed_at: DateTime<Utc>,
    ) -> StoreResult<Option<UnsubscribedSubscriberOutcome>> {
        let Some(mut sub) = self.get_subscriber(subscriber_id).await? else {
            return Ok(None);
        };
        if !sub.status_page_id.eq_ignore_ascii_case(status_page_id) || sub.is_unsubscribed {
            return Ok(None);
        }
        sub.is_unsubscribed = true;
        let out = UnsubscribedSubscriberOutcome {
            subscriber_id: sub.id.clone(),
            project_id: sub.project_id.clone(),
            status_page_id: sub.status_page_id.clone(),
        };
        self.upsert_subscriber(sub).await?;
        Ok(Some(out))
    }

    /// The page's own template of a subscriber message, for `event_type` on `method`
    /// (`StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage`): none
    /// without one, or one whose body is empty.
    async fn get_subscriber_message_template(
        &self,
        _status_page_id: &str,
        _event_type: &str,
        _method: &str,
    ) -> StoreResult<Option<SubscriberMessageTemplate>> {
        Ok(None)
    }

    /// Reads page- and project-level subscriber validation settings for `status_page_id`.
    async fn get_status_page_subscriber_policy(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberPolicy>> {
        let Some(page) = self.find_status_page(status_page_id).await? else {
            return Ok(None);
        };
        let count = self.list_subscribers(&page.id).await?.len() as u64;
        Ok(Some(StatusPageSubscriberPolicy {
            status_page_id: page.id.clone(),
            project_id: page.project_id.clone(),
            page_title: page
                .page_title
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| page.name.clone()),
            domains: page.domains.clone(),
            is_archived: page.is_archived,
            is_project_blocked: page.is_project_blocked,
            is_public_status_page: page.is_public,
            default_language: page.default_language.clone(),
            project_subscriber_count: count,
            ..StatusPageSubscriberPolicy::default()
        }))
    }

    /// The address of the private user signed in to `status_page_id` with `session_id`,
    /// while that sign-in counts (`StatusPageService.findSignedInSession`): the session
    /// neither ended nor expired, its user still the page's, and within the page's Require
    /// SSO to Sign In and Sign Readers Out After.
    async fn signed_in_status_page_reader(
        &self,
        _status_page_id: &str,
        _session_id: &str,
        _private_user_id: &str,
    ) -> StoreResult<Option<String>> {
        Ok(None)
    }

    /// Those of `resource_ids`, in lower case, that are resources of `status_page_id` it shows its
    /// visitors: not one whose monitor is archived.
    async fn resources_shown_to_visitors(
        &self,
        _status_page_id: &str,
        resource_ids: &[String],
    ) -> StoreResult<HashSet<String>> {
        Ok(resource_ids.iter().map(|id| id.to_lowercase()).collect())
    }

    /// The teammates told when a subscriber the team added unsubscribes: the status page's
    /// owners and its creator, who are members of the project, each once
    /// (`StatusPageService.findOwners`, `TeamMemberService.filterUsersToProjectMembers`).
    async fn find_status_page_notice_recipients(
        &self,
        _status_page_id: &str,
        _creator_user_id: Option<&str>,
    ) -> StoreResult<Vec<NoticeRecipient>> {
        Ok(Vec::new())
    }

    /// A user's name, else their email address: who added a subscriber, as the team's notice
    /// names them. `None` for a user not there.
    async fn find_user_name_or_email(&self, _user_id: &str) -> StoreResult<Option<String>> {
        Ok(None)
    }

    /// A status page's name, else its title, else `Status Page`: `None` for a page not there.
    async fn find_status_page_name(&self, _status_page_id: &str) -> StoreResult<Option<String>> {
        Ok(None)
    }

    // -- Scheduled Maintenance & Attachments ----------------------------------
    /// Looks up a scheduled maintenance event by project & ID.
    async fn get_scheduled_maintenance(
        &self,
        project_id: &str,
        id: &str,
    ) -> StoreResult<Option<ScheduledMaintenanceRecord>>;
    /// Lists all scheduled maintenance events in a project.
    async fn list_scheduled_maintenances(
        &self,
        project_id: &str,
    ) -> StoreResult<Vec<ScheduledMaintenanceRecord>>;
    /// An announcement or a note, with the files attached to it.
    async fn find_attachment_holder(
        &self,
        owner: AttachmentOwner,
        id: &str,
    ) -> StoreResult<Option<AttachmentHolder>>;
    /// A stored file (`File` by ID).
    async fn get_file(&self, file_id: &str) -> StoreResult<Option<StoredFile>>;
    /// The image `name` of a status page or a public dashboard, for the answer that sends it:
    /// neither is loaded with its images.
    async fn image_of(
        &self,
        owner: ImageOwner,
        owner_id: &str,
        name: &str,
    ) -> StoreResult<Option<StoredFile>>;

    // -- Forms & Follow-Ups -------------------------------------------------
    /// Looks up a form by share key.
    async fn find_form_by_share_key(&self, share_key: &str) -> StoreResult<Option<FormRecord>>;
    /// Looks up a form by custom domain hostname.
    async fn find_form_by_custom_domain(&self, domain: &str) -> StoreResult<Option<FormRecord>>;
    /// Looks up a form by ID.
    async fn get_form(&self, form_id: &str) -> StoreResult<Option<FormRecord>>;
    /// Looks up a follow-up record by `(record_type, record_id)`.
    async fn get_follow_up(
        &self,
        record_type: &str,
        record_id: &str,
    ) -> StoreResult<Option<FormFollowUpRecord>>;
    /// Keeps a new follow-up record, with who follows it and what was written with it: only a
    /// submission does. What comes later goes through the three functions below, which change one
    /// row each, so that nothing is lost of what others do to the conversation meanwhile.
    async fn create_follow_up(&self, record: FormFollowUpRecord) -> StoreResult<()>;
    /// Adds one person, with their access token, to those following the submission `detail` is of.
    async fn add_follow_up_follower(
        &self,
        detail: &FormFollowUpDetail,
        follower: &FormFollowerRecord,
    ) -> StoreResult<()>;
    /// Takes one person off those following the submission `detail` is of: their link stops
    /// working.
    async fn remove_follow_up_follower(
        &self,
        detail: &FormFollowUpDetail,
        follower: &FormFollowerRecord,
    ) -> StoreResult<()>;
    /// Adds one message to the conversation of the submission `detail` is of.
    async fn add_follow_up_message(
        &self,
        detail: &FormFollowUpDetail,
        message: &Value,
    ) -> StoreResult<()>;
    /// Persists a follower's 64-char hex follow-up access token (encrypted at rest in PG).
    async fn set_follow_up_follower_token(
        &self,
        follower_id: &str,
        access_token: &str,
    ) -> StoreResult<()>;
    /// Looks up a form's follow-up submission by submission ID or target record ID.
    async fn find_form_follow_up_by_id(
        &self,
        form_id: &str,
        submission_or_record_id: &str,
    ) -> StoreResult<Option<FormFollowUpDetail>>;
    /// Looks up a form's follow-up submission by active follower ID (for link credentials).
    async fn find_form_follow_up_by_follower(
        &self,
        form_id: &str,
        follower_id: &str,
    ) -> StoreResult<Option<(FormFollowUpDetail, FormFollowerRecord)>>;
    /// The requests sent through `form_id` that the visitor signed in with `email` is shown: of
    /// those they follow, and of everybody's where `all`.
    async fn list_requests_of_visitor(
        &self,
        form_id: &str,
        email: &str,
        all: bool,
    ) -> StoreResult<VisitorRequests>;
    /// Reads form sign-in & follow-up security flags.
    async fn get_form_security_settings(&self, form_id: &str) -> StoreResult<FormSecuritySettings>;
    /// Looks up a live, non-revoked, non-expired, non-login-code form private-user
    /// session matching `(form_id, session_id, private_user_id)` and enforcing
    /// `require_sso_for_login`.
    async fn find_active_form_private_user_session(
        &self,
        form_id: &str,
        session_id: &str,
        private_user_id: &str,
        require_sso_for_login: bool,
        now: DateTime<Utc>,
    ) -> StoreResult<Option<ActiveFormPrivateUserSession>>;

    // -- Security Cases, Playbooks & Blocklist Feeds ------------------------
    /// Looks up a security case by project & ID.
    async fn get_security_case(
        &self,
        project_id: &str,
        case_id: &str,
    ) -> StoreResult<Option<SecurityCaseRecord>>;
    /// Lists security cases in a project.
    async fn list_security_cases(&self, project_id: &str) -> StoreResult<Vec<SecurityCaseRecord>>;
    /// Upserts a security case.
    async fn upsert_security_case(&self, record: SecurityCaseRecord) -> StoreResult<()>;
    /// Looks up a playbook run by project & ID.
    async fn get_playbook_run(
        &self,
        project_id: &str,
        run_id: &str,
    ) -> StoreResult<Option<SecurityPlaybookRunRecord>>;
    /// Atomically compares `expected_version` and `expected_status` and replaces the run.
    async fn cas_playbook_run(
        &self,
        expected_version: u64,
        expected_status: PlaybookRunStatus,
        updated: SecurityPlaybookRunRecord,
    ) -> StoreResult<bool>;
    /// Inserts or overwrites a playbook run.
    async fn upsert_playbook_run(&self, record: SecurityPlaybookRunRecord) -> StoreResult<()>;
    /// Looks up a blocklist feed by ID (unauthenticated firewall lookup). What it serves is read
    /// by [`Self::hold_blocklist_feed_to_protections`].
    async fn get_blocklist_feed(
        &self,
        feed_id: &str,
    ) -> StoreResult<Option<SecurityBlocklistFeedRecord>>;
    /// What OneUptime protects of `project_id` by itself, source by source, read as `props`
    /// reads (`SecurityProtectedAddresses.listAutomaticProtections`); `None` from a store that
    /// reads none of it.
    async fn list_automatic_protections(
        &self,
        _project_id: &str,
        _props: &ou_db_pg::InteractionProps,
    ) -> StoreResult<Option<Vec<crate::security_protected_addresses::ProtectedAddressGroup>>> {
        Ok(None)
    }
    /// What reads what a project protects (`SecurityProtectedAddresses`); `None` from a store
    /// that reads none of it.
    fn protected_addresses(
        &self,
    ) -> Option<Arc<crate::security_protected_addresses::ProtectedAddresses>> {
        None
    }
    /// `feed` with what it serves, held to everything its project protects
    /// (`SecurityBlocklistFeedProtection.check`), read only once a fetch is let in: its entries,
    /// its protected addresses, and whether what would protect an entry could not be read. A
    /// store that reads nothing of the kind keeps the feed's own.
    async fn hold_blocklist_feed_to_protections(
        &self,
        feed: SecurityBlocklistFeedRecord,
    ) -> StoreResult<SecurityBlocklistFeedRecord> {
        Ok(feed)
    }
    /// Upserts a blocklist feed.
    async fn upsert_blocklist_feed(&self, record: SecurityBlocklistFeedRecord) -> StoreResult<()>;
    /// Records a successful firewall fetch on a blocklist feed.
    async fn record_blocklist_feed_fetch(
        &self,
        feed_id: &str,
        fetched_at: DateTime<Utc>,
    ) -> StoreResult<()>;

    // -- Data Sources & Dashboards ------------------------------------------
    /// Looks up a data source by project & ID.
    async fn get_data_source(
        &self,
        project_id: &str,
        id: &str,
    ) -> StoreResult<Option<DataSourceRecord>>;
    /// Looks up a dashboard by UUID or custom domain.
    async fn find_dashboard(&self, id_or_domain: &str) -> StoreResult<Option<DashboardRecord>>;
    /// Upgrades a status page's stored master-password hash and salt after
    /// verification under a rotated secret or legacy hash format.
    async fn update_status_page_master_password(
        &self,
        _status_page_id: &str,
        _secret: HashedSecret,
    ) -> StoreResult<()> {
        Ok(())
    }
    /// Upgrades a dashboard's stored master-password hash and salt after
    /// verification under a rotated secret or legacy hash format.
    async fn update_dashboard_master_password(
        &self,
        _dashboard_id: &str,
        _secret: HashedSecret,
    ) -> StoreResult<()> {
        Ok(())
    }

    // -- Calendar Feeds (.ics) ----------------------------------------------
    /// Looks up a calendar feed by `(kind, token_hash)` matching current or previous hash.
    /// Returns `(feed, matched_previous_token)`.
    async fn find_calendar_feed_by_token_hash(
        &self,
        kind: CalendarFeedKind,
        token_hash: &str,
    ) -> StoreResult<Option<(CalendarFeedRecord, bool)>>;
    /// Looks up a calendar feed by scope (`kind`, `project_id`, optional `user_id` or `schedule_id`).
    async fn find_calendar_feed_by_scope(
        &self,
        kind: CalendarFeedKind,
        project_id: &str,
        user_id: Option<&str>,
        schedule_id: Option<&str>,
    ) -> StoreResult<Option<CalendarFeedRecord>>;
    /// Upserts a calendar feed.
    async fn upsert_calendar_feed(&self, feed: CalendarFeedRecord) -> StoreResult<()>;
    /// Records a served fetch of `fetched` (`recordFetch`): its fetch count, when and by what
    /// it was last fetched and whether that fetch was served a shortened body, and nothing
    /// else, so a fetch that began before its link was rotated or turned off writes none of
    /// that back.
    async fn record_calendar_feed_fetch(&self, fetched: &CalendarFeedRecord) -> StoreResult<()>;
    /// Every project `user_id` is a member of now, each once
    /// (`ProjectMembership.getMemberProjectIds`): never one they left or were only invited to.
    async fn list_member_project_ids(&self, user_id: &str) -> StoreResult<Vec<String>>;
    /// The schedules of `project_ids` that `user_id` can hold a shift on between
    /// `window_start` and `window_end` (`getCandidateScheduleIdsForUser` with
    /// `includeCoveringShifts`, then `loadSchedules`): those whose layers have them, and those
    /// whose layers have someone they cover for through an override overlapping the window.
    /// Each once, and not one deleted.
    async fn list_user_shift_schedules(
        &self,
        user_id: &str,
        project_ids: &[String],
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<Vec<UserShiftSchedule>>;
    /// What an on-call feed's render is decided from ([`CalendarFeedFacts`]), its schedules
    /// over `window_start` to `window_end`, narrowed to a personal feed's `schedule_filter`.
    async fn read_calendar_feed_facts(
        &self,
        feed: &CalendarFeedRecord,
        schedule_filter: Option<&str>,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<CalendarFeedFacts>;
    /// Each of `schedules` worked out from its layers and overrides over `window_start` to
    /// `window_end`, in one pass for all of them (`renderScheduleSegments` over
    /// `OnCallShiftMaterializer.materializeForSchedules`): its shifts and where its layers
    /// mean to cover. One that no longer exists has no shifts and `now` as its last edit.
    async fn materialize_calendar_schedules(
        &self,
        project_id: &str,
        schedules: &[CalendarFeedSchedule],
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> StoreResult<Vec<ScheduleSegments>>;
    /// The project's display name, for maintenance calendar headers (`TeamMaintenanceCalendar.getProjectName`).
    async fn read_project_name(&self, project_id: &str) -> StoreResult<Option<String>>;
    /// The project's scheduled maintenance events overlapping `[window_start, window_end]`
    /// with their state, called-off verdict, monitors, status pages, and labels
    /// (`TeamMaintenanceCalendar.render`).
    async fn read_team_maintenance_calendar(
        &self,
        project_id: &str,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<TeamMaintenanceCalendarData>;

    // -- ShortLinks ---------------------------------------------------------
    /// Looks up a short link by its 8-char `short_id`.
    async fn find_short_link(&self, short_id: &str) -> StoreResult<Option<ShortLinkRecord>>;
    /// Deletes a short link by `short_id`.
    async fn delete_short_link(&self, short_id: &str) -> StoreResult<()>;

    // -- Topology (`/api/telemetry/topology/*`) -----------------------------
    /// This store, with a Topology of the inventory items that meet `read`, a condition on
    /// `InventoryItem`, and of no other; `None` for a store that cannot keep to one.
    fn topology_for(&self, _read: ReadCondition) -> Option<Arc<dyn PlatformStore>> {
        None
    }

    /// Computes the Service Map payload (`POST /telemetry/topology/service-map`).
    async fn topology_service_map(
        &self,
        project_id: &str,
        range_start: DateTime<Utc>,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value>;
    /// Computes the Infrastructure payload (`POST /telemetry/topology/infrastructure`).
    async fn topology_infrastructure(
        &self,
        project_id: &str,
        range_start: DateTime<Utc>,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value>;
    /// Computes one page of a flat infrastructure collection (`POST /telemetry/topology/infrastructure/collection`).
    async fn topology_collection_page(
        &self,
        project_id: &str,
        req: &TopologyCollectionRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value>;
    /// Computes search match counts per flat collection (`POST /telemetry/topology/infrastructure/collection-search`).
    async fn topology_collection_search(
        &self,
        project_id: &str,
        req: &TopologyCollectionSearchRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value>;
    /// Computes the ranged entity drawer payload (`POST /telemetry/topology/entity`).
    async fn topology_entity(
        &self,
        project_id: &str,
        req: &TopologyEntityRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value>;
    /// Computes one ranged connection section page (`POST /telemetry/topology/entity/connections`).
    async fn topology_entity_connections(
        &self,
        project_id: &str,
        req: &TopologyEntityConnectionsRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value>;
    /// Computes the all-time entity detail payload (`POST /telemetry/topology/entity/all-time`).
    async fn topology_entity_all_time(
        &self,
        project_id: &str,
        req: &TopologyEntityAllTimeRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value>;
    /// Computes one all-time connection section page (`POST /telemetry/topology/entity/all-time/connections`).
    async fn topology_entity_all_time_connections(
        &self,
        project_id: &str,
        req: &TopologyEntityAllTimeConnectionsRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value>;
}
