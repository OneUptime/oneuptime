//! Episode grouping & deduplication engine (`EpisodeGroupingKey`, `EpisodeGroupingEngine`,
//! single-episode membership enforcement `RecordInAnotherEpisode`, waiting buffer,
//! reopen window, inactivity auto-resolution, and flapping detection).

use crate::record_locks::RecordLocks;
use crate::state::{
    DomainClock, DomainError, EpisodeKind, EpisodeMemberRecord, EpisodeRecord, IncidentsStore,
    NumberKind, PrivacyScope, StateTimelineRecordKind,
};
use crate::state_timeline::{
    StateTimelineEngine, StateTransitionRequest, StateTransitionSideEffects,
};
use chrono::{DateTime, Duration, Utc};
use hmac::{Hmac, Mac};
use ou_db_pg::InteractionProps;
use parking_lot::Mutex as SyncMutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// Label under which the private-title HMAC key is derived from `ENCRYPTION_SECRET`.
pub const TITLE_HASH_KEY_DERIVATION_LABEL: &str = "oneuptime-episode-grouping-key-title";
/// Prefix used when a grouping key exceeds `MAX_GROUPING_KEY_LENGTH` (`500`).
pub const FITTED_KEY_PREFIX: &str = "sha256:";
/// Column length limit matching `ColumnLength.LongText` (500 characters).
pub const MAX_GROUPING_KEY_LENGTH: usize = 500;
/// Default grouping window when a rule leaves `timeWindowMinutes` unset (`60` minutes).
pub const DEFAULT_GROUPING_TIME_WINDOW_MINUTES: i64 = 60;

// ============================================================================
// EpisodeGroupingKey (`packages/Common/Server/Utils/Rules/EpisodeGroupingKey.ts`)
// ============================================================================

/// Title normalization, private-title keyed HMAC derivation, and column-length collapse.
#[derive(Debug, Default)]
pub struct EpisodeGroupingKey;

impl EpisodeGroupingKey {
    /// Normalizes a title by lowercasing and collapsing every run of ASCII digits to `'X'`
    /// so `"Disk 91% full"` and `"Disk 95% full"` group together.
    pub fn normalize_title(title: &str) -> String {
        let lower = title.to_lowercase();
        let mut out = String::with_capacity(lower.len());
        let mut in_digits = false;
        for ch in lower.chars() {
            if ch.is_ascii_digit() {
                if !in_digits {
                    out.push('X');
                    in_digits = true;
                }
            } else {
                in_digits = false;
                out.push(ch);
            }
        }
        out
    }

    /// Plain title grouping key segment (`"title:<normalized>"`).
    pub fn get_title_part(title: &str) -> String {
        format!("title:{}", Self::normalize_title(title))
    }

    /// Private-record title grouping key segment:
    /// `HMAC-SHA256(HMAC-SHA256(ENCRYPTION_SECRET, "oneuptime-episode-grouping-key-title"), "<projectId>:<normTitle>")`
    /// formatted as `"titleHmac:<hex>"`.
    pub fn get_hashed_title_part(encryption_secret: &str, project_id: &str, title: &str) -> String {
        let derived_key = hmac_sha256_bytes(
            encryption_secret.as_bytes(),
            TITLE_HASH_KEY_DERIVATION_LABEL.as_bytes(),
        );
        let msg = format!("{}:{}", project_id, Self::normalize_title(title));
        let digest = hmac_sha256_bytes(&derived_key, msg.as_bytes());
        format!("titleHmac:{}", hex::encode(digest))
    }

    /// Replaces the plain `title:<norm>` segment inside `grouping_key` with `titleHmac:<hex>`.
    pub fn hash_title(
        grouping_key: &str,
        encryption_secret: &str,
        project_id: &str,
        title: &str,
    ) -> String {
        let plain = Self::get_title_part(title);
        let hashed = Self::get_hashed_title_part(encryption_secret, project_id, title);
        grouping_key.replace(&plain, &hashed)
    }

