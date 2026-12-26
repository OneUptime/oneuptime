//! What a check says of a host when its probe cannot send pings and connects to a port of the
//! host instead (`pingFallback`, #17751).
//!
//! A host that takes the connection, or refuses it, answered. Silence says nothing: many hosts
//! that answer pings drop what comes for a port they do not use. Such a check opens and resolves
//! nothing, and the monitor's owners are told once none of its probes has had anything to say for
//! a while. A host that answered there before and is silent now is offline.

use super::{CheckedMonitor, PgMonitorEvaluator};
use crate::criteria::typed_text;
use crate::evaluation_summary::MonitorEvaluationSummary;
use crate::monitor_log::ProbeLastLogWriteFence;
use crate::probe_agreement::{last_due, long_overdue, AssignedProbeRow};
use crate::records::step_ids;
use crate::schedule::resolve_next_ping_at;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::CacheError;
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_workers::executors::monitors::{checked_again_job, no_probe_can_ping_job};
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::time::Duration;
use uuid::Uuid;

/// What a check that was made without a ping says of that.
const FALLBACK: &str = "pingFallback";
/// In there, written by OneUptime and never by a probe: the host, silent now, answered before.
const HAS_ANSWERED_BEFORE: &str = "hasAnsweredBefore";
/// Why a probe cannot ping (`PingFallbackCause`).
const CAUSES: [&str; 2] = ["no-icmp-on-probe", "icmp-blocked-outbound"];
/// The longest reason that is kept (`MAX_PING_FALLBACK_REASON_LENGTH`).
const MAX_REASON_LENGTH: usize = 500;
/// The monitors that are checked with a ping.
const PINGED: [&str; 2] = ["Ping", "IP"];
/// The namespace, in the cache, of the steps whose checks say nothing.
const NAMESPACE: &str = "monitor-step-without-answer";

/// What is kept of the ping a check was made without (`PingFallbackUtil.toKept`, #13049): the
/// probe's reason only for a project's own probe, as a global probe's is for the server's admins.
/// None when the check was a ping.
fn kept_fallback(check: &Value, is_global_probe: Option<bool>) -> Option<Map<String, Value>> {
    let fallback = check.get(FALLBACK)?;
    let port = fallback.get("port")?.as_u64();
    let port = port.filter(|port| (1..=65_535).contains(port))?;
    let cause = fallback.get("cause")?.as_str();
    let cause = cause.filter(|cause| CAUSES.contains(cause))?;
    let reason = fallback.get("reason").and_then(Value::as_str);
    let reason = reason.filter(|_| is_global_probe == Some(false));
    let reason = reason.unwrap_or_default().trim().chars();
    let mut kept = Map::from_iter([
        ("port".to_string(), json!(port)),
        ("cause".to_string(), json!(cause)),
        (
            "reason".to_string(),
            json!(reason.take(MAX_REASON_LENGTH).collect::<String>()),
        ),
    ]);
    if is_global_probe == Some(true) {
        kept.insert("isGlobalProbe".to_string(), json!(true));
    }
    Some(kept)
}

/// Whether the host refused the connection.
fn is_refused(check: &Value) -> bool {
    let code = check.pointer("/requestFailedDetails/errorCode");
    code.and_then(Value::as_str) == Some("ECONNREFUSED")
}

/// Whether nobody knows the host's name, which a ping could not reach either.
fn is_name_unknown(check: &Value) -> bool {
    let phase = check.pointer("/requestFailedDetails/failedPhase");
    phase.and_then(Value::as_str) == Some("DNS Resolution")
}

/// Whether the host of `check` answered when the probe last connected to it in place of a ping.
fn answered_before(last_result: Option<&Value>, check: &Value) -> bool {
    let Some(last) = last_result.filter(|last| last.get(FALLBACK).is_some()) else {
        return false;
    };
    let is_same_host = || {
        let host = |check: &Value| typed_text(check.get("monitorDestination"));
        host(last) == host(check)
    };
    let has_answered = last.get("isOnline") == Some(&json!(true))
        || last.pointer("/pingFallback/hasAnsweredBefore") == Some(&json!(true))
        || is_refused(last);
    has_answered && is_same_host()
}

