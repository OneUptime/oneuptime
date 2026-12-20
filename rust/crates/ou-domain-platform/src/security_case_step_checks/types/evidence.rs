//! Evidence reading structures, `StepCheckEvidence` trait, and `RouteFixState`.

use super::*;
use crate::security_case_step_checks::helpers::{
    AccountChange, AwsTrustedIdentityProvider, RouteAttackScope,
};
use crate::security_case_step_checks::response_plan::{get_response_step_key, RESPONSE_STEP_KINDS};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

// ---------- Evidence data structures ----------

/// Error returned by evidence readers, distinguishing progressing bucket catch-up from hard read errors.
#[derive(Debug, Clone)]
pub enum EvidenceReadError {
    /// Quarter-hour bucket catch-up paused at time budget (`AddressRequestsStillReading`).
    StillReading {
        /// Remaining uncounted buckets.
        uncounted: usize,
        /// Buckets counted and stored in this run.
        kept: usize,
    },
    /// Any other read failure.
    Failed(String),
}

impl EvidenceReadError {
    /// Whether this error represents a progressing catch-up (`isProgressing`).
    pub const fn is_still_reading_progressing(&self) -> bool {
        matches!(self, Self::StillReading { kept, .. } if *kept > 0)
    }
}

impl std::fmt::Display for EvidenceReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::StillReading { uncounted, kept } => write!(
                f,
                "{uncounted} quarter hours of the address's requests are still to be counted; {kept} were counted and kept."
            ),
            Self::Failed(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for EvidenceReadError {}

/// What OneUptime can see of the app's requests by address (`AddressCoverage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressCoverage {
    /// Sees requests by address.
    Sees,
    /// No traces or logs from the app at all.
    NoTelemetry,
    /// Server spans carry no client address.
    NoClientAddress,
    /// Client addresses are all Cloudflare proxy addresses.
    ProxyAddresses,
    /// Client addresses are all private load balancer addresses.
    LoadBalancerAddresses,
}

impl AddressCoverage {
    /// Wire reason name stored in `evidence.data.reason`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sees => "Sees",
            Self::NoTelemetry => "NoTelemetry",
            Self::NoClientAddress => "NoClientAddress",
            Self::ProxyAddresses => "ProxyAddresses",
            Self::LoadBalancerAddresses => "LoadBalancerAddresses",
        }
    }
}

/// Coverage reading over the last hour (`AddressCoverageReading`).
#[derive(Debug, Clone, Default)]
pub struct AddressCoverageReading {
    /// Coverage classification.
    pub coverage: Option<AddressCoverage>,
    /// Top client addresses observed in server spans.
    pub top_addresses: Vec<String>,
    /// Distinct client address count.
    pub address_count: i64,
}

impl AddressCoverageReading {
    /// Resolved coverage enum (defaults to `Sees`).
    pub fn kind(&self) -> AddressCoverage {
        self.coverage.unwrap_or(AddressCoverage::Sees)
    }
}

/// Requests from one address over a window (`AddressRequestsReading`).
#[derive(Debug, Clone)]
pub struct AddressRequestsReading {
    /// Canonical address.
    pub address: String,
    /// Window start.
    pub window_start: DateTime<Utc>,
    /// Window end.
    pub window_end: DateTime<Utc>,
    /// Threshold moment asked about.
    pub since: Option<DateTime<Utc>>,
    /// Total requests seen.
    pub total: i64,
    /// Earliest request timestamp.
    pub first_seen_at: Option<DateTime<Utc>>,
    /// Latest request timestamp.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// Requests strictly after `since`.
    pub after_since: i64,
    /// Earliest request after `since`.
    pub first_after_since: Option<DateTime<Utc>>,
    /// 4xx rejected requests.
    pub rejected: i64,
    /// Requests past the app's checks (2xx/3xx/5xx/error span).
    pub through: i64,
    /// Requests with unreadable HTTP status.
    pub unknown: i64,
    /// Through requests strictly after `since`.
    pub through_after_since: i64,
    /// Earliest through request after `since`.
    pub first_through_after_since: Option<DateTime<Utc>>,
    /// Requests in the last 30 minutes (`recentSince`).
    pub recent: i64,
    /// Up to 20 trace IDs of requests that got through.
    pub through_trace_ids: Vec<String>,
}