    /// Collapses keys longer than `500` characters (`ColumnLength.LongText`) to `"sha256:<hex>"`,
    /// measured as JavaScript measures a string (`groupingKey.length`): in UTF-16 code units,
    /// so a character outside the Basic Multilingual Plane, an emoji, counts twice.
    pub fn fit_to_column(grouping_key: &str) -> String {
        if grouping_key.encode_utf16().count() <= MAX_GROUPING_KEY_LENGTH {
            return grouping_key.to_string();
        }
        let digest = Sha256::digest(grouping_key.as_bytes());
        format!("{FITTED_KEY_PREFIX}{}", hex::encode(digest))
    }

    /// Returns the stored key (hashed if private, then fitted to 500 chars) and ALL lookup
    /// keys to match against existing episodes (both plain and hashed forms fitted to column)
    /// so public and private records interoperate without leaking private titles.
    pub fn keys_for_record(
        raw_grouping_key: &str,
        encryption_secret: &str,
        project_id: &str,
        title: &str,
        is_private: bool,
    ) -> (String, Vec<String>) {
        let hashed_raw = Self::hash_title(raw_grouping_key, encryption_secret, project_id, title);
        let plain_fitted = Self::fit_to_column(raw_grouping_key);
        let hashed_fitted = Self::fit_to_column(&hashed_raw);

        let store_key = if is_private {
            hashed_fitted.clone()
        } else {
            plain_fitted.clone()
        };

        let mut match_keys = vec![plain_fitted];
        if !match_keys.contains(&hashed_fitted) {
            match_keys.push(hashed_fitted);
        }
        (store_key, match_keys)
    }
}

fn hmac_sha256_bytes(key: &[u8], data: &[u8]) -> [u8; 32] {
    // HMAC takes a key of any length, so new_from_slice never refuses one.
    Hmac::<Sha256>::new_from_slice(key).map_or([0u8; 32], |mut mac| {
        mac.update(data);
        mac.finalize().into_bytes().into()
    })
}

// ============================================================================
// Grouping Rule & Input Models
// ============================================================================

/// Multi-dimension episode grouping rule evaluated in ascending `priority` order.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupingRule {
    /// Rule UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Rule name.
    pub name: String,
    /// Priority (ascending, lower evaluated first).
    pub priority: i32,
    /// Whether rule is enabled.
    pub is_enabled: bool,
    /// Optional severity filter (empty matches any).
    pub match_severity_ids: Vec<String>,
    /// Optional monitor filter (empty matches any).
    pub match_monitor_ids: Vec<String>,
    /// Group-by dimensions.
    pub group_by_monitor: bool,
    /// Group by severity.
    pub group_by_severity: bool,
    /// Group by normalized title.
    pub group_by_title: bool,
    /// Group by sorted labels.
    pub group_by_labels: bool,
    /// Group by connected services.
    pub group_by_services: bool,
    /// Group by affected resource.
    pub group_by_affected_resource: bool,
    /// Group by telemetry series fingerprint.
    pub group_by_series_fingerprint: bool,
    /// Active episode grouping window in minutes (default 60).
    pub time_window_minutes: Option<i64>,
    /// Minimum matching records required before creating an episode (default 1).
    pub minimum_count: usize,
    /// Reopen window in minutes after an episode was resolved (`None` disables reopen).
    pub reopen_window_minutes: Option<i64>,
    /// Auto-resolve after inactivity in minutes.
    pub inactivity_timeout_minutes: Option<i64>,
    /// Delay before auto-resolving once all member records are resolved.
    pub resolve_delay_minutes: Option<i64>,
    /// Flapping threshold: minimum reopen count within `flapping_window_minutes`.
    pub flapping_reopen_threshold: Option<usize>,
    /// Flapping evaluation window in minutes.
    pub flapping_window_minutes: Option<i64>,
}

/// Normalized input describing an incoming incident or alert for grouping evaluation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupableRecord {
    /// Incident or alert UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Episode kind (`Incident` or `Alert`).
    pub kind: EpisodeKind,
    /// Record title.
    pub title: String,
    /// Whether the record is private (triggers title HMAC).
    pub is_private: bool,
    /// Optional monitor UUID.
    pub monitor_id: Option<String>,
    /// Optional severity UUID.
    pub severity_id: Option<String>,
    /// Label UUIDs.
    pub label_ids: Vec<String>,
    /// Connected service UUIDs.
    pub service_ids: Vec<String>,
    /// Affected resource ID.
    pub affected_resource_id: Option<String>,
    /// Series fingerprint.
    pub series_fingerprint: Option<String>,
    /// Record creation timestamp.
    pub created_at: DateTime<Utc>,
}

