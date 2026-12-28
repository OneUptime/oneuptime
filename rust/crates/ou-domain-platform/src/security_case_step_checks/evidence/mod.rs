//! Per-case memoized evidence readers for Response Plan step checks
//! (`StepCheckEvidenceReaders.ts`).

pub mod address_requests;
pub mod aws_iam;
pub mod blocks;
pub mod case_facts;
pub mod product_readback;

use crate::security_case_step_checks::checks::BLOCK_QUIET_MINUTES;
use crate::security_case_step_checks::evidence::address_requests::{
    count_address_requests_in_window, read_address_coverage, read_address_requests,
};
use crate::security_case_step_checks::evidence::blocks::{
    read_address_blocks, read_indicator_blocks,
};
use crate::security_case_step_checks::evidence::case_facts::{
    get_request_service_ids, read_address_facts, read_fix_changes, read_monitors_down,
    read_route_attacks,
};
use crate::security_case_step_checks::evidence::product_readback::{
    read_account_changes_state, read_account_credentials_state, read_account_mfa_state,
    read_host_containment, read_kept_events, read_user_containment,
};
use crate::security_case_step_checks::helpers::{AccountChange, RouteAttackScope};
use crate::security_case_step_checks::types::{
    AccountChangesReading, AccountFixReading, AddressBlockEvidence, AddressCoverageReading,
    AddressFactsReading, AddressRequestsReading, ContainmentStateReading, EvidenceReadError,
    FixChangesReading, IndicatorBlockReading, MonitorsDownReading, RouteAttacksReading,
    StepCheckCase, StepCheckEvidence,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_cache::CacheBackend;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::PgService;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_security_connectors::ConnectorTransport;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Mutex;

/// Dependencies backing live evidence readers for a single case run.
#[derive(Clone)]
pub struct LiveEvidenceDeps {
    /// PostgreSQL connection pool.
    pub pool: PgPool,
    /// Model service (for decrypting `SecurityEventConnection` secrets).
    pub service: Arc<PgService>,
    /// ClickHouse telemetry & security-event client.
    pub clickhouse: Option<ClickHouseClient>,
    /// Shared cache backend (for quarter-hour address request buckets).
    pub cache: Option<Arc<dyn CacheBackend>>,
    /// Cloud client (`Clouds`, for AWS WAF sampled requests and AWS IAM / CloudTrail).
    pub clouds: Option<Arc<Clouds>>,
    /// External HTTP transport for connected security products.
    pub transport: Arc<dyn ConnectorTransport>,
    /// Primary `ENCRYPTION_SECRET` (for `CloudConnection.secrets`).
    pub encryption_secret: Option<String>,
    /// Optional previous `ENCRYPTION_SECRET_PREVIOUS`.
    pub previous_encryption_secret: Option<String>,
}

impl std::fmt::Debug for LiveEvidenceDeps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveEvidenceDeps")
            .field("has_clickhouse", &self.clickhouse.is_some())
            .field("has_cache", &self.cache.is_some())
            .field("has_clouds", &self.clouds.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
struct EvidenceMemo {
    address_requests: HashMap<String, AddressRequestsReading>,
    address_counts: HashMap<String, i64>,
    coverage: Option<AddressCoverageReading>,
    address_blocks: HashMap<String, Vec<AddressBlockEvidence>>,
    indicator_blocks: HashMap<String, IndicatorBlockReading>,
    user_state: HashMap<String, ContainmentStateReading>,
    host_state: HashMap<String, ContainmentStateReading>,
    monitors_down: Option<MonitorsDownReading>,
    address_facts: HashMap<String, AddressFactsReading>,
    route_attacks: HashMap<String, RouteAttacksReading>,
    fix_changes: HashMap<String, FixChangesReading>,
    account_credentials: HashMap<String, AccountFixReading>,
    account_mfa: HashMap<String, AccountFixReading>,
    kept_events: Option<Vec<Value>>,
}

/// Live per-case [`StepCheckEvidence`] implementation with per-run memoization
/// (`createStepCheckEvidence`). Failed reads are never cached.
pub struct LiveStepCheckEvidence {
    deps: LiveEvidenceDeps,
    security_case: StepCheckCase,
    now: DateTime<Utc>,
    recent_since: DateTime<Utc>,
    memo: Mutex<EvidenceMemo>,
}

impl std::fmt::Debug for LiveStepCheckEvidence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveStepCheckEvidence")
            .field("deps", &self.deps)
            .field("case_id", &self.security_case.security_case_id)
            .field("now", &self.now)
            .field("recent_since", &self.recent_since)
            .finish_non_exhaustive()
    }
}

impl LiveStepCheckEvidence {
    /// Creates a memoized evidence reader for one run over `security_case`.
    pub fn new(deps: LiveEvidenceDeps, security_case: StepCheckCase, now: DateTime<Utc>) -> Self {
        let recent_since = now - Duration::minutes(BLOCK_QUIET_MINUTES);
        Self {
            deps,
            security_case,
            now,
            recent_since,
            memo: Mutex::new(EvidenceMemo::default()),
        }
    }

