//! Data Security production fix verification (`TelemetryLeakFixWatch`,
//! `StoreConfigurationFixWatch`, `TelemetryLeakFixReads`), wired into `ou-ai`'s
//! [`FixProductionVerifier`] through [`DataSecurityFixVerifier`].

pub mod store_configuration_watch;
pub mod telemetry_leak_reads;
pub mod telemetry_leak_watch;

use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use ou_ai::code_fix::fix_production::verifier::{
    DataSecurityFixVerifier, FixProductionVerifier, FollowedFix, VerifierRun,
};
use ou_ai::AiError;
use ou_db_pg::RealtimeEventEmitter;
use sqlx::PgPool;

use super::linked_fixes::{announce_linked_fix_row, read_linked_fixes_to_verify};

/// Live implementation of [`DataSecurityFixVerifier`] bridging `ou-domain-platform`'s Data
/// Security telemetry-leak and store-configuration watches into `ou-ai`'s
/// [`FixProductionVerifier`].
#[derive(Clone)]
pub struct LiveDataSecurityFixVerifier {
    pool: PgPool,
    realtime: Option<Arc<dyn RealtimeEventEmitter>>,
}

impl fmt::Debug for LiveDataSecurityFixVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveDataSecurityFixVerifier")
            .field("realtime", &self.realtime.is_some())
            .finish_non_exhaustive()
    }
}

impl LiveDataSecurityFixVerifier {
    /// Creates a Data Security fix verifier over `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            realtime: None,
        }
    }

    /// Attaches the realtime emitter used by `DataSecurityLinkedFixLive`.
    pub fn with_realtime(mut self, realtime: Arc<dyn RealtimeEventEmitter>) -> Self {
        self.realtime = Some(realtime);
        self
    }
}

#[async_trait]
impl DataSecurityFixVerifier for LiveDataSecurityFixVerifier {
    async fn read_linked_fixes_to_verify(&self) -> Result<Vec<FollowedFix>, AiError> {
        read_linked_fixes_to_verify(&self.pool).await
    }

    async fn verify_telemetry_leak(
        &self,
        verifier: &FixProductionVerifier,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
    ) -> Result<(), AiError> {
        telemetry_leak_watch::verify_telemetry_leak(verifier, fix, run).await
    }

    async fn verify_store_configuration(
        &self,
        verifier: &FixProductionVerifier,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
    ) -> Result<(), AiError> {
        store_configuration_watch::verify_store_configuration(verifier, fix, run).await
    }

    async fn watch_verified_telemetry_leaks(
        &self,
        verifier: &FixProductionVerifier,
        run: &mut VerifierRun,
        started: Instant,
        out_of_time: &(dyn Fn() -> bool + Sync),
    ) {
        telemetry_leak_watch::watch_verified_fixes(verifier, run, started, out_of_time).await;
    }

    async fn announce_linked_fix(&self, fix: &FollowedFix) {
        announce_linked_fix_row(self.realtime.as_deref(), fix.project_id, fix.id).await;
    }
}