/// Outcome of evaluating grouping rules for an incoming record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GroupingOutcome {
    /// No enabled rule matched the record.
    NoRuleMatched,
    /// Buffered waiting for `minimumCount` records within `timeWindowMinutes`.
    WaitingForMinimumCount {
        /// Matched rule UUID.
        rule_id: String,
        /// Current count of buffered records.
        buffered_count: usize,
        /// Required minimum count.
        minimum_count: usize,
    },
    /// Added to an existing active episode.
    AddedToExistingEpisode {
        /// Episode UUID.
        episode_id: String,
        /// Matched rule UUID.
        rule_id: String,
    },
    /// Reopened a recently resolved episode within `reopenWindowMinutes` and added record.
    ReopenedEpisode {
        /// Episode UUID.
        episode_id: String,
        /// Matched rule UUID.
        rule_id: String,
        /// Whether flapping threshold was crossed.
        is_flapping: bool,
    },
    /// Opened a brand new episode (flushing any buffered waiting records).
    CreatedEpisode {
        /// Newly created episode UUID.
        episode_id: String,
        /// Matched rule UUID.
        rule_id: String,
        /// Total members added (1, or `minimum_count` when flushing buffer).
        member_count: usize,
    },
}

/// Flapping evaluation result: reopenings counted in a window (this engine's own model, not
/// Node's `evaluateEpisodeFlapping`, which counts the records that joined).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlappingEvaluation {
    /// Whether the episode is flapping.
    pub is_flapping: bool,
    /// Number of reopens inside the evaluation window.
    pub reopens_in_window: usize,
}

#[derive(Debug, Clone)]
struct BufferedRecord {
    record: GroupableRecord,
    buffered_at: DateTime<Utc>,
    /// How long the record waits: its rule's window as it was buffered.
    window: Duration,
}

/// A group: the project's id, lower-cased, and the group's key.
type GroupKey = (String, String);

/// Priority-ordered episode grouping engine with per-group locking, HMAC title privacy,
/// single-episode membership enforcement, waiting buffer, reopen, inactivity & flapping.
///
/// This engine is a model of its own, not a port of Node's grouping engines
/// (`AlertGroupingEngineService`, `IncidentGroupingEngineService`); only the key helpers
/// (`EpisodeGroupingKey`) are ported. Where Node differs:
/// - its grouping key (`buildGroupingKey`) leaves out a dimension the record lacks, splits
///   labels into the alert's and the monitor's, reads connected services and the affected
///   resource through `ConnectedServices` and `AffectedResourceGroupingKey`, falls back
///   from a missing series fingerprint to the monitor, and finds an episode by the rule
///   apart from the key;
/// - a record held by another episode in a project that allows one is left where it is,
///   reported as grouped into that episode, not refused (`findHoldingEpisodeId`);
/// - a rule with its time window off finds an open episode however long it was quiet;
/// - records waiting for a rule's minimum count are found in the database, and flapping
///   counts the records that joined in a window (`evaluateEpisodeFlapping`, enabled per
///   rule, threshold 3 and window 15 by default), not reopenings;
/// - episodes are named, raised to their most severe member and announced.
///
/// Porting them is a follow-up; until then episodes this engine opens are found only by it.
pub struct EpisodeGroupingEngine {
    store: Arc<dyn IncidentsStore>,
    timeline_engine: Arc<StateTimelineEngine>,
    encryption_secret: String,
    clock: Arc<dyn DomainClock>,
    /// Each group's lock, while it is held or waited for.
    group_locks: RecordLocks<GroupKey>,
    /// The records each group holds back until its rule's minimum count: a group is dropped
    /// once it opens its episode, or once none of its records waits any longer.
    waiting_buffer: SyncMutex<HashMap<GroupKey, Vec<BufferedRecord>>>,
}