/// Evidence of a block on an address at a destination (`AddressBlockEvidence`).
#[derive(Debug, Clone)]
pub struct AddressBlockEvidence {
    /// Destination display name.
    pub destination: String,
    /// When the block was applied/sampled there.
    pub applied_at: DateTime<Utc>,
    /// Evidence sentence.
    pub sentence: SecurityCaseStepCheckSentence,
    /// Optional evidence link.
    pub link: Option<ResponseLink>,
    /// Additional destination facts (e.g., Cloudflare stopped counts).
    pub facts: Vec<SecurityCaseStepCheckSentence>,
    /// True when recorded on the blocklist but held nowhere yet.
    pub is_not_enforced: bool,
    /// True when at least one enforcement is still Pending or Applied.
    pub is_applying: bool,
}

/// One destination holding an indicator block (`IndicatorBlockDestination`).
#[derive(Debug, Clone)]
pub struct IndicatorBlockDestination {
    /// Destination name.
    pub destination: String,
    /// Destination provider wire value.
    pub provider: String,
    /// Applied timestamp.
    pub applied_at: Option<DateTime<Utc>>,
}

/// One destination not holding an indicator block.
#[derive(Debug, Clone)]
pub struct IndicatorBlockNotHolding {
    /// Destination name.
    pub destination: String,
    /// Destination provider wire value.
    pub provider: String,
    /// Error/refusal reason.
    pub reason: Option<String>,
}

/// An active block on an indicator (`IndicatorBlock`).
#[derive(Debug, Clone)]
pub struct IndicatorBlock {
    /// SecurityBlock UUID.
    pub id: String,
    /// `"Edge"` or `"Everywhere"`.
    pub reach: String,
    /// `"Block"`, `"Challenge"`, `"Block and Quarantine"`.
    pub action: String,
    /// Created timestamp.
    pub created_at: DateTime<Utc>,
    /// Optional expiry timestamp.
    pub expires_at: Option<DateTime<Utc>>,
    /// Destinations currently holding it.
    pub holding: Vec<IndicatorBlockDestination>,
    /// Destinations not holding it.
    pub not_holding: Vec<IndicatorBlockNotHolding>,
}

/// Reading of a value's indicator blocks (`IndicatorBlockReading`).
#[derive(Debug, Clone, Default)]
pub struct IndicatorBlockReading {
    /// Active blocks in force, newest first.
    pub blocks: Vec<IndicatorBlock>,
    /// Latest end timestamp among lifted/expired blocks.
    pub last_ended_at: Option<DateTime<Utc>>,
}

/// Containment state read back from an external product (`ProductContainment`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProductContainment {
    /// Contained / suspended / isolated.
    Contained,
    /// Pending containment.
    Pending,
    /// Active / not contained.
    NotContained,
    /// Target not found in product.
    NotFound,
}

/// Mechanism of containment (`ProductContainmentHow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProductContainmentHow {
    /// Account suspended.
    Suspended,
    /// Account disabled (requires session sign-out after case open).
    Disabled,
    /// Host network-contained (CrowdStrike).
    NetworkContained,
    /// Device isolated (Defender).
    Isolated,
    /// Workload quarantined (NeuVector).
    Quarantined,
}

/// Read-back containment result for one product (`ProductContainmentReading`).
#[derive(Debug, Clone)]
pub struct ProductContainmentReading {
    /// Display name of the product.
    pub provider: String,
    /// Containment status.
    pub containment: ProductContainment,
    /// How it is contained.
    pub how: Option<ProductContainmentHow>,
    /// Since when.
    pub since: Option<DateTime<Utc>>,
    /// Sessions invalidated timestamp (Entra ID).
    pub sessions_ended_at: Option<DateTime<Utc>>,
    /// HTTPS URL in the product console.
    pub url: Option<String>,
}