/// Reads a check that was made without a ping: its `isOnline` says whether the host answered, and
/// is taken out when nothing is known of the host. `last_result` is what the probe last found.
fn read(check: &mut Value, is_global_probe: Option<bool>, last_result: Option<&Value>) {
    let fallback = kept_fallback(check, is_global_probe);
    let is_offline = check.get("isOnline") == Some(&json!(false));
    let has_refused = is_refused(check);
    let is_silent = is_offline && !has_refused && !is_name_unknown(check);
    let has_answered_before = answered_before(last_result, check);
    let Some(check) = check.as_object_mut() else {
        return;
    };
    let Some(mut fallback) = fallback else {
        check.remove(FALLBACK);
        return;
    };
    if has_refused {
        check.insert("isOnline".to_string(), json!(true));
        check.insert("isTimeout".to_string(), json!(false));
        check.insert("failureCause".to_string(), json!(""));
        check.remove("requestFailedDetails");
        check.remove("networkPathTrace");
    } else if is_silent && has_answered_before {
        fallback.insert(HAS_ANSWERED_BEFORE.to_string(), json!(true));
    } else if is_silent {
        check.remove("isOnline");
    }
    check.insert(FALLBACK.to_string(), Value::Object(fallback));
}

/// Whether a check, once read, says nothing of its host.
pub(super) fn says_nothing(check: &Value) -> bool {
    check.get(FALLBACK).is_some() && !check.get("isOnline").is_some_and(Value::is_boolean)
}

/// What the log says of a check that says nothing of its host.
pub(super) fn summary_of(check: &Value, now: DateTime<Utc>) -> MonitorEvaluationSummary {
    let port = check.pointer("/pingFallback/port").and_then(Value::as_u64);
    MonitorEvaluationSummary::without_answer(now, port.unwrap_or(80))
}

/// Why no probe can check the monitor, as its page says it.
fn why_not_checked(check: &Value) -> &str {
    if check.pointer("/pingFallback/isGlobalProbe") == Some(&json!(true)) {
        return "It is a global probe: only the operator of this OneUptime server can give it back its pings.";
    }
    check
        .pointer("/pingFallback/reason")
        .and_then(Value::as_str)
        .filter(|reason| !reason.is_empty())
        .unwrap_or("The probe did not say why.")
}

fn key(monitor_id: Uuid, step_id: &str) -> String {
    format!("{NAMESPACE}:{monitor_id}:{step_id}")
}