impl fmt::Debug for EpisodeGroupingEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EpisodeGroupingEngine")
            .field("active_group_locks", &self.group_locks.len())
            .field("buffered_groups", &self.waiting_buffer.lock().len())
            .finish()
    }
}

impl EpisodeGroupingEngine {
    /// Creates a new `EpisodeGroupingEngine`.
    pub fn new(
        store: Arc<dyn IncidentsStore>,
        timeline_engine: Arc<StateTimelineEngine>,
        encryption_secret: String,
        clock: Arc<dyn DomainClock>,
    ) -> Self {
        Self {
            store,
            timeline_engine,
            encryption_secret,
            clock,
            group_locks: RecordLocks::new(),
            waiting_buffer: SyncMutex::new(HashMap::new()),
        }
    }

    /// Builds the raw (unhashed, unfitted) multi-dimension grouping key for `(rule, record)`.
    ///
    /// The key is this engine's own, not the one `buildGroupingKey` builds in Node's
    /// grouping engines (see the engine's notes): it names the rule in the key, writes
    /// `none` for a dimension the record lacks where Node leaves the part out, and has one
    /// `labels:` part where Node has `alertLabels:` and `monitorLabels:`.
    pub fn build_raw_grouping_key(rule: &GroupingRule, record: &GroupableRecord) -> String {
        let mut parts = vec![format!("rule:{}", rule.id.to_lowercase())];

        if rule.group_by_monitor {
            parts.push(format!(
                "monitor:{}",
                record
                    .monitor_id
                    .as_deref()
                    .unwrap_or("none")
                    .to_lowercase()
            ));
        }
        if rule.group_by_severity {
            parts.push(format!(
                "severity:{}",
                record
                    .severity_id
                    .as_deref()
                    .unwrap_or("none")
                    .to_lowercase()
            ));
        }
        if rule.group_by_title {
            parts.push(EpisodeGroupingKey::get_title_part(&record.title));
        }
        if rule.group_by_labels {
            let mut labels: Vec<String> =
                record.label_ids.iter().map(|l| l.to_lowercase()).collect();
            labels.sort();
            labels.dedup();
            parts.push(format!("labels:{}", labels.join(",")));
        }
        if rule.group_by_services {
            let mut services: Vec<String> = record
                .service_ids
                .iter()
                .map(|s| s.to_lowercase())
                .collect();
            services.sort();
            services.dedup();
            parts.push(format!("services:{}", services.join(",")));
        }
        if rule.group_by_affected_resource {
            parts.push(format!(
                "resource:{}",
                record
                    .affected_resource_id
                    .as_deref()
                    .unwrap_or("none")
                    .to_lowercase()
            ));
        }
        if rule.group_by_series_fingerprint {
            parts.push(format!(
                "series:{}",
                record
                    .series_fingerprint
                    .as_deref()
                    .unwrap_or("none")
                    .to_lowercase()
            ));
        }

        parts.join("|")
    }

    /// Evaluates whether `rule` matches `record`.
    pub fn rule_matches(rule: &GroupingRule, record: &GroupableRecord) -> bool {
        if !rule.is_enabled {
            return false;
        }
        if !rule.match_severity_ids.is_empty() {
            let Some(sev) = record.severity_id.as_deref() else {
                return false;
            };
            if !rule
                .match_severity_ids
                .iter()
                .any(|s| s.eq_ignore_ascii_case(sev))
            {
                return false;
            }
        }
        if !rule.match_monitor_ids.is_empty() {
            let Some(mon) = record.monitor_id.as_deref() else {
                return false;
            };
            if !rule
                .match_monitor_ids
                .iter()
                .any(|m| m.eq_ignore_ascii_case(mon))
            {
                return false;
            }
        }
        true
    }