/// One product's containment answer or error (`ContainmentProductAnswer`).
#[derive(Debug, Clone)]
pub struct ContainmentProductAnswer {
    /// Product display name.
    pub provider: String,
    /// Successful reading.
    pub reading: Option<ProductContainmentReading>,
    /// Error text when the read failed.
    pub error: Option<String>,
}

/// All connected products' answers for a user or host (`ContainmentStateReading`).
#[derive(Debug, Clone, Default)]
pub struct ContainmentStateReading {
    /// Per-connection answers.
    pub answers: Vec<ContainmentProductAnswer>,
}

/// Account credential / MFA read-back facts (`AccountFixFacts`).
#[derive(Debug, Clone)]
pub struct AccountFixFacts {
    /// Product display name.
    pub provider: String,
    /// Whether this product reports password change times (`false` for Google Workspace).
    pub can_tell_password: bool,
    /// Last password change timestamp.
    pub password_changed_at: Option<DateTime<Utc>>,
    /// Last session revocation timestamp.
    pub sessions_ended_at: Option<DateTime<Utc>>,
    /// Whether MFA is configured.
    pub has_mfa: Option<bool>,
    /// HTTPS URL in the product console.
    pub url: Option<String>,
}

/// One product's account fix answer or error (`AccountProductAnswer`).
#[derive(Debug, Clone)]
pub struct AccountProductAnswer {
    /// Product display name.
    pub provider: String,
    /// Account facts (`None` if user not found or read failed).
    pub facts: Option<AccountFixFacts>,
    /// Error text when the read failed.
    pub error: Option<String>,
}

/// All connected products' answers for account credentials or MFA (`AccountFixReading`).
#[derive(Debug, Clone, Default)]
pub struct AccountFixReading {
    /// Per-connection answers.
    pub answers: Vec<AccountProductAnswer>,
}

/// One monitor summary (`MonitorsDownReading`).
#[derive(Debug, Clone)]
pub struct MonitorSummary {
    /// Monitor UUID.
    pub id: String,
    /// Monitor name.
    pub name: String,
}

/// One monitor outage entry.
#[derive(Debug, Clone)]
pub struct MonitorOutage {
    /// Monitor UUID.
    pub id: String,
    /// Monitor name.
    pub name: String,
    /// Outage start timestamp.
    pub since: Option<DateTime<Utc>>,
}

/// Monitors associated with the case's services and any that went down (`MonitorsDownReading`).
#[derive(Debug, Clone, Default)]
pub struct MonitorsDownReading {
    /// Monitors attached to the case's services.
    pub monitors: Vec<MonitorSummary>,
    /// Monitors that were non-operational while the case was open.
    pub down: Vec<MonitorOutage>,
}

/// What the project knows of an address (`AddressFactsReading`).
#[derive(Debug, Clone, Default)]
pub struct AddressFactsReading {
    /// Name of one of the project's records holding the address, or `""`.
    pub record_name: String,
    /// Distinct active threat intel feeds listing the address.
    pub threat_intel_feeds: i64,
    /// Distinct signed-in users from the address in the last 30 days.
    pub signed_in_users: i64,
    /// One sample signed-in user.
    pub signed_in_user: String,
}

/// Counts of route attack requests on one side of a change (`RouteAttackCounts`).
#[derive(Debug, Clone, Default)]
pub struct RouteAttackCounts {
    /// Total requests.
    pub requests: i64,
    /// Rejected (4xx).
    pub rejected: i64,
    /// Reached app (2xx/3xx).
    pub reached_app: i64,
    /// Errored (5xx).
    pub errored: i64,
    /// Reached database.
    pub reached_database: i64,
    /// Unfollowed / unknown outcome.
    pub unknown: i64,
    /// Earliest request.
    pub first_at: Option<DateTime<Utc>>,
    /// Latest request.
    pub last_at: Option<DateTime<Utc>>,
}

