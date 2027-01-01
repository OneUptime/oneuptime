//! WHAT PEOPLE AGREED TO BEFORE CONSENTS NAMED THEIR PROVIDER, CARRIED OVER TO IT.
//!
//! On OneUptime's cloud, somebody confirms from their mailbox that a project's single sign-on may
//! sign them in. Release 19.1.0 and the ones before kept that they had, and not for which of the
//! project's providers. A consent names one now, as it is set up, and is asked for again once
//! that changes ([`ou_auth::sso_consent`]).
//!
//! `ProjectSsoConsents:CarryOver` writes down which provider each of the old ones is for, where
//! that can be told (`PgIdentityStore::carry_over_consents_from_before` has the rule). It does so
//! soon after the upgrade for everybody, and not as people sign in: a provider's new name, or
//! other teams, would otherwise ask those who had not signed in yet.
//!
//! - From its first run on ([`FIRST_RUN_MARKER`]) every run goes through them, for a day
//!   ([`SETTLE_PERIOD`]), long past any rolling upgrade: a server of the release before, still
//!   running meanwhile, keeps another one whenever somebody confirms.
//! - Then it ends those that are left, whose people are asked again as it is, and records
//!   [`CARRIED_OVER_MARKER`]: every run after that is one read of the `DataMigrations` table.
//!
//! A page at a time, each consent once: two runs at once, or one after the other, do no more. A
//! provider whose consents cannot be written costs the others nothing and is tried again at the
//! next run, and so is somebody whose account is being written at that moment. Where nobody is
//! billed, a server asks for no consents, and there is nothing to do.

use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::data_migration_markers::{read_markers, record_marker};
use crate::executors::sign_in_settings_cleared::identity_store;
use crate::executors::support::{failed, ExecutorDeps};
use chrono::Utc;
use ou_runtime::job_failures::one_failed;
use std::time::Duration;
use uuid::Uuid;

/// Recorded once none of them is left: from then on every run does nothing. What the job is
/// called.
pub const CARRIED_OVER_MARKER: &str = "ProjectSsoConsents:CarryOver";

/// Recorded at the job's first run on a server of this release.
pub const FIRST_RUN_MARKER: &str = "ProjectSsoConsents:CarryOver:FirstRun";

/// How long after the first run a server of the release before may still keep one: long past any
/// rolling upgrade.
pub const SETTLE_PERIOD: Duration = Duration::from_secs(24 * 60 * 60);

/// `ProjectSsoConsents:CarryOver` (`run_on_startup: true`): how many consents it carried over,
/// and ended.
///
/// # Errors
///
/// When the consents or the markers cannot be read or written: the next run tries again.
pub async fn carry_over_sso_consents(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if !deps.billing_enabled {
        return Ok(0);
    }
    let now = Utc::now();
    let names = [CARRIED_OVER_MARKER, FIRST_RUN_MARKER].map(str::to_string);
    let markers = read_markers(&deps.pool, &names).await.map_err(failed)?;
    if markers.contains_key(CARRIED_OVER_MARKER) {
        return Ok(0);
    }
    let first_run_at = match markers.get(FIRST_RUN_MARKER) {
        Some(at) => *at,
        None => {
            let recorded = record_marker(&deps.pool, FIRST_RUN_MARKER, now);
            recorded.await.map_err(failed)?;
            now
        }
    };
    let store = identity_store(deps);
    let (mut carried_over, mut is_whole, mut after) = (0, true, Uuid::nil());
    loop {
        let providers = store.providers_of_consents_from_before(after).await;
        let providers = providers.map_err(failed)?;
        let Some(last) = providers.last() else {
            break;
        };
        after = last.id;
        for provider in &providers {
            if deadline.has_passed() {
                return Ok(carried_over);
            }
            match store.carry_over_consents_from_before(provider).await {
                Ok(more) => carried_over += more,
                Err(error) => {
                    is_whole = false;
                    tracing::error!(
                        %error,
                        provider_id = %provider.id,
                        "{CARRIED_OVER_MARKER}: could not carry over what people agreed to before consents named their provider; the next run tries again, and the other providers go on."
                    );
                    one_failed("single sign-on providers", &error);
                }
            }
        }
    }
    let has_settled = (now - first_run_at)
        .to_std()
        .is_ok_and(|waited| waited >= SETTLE_PERIOD);
    if !(is_whole && has_settled) {
        return Ok(carried_over);
    }
    let ended = store.end_consents_from_before().await.map_err(failed)?;
    if store.has_consents_from_before().await.map_err(failed)? {
        // Somebody's account was being written: theirs is carried over at the next run.
        return Ok(carried_over + ended);
    }
    let recorded = record_marker(&deps.pool, CARRIED_OVER_MARKER, now);
    recorded.await.map_err(failed)?;
    tracing::info!(
        ended,
        "{CARRIED_OVER_MARKER}: every consent to a project's single sign-on now names its provider. The people of those that were ended are asked again when they next sign in."
    );
    Ok(carried_over + ended)
}