    fn require_clickhouse(&self) -> Result<&ClickHouseClient, EvidenceReadError> {
        self.deps
            .clickhouse
            .as_ref()
            .ok_or_else(|| EvidenceReadError::Failed("ClickHouse is not configured.".to_string()))
    }
}

#[async_trait]
impl StepCheckEvidence for LiveStepCheckEvidence {
    async fn read_address_requests(
        &self,
        address: &str,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        since: Option<DateTime<Utc>>,
    ) -> Result<AddressRequestsReading, EvidenceReadError> {
        let key = format!(
            "requests:{address}:{}:{}:{}",
            start.to_rfc3339(),
            end.to_rfc3339(),
            since.map(|t| t.to_rfc3339()).unwrap_or_default()
        );
        if let Some(hit) = self.memo.lock().await.address_requests.get(&key).cloned() {
            return Ok(hit);
        }
        let ch = self.require_clickhouse()?;
        let res = read_address_requests(
            ch,
            self.deps.cache.clone(),
            self.security_case.project_id,
            address,
            start,
            end,
            since,
            self.recent_since,
            self.now,
        )
        .await?;
        self.memo
            .lock()
            .await
            .address_requests
            .insert(key, res.clone());
        Ok(res)
    }

    async fn count_address_requests(
        &self,
        address: &str,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<i64, EvidenceReadError> {
        let key = format!(
            "count:{address}:{}:{}",
            start.to_rfc3339(),
            end.to_rfc3339()
        );
        if let Some(&hit) = self.memo.lock().await.address_counts.get(&key) {
            return Ok(hit);
        }
        let ch = self.require_clickhouse()?;
        let count = count_address_requests_in_window(
            ch,
            self.deps.cache.clone(),
            self.security_case.project_id,
            address,
            start,
            end,
            self.now,
        )
        .await?;
        self.memo.lock().await.address_counts.insert(key, count);
        Ok(count)
    }

    async fn read_address_coverage(&self) -> Result<AddressCoverageReading, EvidenceReadError> {
        if let Some(hit) = self.memo.lock().await.coverage.clone() {
            return Ok(hit);
        }
        let ch = self.require_clickhouse()?;
        let res = read_address_coverage(ch, self.security_case.project_id, self.now).await?;
        self.memo.lock().await.coverage = Some(res.clone());
        Ok(res)
    }

    async fn read_address_blocks(
        &self,
        address: &str,
    ) -> Result<Vec<AddressBlockEvidence>, EvidenceReadError> {
        let key = address.to_string();
        if let Some(hit) = self.memo.lock().await.address_blocks.get(&key).cloned() {
            return Ok(hit);
        }
        let res = read_address_blocks(
            &self.deps.pool,
            self.deps.clickhouse.as_ref(),
            self.deps.clouds.as_ref(),
            self.deps.encryption_secret.as_deref(),
            self.deps.previous_encryption_secret.as_deref(),
            self.security_case.project_id,
            address,
            self.now,
        )
        .await?;
        self.memo
            .lock()
            .await
            .address_blocks
            .insert(key, res.clone());
        Ok(res)
    }

    async fn read_indicator_blocks(
        &self,
        value: &str,
    ) -> Result<IndicatorBlockReading, EvidenceReadError> {
        let key = value.to_ascii_lowercase();
        if let Some(hit) = self.memo.lock().await.indicator_blocks.get(&key).cloned() {
            return Ok(hit);
        }
        let res = read_indicator_blocks(
            &self.deps.pool,
            self.security_case.project_id,
            value,
            self.now,
        )
        .await?;
        self.memo
            .lock()
            .await
            .indicator_blocks
            .insert(key, res.clone());
        Ok(res)
    }

    async fn read_user_state(
        &self,
        user: &str,
    ) -> Result<ContainmentStateReading, EvidenceReadError> {
        let key = user.to_ascii_lowercase();
        if let Some(hit) = self.memo.lock().await.user_state.get(&key).cloned() {
            return Ok(hit);
        }
        let res = read_user_containment(
            &self.deps.service,
            Arc::clone(&self.deps.transport),
            self.security_case.project_id,
            user,
        )
        .await?;
        self.memo.lock().await.user_state.insert(key, res.clone());
        Ok(res)
    }

    async fn read_host_state(
        &self,
        host: &str,
    ) -> Result<ContainmentStateReading, EvidenceReadError> {
        let key = host.to_ascii_lowercase();
        if let Some(hit) = self.memo.lock().await.host_state.get(&key).cloned() {
            return Ok(hit);
        }
        let res = read_host_containment(
            &self.deps.service,
            Arc::clone(&self.deps.transport),
            self.security_case.project_id,
            host,
        )
        .await?;
        self.memo.lock().await.host_state.insert(key, res.clone());
        Ok(res)
    }

    async fn read_monitors_down(&self) -> Result<MonitorsDownReading, EvidenceReadError> {
        if let Some(hit) = self.memo.lock().await.monitors_down.clone() {
            return Ok(hit);
        }
        let service_ids = get_request_service_ids(self.security_case.matches.as_ref());
        let res = read_monitors_down(
            &self.deps.pool,
            self.security_case.project_id,
            &service_ids,
            self.security_case.created_at,
            self.now,
        )
        .await?;
        self.memo.lock().await.monitors_down = Some(res.clone());
        Ok(res)
    }

    async fn read_address_facts(
        &self,
        address: &str,
    ) -> Result<AddressFactsReading, EvidenceReadError> {
        let key = address.to_string();
        if let Some(hit) = self.memo.lock().await.address_facts.get(&key).cloned() {
            return Ok(hit);
        }
        let ch = self.require_clickhouse()?;
        let res = read_address_facts(
            &self.deps.pool,
            &self.deps.service,
            ch,
            self.security_case.project_id,
            address,
            self.now,
        )
        .await?;
        self.memo
            .lock()
            .await
            .address_facts
            .insert(key, res.clone());
        Ok(res)
    }

    async fn read_route_attacks(
        &self,
        scope: &RouteAttackScope,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        split_at: Option<DateTime<Utc>>,
        settled_at: Option<DateTime<Utc>>,
    ) -> Result<RouteAttacksReading, EvidenceReadError> {
        let key = format!(
            "attacks:{}:{}:{}:{}:{}",
            scope.route,
            start.to_rfc3339(),
            end.to_rfc3339(),
            split_at.map(|t| t.to_rfc3339()).unwrap_or_default(),
            settled_at.map(|t| t.to_rfc3339()).unwrap_or_default(),
        );
        if let Some(hit) = self.memo.lock().await.route_attacks.get(&key).cloned() {
            return Ok(hit);
        }
        let ch = self.require_clickhouse()?;
        let res = read_route_attacks(
            ch,
            self.security_case.project_id,
            scope,
            start,
            end,
            split_at,
            settled_at,
        )
        .await?;
        self.memo
            .lock()
            .await
            .route_attacks
            .insert(key, res.clone());
        Ok(res)
    }

    async fn read_fix_changes(
        &self,
        service_ids: &[String],
        since: DateTime<Utc>,
    ) -> Result<FixChangesReading, EvidenceReadError> {
        let key = format!("changes:{}:{}", service_ids.join(","), since.to_rfc3339());
        if let Some(hit) = self.memo.lock().await.fix_changes.get(&key).cloned() {
            return Ok(hit);
        }
        let ch = self.require_clickhouse()?;
        let res = read_fix_changes(
            &self.deps.pool,
            ch,
            self.security_case.project_id,
            self.security_case.security_case_id,
            service_ids,
            since,
            self.now,
        )
        .await?;
        self.memo.lock().await.fix_changes.insert(key, res.clone());
        Ok(res)
    }

    async fn read_account_credentials(
        &self,
        user: &str,
        since: DateTime<Utc>,
    ) -> Result<AccountFixReading, EvidenceReadError> {
        let key = format!(
            "credentials:{}:{}",
            user.to_ascii_lowercase(),
            since.to_rfc3339()
        );
        if let Some(hit) = self
            .memo
            .lock()
            .await
            .account_credentials
            .get(&key)
            .cloned()
        {
            return Ok(hit);
        }
        let res = read_account_credentials_state(
            &self.deps.service,
            Arc::clone(&self.deps.transport),
            self.security_case.project_id,
            user,
            since,
            self.now,
        )
        .await?;
        self.memo
            .lock()
            .await
            .account_credentials
            .insert(key, res.clone());
        Ok(res)
    }

    async fn read_account_mfa(&self, user: &str) -> Result<AccountFixReading, EvidenceReadError> {
        let key = user.to_ascii_lowercase();
        if let Some(hit) = self.memo.lock().await.account_mfa.get(&key).cloned() {
            return Ok(hit);
        }
        let res = read_account_mfa_state(
            &self.deps.service,
            Arc::clone(&self.deps.transport),
            self.security_case.project_id,
            user,
        )
        .await?;
        self.memo.lock().await.account_mfa.insert(key, res.clone());
        Ok(res)
    }

    async fn read_kept_events(&self) -> Result<Vec<Value>, EvidenceReadError> {
        if let Some(hit) = self.memo.lock().await.kept_events.clone() {
            return Ok(hit);
        }
        let res = read_kept_events(
            &self.deps.pool,
            self.security_case.project_id,
            self.security_case.security_case_id,
        )
        .await?;
        self.memo.lock().await.kept_events = Some(res.clone());
        Ok(res)
    }

    async fn read_account_changes(
        &self,
        changes: &[AccountChange],
    ) -> Result<AccountChangesReading, EvidenceReadError> {
        read_account_changes_state(
            &self.deps.pool,
            &self.deps.service,
            Arc::clone(&self.deps.transport),
            self.deps.clouds.as_ref(),
            self.deps.encryption_secret.as_deref(),
            self.deps.previous_encryption_secret.as_deref(),
            self.security_case.project_id,
            changes,
        )
        .await
    }
}