/// Route attacks read before and after a change (`RouteAttacksReading`).
#[derive(Debug, Clone)]
pub struct RouteAttacksReading {
    /// Scope evaluated.
    pub scope: RouteAttackScope,
    /// Window start.
    pub window_start: DateTime<Utc>,
    /// Window end.
    pub window_end: DateTime<Utc>,
    /// Change deploy moment.
    pub split_at: Option<DateTime<Utc>>,
    /// End of rollout grace.
    pub settled_at: Option<DateTime<Utc>>,
    /// Counts strictly before `split_at`.
    pub before: RouteAttackCounts,
    /// Counts at or after `settled_at`.
    pub after: RouteAttackCounts,
    /// Counts over whole window.
    pub all: RouteAttackCounts,
    /// Latest request reaching app or worse.
    pub last_through_at: Option<DateTime<Utc>>,
    /// Latest request erroring or reaching database.
    pub last_harm_at: Option<DateTime<Utc>>,
    /// First through request after rollout.
    pub first_through_after_at: Option<DateTime<Utc>>,
    /// First harmful request after rollout.
    pub first_harm_after_at: Option<DateTime<Utc>>,
    /// Up to 20 trace IDs of through requests after rollout.
    pub through_after_trace_ids: Vec<String>,
    /// Attacks stopped at the edge since `split_at`.
    pub edge_stopped_after: i64,
}

/// One pull request fixing a case (`FixPullRequest`).
#[derive(Debug, Clone)]
pub struct FixPullRequest {
    /// Row UUID.
    pub id: String,
    /// True for a human-linked `SecurityCasePullRequest`, false for `AIAgentTaskPullRequest`.
    pub is_linked: bool,
    /// Pull request number.
    pub number: Option<i64>,
    /// HTTPS pull request URL, or `""`.
    pub url: String,
    /// Code host display name (`"GitHub"`, `"GitLab"`, etc.).
    pub host: String,
    /// Pull request state (`"Open"`, `"Merged"`, `"Closed"`).
    pub state: String,
    /// Merged timestamp.
    pub merged_at: Option<DateTime<Utc>>,
    /// Deployed timestamp (only when merged).
    pub deployed_at: Option<DateTime<Utc>>,
    /// Deployed version label.
    pub deployed_version: String,
    /// Deployed commit SHA.
    pub deployed_commit_sha: String,
}

/// One deploy of a service behind the route (`ServiceDeploy`).
#[derive(Debug, Clone)]
pub struct ServiceDeploy {
    /// ChangeEvent UUID.
    pub id: String,
    /// Deploy timestamp.
    pub time: DateTime<Utc>,
    /// Service UUID.
    pub service_id: String,
    /// Display label (version, revision, ReplicaSet, or short SHA).
    pub label: String,
}

/// Pull requests and deploys for a route fix check (`FixChangesReading`).
#[derive(Debug, Clone, Default)]
pub struct FixChangesReading {
    /// AI and human-linked pull requests.
    pub pull_requests: Vec<FixPullRequest>,
    /// Service deploys since `since`, oldest first.
    pub deploys: Vec<ServiceDeploy>,
    /// Whether OneUptime has deploy data for the service (since or in 90-day lookback).
    pub has_deploy_data: bool,
    /// Service display names by UUID.
    pub service_names: BTreeMap<String, String>,
}

/// Read-back state of one attack account change (`AccountChangeState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountChangeState {
    /// Change is gone / undone.
    Undone,
    /// Change is still present.
    StillThere,
    /// Could not be determined.
    Unknown,
}

/// Reason an account change read-back returned `Unknown` (`AccountChangeUnknownReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountChangeUnknownReason {
    /// API cannot read back this change kind.
    NotReadBack,
    /// Account still holds something of the kind, cannot distinguish which.
    CannotTellWhich,
    /// Event did not name the object.
    NotNamed,
    /// Connection lacks permission / scope / setting.
    NotGranted,
}

/// Comparison of an IAM inline policy document against attack writes (`AccountChangePolicyDocument`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountChangePolicyDocument {
    /// Matches the latest document written by the attack.
    Attack,
    /// Matches an earlier document written in the case's events.
    Earlier,
    /// Matches none of the case's whole documents.
    Changed,
    /// Could not compare (truncated or malformed policy).
    NotComparable,
}

