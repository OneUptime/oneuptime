//! What is remembered of rules and detectors between evaluations, in the shared cache (the
//! `GlobalCache` namespaces of Node's `AdaptiveAutonomyEvaluator`).
//!
//! A cache that does not answer is as one that remembers nothing: a detector files as one
//! nobody judged, and a rule is judged by its fixes alone. That is logged, and evaluating goes
//! on.

use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use serde_json::{json, Value};
use uuid::Uuid;

use super::detectors::{DetectorTuning, Tuned};
use super::rules::RuleState;
use crate::auto_remediation::iso_time;

const DAY: u64 = 24 * 60 * 60;
/// How long what a rule was turned down for is remembered.
const RULE_STATE_TTL: Duration = Duration::from_secs(90 * DAY);
/// How long a detector stays tuned with nobody evaluating it.
const TUNING_TTL: Duration = Duration::from_secs(30 * DAY);
/// How long the rules that are ready, and where a sweep stopped, are kept.
const WEEK: Duration = Duration::from_secs(7 * DAY);

/// The shared cache, as evaluations remember through it.
#[derive(Clone, Copy)]
pub struct Kept<'a>(pub &'a dyn CacheBackend);

impl std::fmt::Debug for Kept<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Kept").finish()
    }
}

impl Kept<'_> {
    /// What is remembered of the rule `rule_id`.
    pub async fn rule_state(&self, project_id: Uuid, rule_id: Uuid) -> RuleState {
        let kept = self
            .read(&rule_state_key(project_id, rule_id))
            .await
            .unwrap_or_default();
        RuleState {
            last_demoted_at: time(&kept, "lastDemotedAt"),
            last_promoted_at: time(&kept, "lastPromotedAt"),
            last_mode_changed_at: time(&kept, "lastModeChangedAt"),
            demotion_count: kept["demotionCount"].as_u64().unwrap_or_default(),
            last_audit_note: kept["lastAuditNote"].as_str().map(str::to_string),
        }
    }

    /// Remembers `state` of the rule `rule_id`, evaluated at `now`.
    pub async fn keep_rule_state(
        &self,
        project_id: Uuid,
        rule_id: Uuid,
        state: &RuleState,
        now: DateTime<Utc>,
    ) {
        let value = json!({
            "lastDemotedAt": state.last_demoted_at.map(iso_time),
            "lastPromotedAt": state.last_promoted_at.map(iso_time),
            "lastModeChangedAt": state.last_mode_changed_at.map(iso_time),
            "demotionCount": state.demotion_count,
            "lastEvaluatedAt": iso_time(now),
            "lastAuditNote": state.last_audit_note,
        });
        self.write(&rule_state_key(project_id, rule_id), &value, RULE_STATE_TTL)
            .await;
    }

    /// How `detector` is tuned in the project; none when nobody judged it.
    pub async fn detector_tuning(
        &self,
        project_id: Uuid,
        detector: &str,
    ) -> Option<DetectorTuning> {
        DetectorTuning::parse(&self.read(&tuning_key(project_id, detector)).await?)
    }

    /// Remembers how `detector` was tuned: nothing for one nobody judges any more.
    pub async fn keep_detector_tuning(&self, project_id: Uuid, detector: &str, tuned: &Tuned) {
        let key = tuning_key(project_id, detector);
        if tuned.tuning.is_default() {
            self.forget(&key).await;
        } else {
            self.write(&key, &tuned.tuning.to_json(tuned.action), TUNING_TTL)
                .await;
        }
    }

    /// Remembers which rules of the project are ready to stop asking, as of `now`.
    pub async fn keep_ready_rules(&self, project_id: Uuid, ready: &[Value], now: DateTime<Utc>) {
        let value = json!({ "evaluatedAt": iso_time(now), "recommendations": ready });
        self.write(&ready_rules_key(project_id), &value, WEEK).await;
    }

    /// The project the last sweep stopped at, when it ran out of time.
    pub async fn stopped_at(&self, job: &str) -> Option<Uuid> {
        let key = cursor_key(job);
        match self.0.get(&key).await {
            Ok(value) => value.and_then(|id| Uuid::parse_str(id.trim()).ok()),
            Err(error) => {
                log_unanswered(&key, &error);
                None
            }
        }
    }

    /// Remembers that the sweep stopped at `project`, or that it did not stop.
    pub async fn keep_stopped_at(&self, job: &str, project: Option<Uuid>) {
        let key = cursor_key(job);
        let Some(project) = project else {
            self.forget(&key).await;
            return;
        };
        if let Err(error) = self.0.set(&key, project.to_string(), WEEK).await {
            log_unanswered(&key, &error);
        }
    }

    async fn read(&self, key: &str) -> Option<Value> {
        match self.0.get(key).await {
            Ok(value) => serde_json::from_str(&value?).ok(),
            Err(error) => {
                log_unanswered(key, &error);
                None
            }
        }
    }

    async fn write(&self, key: &str, value: &Value, ttl: Duration) {
        if let Err(error) = self.0.set(key, value.to_string(), ttl).await {
            log_unanswered(key, &error);
        }
    }

    async fn forget(&self, key: &str) {
        if let Err(error) = self.0.delete(key).await {
            log_unanswered(key, &error);
        }
    }
}

fn log_unanswered(key: &str, error: &ou_cache::CacheError) {
    tracing::warn!(key, %error, "adaptive autonomy: the shared cache did not answer");
}

/// What is kept here starts so.
pub const ADAPTIVE_AUTONOMY_NAMESPACE: &str = "ai-adaptive";

fn rule_state_key(project_id: Uuid, rule_id: Uuid) -> String {
    format!("{ADAPTIVE_AUTONOMY_NAMESPACE}-rule-state-{project_id}:{rule_id}")
}

fn tuning_key(project_id: Uuid, detector: &str) -> String {
    format!("{ADAPTIVE_AUTONOMY_NAMESPACE}-detector-tuning-{project_id}:{detector}")
}

fn ready_rules_key(project_id: Uuid) -> String {
    format!("{ADAPTIVE_AUTONOMY_NAMESPACE}-promotion-recs-{project_id}")
}

fn cursor_key(job: &str) -> String {
    format!("{ADAPTIVE_AUTONOMY_NAMESPACE}-autonomy-cursor-{job}")
}

/// The time at `key`, when it is one.
fn time(kept: &Value, key: &str) -> Option<DateTime<Utc>> {
    let text = kept[key].as_str()?;
    Some(DateTime::parse_from_rfc3339(text).ok()?.with_timezone(&Utc))
}