    /// Enforces `limitIncidentsToOneEpisode` / `limitAlertsToOneEpisode` (`EpisodeSingleMembershipCheck`).
    /// Returns `Err(DomainError::RecordInAnotherEpisode)` (HTTP 400) if single-membership is on
    /// and `record_id` already belongs to a different episode.
    pub async fn assert_single_membership(
        &self,
        project_id: &str,
        kind: EpisodeKind,
        record_id: &str,
        target_episode_id: &str,
    ) -> Result<(), DomainError> {
        let existing = self
            .store
            .list_memberships_for_record(project_id, kind, record_id)
            .await?;
        let in_other = existing
            .iter()
            .any(|m| !m.episode_id.eq_ignore_ascii_case(target_episode_id));
        if !in_other {
            return Ok(());
        }
        let Some(project) = self.store.get_project(project_id).await? else {
            return Ok(());
        };
        let limited = match kind {
            EpisodeKind::Incident => project.limit_incidents_to_one_episode,
            EpisodeKind::Alert => project.limit_alerts_to_one_episode,
        };
        if limited {
            let noun = match kind {
                EpisodeKind::Incident => "incident",
                EpisodeKind::Alert => "alert",
            };
            return Err(DomainError::RecordInAnotherEpisode(format!(
                "This {noun} is already in another episode, and this project allows each {noun} in only one episode."
            )));
        }
        Ok(())
    }

    /// Evaluates flapping based on reopen timestamps within `flapping_window_minutes`.
    pub fn evaluate_episode_flapping(
        reopen_timestamps: &[DateTime<Utc>],
        threshold: usize,
        window_minutes: i64,
        now: DateTime<Utc>,
    ) -> FlappingEvaluation {
        if threshold == 0 || window_minutes <= 0 {
            return FlappingEvaluation {
                is_flapping: false,
                reopens_in_window: 0,
            };
        }
        let cutoff = now - Duration::minutes(window_minutes);
        let count = reopen_timestamps.iter().filter(|&&ts| ts >= cutoff).count();
        FlappingEvaluation {
            is_flapping: count >= threshold,
            reopens_in_window: count,
        }
    }