/// Read-back facts for one account change (`AccountChangeFacts`).
#[derive(Debug, Clone)]
pub struct AccountChangeFacts {
    /// Product display name.
    pub provider: String,
    /// Undone, StillThere, or Unknown.
    pub state: AccountChangeState,
    /// Reason when `Unknown`.
    pub reason: Option<AccountChangeUnknownReason>,
    /// Inline policy comparison result (`#11377`).
    pub policy_document: Option<AccountChangePolicyDocument>,
    /// True when the user or role no longer exists.
    pub is_account_gone: bool,
    /// Sample held items when `CannotTellWhich`.
    pub holding: Vec<String>,
    /// Outside AWS accounts trusted by an IAM role (`#11038`).
    pub trusted: Vec<String>,
    /// Identity providers trusted by an IAM role (`#11378`).
    pub providers: Vec<AwsTrustedIdentityProvider>,
    /// HTTPS console URL.
    pub url: Option<String>,
}

/// AWS connection that reaches the account of an AWS change (`AccountChangeReader`).
#[derive(Debug, Clone)]
pub struct AccountChangeReader {
    /// CloudConnection UUID.
    pub connection_id: String,
    /// Whether `SecurityCaseChecks` is enabled on the connection.
    pub is_checking: bool,
}

/// Answer for one account change across connections (`AccountChangeAnswer`).
#[derive(Debug, Clone)]
pub struct AccountChangeAnswer {
    /// The change checked.
    pub change: AccountChange,
    /// Merged product facts, if any connection answered.
    pub facts: Option<AccountChangeFacts>,
    /// Error text if a connection read failed.
    pub error: Option<String>,
    /// Whether a connection exists for this product/account.
    pub has_connection: bool,
    /// AWS cloud connection reaching the account.
    pub reader: Option<AccountChangeReader>,
    /// SecurityEventConnection UUID that answered (e.g., Google Workspace).
    pub connection_id: Option<String>,
}

/// All answers for a case's account changes (`AccountChangesReading`).
#[derive(Debug, Clone, Default)]
pub struct AccountChangesReading {
    /// One answer per input change, in order.
    pub answers: Vec<AccountChangeAnswer>,
}

/// Evidence reader interface for one case run (`StepCheckEvidence`).
#[async_trait]
pub trait StepCheckEvidence: Send + Sync {
    /// App's requests from `address` over `[start, end]`, plus counts after `since`.
    async fn read_address_requests(
        &self,
        address: &str,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        since: Option<DateTime<Utc>>,
    ) -> Result<AddressRequestsReading, EvidenceReadError>;