impl PgMonitorEvaluator {
    /// `check` as it is judged and kept: one that its probe made without a ping is read for what
    /// it says of the host. `last_result` is what the probe last found for the step.
    pub async fn read_without_ping<'c>(
        &self,
        probe_id: Uuid,
        check: Cow<'c, Value>,
        last_result: Option<&Value>,
    ) -> Cow<'c, Value> {
        if check.get(FALLBACK).is_none() {
            return check;
        }
        let is_global_probe = self.is_global_probe(probe_id).await;
        let mut check = check.into_owned();
        read(&mut check, is_global_probe, last_result);
        Cow::Owned(check)
    }

    /// What the check that `reporting`, one of `probes`, made of a step says of the host. None when
    /// that is nothing, which is noted.
    pub(super) async fn heard_of_host<'c>(
        &self,
        monitor: &CheckedMonitor,
        ids: (Uuid, &str),
        (reporting, probes): (&AssignedProbeRow, &[AssignedProbeRow]),
        check: &'c Value,
        now: DateTime<Utc>,
    ) -> Option<Cow<'c, Value>> {
        let last_result = reporting.last_result(ids.1);
        let check = Cow::Borrowed(check);
        let check = self
            .read_without_ping(reporting.probe_id, check, last_result)
            .await;
        if !says_nothing(&check) {
            return Some(check);
        }
        self.record_without_answer(monitor, ids, &check, probes, now)
            .await;
        None
    }

    /// Whether a probe is the server's own; None when that cannot be read.
    async fn is_global_probe(&self, probe_id: Uuid) -> Option<bool> {
        let read: Result<Option<Option<bool>>, sqlx::Error> =
            sqlx::query_scalar(r#"SELECT "isGlobalProbe" FROM "Probe" WHERE "_id" = $1"#)
                .bind(probe_id)
                .fetch_optional(&self.pool)
                .await;
        match read {
            Ok(is_global) => is_global.map(|is_global| is_global.unwrap_or(false)),
            Err(error) => {
                tracing::warn!(%probe_id, %error, "could not read whose probe made a check without a ping: the reason it gave is not kept");
                None
            }
        }
    }

    /// Lists a check that says nothing of its host in the monitor's log, and has the owners told
    /// when no probe of the monitor has had anything to say of the step for a while.
    pub(super) async fn record_without_answer(
        &self,
        monitor: &CheckedMonitor,
        (monitor_id, step_id): (Uuid, &str),
        check: &Value,
        probes: &[AssignedProbeRow],
        now: DateTime<Utc>,
    ) {
        self.log_not_evaluated(
            (monitor.project_id, monitor_id),
            &monitor.identity.monitor_type,
            (check, monitor.keep_response_content),
            summary_of(check, now),
        )
        .await;
        if monitor.says_nobody_checks {
            return;
        }
        let interval = monitor.monitoring_interval.as_deref();
        let since = match self
            .without_answer_since(monitor_id, step_id, interval, now)
            .await
        {
            Ok(Some(since)) => since,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%monitor_id, %error, "could not remember since when no probe can say whether a host is up");
                return;
            }
        };
        let since = since.max(last_due(probes, step_id, interval).unwrap_or(since));
        let fence = self.last_log_fence.as_ref();
        let kept_every = fence.map_or(Duration::ZERO, ProbeLastLogWriteFence::interval);
        let has_been = (now - since).to_std().unwrap_or_default();
        // OneUptime Cloud looks after its global probes itself.
        let is_clouds_own = self.is_billing_enabled()
            && check.pointer("/pingFallback/isGlobalProbe") == Some(&json!(true));
        if has_been >= long_overdue(kept_every) && !is_clouds_own {
            let job = no_probe_can_ping_job(monitor_id, why_not_checked(check));
            self.queue(monitor_id, &job).await;
        }
    }

    /// Since when the checks of a step have said nothing: `now` when this is the first of them.
    /// None without a cache to remember it in.
    async fn without_answer_since(
        &self,
        monitor_id: Uuid,
        step_id: &str,
        interval: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, CacheError> {
        let since = self.known_without_answer_since(monitor_id, step_id).await?;
        let Some(cache) = self.cache.as_deref() else {
            return Ok(None);
        };
        let since = since.unwrap_or(now);
        // Forgotten soon after the checks that say nothing end.
        let in_a_minute = now + ChronoDuration::minutes(1);
        let next = resolve_next_ping_at(interval, now, in_a_minute).next_ping_at;
        let kept_for = (next - now).to_std().unwrap_or_default() + 2 * long_overdue(Duration::ZERO);
        cache
            .set(&key(monitor_id, step_id), since.to_rfc3339(), kept_for)
            .await?;
        Ok(Some(since))
    }

    async fn known_without_answer_since(
        &self,
        monitor_id: Uuid,
        step_id: &str,
    ) -> Result<Option<DateTime<Utc>>, CacheError> {
        let Some(cache) = self.cache.as_deref() else {
            return Ok(None);
        };
        let kept = cache.get(&key(monitor_id, step_id)).await?;
        let since = kept.and_then(|kept| DateTime::parse_from_rfc3339(&kept).ok());
        Ok(since.map(|since| since.with_timezone(&Utc)))
    }

    /// Has a monitor that says no probe can check it stop saying so, as `step_id` is judged now,
    /// unless another of its steps still goes without an answer.
    pub(super) async fn note_answer(
        &self,
        monitor: &CheckedMonitor,
        (monitor_id, step_id): (Uuid, &str),
        probes: &[AssignedProbeRow],
    ) {
        let is_pinged = PINGED.contains(&monitor.identity.monitor_type.as_str());
        if !monitor.says_nobody_checks || !is_pinged {
            return;
        }
        let interval = monitor.monitoring_interval.as_deref();
        for other in step_ids(&monitor.steps) {
            if other == step_id {
                continue;
            }
            match self.known_without_answer_since(monitor_id, &other).await {
                Ok(Some(since)) => {
                    if last_due(probes, &other, interval).is_none_or(|due| due < since) {
                        return;
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(%monitor_id, %error, "could not read whether a probe can say of each host of a monitor whether it is up");
                    return;
                }
            }
        }
        self.queue(monitor_id, &checked_again_job(&[monitor_id]))
            .await;
    }

    /// Queues what the monitor says of whether a probe can check it. The next check tries again
    /// what fails here.
    async fn queue(&self, monitor_id: Uuid, job: &EnqueueJob) {
        if let Err(error) = PgJobQueue::new(self.pool.clone()).enqueue(job).await {
            tracing::error!(%monitor_id, %error, "could not queue what a monitor says of whether a probe can check it");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a probe that cannot ping reports of a host.
    fn check(is_online: bool, phase: &str, code: &str) -> Value {
        let mut check = json!({
            "monitorDestination": { "_type": "IP", "value": "192.0.2.7" },
            "isOnline": is_online,
            "isTimeout": code == "ETIMEDOUT",
            "failureCause": "",
            "pingFallback": {
                "port": 80,
                "cause": "no-icmp-on-probe",
                "reason": " No CAP_NET_RAW. ",
            },
        });
        if !is_online {
            check["failureCause"] = json!(format!("connect {code} 192.0.2.7:80"));
            check["requestFailedDetails"] = json!({ "failedPhase": phase, "errorCode": code });
            check["networkPathTrace"] = json!({ "hops": [] });
        }
        check
    }

    fn accepted() -> Value {
        check(true, "", "")
    }

    fn refused() -> Value {
        check(false, "TCP Connection", "ECONNREFUSED")
    }

    fn silent() -> Value {
        check(false, "Request Timeout", "ETIMEDOUT")
    }

    fn read_as(check: &Value, last_result: Option<&Value>) -> Value {
        let mut check = check.clone();
        read(&mut check, Some(false), last_result);
        check
    }

    #[test]
    fn a_host_that_refuses_the_connection_is_up() {
        let read = read_as(&refused(), None);
        assert_eq!(read["isOnline"], json!(true));
        assert_eq!(read["failureCause"], "");
        for gone in ["requestFailedDetails", "networkPathTrace"] {
            assert!(read.get(gone).is_none(), "{gone}");
        }
        assert_eq!(read_as(&accepted(), None)["isOnline"], json!(true));
        let nobody_knows = check(false, "DNS Resolution", "ENOTFOUND");
        assert_eq!(read_as(&nobody_knows, None)["isOnline"], json!(false));
    }

    #[test]
    fn silence_says_nothing_of_a_host_that_never_answered_there() {
        let mut elsewhere = accepted();
        elsewhere["monitorDestination"]["value"] = json!("192.0.2.8");
        let pinged = json!({
            "monitorDestination": { "_type": "IP", "value": "192.0.2.7" },
            "isOnline": true,
        });
        let unreachable = check(false, "TCP Connection", "EHOSTUNREACH");
        for last in [None, Some(&elsewhere), Some(&pinged), Some(&unreachable)] {
            for now in [silent(), unreachable.clone()] {
                let read = read_as(&now, last);
                assert!(says_nothing(&read), "{last:?}: {read}");
                assert_eq!(read["failureCause"], now["failureCause"]);
            }
        }
        assert!(!says_nothing(&pinged));
    }

    #[test]
    fn a_host_that_answered_there_and_falls_silent_is_offline_for_as_long_as_it_is_silent() {
        // As an older release kept it, a host that refused was offline.
        for answered in [accepted(), read_as(&refused(), None), refused()] {
            let first = read_as(&silent(), Some(&answered));
            assert_eq!(first["isOnline"], json!(false), "{answered}");
            assert_eq!(first["pingFallback"][HAS_ANSWERED_BEFORE], json!(true));
            let second = read_as(&silent(), Some(&first));
            assert_eq!(second["isOnline"], json!(false), "{answered}");
        }
        // What a probe says of that itself counts for nothing, and is not kept.
        let mut claimed = silent();
        claimed["pingFallback"][HAS_ANSWERED_BEFORE] = json!(true);
        let read = read_as(&claimed, None);
        assert!(says_nothing(&read), "{read}");
        assert!(says_nothing(&read_as(&silent(), Some(&read))));
    }

    #[test]
    fn the_reason_of_a_global_probe_is_kept_from_the_projects_it_works_for() {
        for (is_global, reason) in [
            (Some(false), "No CAP_NET_RAW."),
            (Some(true), ""),
            (None, ""),
        ] {
            let mut check = silent();
            read(&mut check, is_global, None);
            assert_eq!(check["pingFallback"]["reason"], reason, "{is_global:?}");
            let is_marked = check["pingFallback"].get("isGlobalProbe").is_some();
            assert_eq!(is_marked, is_global == Some(true));
            assert_eq!(
                why_not_checked(&check).contains("CAP_NET_RAW"),
                is_global == Some(false)
            );
        }
        let mut odd = accepted();
        odd["pingFallback"] = json!("tcp-80");
        assert!(read_as(&odd, None).get("pingFallback").is_none());
    }
}