    /// Evaluates whether an open episode should auto-resolve due to inactivity or all-members-resolved delay.
    pub fn should_auto_resolve_episode(
        episode: &EpisodeRecord,
        rule: &GroupingRule,
        all_members_resolved_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> bool {
        if episode.resolved_at.is_some() {
            return false;
        }
        if let Some(inactivity_mins) = rule.inactivity_timeout_minutes {
            if inactivity_mins > 0
                && now >= episode.last_activity_at + Duration::minutes(inactivity_mins)
            {
                return true;
            }
        }
        if let Some(all_res_at) = all_members_resolved_at {
            let delay = rule.resolve_delay_minutes.unwrap_or(0).max(0);
            if now >= all_res_at + Duration::minutes(delay) {
                return true;
            }
        }
        false
    }

    /// Evaluates rules in `priority` order for `record`, acquiring a per-group lock, matching both
    /// plain and HMAC-hashed keys, applying waiting buffer, reopen window, flapping, and single
    /// membership enforcement.
    pub async fn process_record(
        &self,
        rules: &[GroupingRule],
        record: GroupableRecord,
    ) -> Result<GroupingOutcome, DomainError> {
        let mut sorted: Vec<&GroupingRule> = rules.iter().collect();
        sorted.sort_by_key(|r| (r.priority, &r.id));

        let Some(rule) = sorted.into_iter().find(|r| Self::rule_matches(r, &record)) else {
            return Ok(GroupingOutcome::NoRuleMatched);
        };

        let raw_key = Self::build_raw_grouping_key(rule, &record);
        // A private title is hashed under the project's id as stored, lower-cased, as Node
        // hashes it under the id it read from the database.
        let (store_key, match_keys) = EpisodeGroupingKey::keys_for_record(
            &raw_key,
            &self.encryption_secret,
            &record.project_id.to_lowercase(),
            &record.title,
            record.is_private,
        );

        // Lock by canonical hashed key so public & private records with the same logical title
        // serialize on the exact same per-group mutex!
        let lock_key = match_keys.last().unwrap_or(&store_key).clone();
        let group: GroupKey = (record.project_id.to_lowercase(), lock_key);
        let _guard = self.group_locks.lock(group.clone()).await;

        let now = self.clock.now();
        let window_mins = rule
            .time_window_minutes
            .filter(|&m| m > 0)
            .unwrap_or(DEFAULT_GROUPING_TIME_WINDOW_MINUTES);
        let window = Duration::minutes(window_mins);
        let window_cutoff = now - window;

        let episodes = self
            .store
            .list_episodes(&record.project_id, record.kind)
            .await?;

        // 1. Check active (unresolved) matching episode within timeWindowMinutes.
        if let Some(mut active) = episodes
            .iter()
            .find(|ep| {
                ep.resolved_at.is_none()
                    && ep.last_activity_at >= window_cutoff
                    && ep
                        .grouping_key
                        .as_deref()
                        .is_some_and(|k| match_keys.iter().any(|mk| mk == k))
            })
            .cloned()
        {
            self.assert_single_membership(&record.project_id, record.kind, &record.id, &active.id)
                .await?;
            self.store
                .add_episode_member(EpisodeMemberRecord {
                    id: Uuid::new_v4().to_string(),
                    project_id: record.project_id.to_lowercase(),
                    kind: record.kind,
                    episode_id: active.id.clone(),
                    record_id: record.id.to_lowercase(),
                    added_at: now,
                })
                .await?;
            active.last_activity_at = now;
            self.store.upsert_episode(active.clone()).await?;
            return Ok(GroupingOutcome::AddedToExistingEpisode {
                episode_id: active.id,
                rule_id: rule.id.clone(),
            });
        }

        // 2. Check recently resolved matching episode within reopenWindowMinutes.
        if let Some(reopen_mins) = rule.reopen_window_minutes.filter(|&m| m > 0) {
            let reopen_cutoff = now - Duration::minutes(reopen_mins);
            if let Some(mut resolved_ep) = episodes
                .iter()
                .find(|ep| {
                    ep.resolved_at.is_some_and(|ra| ra >= reopen_cutoff)
                        && ep
                            .grouping_key
                            .as_deref()
                            .is_some_and(|k| match_keys.iter().any(|mk| mk == k))
                })
                .cloned()
            {
                self.assert_single_membership(
                    &record.project_id,
                    record.kind,
                    &record.id,
                    &resolved_ep.id,
                )
                .await?;

                let tl_kind = match record.kind {
                    EpisodeKind::Incident => StateTimelineRecordKind::IncidentEpisode,
                    EpisodeKind::Alert => StateTimelineRecordKind::AlertEpisode,
                };
                let states = self.store.list_states(&record.project_id, tl_kind).await?;
                if let Some(created_state) = states.iter().find(|s| s.is_created_state) {
                    let root_props = InteractionProps::root();
                    self.timeline_engine
                        .transition_state(
                            StateTransitionRequest {
                                project_id: record.project_id.clone(),
                                record_kind: tl_kind,
                                record_id: resolved_ep.id.clone(),
                                target_state_id: created_state.id.clone(),
                                starts_at: Some(now),
                                is_grouping_rule_reopen: true,
                                side_effects: StateTransitionSideEffects::default(),
                            },
                            &root_props,
                        )
                        .await?;
                    resolved_ep.current_state_id = created_state.id.clone();
                }

                resolved_ep.resolved_at = None;
                resolved_ep.last_activity_at = now;
                resolved_ep.reopen_timestamps.push(now);

                let flapping = Self::evaluate_episode_flapping(
                    &resolved_ep.reopen_timestamps,
                    rule.flapping_reopen_threshold.unwrap_or(3),
                    rule.flapping_window_minutes.unwrap_or(60),
                    now,
                );
                resolved_ep.is_flapping = resolved_ep.is_flapping || flapping.is_flapping;
                self.store.upsert_episode(resolved_ep.clone()).await?;

                self.store
                    .add_episode_member(EpisodeMemberRecord {
                        id: Uuid::new_v4().to_string(),
                        project_id: record.project_id.to_lowercase(),
                        kind: record.kind,
                        episode_id: resolved_ep.id.clone(),
                        record_id: record.id.to_lowercase(),
                        added_at: now,
                    })
                    .await?;

                return Ok(GroupingOutcome::ReopenedEpisode {
                    episode_id: resolved_ep.id,
                    rule_id: rule.id.clone(),
                    is_flapping: resolved_ep.is_flapping,
                });
            }
        }

        // 3. Waiting buffer when minimum_count > 1.
        let min_count = rule.minimum_count.max(1);
        let records_to_group: Vec<GroupableRecord> = if min_count > 1 {
            let mut buffer = self.waiting_buffer.lock();
            // Other groups none of whose records waits any longer are let go.
            buffer.retain(|key, waiting| {
                key == &group || waiting.iter().any(|b| b.buffered_at >= now - b.window)
            });
            let entry = buffer.entry(group.clone()).or_default();
            // Evict expired buffered records outside timeWindowMinutes.
            entry.retain(|b| b.buffered_at >= window_cutoff);
            if !entry
                .iter()
                .any(|b| b.record.id.eq_ignore_ascii_case(&record.id))
            {
                entry.push(BufferedRecord {
                    record: record.clone(),
                    buffered_at: now,
                    window,
                });
            }
            if entry.len() < min_count {
                return Ok(GroupingOutcome::WaitingForMinimumCount {
                    rule_id: rule.id.clone(),
                    buffered_count: entry.len(),
                    minimum_count: min_count,
                });
            }
            // The group opens its episode: nothing of it waits any longer.
            buffer
                .remove(&group)
                .unwrap_or_default()
                .into_iter()
                .map(|b| b.record)
                .collect()
        } else {
            vec![record.clone()]
        };

        // 4. Create new episode & attach all records.
        let new_episode_id = Uuid::new_v4().to_string();
        for rec in &records_to_group {
            self.assert_single_membership(&rec.project_id, rec.kind, &rec.id, &new_episode_id)
                .await?;
        }

        let num_kind = match record.kind {
            EpisodeKind::Incident => NumberKind::IncidentEpisode,
            EpisodeKind::Alert => NumberKind::AlertEpisode,
        };
        let allocated = self
            .timeline_engine
            .take_next_number(&record.project_id, num_kind)
            .await?;

        let tl_kind = match record.kind {
            EpisodeKind::Incident => StateTimelineRecordKind::IncidentEpisode,
            EpisodeKind::Alert => StateTimelineRecordKind::AlertEpisode,
        };
        let states = self.store.list_states(&record.project_id, tl_kind).await?;
        let created_state_id = states
            .iter()
            .find(|s| s.is_created_state)
            .map(|s| s.id.clone())
            .unwrap_or_default();

        let episode_title = if record.is_private {
            format!("Episode {}", allocated.number_with_prefix)
        } else {
            record.title.clone()
        };

        let ep = EpisodeRecord {
            id: new_episode_id.clone(),
            project_id: record.project_id.to_lowercase(),
            kind: record.kind,
            title: episode_title,
            current_state_id: created_state_id.clone(),
            grouping_rule_id: Some(rule.id.to_lowercase()),
            grouping_key: Some(store_key),
            episode_number: allocated.counter,
            episode_number_with_prefix: allocated.number_with_prefix,
            postmortem_note: String::new(),
            status_page_ids: Vec::new(),
            is_visible_on_status_page: false,
            created_at: now,
            last_activity_at: now,
            resolved_at: None,
            reopen_timestamps: Vec::new(),
            is_flapping: false,
            privacy: PrivacyScope::default(),
        };
        self.store.upsert_episode(ep).await?;

        if !created_state_id.is_empty() {
            let root_props = InteractionProps::root();
            self.timeline_engine
                .transition_state(
                    StateTransitionRequest {
                        project_id: record.project_id.clone(),
                        record_kind: tl_kind,
                        record_id: new_episode_id.clone(),
                        target_state_id: created_state_id,
                        starts_at: Some(now),
                        is_grouping_rule_reopen: false,
                        side_effects: StateTransitionSideEffects::default(),
                    },
                    &root_props,
                )
                .await?;
        }

        let member_count = records_to_group.len();
        for rec in records_to_group {
            self.store
                .add_episode_member(EpisodeMemberRecord {
                    id: Uuid::new_v4().to_string(),
                    project_id: rec.project_id.to_lowercase(),
                    kind: rec.kind,
                    episode_id: new_episode_id.clone(),
                    record_id: rec.id.to_lowercase(),
                    added_at: now,
                })
                .await?;
        }

        Ok(GroupingOutcome::CreatedEpisode {
            episode_id: new_episode_id,
            rule_id: rule.id.clone(),
            member_count,
        })
    }
}