    /// Total requests from `address` reaching the app over `[start, end]`.
    async fn count_address_requests(
        &self,
        address: &str,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<i64, EvidenceReadError>;

    /// What OneUptime can see of the app's requests by address.
    async fn read_address_coverage(&self) -> Result<AddressCoverageReading, EvidenceReadError>;

    /// Blocks of `address` applied/sampled at destinations (and un-enforced blocklist entries).
    async fn read_address_blocks(
        &self,
        address: &str,
    ) -> Result<Vec<AddressBlockEvidence>, EvidenceReadError>;

    /// Blocks on an indicator (domain, file hash, C2 IP) on the blocklist.
    async fn read_indicator_blocks(
        &self,
        value: &str,
    ) -> Result<IndicatorBlockReading, EvidenceReadError>;

    /// User containment state across connected identity providers.
    async fn read_user_state(
        &self,
        user: &str,
    ) -> Result<ContainmentStateReading, EvidenceReadError>;

    /// Host containment state across connected EDR products.
    async fn read_host_state(
        &self,
        host: &str,
    ) -> Result<ContainmentStateReading, EvidenceReadError>;

    /// Monitors of the services the case's requests went to.
    async fn read_monitors_down(&self) -> Result<MonitorsDownReading, EvidenceReadError>;

    /// Project records, threat intel, and signed-in users for an address.
    async fn read_address_facts(
        &self,
        address: &str,
    ) -> Result<AddressFactsReading, EvidenceReadError>;

    /// Attack requests to a route before and after a change.
    async fn read_route_attacks(
        &self,
        scope: &RouteAttackScope,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        split_at: Option<DateTime<Utc>>,
        settled_at: Option<DateTime<Utc>>,
    ) -> Result<RouteAttacksReading, EvidenceReadError>;

    /// Pull requests and service deploys since `since`.
    async fn read_fix_changes(
        &self,
        service_ids: &[String],
        since: DateTime<Utc>,
    ) -> Result<FixChangesReading, EvidenceReadError>;

    /// Account password change and session sign-out state since `since`.
    async fn read_account_credentials(
        &self,
        user: &str,
        since: DateTime<Utc>,
    ) -> Result<AccountFixReading, EvidenceReadError>;

    /// Account MFA state across connected identity providers.
    async fn read_account_mfa(&self, user: &str) -> Result<AccountFixReading, EvidenceReadError>;

    /// Kept event snapshots on `SecurityCaseEvidence`.
    async fn read_kept_events(&self) -> Result<Vec<Value>, EvidenceReadError>;

    /// Read-back of attack account changes across connected products / AWS IAM.
    async fn read_account_changes(
        &self,
        changes: &[AccountChange],
    ) -> Result<AccountChangesReading, EvidenceReadError>;
}

// ---------- FixStepState (`FixStepState.ts`) ----------

/// Persisted route-fix step state (`RouteFixState`).
#[derive(Debug, Clone, Default)]
pub struct RouteFixState {
    /// State, or `None` while never checked.
    pub state: Option<SecurityCaseStepCheckState>,
    /// True iff `state == Some(Verified)`.
    pub is_verified: bool,
    /// Route named by the check.
    pub route: String,
    /// Change label named by the check.
    pub change: String,
    /// When the change shipped.
    pub shipped_at: Option<DateTime<Utc>>,
    /// Since when it has been in `state`.
    pub state_since: Option<DateTime<Utc>>,
    /// Last checked timestamp.
    pub checked_at: Option<DateTime<Utc>>,
    /// Parsed evidence.
    pub evidence: Option<SecurityCaseStepCheckEvidence>,
}

/// Step key for the public-app route fix (`ROUTE_FIX_STEP_KEY`).
pub fn route_fix_step_key() -> String {
    get_response_step_key(RESPONSE_STEP_KINDS.fix_public_app, None)
}

/// Reads a case's latest route-fix step check from Postgres (`FixStepState.readRouteFix`).
pub async fn read_route_fix_state_from_pg(
    pool: &PgPool,
    project_id: Uuid,
    security_case_id: Uuid,
) -> Result<RouteFixState, String> {
    let key = route_fix_step_key();
    let row = sqlx::query(
        r#"SELECT "state", "evidence", "stateSince", "checkedAt"
           FROM "SecurityCaseStepCheck"
           WHERE "projectId" = $1
             AND "securityCaseId" = $2
             AND "stepKey" = $3
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(security_case_id)
    .bind(&key)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to read route fix step check: {e}"))?;

    let Some(row) = row else {
        return Ok(RouteFixState::default());
    };
    let state_raw: Option<String> = row.try_get("state").ok().flatten();
    let Some(state) = state_raw
        .as_deref()
        .and_then(SecurityCaseStepCheckState::parse)
    else {
        return Ok(RouteFixState::default());
    };
    let evidence_raw: Option<Value> = row.try_get("evidence").ok().flatten();
    let evidence = read_step_check_evidence(evidence_raw.as_ref());
    let route = evidence
        .as_ref()
        .and_then(|e| e.data.get("route"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let change = evidence
        .as_ref()
        .and_then(|e| e.data.get("change"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let shipped_at = evidence
        .as_ref()
        .and_then(|e| read_step_check_data_time(Some(&e.data), "shippedAt"));
    let state_since: Option<DateTime<Utc>> = row.try_get("stateSince").ok().flatten();
    let checked_at: Option<DateTime<Utc>> = row.try_get("checkedAt").ok().flatten();

    Ok(RouteFixState {
        state: Some(state),
        is_verified: state == SecurityCaseStepCheckState::Verified,
        route,
        change,
        shipped_at,
        state_since,
        checked_at,
        evidence,
    })
}
