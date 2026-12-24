//! What becomes of the synthetic monitors of a probe that has no browser to check them in
//! (#16934): those no other probe checks say so, and stop saying it once a probe is handed them.

use super::*;
use crate::probe_heartbeat::{parse_probe_replica_diagnostics, PROBE_REPLICA_DIAGNOSTICS_FIELD};
use ou_monitor::probe_store::{
    checked_again_job, no_probe_can_check_job, NO_BROWSER_AFTER_MINUTES,
};

/// Why the probe that checked in with `check_in` has no browser. None while it has one, and until
/// it has run long enough for a browser runner that started with it to answer.
fn missing_browser(check_in: &Value, now: DateTime<Utc>) -> Option<String> {
    let said =
        parse_probe_replica_diagnostics(check_in.get(PROBE_REPLICA_DIAGNOSTICS_FIELD)?, now)?;
    let is_ready = said.get("playwrightReady").and_then(Value::as_bool);
    let runs_for = said.get("uptimeSeconds").and_then(Value::as_i64);
    if is_ready != Some(false) || runs_for < Some(NO_BROWSER_AFTER_MINUTES * 60) {
        return None;
    }
    Some(
        said.get("playwrightError")
            .and_then(Value::as_str)
            .unwrap_or("The probe did not say why.")
            .to_string(),
    )
}

/// Has the monitors that nobody checks because the probe that checked in with `check_in` has no
/// browser say so. Never waited for: the probe's answer does not depend on it. OneUptime Cloud
/// looks after its global probes itself.
pub(super) fn follow_up_check_in(
    state: &ProbeIngestState,
    probe: &ProbeRecord,
    check_in: &Value,
    now: DateTime<Utc>,
) {
    let (Some(store), Some(reason)) = (state.probe_store.clone(), missing_browser(check_in, now))
    else {
        return;
    };
    if probe.is_global_probe && state.is_billing_enabled {
        return;
    }
    let (state, probe_id) = (state.clone(), probe.id.clone());
    ou_runtime::requests::spawn(async move {
        match store
            .monitors_without_a_browser(&probe_id, &reason, now)
            .await
        {
            Ok(monitors) if monitors.is_empty() => {}
            Ok(monitors) => {
                queue(&state, &no_probe_can_check_job(&monitors, &reason, now)).await;
            }
            Err(error) => tracing::error!(
                probe_id = %probe_id,
                error = %error,
                "Could not read which synthetic monitors a probe without a browser leaves unchecked"
            ),
        }
    });
}

/// Has the monitors a probe was just handed, that said no probe can check them, stop saying so.
pub(super) async fn follow_up_claim(state: &ProbeIngestState, checked_again: &[Uuid]) {
    if !checked_again.is_empty() {
        queue(state, &checked_again_job(checked_again)).await;
    }
}

async fn queue(state: &ProbeIngestState, job: &EnqueueJob) {
    if let Err(error) = state.job_enqueuer.enqueue(job).await {
        tracing::error!(
            error = %error,
            "Could not queue what synthetic monitors say of whether a probe can check them"
        );
    }
}
