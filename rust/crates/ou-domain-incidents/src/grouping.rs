//! Episode grouping & deduplication engine (`EpisodeGroupingKey`, `EpisodeGroupingEngine`,
//! single-episode membership enforcement `RecordInAnotherEpisode`, waiting buffer,
//! reopen window, inactivity auto-resolution, and flapping detection).

use crate::escalation::TriggeredRecordKind;
use crate::pg::PgIncidentsStore;
use crate::record_locks::RecordLocks;
use crate::record_on_call::schedule_on_call_policies_for_record;
use crate::state::{
    DomainClock, DomainError, EpisodeKind, EpisodeMemberRecord, EpisodeRecord, IncidentsStore,
    NumberKind, PrivacyScope, StateTimelineRecordKind, SystemClock,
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
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// Maximum episode title length (`ColumnLength.LongText` = 500 characters).
pub const EPISODE_TITLE_MAX_LENGTH: usize = 500;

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
    /// Optional episode title template supporting `{{incidentTitle}}` / `{{alertTitle}}`,
    /// `{{incidentSeverity}}` / `{{alertSeverity}}`, `{{monitorName}}`, `{{incidentCount}}` / `{{alertCount}}`.
    #[serde(default)]
    pub episode_title_template: Option<String>,
    /// Optional episode description template supporting the same placeholders.
    #[serde(default)]
    pub episode_description_template: Option<String>,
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
    /// Optional record description (for `{{incidentDescription}}` / `{{alertDescription}}`).
    #[serde(default)]
    pub description: Option<String>,
    /// Whether the record is private (triggers title HMAC).
    pub is_private: bool,
    /// Optional monitor UUID.
    pub monitor_id: Option<String>,
    /// Optional monitor display name (for `{{monitorName}}`).
    #[serde(default)]
    pub monitor_name: Option<String>,
    /// Optional severity UUID.
    pub severity_id: Option<String>,
    /// Optional severity display name (for `{{incidentSeverity}}` / `{{alertSeverity}}`).
    #[serde(default)]
    pub severity_name: Option<String>,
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

/// Literal template interpolation helpers matching Node's `EpisodeTemplateVariables.ts`
/// and `GroupingRuleEpisodeTemplate.ts` (`#14332`).
#[derive(Debug, Default)]
pub struct EpisodeTemplateVariables;

impl EpisodeTemplateVariables {
    /// Dynamic count placeholder for `kind` (`"{{incidentCount}}"` or `"{{alertCount}}"`).
    pub const fn count_placeholder(kind: EpisodeKind) -> &'static str {
        match kind {
            EpisodeKind::Incident => "{{incidentCount}}",
            EpisodeKind::Alert => "{{alertCount}}",
        }
    }

    /// Replaces `placeholder` with `replacement` literally (zero `$&`/`$1` meta-expansion).
    pub fn replace_all_literally(input: &str, placeholder: &str, replacement: &str) -> String {
        if placeholder.is_empty() {
            return input.to_string();
        }
        input.replace(placeholder, replacement)
    }

    /// Removes unresolved `{{...}}` placeholders, preserving `keep` if provided.
    pub fn clear_placeholders_except(input: &str, keep: Option<&str>) -> String {
        let mut out = String::with_capacity(input.len());
        let mut rest = input;
        while let Some(start) = rest.find("{{") {
            out.push_str(&rest[..start]);
            let after_open = &rest[start + 2..];
            if let Some(end) = after_open.find("}}") {
                let token = &rest[start..start + 2 + end + 2];
                if keep == Some(token) {
                    out.push_str(token);
                }
                rest = &after_open[end + 2..];
            } else {
                out.push_str(&rest[start..]);
                return out;
            }
        }
        out.push_str(rest);
        out
    }

    /// Pre-processes a rule template using static first-record fields while keeping
    /// the dynamic count placeholder (`{{incidentCount}}` or `{{alertCount}}`) intact.
    pub fn prepare_template(template: &str, record: &GroupableRecord) -> String {
        let mut rendered = template.to_string();
        let title_ph = match record.kind {
            EpisodeKind::Incident => "{{incidentTitle}}",
            EpisodeKind::Alert => "{{alertTitle}}",
        };
        let desc_ph = match record.kind {
            EpisodeKind::Incident => "{{incidentDescription}}",
            EpisodeKind::Alert => "{{alertDescription}}",
        };
        let sev_ph = match record.kind {
            EpisodeKind::Incident => "{{incidentSeverity}}",
            EpisodeKind::Alert => "{{alertSeverity}}",
        };
        rendered = Self::replace_all_literally(&rendered, title_ph, &record.title);
        rendered = Self::replace_all_literally(
            &rendered,
            desc_ph,
            record.description.as_deref().unwrap_or_default(),
        );
        rendered = Self::replace_all_literally(
            &rendered,
            sev_ph,
            record.severity_name.as_deref().unwrap_or_default(),
        );
        rendered = Self::replace_all_literally(
            &rendered,
            "{{monitorName}}",
            record.monitor_name.as_deref().unwrap_or_default(),
        );
        Self::clear_placeholders_except(&rendered, Some(Self::count_placeholder(record.kind)))
    }

    /// Renders a stored pre-processed template with the current member `count`.
    pub fn render_with_count(prepared: &str, kind: EpisodeKind, count: usize) -> String {
        let count_str = count.to_string();
        let replaced =
            Self::replace_all_literally(prepared, Self::count_placeholder(kind), &count_str);
        Self::clear_placeholders_except(&replaced, None)
            .trim()
            .to_string()
    }

    /// Truncates an episode title to `EPISODE_TITLE_MAX_LENGTH` (500) chars with `"…"`.
    pub fn fit_episode_title(title: &str) -> String {
        let count = title.chars().count();
        if count <= EPISODE_TITLE_MAX_LENGTH {
            return title.to_string();
        }
        let prefix: String = title
            .chars()
            .take(EPISODE_TITLE_MAX_LENGTH.saturating_sub(1))
            .collect();
        format!("{}…", prefix.trim_end())
    }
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
            if active.title_template.is_some() || active.description_template.is_some() {
                let members = self
                    .store
                    .list_members_of_episode(record.kind, &active.id)
                    .await?;
                let member_count = members.len().max(1);
                if let Some(ref tpl) = active.title_template {
                    let rendered =
                        EpisodeTemplateVariables::render_with_count(tpl, record.kind, member_count);
                    if !rendered.is_empty() {
                        active.title = EpisodeTemplateVariables::fit_episode_title(&rendered);
                    }
                }
                if let Some(ref tpl) = active.description_template {
                    active.description = Some(EpisodeTemplateVariables::render_with_count(
                        tpl,
                        record.kind,
                        member_count,
                    ));
                }
            }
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

                if resolved_ep.title_template.is_some()
                    || resolved_ep.description_template.is_some()
                {
                    let members = self
                        .store
                        .list_members_of_episode(record.kind, &resolved_ep.id)
                        .await?;
                    let member_count = members.len().max(1);
                    if let Some(ref tpl) = resolved_ep.title_template {
                        let rendered = EpisodeTemplateVariables::render_with_count(
                            tpl,
                            record.kind,
                            member_count,
                        );
                        if !rendered.is_empty() {
                            resolved_ep.title =
                                EpisodeTemplateVariables::fit_episode_title(&rendered);
                        }
                    }
                    if let Some(ref tpl) = resolved_ep.description_template {
                        resolved_ep.description =
                            Some(EpisodeTemplateVariables::render_with_count(
                                tpl,
                                record.kind,
                                member_count,
                            ));
                    }
                    self.store.upsert_episode(resolved_ep.clone()).await?;
                }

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

        let member_count = records_to_group.len();
        let first_rec = records_to_group.first().unwrap_or(&record);
        let (title_template, episode_title) = if record.is_private {
            (None, format!("Episode {}", allocated.number_with_prefix))
        } else if let Some(raw_tpl) = rule
            .episode_title_template
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let prepared = EpisodeTemplateVariables::prepare_template(raw_tpl, first_rec);
            let rendered =
                EpisodeTemplateVariables::render_with_count(&prepared, record.kind, member_count);
            let final_title = if rendered.is_empty() {
                EpisodeTemplateVariables::fit_episode_title(&first_rec.title)
            } else {
                EpisodeTemplateVariables::fit_episode_title(&rendered)
            };
            (Some(prepared), final_title)
        } else {
            (
                None,
                EpisodeTemplateVariables::fit_episode_title(&first_rec.title),
            )
        };

        let (description_template, episode_description) = if record.is_private {
            (None, None)
        } else if let Some(raw_tpl) = rule
            .episode_description_template
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let prepared = EpisodeTemplateVariables::prepare_template(raw_tpl, first_rec);
            let rendered =
                EpisodeTemplateVariables::render_with_count(&prepared, record.kind, member_count);
            (Some(prepared), Some(rendered))
        } else {
            (None, first_rec.description.clone())
        };

        let ep = EpisodeRecord {
            id: new_episode_id.clone(),
            project_id: record.project_id.to_lowercase(),
            kind: record.kind,
            title: episode_title,
            description: episode_description,
            title_template,
            description_template,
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

/// Runs [`EpisodeGroupingEngine::process_record`] against PostgreSQL for a newly
/// created `Incident` or `Alert` (`#14089`), loading the project's enabled grouping
/// rules and the record's metadata/relations.
pub async fn group_record_in_postgres(
    pool: &PgPool,
    encryption_secret: &str,
    kind: EpisodeKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<GroupingOutcome, DomainError> {
    let rules = load_enabled_grouping_rules_from_pg(pool, kind, project_id).await?;
    if rules.is_empty() {
        return Ok(GroupingOutcome::NoRuleMatched);
    }
    let Some(record) = load_groupable_record_from_pg(pool, kind, project_id, record_id).await?
    else {
        return Ok(GroupingOutcome::NoRuleMatched);
    };

    let store: Arc<dyn IncidentsStore> = Arc::new(PgIncidentsStore::new(pool.clone()));
    let clock: Arc<dyn DomainClock> = Arc::new(SystemClock);
    let timeline = Arc::new(StateTimelineEngine::new(
        Arc::clone(&store),
        Arc::clone(&clock),
    ));
    let engine = EpisodeGroupingEngine::new(store, timeline, encryption_secret.to_string(), clock);
    let outcome = engine.process_record(&rules, record).await?;
    if let GroupingOutcome::CreatedEpisode {
        ref episode_id,
        ref rule_id,
        ..
    } = outcome
    {
        if let (Ok(ep_uuid), Ok(rule_uuid)) =
            (Uuid::parse_str(episode_id), Uuid::parse_str(rule_id))
        {
            copy_grouping_rule_on_call_policies(pool, kind, rule_uuid, ep_uuid).await;
            let triggered_kind = match kind {
                EpisodeKind::Incident => TriggeredRecordKind::IncidentEpisode,
                EpisodeKind::Alert => TriggeredRecordKind::AlertEpisode,
            };
            if let Err(err) =
                schedule_on_call_policies_for_record(pool, triggered_kind, project_id, ep_uuid)
                    .await
            {
                tracing::error!(
                    project_id = %project_id,
                    episode_id = %ep_uuid,
                    error = %err,
                    "Scheduling on-call policies failed for newly grouped episode"
                );
            }
        }
    }
    Ok(outcome)
}

async fn copy_grouping_rule_on_call_policies(
    pool: &PgPool,
    kind: EpisodeKind,
    rule_id: Uuid,
    episode_id: Uuid,
) {
    let (src_table, src_fk, dst_table, dst_fk) = match kind {
        EpisodeKind::Incident => (
            "IncidentGroupingRuleOnCallDutyPolicy",
            "incidentGroupingRuleId",
            "IncidentEpisodeOnCallDutyPolicy",
            "incidentEpisodeId",
        ),
        EpisodeKind::Alert => (
            "AlertGroupingRuleOnCallDutyPolicy",
            "alertGroupingRuleId",
            "AlertEpisodeOnCallDutyPolicy",
            "alertEpisodeId",
        ),
    };
    let sql = format!(
        r#"INSERT INTO "{dst_table}" ("{dst_fk}", "onCallDutyPolicyId")
           SELECT $1, "onCallDutyPolicyId"
           FROM "{src_table}"
           WHERE "{src_fk}" = $2
           ON CONFLICT DO NOTHING"#
    );
    if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(episode_id)
        .bind(rule_id)
        .execute(pool)
        .await
    {
        tracing::error!(
            rule_id = %rule_id,
            episode_id = %episode_id,
            error = %err,
            "Failed copying grouping rule on-call policies to new episode"
        );
    }
}

async fn load_enabled_grouping_rules_from_pg(
    pool: &PgPool,
    kind: EpisodeKind,
    project_id: Uuid,
) -> Result<Vec<GroupingRule>, DomainError> {
    let rows = match kind {
        EpisodeKind::Incident => sqlx::query(
            r#"SELECT "_id", "name", "priority", "isEnabled",
                      "groupByMonitor", "groupBySeverity", "groupByIncidentTitle" AS "groupByTitle",
                      "groupByIncidentLabels" AS "groupByLabels",
                      "groupByConnectedServices" AS "groupByServices",
                      "groupByAffectedResource",
                      FALSE AS "groupBySeriesFingerprint",
                      "enableTimeWindow", "timeWindowMinutes",
                      "enableMinimumIncidentCount" AS "enableMinCount",
                      "minimumIncidentCount" AS "minCount",
                      "enableReopenWindow", "reopenWindowMinutes",
                      "enableInactivityTimeout", "inactivityTimeoutMinutes",
                      "enableResolveDelay", "resolveDelayMinutes",
                      FALSE AS "enableFlapping",
                      NULL::integer AS "flappingThreshold",
                      NULL::integer AS "flappingWindow",
                      "episodeTitleTemplate", "episodeDescriptionTemplate"
               FROM "IncidentGroupingRule"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isEnabled" = TRUE
               ORDER BY "priority" ASC, "_id" ASC"#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(|err| DomainError::ServiceUnavailable(err.to_string()))?,
        EpisodeKind::Alert => sqlx::query(
            r#"SELECT "_id", "name", "priority", "isEnabled",
                      "groupByMonitor", "groupBySeverity", "groupByAlertTitle" AS "groupByTitle",
                      "groupByAlertLabels" AS "groupByLabels",
                      "groupByConnectedServices" AS "groupByServices",
                      "groupByAffectedResource",
                      "groupBySeriesFingerprint",
                      "enableTimeWindow", "timeWindowMinutes",
                      "enableMinimumAlertCount" AS "enableMinCount",
                      "minimumAlertCount" AS "minCount",
                      "enableReopenWindow", "reopenWindowMinutes",
                      "enableInactivityTimeout", "inactivityTimeoutMinutes",
                      "enableResolveDelay", "resolveDelayMinutes",
                      "enableFlappingDetection" AS "enableFlapping",
                      "flappingAlertCountThreshold" AS "flappingThreshold",
                      "flappingWindowMinutes" AS "flappingWindow",
                      "episodeTitleTemplate", "episodeDescriptionTemplate"
               FROM "AlertGroupingRule"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isEnabled" = TRUE
               ORDER BY "priority" ASC, "_id" ASC"#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(|err| DomainError::ServiceUnavailable(err.to_string()))?,
    };

    let mut rules = Vec::with_capacity(rows.len());
    for row in rows {
        let rule_id: Uuid = row
            .try_get("_id")
            .map_err(|err| DomainError::Internal(err.to_string()))?;
        let (match_severity_ids, match_monitor_ids) = match kind {
            EpisodeKind::Incident => {
                let sevs: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "incidentSeverityId" FROM "IncidentGroupingRuleIncidentSeverity"
                       WHERE "incidentGroupingRuleId" = $1"#,
                )
                .bind(rule_id)
                .fetch_all(pool)
                .await
                .unwrap_or_default();
                let mons: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "monitorId" FROM "IncidentGroupingRuleMonitor"
                       WHERE "incidentGroupingRuleId" = $1"#,
                )
                .bind(rule_id)
                .fetch_all(pool)
                .await
                .unwrap_or_default();
                (
                    sevs.into_iter().map(|u| u.to_string()).collect(),
                    mons.into_iter().map(|u| u.to_string()).collect(),
                )
            }
            EpisodeKind::Alert => {
                let sevs: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "alertSeverityId" FROM "AlertGroupingRuleAlertSeverity"
                       WHERE "alertGroupingRuleId" = $1"#,
                )
                .bind(rule_id)
                .fetch_all(pool)
                .await
                .unwrap_or_default();
                let mons: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "monitorId" FROM "AlertGroupingRuleMonitor"
                       WHERE "alertGroupingRuleId" = $1"#,
                )
                .bind(rule_id)
                .fetch_all(pool)
                .await
                .unwrap_or_default();
                (
                    sevs.into_iter().map(|u| u.to_string()).collect(),
                    mons.into_iter().map(|u| u.to_string()).collect(),
                )
            }
        };

        let enable_time_window: bool = row.try_get("enableTimeWindow").unwrap_or(false);
        let time_window: i32 = row.try_get("timeWindowMinutes").unwrap_or(60);
        let enable_min: bool = row.try_get("enableMinCount").unwrap_or(false);
        let min_count: i32 = row.try_get("minCount").unwrap_or(1);
        let enable_reopen: bool = row.try_get("enableReopenWindow").unwrap_or(false);
        let reopen_mins: i32 = row.try_get("reopenWindowMinutes").unwrap_or(0);
        let enable_inactivity: bool = row.try_get("enableInactivityTimeout").unwrap_or(false);
        let inactivity_mins: i32 = row.try_get("inactivityTimeoutMinutes").unwrap_or(60);
        let enable_resolve_delay: bool = row.try_get("enableResolveDelay").unwrap_or(false);
        let resolve_delay_mins: i32 = row.try_get("resolveDelayMinutes").unwrap_or(0);
        let enable_flapping: bool = row.try_get("enableFlapping").unwrap_or(false);
        let flapping_threshold: Option<i32> = row.try_get("flappingThreshold").ok().flatten();
        let flapping_window: Option<i32> = row.try_get("flappingWindow").ok().flatten();

        rules.push(GroupingRule {
            id: rule_id.to_string(),
            project_id: project_id.to_string(),
            name: row.try_get("name").unwrap_or_default(),
            priority: row.try_get("priority").unwrap_or(1),
            is_enabled: row.try_get("isEnabled").unwrap_or(true),
            match_severity_ids,
            match_monitor_ids,
            group_by_monitor: row.try_get("groupByMonitor").unwrap_or(false),
            group_by_severity: row.try_get("groupBySeverity").unwrap_or(false),
            group_by_title: row.try_get("groupByTitle").unwrap_or(false),
            group_by_labels: row.try_get("groupByLabels").unwrap_or(false),
            group_by_services: row.try_get("groupByServices").unwrap_or(false),
            group_by_affected_resource: row.try_get("groupByAffectedResource").unwrap_or(false),
            group_by_series_fingerprint: row.try_get("groupBySeriesFingerprint").unwrap_or(false),
            time_window_minutes: enable_time_window.then_some(i64::from(time_window.max(1))),
            minimum_count: if enable_min {
                usize::try_from(min_count.max(1)).unwrap_or(1)
            } else {
                1
            },
            reopen_window_minutes: enable_reopen.then_some(i64::from(reopen_mins.max(0))),
            inactivity_timeout_minutes: enable_inactivity
                .then_some(i64::from(inactivity_mins.max(0))),
            resolve_delay_minutes: enable_resolve_delay
                .then_some(i64::from(resolve_delay_mins.max(0))),
            flapping_reopen_threshold: if enable_flapping {
                flapping_threshold.and_then(|v| usize::try_from(v.max(1)).ok())
            } else {
                None
            },
            flapping_window_minutes: if enable_flapping {
                flapping_window.map(|v| i64::from(v.max(1)))
            } else {
                None
            },
            episode_title_template: row.try_get("episodeTitleTemplate").ok().flatten(),
            episode_description_template: row.try_get("episodeDescriptionTemplate").ok().flatten(),
        });
    }

    Ok(rules)
}

async fn load_groupable_record_from_pg(
    pool: &PgPool,
    kind: EpisodeKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Option<GroupableRecord>, DomainError> {
    match kind {
        EpisodeKind::Incident => {
            let row = sqlx::query(
                r#"SELECT i."title", i."description", COALESCE(i."isPrivate", FALSE) AS "isPrivate",
                          i."incidentSeverityId", sev."name" AS "severityName",
                          i."seriesFingerprint", i."createdAt"
                   FROM "Incident" i
                   LEFT JOIN "IncidentSeverity" sev
                     ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
                   WHERE i."_id" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL"#,
            )
            .bind(record_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .map_err(|err| DomainError::ServiceUnavailable(err.to_string()))?;
            let Some(row) = row else {
                return Ok(None);
            };
            let first_monitor: Option<(Uuid, String)> = sqlx::query_as(
                r#"SELECT m."_id", m."name"
                   FROM "IncidentMonitor" im
                   JOIN "Monitor" m ON m."_id" = im."monitorId" AND m."deletedAt" IS NULL
                   WHERE im."incidentId" = $1
                   LIMIT 1"#,
            )
            .bind(record_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            let labels: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "labelId" FROM "IncidentLabel" WHERE "incidentId" = $1"#,
            )
            .bind(record_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            let services: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "serviceId" FROM "IncidentService" WHERE "incidentId" = $1"#,
            )
            .bind(record_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();

            let (monitor_id, monitor_name) = match first_monitor {
                Some((id, name)) => (Some(id.to_string()), Some(name)),
                None => (None, None),
            };
            Ok(Some(GroupableRecord {
                id: record_id.to_string(),
                project_id: project_id.to_string(),
                kind,
                title: row.try_get("title").unwrap_or_default(),
                description: row.try_get("description").ok().flatten(),
                is_private: row.try_get("isPrivate").unwrap_or(false),
                monitor_id,
                monitor_name,
                severity_id: row
                    .try_get::<Option<Uuid>, _>("incidentSeverityId")
                    .ok()
                    .flatten()
                    .map(|u| u.to_string()),
                severity_name: row.try_get("severityName").ok().flatten(),
                label_ids: labels.into_iter().map(|u| u.to_string()).collect(),
                service_ids: services.into_iter().map(|u| u.to_string()).collect(),
                affected_resource_id: None,
                series_fingerprint: row.try_get("seriesFingerprint").ok().flatten(),
                created_at: row.try_get("createdAt").unwrap_or_else(|_| Utc::now()),
            }))
        }
        EpisodeKind::Alert => {
            let row = sqlx::query(
                r#"SELECT a."title", a."description", COALESCE(a."isPrivate", FALSE) AS "isPrivate",
                          a."monitorId", m."name" AS "monitorName",
                          a."alertSeverityId", sev."name" AS "severityName",
                          a."seriesFingerprint", a."createdAt"
                   FROM "Alert" a
                   LEFT JOIN "Monitor" m
                     ON m."_id" = a."monitorId" AND m."deletedAt" IS NULL
                   LEFT JOIN "AlertSeverity" sev
                     ON sev."_id" = a."alertSeverityId" AND sev."deletedAt" IS NULL
                   WHERE a."_id" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL"#,
            )
            .bind(record_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .map_err(|err| DomainError::ServiceUnavailable(err.to_string()))?;
            let Some(row) = row else {
                return Ok(None);
            };
            let labels: Vec<Uuid> =
                sqlx::query_scalar(r#"SELECT "labelId" FROM "AlertLabel" WHERE "alertId" = $1"#)
                    .bind(record_id)
                    .fetch_all(pool)
                    .await
                    .unwrap_or_default();
            Ok(Some(GroupableRecord {
                id: record_id.to_string(),
                project_id: project_id.to_string(),
                kind,
                title: row.try_get("title").unwrap_or_default(),
                description: row.try_get("description").ok().flatten(),
                is_private: row.try_get("isPrivate").unwrap_or(false),
                monitor_id: row
                    .try_get::<Option<Uuid>, _>("monitorId")
                    .ok()
                    .flatten()
                    .map(|u| u.to_string()),
                monitor_name: row.try_get("monitorName").ok().flatten(),
                severity_id: row
                    .try_get::<Option<Uuid>, _>("alertSeverityId")
                    .ok()
                    .flatten()
                    .map(|u| u.to_string()),
                severity_name: row.try_get("severityName").ok().flatten(),
                label_ids: labels.into_iter().map(|u| u.to_string()).collect(),
                service_ids: Vec::new(),
                affected_resource_id: None,
                series_fingerprint: row.try_get("seriesFingerprint").ok().flatten(),
                created_at: row.try_get("createdAt").unwrap_or_else(|_| Utc::now()),
            }))
        }
    }
}
