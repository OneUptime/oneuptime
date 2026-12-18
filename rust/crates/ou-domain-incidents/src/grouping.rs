//! Episode grouping & deduplication engine (`EpisodeGroupingKey`, `EpisodeGroupingEngine`,
//! single-episode membership enforcement `RecordInAnotherEpisode`, waiting buffer,
//! reopen window, inactivity auto-resolution, and flapping detection).

use crate::hooks::enqueue_episode_members_added_post;
use crate::record_locks::RecordLocks;
use crate::rules::{
    advisory_lock_key, load_rule_subject, load_state_definitions, matches_rule, LegacyRuleFilter,
    RuleRecordKind,
};
use crate::state::{
    is_resolved_among, DomainClock, DomainError, EpisodeKind, EpisodeMemberRecord, EpisodeRecord,
    IncidentsStore, NumberKind, PrivacyScope, StateTimelineRecordKind,
};
use crate::state_timeline::{
    NumberPrefixUtil, StateTimelineEngine, StateTransitionRequest, StateTransitionSideEffects,
};
use chrono::{DateTime, Duration, Utc};
use hmac::{Hmac, Mac};
use ou_db_pg::{find_table, CreateBy, InteractionProps, PgRow, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::alert_episode_feed::{
    create_alert_episode_feed_item, AlertEpisodeFeedEventType, AlertEpisodeFeedItem,
};
use ou_model_hooks::feed::YELLOW_500;
use parking_lot::Mutex as SyncMutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Row, Transaction};
use std::collections::{HashMap, HashSet};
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

/// Runs Node-parity episode grouping against PostgreSQL for a newly created `Incident` or
/// `Alert`, returning `(outcome, suppress_record_notifications)` (`#14089`, `#14419` F7).
///
/// Supports:
/// - full structured `criteria` JSONB + legacy filters (severities, monitors, record labels,
///   monitor labels, title/description/monitor patterns, `monitorType`);
/// - Node-compatible grouping keys (omitting absent dimensions, separate record/monitor labels,
///   connected services, affected resource, series fingerprint fallback to monitor, private-title
///   HMAC) plus backward-compatible matching of legacy keys;
/// - cross-replica PostgreSQL advisory locking (`pg_advisory_xact_lock`);
/// - single-episode holding check (`findHoldingEpisodeId`);
/// - disabled time window (`enableTimeWindow = false`) matching open episodes regardless of age;
/// - DB-backed waiting buffer via `groupingWaitKey` when `minimumCount > 1`;
/// - reopen window + member-rate flapping detection;
/// - copying episode labels and on-call policies (the project's own), the default assignee (one
///   of the project's), status-page visibility, severity elevation, templates, and
///   `suppressAlertNotifications`.
///
/// The episode it opens and the records it puts in one are written under its lock, and then
/// announced through `service` as Node's `IncidentEpisodeService.create` and
/// `IncidentEpisodeMemberService.create` made them (`PgService::announce_create`): the audit log,
/// the workflows that start on a create, and the episode's and its members' hooks (its first
/// state, the rule's Episode Owners handed over with it, its "Episode Created by grouping rule"
/// entry, its label, owner and on-call rules, its follow-up job, and one entry of the records
/// added). The roles an incident rule gives on the episode it opens are its caller's to give,
/// through the service, so that the episode's incidents are given them too
/// (`IncidentEpisodeRoleMember`'s hooks).
pub async fn group_record_in_postgres_with_options(
    service: &PgService,
    pool: &PgPool,
    encryption_secret: &str,
    kind: EpisodeKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<(GroupingOutcome, bool), DomainError> {
    let meta = PgEpisodeMeta::for_kind(kind);

    // 1. Single-episode holding check (`findHoldingEpisodeId`): if the project limits records
    //    to one episode and this record is already in an episode, leave it there.
    let limit_one: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT COALESCE("{}", FALSE) FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        meta.limit_one_col
    )))
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(pg_group_err)?
    .unwrap_or(false);

    if limit_one {
        let holding: Option<(Uuid, Option<Uuid>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT e."_id", e."{rule_col}"
               FROM "{member_table}" m
               JOIN "{ep_table}" e ON e."_id" = m."{ep_col}" AND e."deletedAt" IS NULL
               WHERE m."{rec_col}" = $1
                 AND m."deletedAt" IS NULL
               ORDER BY m."addedAt" ASC, m."createdAt" ASC
               LIMIT 1"#,
            rule_col = meta.ep_rule_col,
            member_table = meta.member_table,
            ep_table = meta.ep_table,
            ep_col = meta.ep_col,
            rec_col = meta.rec_col,
        )))
        .bind(record_id)
        .fetch_optional(pool)
        .await
        .map_err(pg_group_err)?;

        if let Some((ep_id, existing_rule_id)) = holding {
            return Ok((
                GroupingOutcome::AddedToExistingEpisode {
                    episode_id: ep_id.to_string(),
                    rule_id: existing_rule_id.map(|u| u.to_string()).unwrap_or_default(),
                },
                false,
            ));
        }
    }

    // 2. Load enabled rules with all criteria, flags, templates, and join-table relations.
    let rules = load_pg_grouping_rules(pool, kind, project_id).await?;
    if rules.is_empty() {
        return Ok((GroupingOutcome::NoRuleMatched, false));
    }

    // 3. Load full rule subject & extra grouping dimensions for the incoming record.
    let rule_kind = match kind {
        EpisodeKind::Incident => RuleRecordKind::Incident,
        EpisodeKind::Alert => RuleRecordKind::Alert,
    };
    let Some(subject) = load_rule_subject(pool, rule_kind, project_id, record_id).await? else {
        return Ok((GroupingOutcome::NoRuleMatched, false));
    };
    let Some(rec_extra) = load_pg_record_grouping_extra(pool, kind, project_id, record_id).await?
    else {
        return Ok((GroupingOutcome::NoRuleMatched, false));
    };

    // 4. Match first enabled rule by priority ASC.
    let mut matched: Option<&PgGroupingRule> = None;
    for rule in &rules {
        if matches_rule(pool, &rule.filter, &subject).await? {
            matched = Some(rule);
            break;
        }
    }
    let Some(rule) = matched else {
        return Ok((GroupingOutcome::NoRuleMatched, false));
    };

    // 5. Build Node-compatible grouping key + HMAC privacy keys (+ legacy compat key).
    let raw_node_key = build_node_raw_grouping_key(kind, rule, &subject, &rec_extra);
    let proj_lower = project_id.to_string().to_ascii_lowercase();
    let (store_key, mut match_keys) = EpisodeGroupingKey::keys_for_record(
        &raw_node_key,
        encryption_secret,
        &proj_lower,
        &subject.title,
        rec_extra.is_private,
    );
    let legacy_raw_key = build_legacy_compat_grouping_key(rule, &subject, &rec_extra);
    let (_, legacy_match_keys) = EpisodeGroupingKey::keys_for_record(
        &legacy_raw_key,
        encryption_secret,
        &proj_lower,
        &subject.title,
        rec_extra.is_private,
    );
    for lk in legacy_match_keys {
        if !match_keys.contains(&lk) {
            match_keys.push(lk);
        }
    }

    let lock_key = match_keys.last().unwrap_or(&store_key).clone();
    let states = load_state_definitions(pool, meta.state_table, project_id).await?;
    let now = Utc::now();

    // 6. Execute lookup, waiting buffer, reopen, or episode creation atomically under
    //    a cross-replica PostgreSQL advisory lock.
    let mut tx = pool.begin().await.map_err(pg_group_err)?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(advisory_lock_key(
            "EpisodeGrouping",
            &format!("{proj_lower}:{}:{lock_key}", rule.id),
        ))
        .execute(&mut *tx)
        .await
        .map_err(pg_group_err)?;

    let window_cutoff = rule
        .enable_time_window
        .then(|| now - Duration::minutes(rule.time_window_minutes.max(1)));

    // 6a. Find matching open episode (resolved judged by state order, never raw flag alone).
    let candidates = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "{state_col}" AS "stateId",
                  COALESCE("{last_col}", "createdAt") AS "lastActivity",
                  "resolvedAt", "titleTemplate", "descriptionTemplate", "{sev_col}" AS "sevId",
                  COALESCE("isPrivate", FALSE) AS "isPrivate"
           FROM "{ep_table}"
           WHERE "projectId" = $1
             AND "{rule_col}" = $2
             AND "groupingKey" = ANY($3::text[])
             AND "deletedAt" IS NULL
           ORDER BY COALESCE("{last_col}", "createdAt") DESC, "createdAt" DESC"#,
        state_col = meta.ep_state_col,
        last_col = meta.ep_last_added_col,
        sev_col = meta.sev_col,
        ep_table = meta.ep_table,
        rule_col = meta.ep_rule_col,
    )))
    .bind(project_id)
    .bind(rule.id)
    .bind(&match_keys)
    .fetch_all(&mut *tx)
    .await
    .map_err(pg_group_err)?;

    type EpisodeCandidate = (Uuid, Option<String>, Option<String>, Option<Uuid>);
    let mut active_ep: Option<EpisodeCandidate> = None;
    let mut reopen_ep: Option<EpisodeCandidate> = None;
    let reopen_cutoff = (rule.enable_reopen_window && rule.reopen_window_minutes > 0)
        .then(|| now - Duration::minutes(rule.reopen_window_minutes));

    for row in &candidates {
        let ep_id: Uuid = row.try_get("_id").map_err(pg_group_err)?;
        let ep_state_id: Option<Uuid> = row.try_get("stateId").ok().flatten();
        let last_activity: DateTime<Utc> = row.try_get("lastActivity").unwrap_or(now);
        let resolved_at: Option<DateTime<Utc>> = row.try_get("resolvedAt").ok().flatten();
        let title_tpl: Option<String> = row.try_get("titleTemplate").ok().flatten();
        let desc_tpl: Option<String> = row.try_get("descriptionTemplate").ok().flatten();
        let ep_sev: Option<Uuid> = row.try_get("sevId").ok().flatten();

        let is_resolved = resolved_at.is_some()
            || ep_state_id.is_some_and(|sid| is_resolved_among(&states, &sid.to_string()));

        if !is_resolved {
            if window_cutoff.is_none_or(|cutoff| last_activity >= cutoff) && active_ep.is_none() {
                active_ep = Some((ep_id, title_tpl, desc_tpl, ep_sev));
            }
        } else if let Some(rcut) = reopen_cutoff {
            let effective_resolved_at = resolved_at.unwrap_or(last_activity);
            if effective_resolved_at >= rcut && reopen_ep.is_none() {
                reopen_ep = Some((ep_id, title_tpl, desc_tpl, ep_sev));
            }
        }
    }

    if let Some((ep_id, title_tpl, desc_tpl, ep_sev)) = active_ep {
        let added = attach_members_in_tx(
            &mut tx,
            meta,
            project_id,
            ep_id,
            &[record_id],
            &[rec_extra.severity_id],
            ep_sev,
            title_tpl.as_deref(),
            desc_tpl.as_deref(),
            now,
            MembersAddedBy {
                rule_id: rule.id,
                are_owners_told: false,
            },
        )
        .await?;
        let flapping = if kind == EpisodeKind::Alert && rule.enable_flapping_detection {
            evaluate_pg_alert_flapping_in_tx(&mut tx, ep_id, rule, now).await?
        } else {
            EpisodeFlapping::default()
        };
        tx.commit().await.map_err(pg_group_err)?;
        announce_members(service, pool, meta, project_id, ep_id, &added).await;
        tell_flapping(service, project_id, ep_id, rule, flapping).await;
        return Ok((
            GroupingOutcome::AddedToExistingEpisode {
                episode_id: ep_id.to_string(),
                rule_id: rule.id.to_string(),
            },
            rule.suppress_alert_notifications,
        ));
    }

    // 6b. Reopen recently resolved matching episode if within reopenWindowMinutes: the record goes
    //     in first, under the lock, and the episode is reopened only once it is in it, through
    //     its state timeline (`reopen_episode`), so no episode is left open without the record
    //     that reopened it (Node's `EpisodeMembershipLock`, #13596).
    if let Some((ep_id, title_tpl, desc_tpl, ep_sev)) = reopen_ep {
        let added = attach_members_in_tx(
            &mut tx,
            meta,
            project_id,
            ep_id,
            &[record_id],
            &[rec_extra.severity_id],
            ep_sev,
            title_tpl.as_deref(),
            desc_tpl.as_deref(),
            now,
            MembersAddedBy {
                rule_id: rule.id,
                are_owners_told: false,
            },
        )
        .await?;

        // An alert episode that flaps, or starts to with this alert, is reopened without telling
        // its owners again (`shouldDampenReopenNotification`).
        let flapping = if kind == EpisodeKind::Alert && rule.enable_flapping_detection {
            evaluate_pg_alert_flapping_in_tx(&mut tx, ep_id, rule, now).await?
        } else {
            EpisodeFlapping::default()
        };

        tx.commit().await.map_err(pg_group_err)?;
        announce_members(service, pool, meta, project_id, ep_id, &added).await;
        let created_state_id = states
            .iter()
            .find(|s| s.is_created_state)
            .and_then(|s| Uuid::parse_str(&s.id).ok());
        // Already in it, the record reopens nothing (`addIncidentToEpisode` refused).
        if let (Some(created_state_id), false) = (created_state_id, added.is_empty()) {
            reopen_episode(
                service,
                pool,
                meta,
                project_id,
                ep_id,
                created_state_id,
                !flapping.is_flapping,
            )
            .await;
        }
        tell_flapping(service, project_id, ep_id, rule, flapping).await;
        return Ok((
            GroupingOutcome::ReopenedEpisode {
                episode_id: ep_id.to_string(),
                rule_id: rule.id.to_string(),
                is_flapping: flapping.is_flapping,
            },
            rule.suppress_alert_notifications,
        ));
    }

    // 6c. DB-backed waiting buffer when minimumCount > 1 (`groupingWaitKey`).
    let min_count = if rule.enable_minimum_count {
        rule.minimum_count.max(1)
    } else {
        1
    };

    let (records_to_group, severities_to_group, any_private, first_record_info) = if min_count > 1 {
        let wait_key = EpisodeGroupingKey::fit_to_column(&format!("wait:{}:{store_key}", rule.id));
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{rec_table}"
               SET "groupingWaitKey" = $2, "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            rec_table = meta.rec_table,
        )))
        .bind(record_id)
        .bind(&wait_key)
        .execute(&mut *tx)
        .await
        .map_err(pg_group_err)?;

        let waiting_rows = if let Some(cutoff) = window_cutoff {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"SELECT "_id", "title", "description", "{sev_col}" AS "sevId",
                          COALESCE("isPrivate", FALSE) AS "isPrivate"
                   FROM "{rec_table}"
                   WHERE "projectId" = $1
                     AND "groupingWaitKey" = $2
                     AND "{ep_col}" IS NULL
                     AND "deletedAt" IS NULL
                     AND "createdAt" >= $3
                   ORDER BY "createdAt" ASC, "_id" ASC"#,
                sev_col = meta.sev_col,
                rec_table = meta.rec_table,
                ep_col = meta.ep_col,
            )))
            .bind(project_id)
            .bind(&wait_key)
            .bind(cutoff)
            .fetch_all(&mut *tx)
            .await
            .map_err(pg_group_err)?
        } else {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"SELECT "_id", "title", "description", "{sev_col}" AS "sevId",
                          COALESCE("isPrivate", FALSE) AS "isPrivate"
                   FROM "{rec_table}"
                   WHERE "projectId" = $1
                     AND "groupingWaitKey" = $2
                     AND "{ep_col}" IS NULL
                     AND "deletedAt" IS NULL
                   ORDER BY "createdAt" ASC, "_id" ASC"#,
                sev_col = meta.sev_col,
                rec_table = meta.rec_table,
                ep_col = meta.ep_col,
            )))
            .bind(project_id)
            .bind(&wait_key)
            .fetch_all(&mut *tx)
            .await
            .map_err(pg_group_err)?
        };

        if waiting_rows.len() < min_count {
            tx.commit().await.map_err(pg_group_err)?;
            return Ok((
                GroupingOutcome::WaitingForMinimumCount {
                    rule_id: rule.id.to_string(),
                    buffered_count: waiting_rows.len(),
                    minimum_count: min_count,
                },
                rule.suppress_alert_notifications,
            ));
        }

        let mut ids = Vec::with_capacity(waiting_rows.len());
        let mut sevs = Vec::with_capacity(waiting_rows.len());
        let mut any_priv = rec_extra.is_private;
        let mut first_title = subject.title.clone();
        let mut first_desc = rec_extra.description.clone();
        for (idx, wrow) in waiting_rows.iter().enumerate() {
            let wid: Uuid = wrow.try_get("_id").map_err(pg_group_err)?;
            let wsev: Option<Uuid> = wrow.try_get("sevId").ok().flatten();
            let wpriv: bool = wrow.try_get("isPrivate").unwrap_or(false);
            any_priv = any_priv || wpriv;
            if idx == 0 {
                first_title = wrow
                    .try_get("title")
                    .unwrap_or_else(|_| subject.title.clone());
                first_desc = wrow.try_get("description").ok().flatten();
            }
            ids.push(wid);
            sevs.push(wsev);
        }
        (ids, sevs, any_priv, (first_title, first_desc))
    } else {
        (
            vec![record_id],
            vec![rec_extra.severity_id],
            rec_extra.is_private,
            (subject.title.clone(), rec_extra.description.clone()),
        )
    };

    // 6d. Allocate episode number & create new episode with all rule settings.
    let num_row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "Project"
           SET "{counter}" = GREATEST(COALESCE("{counter}", 0) + 1, COALESCE("{start_at}", 0))
           WHERE "_id" = $1
           RETURNING "{counter}" AS "counter", "{prefix}" AS "prefix""#,
        counter = meta.counter_col,
        start_at = meta.starts_at_col,
        prefix = meta.prefix_col,
    )))
    .bind(project_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(pg_group_err)?;
    let ep_num: i32 = num_row.try_get("counter").map_err(pg_group_err)?;
    let ep_prefix: Option<String> = num_row
        .try_get::<Option<String>, _>("prefix")
        .ok()
        .flatten()
        .filter(|s| !s.is_empty());
    let ep_num_with_prefix =
        NumberPrefixUtil::format_number(ep_prefix.as_deref(), i64::from(ep_num));

    let created_state_id = states
        .iter()
        .find(|s| s.is_created_state)
        .and_then(|s| Uuid::parse_str(&s.id).ok())
        .ok_or_else(|| {
            DomainError::BadData("Created state not found for this project.".to_string())
        })?;

    let highest_sev = highest_severity_in_tx(&mut tx, meta.sev_table, &severities_to_group).await?;

    let template_rec = GroupableRecord {
        id: record_id.to_string(),
        project_id: project_id.to_string(),
        kind,
        title: first_record_info.0.clone(),
        description: first_record_info.1.clone(),
        is_private: any_private,
        monitor_id: subject.monitors.first().map(|m| m.id.to_string()),
        monitor_name: rec_extra.monitor_name.clone(),
        severity_id: rec_extra.severity_id.map(|u| u.to_string()),
        severity_name: rec_extra.severity_name.clone(),
        label_ids: subject.label_ids.iter().map(Uuid::to_string).collect(),
        service_ids: rec_extra
            .connected_service_ids
            .iter()
            .map(Uuid::to_string)
            .collect(),
        affected_resource_id: rec_extra.affected_resource_key.clone(),
        series_fingerprint: rec_extra.series_fingerprint.clone(),
        created_at: now,
    };

    let member_count = records_to_group.len();
    let (title_template, ep_title) = if any_private {
        (None, format!("Episode {ep_num_with_prefix}"))
    } else if let Some(raw_tpl) = rule
        .episode_title_template
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let prepared = EpisodeTemplateVariables::prepare_template(raw_tpl, &template_rec);
        let rendered = EpisodeTemplateVariables::render_with_count(&prepared, kind, member_count);
        let final_title = if rendered.is_empty() {
            EpisodeTemplateVariables::fit_episode_title(&first_record_info.0)
        } else {
            EpisodeTemplateVariables::fit_episode_title(&rendered)
        };
        (Some(prepared), final_title)
    } else {
        (
            None,
            EpisodeTemplateVariables::fit_episode_title(&first_record_info.0),
        )
    };

    let (desc_template, ep_desc) = if any_private {
        (None, None)
    } else if let Some(raw_tpl) = rule
        .episode_description_template
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let prepared = EpisodeTemplateVariables::prepare_template(raw_tpl, &template_rec);
        let rendered = EpisodeTemplateVariables::render_with_count(&prepared, kind, member_count);
        (Some(prepared), Some(rendered))
    } else {
        (None, first_record_info.1.clone())
    };

    let new_episode_id = Uuid::new_v4();
    let count_i32 = i32::try_from(member_count).unwrap_or(1);
    let handed_over = RuleHandOver::read(&mut tx, project_id, rule).await?;

    match kind {
        EpisodeKind::Incident => {
            let visible = rule.show_episode_on_status_page && !any_private;
            let notif_status = if visible { "Pending" } else { "Skipped" };
            sqlx::query(
                r#"INSERT INTO "IncidentEpisode"
                   ("_id", "version", "projectId", "title", "description",
                    "titleTemplate", "descriptionTemplate",
                    "episodeNumber", "episodeNumberWithPrefix",
                    "currentIncidentStateId", "incidentSeverityId",
                    "incidentGroupingRuleId", "groupingKey",
                    "assignedToUserId", "assignedToTeamId",
                    "incidentCount", "lastIncidentAddedAt", "declaredAt",
                    "isManuallyCreated", "isPrivate", "isVisibleOnStatusPage",
                    "shouldStatusPageSubscribersBeNotifiedOnEpisodeCreated",
                    "subscriberNotificationStatusOnEpisodeCreated",
                    "isOwnerNotifiedOfEpisodeCreation", "isOnCallPolicyExecuted",
                    "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12,
                           $13, $14, $15, $16, $16, FALSE, $17, $18, $18, $19,
                           FALSE, FALSE, 'System', $16, $16)"#,
            )
            .bind(new_episode_id)
            .bind(project_id)
            .bind(&ep_title)
            .bind(&ep_desc)
            .bind(&title_template)
            .bind(&desc_template)
            .bind(ep_num)
            .bind(&ep_num_with_prefix)
            .bind(created_state_id)
            .bind(highest_sev)
            .bind(rule.id)
            .bind(&store_key)
            .bind(handed_over.assignee_user_id)
            .bind(handed_over.assignee_team_id)
            .bind(count_i32)
            .bind(now)
            .bind(any_private)
            .bind(visible)
            .bind(notif_status)
            .execute(&mut *tx)
            .await
            .map_err(pg_group_err)?;
        }
        EpisodeKind::Alert => {
            sqlx::query(
                r#"INSERT INTO "AlertEpisode"
                   ("_id", "version", "projectId", "title", "description",
                    "titleTemplate", "descriptionTemplate",
                    "episodeNumber", "episodeNumberWithPrefix",
                    "currentAlertStateId", "alertSeverityId",
                    "alertGroupingRuleId", "groupingKey",
                    "assignedToUserId", "assignedToTeamId",
                    "alertCount", "lastAlertAddedAt",
                    "isManuallyCreated", "isPrivate",
                    "isOwnerNotifiedOfEpisodeCreation", "isOnCallPolicyExecuted",
                    "isFlapping", "reopenCount",
                    "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12,
                           $13, $14, $15, $16, FALSE, $17, FALSE, FALSE, FALSE, 0,
                           'System', $16, $16)"#,
            )
            .bind(new_episode_id)
            .bind(project_id)
            .bind(&ep_title)
            .bind(&ep_desc)
            .bind(&title_template)
            .bind(&desc_template)
            .bind(ep_num)
            .bind(&ep_num_with_prefix)
            .bind(created_state_id)
            .bind(highest_sev)
            .bind(rule.id)
            .bind(&store_key)
            .bind(handed_over.assignee_user_id)
            .bind(handed_over.assignee_team_id)
            .bind(count_i32)
            .bind(now)
            .bind(any_private)
            .execute(&mut *tx)
            .await
            .map_err(pg_group_err)?;
        }
    }

    // The rule's episode labels and on-call policies, the project's own.
    copy_rule_relations_to_episode_in_tx(&mut tx, kind, new_episode_id, &handed_over).await?;

    // Attach all records & clear groupingWaitKey.
    let added = attach_members_in_tx(
        &mut tx,
        meta,
        project_id,
        new_episode_id,
        &records_to_group,
        &severities_to_group,
        highest_sev,
        title_template.as_deref(),
        desc_template.as_deref(),
        now,
        // Its owners are told of the episode, not of each record it opened with.
        MembersAddedBy {
            rule_id: rule.id,
            are_owners_told: true,
        },
    )
    .await?;

    tx.commit().await.map_err(pg_group_err)?;

    // As Node's create of the episode: its first state, the rule's Episode Owners, its entry, its
    // label, owner and on-call rules and its follow-up job, through its hooks; then its records.
    let created_entry = created_by_rule_entry(
        kind,
        rule,
        &raw_node_key,
        &subject.title,
        rec_extra.is_private,
    );
    let mut create_by = CreateBy::new(PgRow::new(), InteractionProps::root());
    create_by.misc_data_props = handed_over.misc_data_props(&created_entry);
    announce(service, meta.ep_table, new_episode_id, create_by).await;
    announce_members(service, pool, meta, project_id, new_episode_id, &added).await;

    Ok((
        GroupingOutcome::CreatedEpisode {
            episode_id: new_episode_id.to_string(),
            rule_id: rule.id.to_string(),
            member_count,
        },
        rule.suppress_alert_notifications,
    ))
}

/// Runs Node-parity episode grouping against PostgreSQL for a newly created `Incident` or `Alert`
/// (`#14089`, `#14419` F7).
pub async fn group_record_in_postgres(
    service: &PgService,
    pool: &PgPool,
    encryption_secret: &str,
    kind: EpisodeKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<GroupingOutcome, DomainError> {
    let (outcome, _) = group_record_in_postgres_with_options(
        service,
        pool,
        encryption_secret,
        kind,
        project_id,
        record_id,
    )
    .await?;
    Ok(outcome)
}

#[derive(Debug, Clone, Copy)]
struct PgEpisodeMeta {
    kind: EpisodeKind,
    ep_table: &'static str,
    member_table: &'static str,
    rec_table: &'static str,
    state_table: &'static str,
    sev_table: &'static str,
    ep_timeline_table: &'static str,
    ep_col: &'static str,
    rec_col: &'static str,
    ep_state_col: &'static str,
    sev_col: &'static str,
    ep_rule_col: &'static str,
    ep_count_col: &'static str,
    ep_last_added_col: &'static str,
    all_resolved_col: &'static str,
    limit_one_col: &'static str,
    counter_col: &'static str,
    starts_at_col: &'static str,
    prefix_col: &'static str,
}

impl PgEpisodeMeta {
    const fn for_kind(kind: EpisodeKind) -> Self {
        match kind {
            EpisodeKind::Incident => Self {
                kind,
                ep_table: "IncidentEpisode",
                member_table: "IncidentEpisodeMember",
                rec_table: "Incident",
                state_table: "IncidentState",
                sev_table: "IncidentSeverity",
                ep_timeline_table: "IncidentEpisodeStateTimeline",
                ep_col: "incidentEpisodeId",
                rec_col: "incidentId",
                ep_state_col: "currentIncidentStateId",
                sev_col: "incidentSeverityId",
                ep_rule_col: "incidentGroupingRuleId",
                ep_count_col: "incidentCount",
                ep_last_added_col: "lastIncidentAddedAt",
                all_resolved_col: "allIncidentsResolvedAt",
                limit_one_col: "limitIncidentsToOneEpisode",
                counter_col: "incidentEpisodeCounter",
                starts_at_col: "incidentEpisodeNumbersStartAt",
                prefix_col: "incidentEpisodeNumberPrefix",
            },
            EpisodeKind::Alert => Self {
                kind,
                ep_table: "AlertEpisode",
                member_table: "AlertEpisodeMember",
                rec_table: "Alert",
                state_table: "AlertState",
                sev_table: "AlertSeverity",
                ep_timeline_table: "AlertEpisodeStateTimeline",
                ep_col: "alertEpisodeId",
                rec_col: "alertId",
                ep_state_col: "currentAlertStateId",
                sev_col: "alertSeverityId",
                ep_rule_col: "alertGroupingRuleId",
                ep_count_col: "alertCount",
                ep_last_added_col: "lastAlertAddedAt",
                all_resolved_col: "allAlertsResolvedAt",
                limit_one_col: "limitAlertsToOneEpisode",
                counter_col: "alertEpisodeCounter",
                starts_at_col: "alertEpisodeNumbersStartAt",
                prefix_col: "alertEpisodeNumberPrefix",
            },
        }
    }
}

#[derive(Debug, Clone)]
struct PgGroupingRule {
    id: Uuid,
    name: Option<String>,
    filter: LegacyRuleFilter,
    group_by_monitor: bool,
    group_by_severity: bool,
    group_by_title: bool,
    group_by_labels: bool,
    group_by_monitor_labels: bool,
    group_by_connected_services: bool,
    group_by_affected_resource: bool,
    group_by_series_fingerprint: bool,
    enable_time_window: bool,
    time_window_minutes: i64,
    /// The window as the rule stores it, which its episode's entry names.
    time_window_minutes_stored: Option<i64>,
    enable_minimum_count: bool,
    minimum_count: usize,
    enable_reopen_window: bool,
    reopen_window_minutes: i64,
    enable_flapping_detection: bool,
    flapping_threshold: usize,
    flapping_window_minutes: i64,
    flapping_cooldown_minutes: i64,
    episode_title_template: Option<String>,
    episode_description_template: Option<String>,
    default_assign_to_user_id: Option<Uuid>,
    default_assign_to_team_id: Option<Uuid>,
    suppress_alert_notifications: bool,
    show_episode_on_status_page: bool,
    episode_label_ids: Vec<Uuid>,
    episode_owner_user_ids: Vec<Uuid>,
    episode_owner_team_ids: Vec<Uuid>,
    on_call_policy_ids: Vec<Uuid>,
}

#[derive(Debug, Clone)]
struct PgRecordGroupingExtra {
    description: Option<String>,
    is_private: bool,
    severity_id: Option<Uuid>,
    severity_name: Option<String>,
    monitor_name: Option<String>,
    series_fingerprint: Option<String>,
    connected_service_ids: Vec<Uuid>,
    affected_resource_key: Option<String>,
}

fn pg_group_err(err: sqlx::Error) -> DomainError {
    tracing::error!(error = %err, "grouping: database error");
    DomainError::ServiceUnavailable(crate::pg::STORE_UNAVAILABLE_MESSAGE.to_string())
}

async fn load_pg_join_map(
    pool: &PgPool,
    table: &str,
    rule_col: &str,
    target_col: &str,
    rule_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<Uuid>>, DomainError> {
    if rule_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{rule_col}", "{target_col}" FROM "{table}" WHERE "{rule_col}" = ANY($1::uuid[])"#
    )))
    .bind(rule_ids)
    .fetch_all(pool)
    .await
    .map_err(pg_group_err)?;
    let mut out: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (rid, tid) in rows {
        let entry = out.entry(rid).or_default();
        if !entry.contains(&tid) {
            entry.push(tid);
        }
    }
    Ok(out)
}

async fn load_pg_grouping_rules(
    pool: &PgPool,
    kind: EpisodeKind,
    project_id: Uuid,
) -> Result<Vec<PgGroupingRule>, DomainError> {
    let rows = match kind {
        EpisodeKind::Incident => sqlx::query(
            r#"SELECT "_id", "name", "priority", "criteria", "matchCriteria",
                      "incidentTitlePattern" AS "titlePattern",
                      "incidentDescriptionPattern" AS "descriptionPattern",
                      "monitorNamePattern", "monitorDescriptionPattern",
                      NULL::text AS "monitorType",
                      COALESCE("groupByMonitor", FALSE) AS "groupByMonitor",
                      COALESCE("groupBySeverity", FALSE) AS "groupBySeverity",
                      COALESCE("groupByIncidentTitle", FALSE) AS "groupByTitle",
                      COALESCE("groupByIncidentLabels", FALSE) AS "groupByLabels",
                      COALESCE("groupByMonitorLabels", FALSE) AS "groupByMonitorLabels",
                      COALESCE("groupByConnectedServices", FALSE) AS "groupByConnectedServices",
                      COALESCE("groupByAffectedResource", FALSE) AS "groupByAffectedResource",
                      FALSE AS "groupBySeriesFingerprint",
                      COALESCE("enableTimeWindow", FALSE) AS "enableTimeWindow",
                      COALESCE("timeWindowMinutes", 60)::int AS "timeWindowMinutes",
                      "timeWindowMinutes"::bigint AS "timeWindowMinutesStored",
                      COALESCE("enableMinimumIncidentCount", FALSE) AS "enableMinCount",
                      COALESCE("minimumIncidentCount", 1)::int AS "minCount",
                      COALESCE("enableReopenWindow", FALSE) AS "enableReopenWindow",
                      COALESCE("reopenWindowMinutes", 0)::int AS "reopenWindowMinutes",
                      FALSE AS "enableFlapping",
                      3::int AS "flappingThreshold",
                      15::int AS "flappingWindow",
                      15::int AS "flappingCooldown",
                      "episodeTitleTemplate", "episodeDescriptionTemplate",
                      "defaultAssignToUserId", "defaultAssignToTeamId",
                      FALSE AS "suppressAlertNotifications",
                      COALESCE("showEpisodeOnStatusPage", FALSE) AS "showEpisodeOnStatusPage"
               FROM "IncidentGroupingRule"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isEnabled", TRUE) = TRUE
               ORDER BY "priority" ASC, "_id" ASC"#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(pg_group_err)?,
        EpisodeKind::Alert => sqlx::query(
            r#"SELECT "_id", "name", "priority", "criteria", "matchCriteria",
                      "alertTitlePattern" AS "titlePattern",
                      "alertDescriptionPattern" AS "descriptionPattern",
                      "monitorNamePattern", "monitorDescriptionPattern",
                      "monitorType",
                      COALESCE("groupByMonitor", FALSE) AS "groupByMonitor",
                      COALESCE("groupBySeverity", FALSE) AS "groupBySeverity",
                      COALESCE("groupByAlertTitle", FALSE) AS "groupByTitle",
                      COALESCE("groupByAlertLabels", FALSE) AS "groupByLabels",
                      COALESCE("groupByMonitorLabels", FALSE) AS "groupByMonitorLabels",
                      COALESCE("groupByConnectedServices", FALSE) AS "groupByConnectedServices",
                      COALESCE("groupByAffectedResource", FALSE) AS "groupByAffectedResource",
                      COALESCE("groupBySeriesFingerprint", FALSE) AS "groupBySeriesFingerprint",
                      COALESCE("enableTimeWindow", FALSE) AS "enableTimeWindow",
                      COALESCE("timeWindowMinutes", 60)::int AS "timeWindowMinutes",
                      "timeWindowMinutes"::bigint AS "timeWindowMinutesStored",
                      COALESCE("enableMinimumAlertCount", FALSE) AS "enableMinCount",
                      COALESCE("minimumAlertCount", 1)::int AS "minCount",
                      COALESCE("enableReopenWindow", FALSE) AS "enableReopenWindow",
                      COALESCE("reopenWindowMinutes", 0)::int AS "reopenWindowMinutes",
                      COALESCE("enableFlappingDetection", FALSE) AS "enableFlapping",
                      COALESCE("flappingAlertCountThreshold", 3)::int AS "flappingThreshold",
                      COALESCE("flappingWindowMinutes", 15)::int AS "flappingWindow",
                      COALESCE("flappingCooldownMinutes", 15)::int AS "flappingCooldown",
                      "episodeTitleTemplate", "episodeDescriptionTemplate",
                      "defaultAssignToUserId", "defaultAssignToTeamId",
                      COALESCE("suppressAlertNotifications", FALSE) AS "suppressAlertNotifications",
                      FALSE AS "showEpisodeOnStatusPage"
               FROM "AlertGroupingRule"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isEnabled", TRUE) = TRUE
               ORDER BY "priority" ASC, "_id" ASC"#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(pg_group_err)?,
    };

    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let mut rule_ids = Vec::with_capacity(rows.len());
    for row in &rows {
        rule_ids.push(row.try_get::<Uuid, _>("_id").map_err(pg_group_err)?);
    }

    let (
        rule_fk,
        sev_tbl,
        sev_col,
        lbl_tbl,
        mon_tbl,
        mlbl_tbl,
        ep_lbl_tbl,
        ep_user_tbl,
        ep_team_tbl,
        pol_tbl,
    ) = match kind {
        EpisodeKind::Incident => (
            "incidentGroupingRuleId",
            "IncidentGroupingRuleIncidentSeverity",
            "incidentSeverityId",
            "IncidentGroupingRuleIncidentLabel",
            "IncidentGroupingRuleMonitor",
            "IncidentGroupingRuleMonitorLabel",
            "IncidentGroupingRuleEpisodeLabel",
            "IncidentGroupingRuleEpisodeOwnerUser",
            "IncidentGroupingRuleEpisodeOwnerTeam",
            "IncidentGroupingRuleOnCallDutyPolicy",
        ),
        EpisodeKind::Alert => (
            "alertGroupingRuleId",
            "AlertGroupingRuleAlertSeverity",
            "alertSeverityId",
            "AlertGroupingRuleAlertLabel",
            "AlertGroupingRuleMonitor",
            "AlertGroupingRuleMonitorLabel",
            "AlertGroupingRuleEpisodeLabel",
            "AlertGroupingRuleEpisodeOwnerUser",
            "AlertGroupingRuleEpisodeOwnerTeam",
            "AlertGroupingRuleOnCallDutyPolicy",
        ),
    };

    let sevs = load_pg_join_map(pool, sev_tbl, rule_fk, sev_col, &rule_ids).await?;
    let lbls = load_pg_join_map(pool, lbl_tbl, rule_fk, "labelId", &rule_ids).await?;
    let mons = load_pg_join_map(pool, mon_tbl, rule_fk, "monitorId", &rule_ids).await?;
    let mlbls = load_pg_join_map(pool, mlbl_tbl, rule_fk, "labelId", &rule_ids).await?;
    let ep_lbls = load_pg_join_map(pool, ep_lbl_tbl, rule_fk, "labelId", &rule_ids).await?;
    let ep_users = load_pg_join_map(pool, ep_user_tbl, rule_fk, "userId", &rule_ids).await?;
    let ep_teams = load_pg_join_map(pool, ep_team_tbl, rule_fk, "teamId", &rule_ids).await?;
    let policies =
        load_pg_join_map(pool, pol_tbl, rule_fk, "onCallDutyPolicyId", &rule_ids).await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(pg_group_err)?;
        let criteria: Option<Value> = row
            .try_get::<Option<Value>, _>("criteria")
            .ok()
            .flatten()
            .or_else(|| {
                row.try_get::<Option<Value>, _>("matchCriteria")
                    .ok()
                    .flatten()
            });
        let min_count_i32: i32 = row.try_get("minCount").unwrap_or(1);
        let flap_thresh_i32: i32 = row.try_get("flappingThreshold").unwrap_or(3);
        let filter = LegacyRuleFilter {
            criteria,
            severity_ids: sevs
                .get(&id)
                .map(|v| v.iter().copied().collect())
                .unwrap_or_default(),
            monitor_ids: mons
                .get(&id)
                .map(|v| v.iter().copied().collect())
                .unwrap_or_default(),
            label_ids: lbls
                .get(&id)
                .map(|v| v.iter().copied().collect())
                .unwrap_or_default(),
            monitor_label_ids: mlbls
                .get(&id)
                .map(|v| v.iter().copied().collect())
                .unwrap_or_default(),
            creator_team_ids: HashSet::new(),
            owning_team_ids: HashSet::new(),
            title_pattern: row.try_get("titlePattern").ok().flatten(),
            description_pattern: row.try_get("descriptionPattern").ok().flatten(),
            monitor_name_pattern: row.try_get("monitorNamePattern").ok().flatten(),
            monitor_description_pattern: row.try_get("monitorDescriptionPattern").ok().flatten(),
            monitor_type: row.try_get("monitorType").ok().flatten(),
        };
        out.push(PgGroupingRule {
            id,
            name: row.try_get("name").ok().flatten(),
            filter,
            group_by_monitor: row.try_get("groupByMonitor").unwrap_or(false),
            group_by_severity: row.try_get("groupBySeverity").unwrap_or(false),
            group_by_title: row.try_get("groupByTitle").unwrap_or(false),
            group_by_labels: row.try_get("groupByLabels").unwrap_or(false),
            group_by_monitor_labels: row.try_get("groupByMonitorLabels").unwrap_or(false),
            group_by_connected_services: row.try_get("groupByConnectedServices").unwrap_or(false),
            group_by_affected_resource: row.try_get("groupByAffectedResource").unwrap_or(false),
            group_by_series_fingerprint: row.try_get("groupBySeriesFingerprint").unwrap_or(false),
            enable_time_window: row.try_get("enableTimeWindow").unwrap_or(false),
            time_window_minutes: i64::from(
                row.try_get::<i32, _>("timeWindowMinutes").unwrap_or(60),
            ),
            time_window_minutes_stored: row.try_get("timeWindowMinutesStored").ok().flatten(),
            enable_minimum_count: row.try_get("enableMinCount").unwrap_or(false),
            minimum_count: usize::try_from(min_count_i32.max(1)).unwrap_or(1),
            enable_reopen_window: row.try_get("enableReopenWindow").unwrap_or(false),
            reopen_window_minutes: i64::from(
                row.try_get::<i32, _>("reopenWindowMinutes").unwrap_or(0),
            ),
            enable_flapping_detection: row.try_get("enableFlapping").unwrap_or(false),
            flapping_threshold: usize::try_from(flap_thresh_i32.max(1)).unwrap_or(3),
            flapping_window_minutes: i64::from(
                row.try_get::<i32, _>("flappingWindow").unwrap_or(15).max(1),
            ),
            flapping_cooldown_minutes: i64::from(
                row.try_get::<i32, _>("flappingCooldown")
                    .unwrap_or(15)
                    .max(1),
            ),
            episode_title_template: row.try_get("episodeTitleTemplate").ok().flatten(),
            episode_description_template: row.try_get("episodeDescriptionTemplate").ok().flatten(),
            default_assign_to_user_id: row.try_get("defaultAssignToUserId").ok().flatten(),
            default_assign_to_team_id: row.try_get("defaultAssignToTeamId").ok().flatten(),
            suppress_alert_notifications: row
                .try_get("suppressAlertNotifications")
                .unwrap_or(false),
            show_episode_on_status_page: row.try_get("showEpisodeOnStatusPage").unwrap_or(false),
            episode_label_ids: ep_lbls.get(&id).cloned().unwrap_or_default(),
            episode_owner_user_ids: ep_users.get(&id).cloned().unwrap_or_default(),
            episode_owner_team_ids: ep_teams.get(&id).cloned().unwrap_or_default(),
            on_call_policy_ids: policies.get(&id).cloned().unwrap_or_default(),
        });
    }
    Ok(out)
}

async fn load_pg_record_grouping_extra(
    pool: &PgPool,
    kind: EpisodeKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Option<PgRecordGroupingExtra>, DomainError> {
    match kind {
        EpisodeKind::Incident => {
            let row = sqlx::query(
                r#"SELECT i."description", COALESCE(i."isPrivate", FALSE) AS "isPrivate",
                          i."incidentSeverityId", sev."name" AS "severityName",
                          i."seriesFingerprint"
                   FROM "Incident" i
                   LEFT JOIN "IncidentSeverity" sev
                     ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
                   WHERE i."_id" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL"#,
            )
            .bind(record_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .map_err(pg_group_err)?;
            let Some(row) = row else {
                return Ok(None);
            };
            let monitor_name: Option<String> = sqlx::query_scalar(
                r#"SELECT m."name"
                   FROM "IncidentMonitor" im
                   JOIN "Monitor" m ON m."_id" = im."monitorId" AND m."deletedAt" IS NULL
                   WHERE im."incidentId" = $1
                   ORDER BY m."_id" ASC
                   LIMIT 1"#,
            )
            .bind(record_id)
            .fetch_optional(pool)
            .await
            .map_err(pg_group_err)?;

            let mut services: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "serviceId" FROM "IncidentService" WHERE "incidentId" = $1"#,
            )
            .bind(record_id)
            .fetch_all(pool)
            .await
            .map_err(pg_group_err)?;
            services.sort();
            services.dedup();

            let affected_resource_key =
                load_affected_resource_key(pool, "Incident", "incidentId", record_id).await?;

            Ok(Some(PgRecordGroupingExtra {
                description: row.try_get("description").ok().flatten(),
                is_private: row.try_get("isPrivate").unwrap_or(false),
                severity_id: row.try_get("incidentSeverityId").ok().flatten(),
                severity_name: row.try_get("severityName").ok().flatten(),
                monitor_name,
                series_fingerprint: row.try_get("seriesFingerprint").ok().flatten(),
                connected_service_ids: services,
                affected_resource_key,
            }))
        }
        EpisodeKind::Alert => {
            let row = sqlx::query(
                r#"SELECT a."description", COALESCE(a."isPrivate", FALSE) AS "isPrivate",
                          a."alertSeverityId", sev."name" AS "severityName",
                          m."name" AS "monitorName", a."seriesFingerprint"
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
            .map_err(pg_group_err)?;
            let Some(row) = row else {
                return Ok(None);
            };
            let mut services: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "serviceId" FROM "AlertService" WHERE "alertId" = $1"#,
            )
            .bind(record_id)
            .fetch_all(pool)
            .await
            .map_err(pg_group_err)?;
            services.sort();
            services.dedup();

            let affected_resource_key =
                load_affected_resource_key(pool, "Alert", "alertId", record_id).await?;

            Ok(Some(PgRecordGroupingExtra {
                description: row.try_get("description").ok().flatten(),
                is_private: row.try_get("isPrivate").unwrap_or(false),
                severity_id: row.try_get("alertSeverityId").ok().flatten(),
                severity_name: row.try_get("severityName").ok().flatten(),
                monitor_name: row.try_get("monitorName").ok().flatten(),
                series_fingerprint: row.try_get("seriesFingerprint").ok().flatten(),
                connected_service_ids: services,
                affected_resource_key,
            }))
        }
    }
}

async fn load_affected_resource_key(
    pool: &PgPool,
    prefix: &str,
    fk_col: &str,
    record_id: Uuid,
) -> Result<Option<String>, DomainError> {
    let tables = [
        ("host", format!("{prefix}Host"), "hostId"),
        (
            "kubernetes",
            format!("{prefix}KubernetesCluster"),
            "kubernetesClusterId",
        ),
        ("docker", format!("{prefix}DockerHost"), "dockerHostId"),
        ("podman", format!("{prefix}PodmanHost"), "podmanHostId"),
        ("service", format!("{prefix}Service"), "serviceId"),
    ];
    let mut parts: Vec<String> = Vec::new();
    for (tag, join_tbl, col) in tables {
        let mut ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{col}" FROM "{join_tbl}" WHERE "{fk_col}" = $1"#
        )))
        .bind(record_id)
        .fetch_all(pool)
        .await
        .map_err(pg_group_err)?;
        if !ids.is_empty() {
            ids.sort();
            ids.dedup();
            let joined: Vec<String> = ids.iter().map(|u| u.to_string()).collect();
            parts.push(format!("{tag}:{}", joined.join(",")));
        }
    }
    if parts.is_empty() {
        Ok(None)
    } else {
        Ok(Some(parts.join(";")))
    }
}

/// Builds Node's `buildGroupingKey`: omits absent dimensions, separates record & monitor labels,
/// and falls back from missing `seriesFingerprint` to `monitor`.
fn build_node_raw_grouping_key(
    kind: EpisodeKind,
    rule: &PgGroupingRule,
    subject: &crate::rules::RuleSubject,
    extra: &PgRecordGroupingExtra,
) -> String {
    let mut parts: Vec<String> = Vec::new();

    if rule.group_by_monitor {
        if let Some(mon) = subject.monitors.first() {
            parts.push(format!(
                "monitor:{}",
                mon.id.to_string().to_ascii_lowercase()
            ));
        }
    }
    if rule.group_by_severity {
        if let Some(sev) = subject.severity_id {
            parts.push(format!("severity:{}", sev.to_string().to_ascii_lowercase()));
        }
    }
    if rule.group_by_title && !subject.title.trim().is_empty() {
        parts.push(EpisodeGroupingKey::get_title_part(&subject.title));
    }
    if rule.group_by_labels && !subject.label_ids.is_empty() {
        let mut labels: Vec<String> = subject
            .label_ids
            .iter()
            .map(|u| u.to_string().to_ascii_lowercase())
            .collect();
        labels.sort();
        labels.dedup();
        let label_tag = match kind {
            EpisodeKind::Incident => "incidentLabels",
            EpisodeKind::Alert => "alertLabels",
        };
        parts.push(format!("{label_tag}:{}", labels.join(",")));
    }
    if rule.group_by_monitor_labels {
        let mut labels: Vec<String> = subject
            .monitors
            .iter()
            .flat_map(|m| m.label_ids.iter())
            .map(|u| u.to_string().to_ascii_lowercase())
            .collect();
        labels.sort();
        labels.dedup();
        if !labels.is_empty() {
            parts.push(format!("monitorLabels:{}", labels.join(",")));
        }
    }
    if rule.group_by_connected_services && !extra.connected_service_ids.is_empty() {
        let mut svcs: Vec<String> = extra
            .connected_service_ids
            .iter()
            .map(|u| u.to_string().to_ascii_lowercase())
            .collect();
        svcs.sort();
        svcs.dedup();
        parts.push(format!("services:{}", svcs.join(",")));
    }
    if rule.group_by_affected_resource {
        if let Some(ref res_key) = extra.affected_resource_key {
            parts.push(format!("resource:{res_key}"));
        }
    }
    if rule.group_by_series_fingerprint {
        if let Some(fp) = extra
            .series_fingerprint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(format!("series:{}", fp.to_ascii_lowercase()));
        } else if let Some(mon) = subject.monitors.first() {
            parts.push(format!(
                "monitor:{}",
                mon.id.to_string().to_ascii_lowercase()
            ));
        }
    }

    if parts.is_empty() {
        format!("rule:{}", rule.id.to_string().to_ascii_lowercase())
    } else {
        parts.join("|")
    }
}

/// Legacy compatibility key matching pre-Wave-4 `EpisodeGroupingEngine::build_raw_grouping_key`
/// so existing open episodes created under that format still receive new matching records.
fn build_legacy_compat_grouping_key(
    rule: &PgGroupingRule,
    subject: &crate::rules::RuleSubject,
    extra: &PgRecordGroupingExtra,
) -> String {
    let mut parts = vec![format!("rule:{}", rule.id.to_string().to_ascii_lowercase())];
    if rule.group_by_monitor {
        let mon = subject
            .monitors
            .first()
            .map(|m| m.id.to_string().to_ascii_lowercase())
            .unwrap_or_else(|| "none".to_string());
        parts.push(format!("monitor:{mon}"));
    }
    if rule.group_by_severity {
        let sev = subject
            .severity_id
            .map(|u| u.to_string().to_ascii_lowercase())
            .unwrap_or_else(|| "none".to_string());
        parts.push(format!("severity:{sev}"));
    }
    if rule.group_by_title {
        parts.push(EpisodeGroupingKey::get_title_part(&subject.title));
    }
    if rule.group_by_labels {
        let mut labels: Vec<String> = subject
            .label_ids
            .iter()
            .map(|u| u.to_string().to_ascii_lowercase())
            .collect();
        labels.sort();
        labels.dedup();
        parts.push(format!("labels:{}", labels.join(",")));
    }
    if rule.group_by_connected_services {
        let mut svcs: Vec<String> = extra
            .connected_service_ids
            .iter()
            .map(|u| u.to_string().to_ascii_lowercase())
            .collect();
        svcs.sort();
        svcs.dedup();
        parts.push(format!("services:{}", svcs.join(",")));
    }
    if rule.group_by_affected_resource {
        let res = extra
            .affected_resource_key
            .as_deref()
            .unwrap_or("none")
            .to_ascii_lowercase();
        parts.push(format!("resource:{res}"));
    }
    if rule.group_by_series_fingerprint {
        let fp = extra
            .series_fingerprint
            .as_deref()
            .unwrap_or("none")
            .to_ascii_lowercase();
        parts.push(format!("series:{fp}"));
    }
    parts.join("|")
}

async fn highest_severity_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    sev_table: &str,
    candidates: &[Option<Uuid>],
) -> Result<Option<Uuid>, DomainError> {
    let ids: Vec<Uuid> = candidates.iter().copied().flatten().collect();
    if ids.is_empty() {
        return Ok(None);
    }
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id"
           FROM "{sev_table}"
           WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL
           ORDER BY COALESCE("order", 1000) ASC, "createdAt" ASC
           LIMIT 1"#
    )))
    .bind(&ids)
    .fetch_optional(&mut **tx)
    .await
    .map_err(pg_group_err)
}

/// The rule that puts records in an episode, as their member rows keep it
/// (`IncidentEpisodeMemberAddedBy.Rule`, `matchedRuleId`), and whether the episode's owners are
/// told of them on their own: not of the records an episode opens with
/// (`addIncidentsGroupedByRule`).
#[derive(Debug, Clone, Copy)]
struct MembersAddedBy {
    rule_id: Uuid,
    are_owners_told: bool,
}

#[allow(clippy::too_many_arguments)]
async fn attach_members_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    meta: PgEpisodeMeta,
    project_id: Uuid,
    episode_id: Uuid,
    record_ids: &[Uuid],
    record_severities: &[Option<Uuid>],
    current_ep_sev: Option<Uuid>,
    title_template: Option<&str>,
    desc_template: Option<&str>,
    now: DateTime<Utc>,
    added_by: MembersAddedBy,
) -> Result<Vec<Uuid>, DomainError> {
    let owners_told_col = match meta.kind {
        EpisodeKind::Incident => "isOwnerNotifiedOfIncidentAdded",
        EpisodeKind::Alert => "isOwnerNotifiedOfAlertAdded",
    };
    let mut added = Vec::with_capacity(record_ids.len());
    for &rec_id in record_ids {
        let member_id: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{members}"
               ("_id", "version", "projectId", "{ep_col}", "{rec_col}", "addedAt",
                "addedBy", "matchedRuleId", "{owners_told_col}",
                "isFirstMembership", "createdByActorType", "createdAt", "updatedAt")
               SELECT $1, 1, $2, $3, $4, $5, 'rule', $6, $7,
                      NOT EXISTS (
                          SELECT 1 FROM "{members}" f
                          WHERE f."{rec_col}" = $4 AND f."deletedAt" IS NULL
                      ),
                      'System', $5, $5
               WHERE NOT EXISTS (
                   SELECT 1 FROM "{members}" m
                   WHERE m."{ep_col}" = $3 AND m."{rec_col}" = $4 AND m."deletedAt" IS NULL
               )
               RETURNING "_id""#,
            members = meta.member_table,
            ep_col = meta.ep_col,
            rec_col = meta.rec_col,
        )))
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(episode_id)
        .bind(rec_id)
        .bind(now)
        .bind(added_by.rule_id)
        .bind(added_by.are_owners_told)
        .fetch_optional(&mut **tx)
        .await
        .map_err(pg_group_err)?;
        added.extend(member_id);

        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{rec_table}"
               SET "{ep_col}" = $1,
                   "groupingWaitKey" = NULL,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $2 AND "deletedAt" IS NULL"#,
            rec_table = meta.rec_table,
            ep_col = meta.ep_col,
        )))
        .bind(episode_id)
        .bind(rec_id)
        .execute(&mut **tx)
        .await
        .map_err(pg_group_err)?;
    }

    let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT COUNT(*)::bigint
           FROM "{members}" m
           JOIN "{rec_table}" r ON r."_id" = m."{rec_col}" AND r."deletedAt" IS NULL
           WHERE m."{ep_col}" = $1 AND m."deletedAt" IS NULL"#,
        members = meta.member_table,
        rec_table = meta.rec_table,
        rec_col = meta.rec_col,
        ep_col = meta.ep_col,
    )))
    .bind(episode_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(pg_group_err)?;
    let count_i32 = i32::try_from(count.max(0)).unwrap_or(i32::MAX);
    let count_usize = usize::try_from(count.max(1)).unwrap_or(1);

    let mut all_sevs: Vec<Option<Uuid>> = record_severities.to_vec();
    all_sevs.push(current_ep_sev);
    let best_sev = highest_severity_in_tx(tx, meta.sev_table, &all_sevs).await?;

    let rendered_title = title_template
        .filter(|s| !s.trim().is_empty())
        .map(|tpl| {
            let r = EpisodeTemplateVariables::render_with_count(tpl, meta.kind, count_usize);
            EpisodeTemplateVariables::fit_episode_title(&r)
        })
        .filter(|s| !s.is_empty());
    let rendered_desc = desc_template
        .filter(|s| !s.trim().is_empty())
        .map(|tpl| EpisodeTemplateVariables::render_with_count(tpl, meta.kind, count_usize));

    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{ep_table}"
           SET "{count_col}" = $2,
               "{last_col}" = GREATEST(COALESCE("{last_col}", $3), $3),
               "{all_res_col}" = NULL,
               "{sev_col}" = COALESCE($4, "{sev_col}"),
               "title" = COALESCE($5, "title"),
               "description" = COALESCE($6, "description"),
               "updatedAt" = NOW(),
               "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        ep_table = meta.ep_table,
        count_col = meta.ep_count_col,
        last_col = meta.ep_last_added_col,
        all_res_col = meta.all_resolved_col,
        sev_col = meta.sev_col,
    )))
    .bind(episode_id)
    .bind(count_i32)
    .bind(now)
    .bind(best_sev)
    .bind(rendered_title)
    .bind(rendered_desc)
    .execute(&mut **tx)
    .await
    .map_err(pg_group_err)?;

    Ok(added)
}

/// An alert episode's flapping once a rule put an alert in it (Node's
/// `evaluateAndUpdateEpisodeFlapping`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct EpisodeFlapping {
    /// It flaps: it did already, or `flappingAlertCountThreshold` alerts joined it within
    /// `flappingWindowMinutes`.
    is_flapping: bool,
    /// It started to with this alert: how many alerts joined it within the window.
    entered_with: Option<i64>,
}

/// Evaluates an alert episode's flapping under the grouping lock, once the alert is in it: one
/// flapping already stays so; one that `flappingAlertCountThreshold` alerts joined within
/// `flappingWindowMinutes` starts to, and is marked so from now.
async fn evaluate_pg_alert_flapping_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    episode_id: Uuid,
    rule: &PgGroupingRule,
    now: DateTime<Utc>,
) -> Result<EpisodeFlapping, DomainError> {
    let was_flapping: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("isFlapping", FALSE) FROM "AlertEpisode" WHERE "_id" = $1"#,
    )
    .bind(episode_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(pg_group_err)?
    .unwrap_or(false);
    if was_flapping {
        return Ok(EpisodeFlapping {
            is_flapping: true,
            entered_with: None,
        });
    }

    let cutoff = now - Duration::minutes(rule.flapping_window_minutes.max(1));
    let recent_members: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint
           FROM "AlertEpisodeMember"
           WHERE "alertEpisodeId" = $1
             AND "deletedAt" IS NULL
             AND COALESCE("addedAt", "createdAt") >= $2"#,
    )
    .bind(episode_id)
    .bind(cutoff)
    .fetch_one(&mut **tx)
    .await
    .map_err(pg_group_err)?;

    let threshold_i64 = i64::try_from(rule.flapping_threshold.max(1)).unwrap_or(3);
    if recent_members < threshold_i64 {
        return Ok(EpisodeFlapping::default());
    }
    sqlx::query(
        r#"UPDATE "AlertEpisode"
           SET "isFlapping" = TRUE,
               "flappingDetectedAt" = $2,
               "flappingResolvedAt" = NULL,
               "updatedAt" = NOW(),
               "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(episode_id)
    .bind(now)
    .execute(&mut **tx)
    .await
    .map_err(pg_group_err)?;
    Ok(EpisodeFlapping {
        is_flapping: true,
        entered_with: Some(recent_members),
    })
}

/// The entry of an alert episode that started to flap, in Node's words: how many alerts arrived
/// how fast, and what its flapping holds back.
async fn tell_flapping(
    service: &PgService,
    project_id: Uuid,
    episode_id: Uuid,
    rule: &PgGroupingRule,
    flapping: EpisodeFlapping,
) {
    let Some(alerts) = flapping.entered_with else {
        return;
    };
    let item = AlertEpisodeFeedItem::new(
        &episode_id.to_string(),
        &project_id.to_string(),
        AlertEpisodeFeedEventType::EPISODE_UPDATED,
        format!(
            "⚠️ **Flapping detected** — {alerts} alerts arrived within {} minutes.",
            rule.flapping_window_minutes.max(1)
        ),
    )
    .more_information(format!(
        "Auto-resolve will wait at least **{} minutes** after all alerts resolve, and extra reopen notifications are dampened until this episode stabilizes.",
        rule.flapping_cooldown_minutes.max(1)
    ))
    .display_color(YELLOW_500);
    // A failure is logged by the writer, and fails no grouping.
    let _ = create_alert_episode_feed_item(service, item).await;
}

async fn copy_rule_relations_to_episode_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    kind: EpisodeKind,
    episode_id: Uuid,
    handed_over: &RuleHandOver,
) -> Result<(), DomainError> {
    let (lbl_tbl, pol_tbl, ep_col) = match kind {
        EpisodeKind::Incident => (
            "IncidentEpisodeLabel",
            "IncidentEpisodeOnCallDutyPolicy",
            "incidentEpisodeId",
        ),
        EpisodeKind::Alert => (
            "AlertEpisodeLabel",
            "AlertEpisodeOnCallDutyPolicy",
            "alertEpisodeId",
        ),
    };

    for &lid in &handed_over.label_ids {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{lbl_tbl}" ("{ep_col}", "labelId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#
        )))
        .bind(episode_id)
        .bind(lid)
        .execute(&mut **tx)
        .await
        .map_err(pg_group_err)?;
    }

    for &pid in &handed_over.on_call_policy_ids {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{pol_tbl}" ("{ep_col}", "onCallDutyPolicyId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#
        )))
        .bind(episode_id)
        .bind(pid)
        .execute(&mut **tx)
        .await
        .map_err(pg_group_err)?;
    }

    Ok(())
}

/// What a grouping rule gives the episode it opens beyond the row's own columns, kept to the
/// project's own as Node kept it (`RuleRecordScope.keepRecordsInProject`,
/// `GroupingRuleEpisodeOwners`): its episode labels and on-call policies, its Episode Owners -
/// the people it names, and its teams that are the project's - and its default assignee, only
/// while it names one of the project's teams and members. The default assignee is no owner.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct RuleHandOver {
    label_ids: Vec<Uuid>,
    on_call_policy_ids: Vec<Uuid>,
    owner_user_ids: Vec<Uuid>,
    owner_team_ids: Vec<Uuid>,
    assignee_user_id: Option<Uuid>,
    assignee_team_id: Option<Uuid>,
}

/// The key under which a create hands over what a grouping rule gives the episode
/// (`GROUPING_RULE_ADDITIONS_KEY`).
pub const GROUPING_RULE_ADDITIONS_KEY: &str = "groupingRuleAdditions";

impl RuleHandOver {
    async fn read(
        tx: &mut Transaction<'_, Postgres>,
        project_id: Uuid,
        rule: &PgGroupingRule,
    ) -> Result<Self, DomainError> {
        let assignee_team: Vec<Uuid> = rule.default_assign_to_team_id.into_iter().collect();
        let assignee_team_id = ids_in_project(tx, "Team", project_id, &assignee_team)
            .await?
            .into_iter()
            .next();
        let assignee_user_id = match rule.default_assign_to_user_id {
            Some(user_id) => {
                let is_member: bool = sqlx::query_scalar(
                    r#"SELECT EXISTS(
                           SELECT 1 FROM "TeamMember"
                           WHERE "projectId" = $1 AND "userId" = $2
                             AND COALESCE("hasAcceptedInvitation", FALSE) = TRUE
                             AND "deletedAt" IS NULL
                       )"#,
                )
                .bind(project_id)
                .bind(user_id)
                .fetch_one(&mut **tx)
                .await
                .map_err(pg_group_err)?;
                is_member.then_some(user_id)
            }
            None => None,
        };
        let mut owner_user_ids = Vec::new();
        for &user_id in &rule.episode_owner_user_ids {
            if !owner_user_ids.contains(&user_id) {
                owner_user_ids.push(user_id);
            }
        }
        Ok(Self {
            label_ids: ids_in_project(tx, "Label", project_id, &rule.episode_label_ids).await?,
            on_call_policy_ids: ids_in_project(
                tx,
                "OnCallDutyPolicy",
                project_id,
                &rule.on_call_policy_ids,
            )
            .await?,
            owner_user_ids,
            owner_team_ids: ids_in_project(tx, "Team", project_id, &rule.episode_owner_team_ids)
                .await?,
            assignee_user_id,
            assignee_team_id,
        })
    }

    /// What the episode's create carries for its hooks: the Episode Owners, told they were added
    /// as any owner is (`HandedOverOwners`), and its "Episode Created by grouping rule" entry
    /// (`GroupingRuleEpisodeAdditions`).
    fn misc_data_props(&self, created_entry: &CreatedByRuleEntry) -> Map<String, Value> {
        let mut misc = Map::new();
        if !self.owner_user_ids.is_empty() || !self.owner_team_ids.is_empty() {
            let ids = |ids: &[Uuid]| ids.iter().map(Uuid::to_string).collect::<Vec<_>>();
            misc.insert("ownerUsers".to_string(), json!(ids(&self.owner_user_ids)));
            misc.insert("ownerTeams".to_string(), json!(ids(&self.owner_team_ids)));
            misc.insert("notifyOwners".to_string(), json!(true));
        }
        misc.insert(
            GROUPING_RULE_ADDITIONS_KEY.to_string(),
            json!({
                "createdEntry": {
                    "feedInfoInMarkdown": created_entry.feed_info,
                    "moreInformationInMarkdown": created_entry.more_info,
                }
            }),
        );
        misc
    }
}

/// Those of `ids` that are live rows of `table` in the project, in their order.
async fn ids_in_project(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
    project_id: Uuid,
    ids: &[Uuid],
) -> Result<Vec<Uuid>, DomainError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let found: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "{table}"
           WHERE "_id" = ANY($1::uuid[]) AND "projectId" = $2 AND "deletedAt" IS NULL"#
    )))
    .bind(ids)
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(pg_group_err)?;
    let mut kept = Vec::new();
    for id in ids {
        if found.contains(id) && !kept.contains(id) {
            kept.push(*id);
        }
    }
    if kept.len() < ids.len() {
        tracing::warn!(
            project_id = %project_id,
            table,
            "a grouping rule names records that are not in its project; the episode it opens is not given them"
        );
    }
    Ok(kept)
}

/// The episode's "Episode Created by grouping rule" entry (`getCreatedByRuleEntry`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct CreatedByRuleEntry {
    feed_info: String,
    more_info: String,
}

/// What a private record's title reads where the new episode's feed shows its key.
const PRIVATE_INCIDENT_TITLE_GROUPING_KEY_PART: &str = "title:(private incident)";
const PRIVATE_ALERT_TITLE_GROUPING_KEY_PART: &str = "title:(private alert)";

/// The rule, its grouping key, how it groups, its window and how many records open an episode:
/// what the episode's entry says beside it, in Node's words.
fn created_by_rule_entry(
    kind: EpisodeKind,
    rule: &PgGroupingRule,
    raw_grouping_key: &str,
    title: &str,
    is_private: bool,
) -> CreatedByRuleEntry {
    let (noun, title_part, private_title_part, opening) = match kind {
        EpisodeKind::Incident => (
            "Incident",
            "Incident Title",
            PRIVATE_INCIDENT_TITLE_GROUPING_KEY_PART,
            "**Episode Created** by grouping rule **",
        ),
        EpisodeKind::Alert => (
            "Alert",
            "Alert Title",
            PRIVATE_ALERT_TITLE_GROUPING_KEY_PART,
            "🔔 **Episode Created** by grouping rule **",
        ),
    };
    let labels_part = format!("{noun} Labels");
    let mut group_by: Vec<&str> = Vec::new();
    for (is_grouped, part) in [
        (rule.group_by_monitor, "Monitor"),
        (rule.group_by_severity, "Severity"),
        (rule.group_by_title, title_part),
        (rule.group_by_labels, labels_part.as_str()),
        (rule.group_by_monitor_labels, "Monitor Labels"),
        (rule.group_by_connected_services, "Connected Services"),
        (rule.group_by_affected_resource, "Affected Resource"),
        (
            kind == EpisodeKind::Alert && rule.group_by_series_fingerprint,
            "Alert Series",
        ),
    ] {
        if is_grouped {
            group_by.push(part);
        }
    }
    let plural = noun.to_lowercase();
    let grouping = if group_by.is_empty() {
        format!("Grouping all matching {plural}s together")
    } else {
        format!("Grouping by: {}", group_by.join(", "))
    };
    // A private record's title is not the episode's to show.
    let shown_key = if is_private && rule.group_by_title && !title.is_empty() {
        raw_grouping_key.replace(
            &EpisodeGroupingKey::get_title_part(title),
            private_title_part,
        )
    } else {
        raw_grouping_key.to_string()
    };
    let rule_name = rule
        .name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or("Unnamed Rule");
    let mut more_info = FeedMarkdown::template(
        &["**Rule:** ", "\n\n**Grouping Key:** ", "\n\n**", "**"],
        &[
            MarkdownArg::Text(rule_name),
            MarkdownArg::Text(&shown_key),
            MarkdownArg::Text(&grouping),
        ],
    )
    .into_string();
    if rule.enable_time_window {
        if let Some(minutes) = rule
            .time_window_minutes_stored
            .filter(|minutes| *minutes != 0)
        {
            more_info.push_str(&format!("\n\n**Time Window:** {minutes} minutes"));
        }
    }
    let to_open = if rule.enable_minimum_count {
        rule.minimum_count.max(1)
    } else {
        1
    };
    if to_open > 1 {
        more_info.push_str(&format!(
            "\n\n**Opened once:** {to_open} matching {plural}s were ongoing"
        ));
    }
    CreatedByRuleEntry {
        feed_info: FeedMarkdown::template(&[opening, "**"], &[MarkdownArg::Text(rule_name)])
            .into_string(),
        more_info,
    }
}

/// Announces a row the engine wrote as its create would have ([`PgService::announce_create`]);
/// a failure is logged, as Node logged a failed step of a create's chain.
async fn announce(service: &PgService, table_name: &str, id: Uuid, create_by: CreateBy) {
    let Some(table) = find_table(table_name) else {
        return;
    };
    if let Err(error) = service.announce_create(table, id, create_by).await {
        tracing::error!(
            table = table_name,
            record_id = %id,
            error = %error,
            "a record the grouping engine wrote could not be announced as created"
        );
    }
}

/// The misc prop that tells a member's create its caller writes one entry for all the records it
/// added at once (`EpisodeMembersBatch`).
pub const EPISODE_MEMBERS_ADDED_TOGETHER: &str = "episodeMembersAddedTogether";

/// Announces the members the engine put in an episode as their creates would have, then queues
/// the one entry that names them all (`addIncidentsGroupedByRule`, `EpisodeMembersAddedPost`).
async fn announce_members(
    service: &PgService,
    pool: &PgPool,
    meta: PgEpisodeMeta,
    project_id: Uuid,
    episode_id: Uuid,
    member_ids: &[Uuid],
) {
    if member_ids.is_empty() {
        return;
    }
    for &member_id in member_ids {
        let mut create_by = CreateBy::new(PgRow::new(), InteractionProps::root());
        create_by
            .misc_data_props
            .insert(EPISODE_MEMBERS_ADDED_TOGETHER.to_string(), json!(true));
        announce(service, meta.member_table, member_id, create_by).await;
    }
    let record_ids: Vec<Uuid> = match sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{rec_col}" FROM "{members}"
           WHERE "_id" = ANY($1::uuid[]) AND "projectId" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC"#,
        rec_col = meta.rec_col,
        members = meta.member_table,
    )))
    .bind(member_ids)
    .bind(project_id)
    .fetch_all(pool)
    .await
    {
        Ok(ids) => ids,
        Err(error) => {
            tracing::error!(
                episode_id = %episode_id,
                error = %error,
                "the records a grouping rule added to an episode could not be read for its entry"
            );
            return;
        }
    };
    let record_ids: Vec<String> = record_ids.iter().map(Uuid::to_string).collect();
    let member_type = match meta.kind {
        EpisodeKind::Incident => "Incident",
        EpisodeKind::Alert => "Alert",
    };
    enqueue_episode_members_added_post(
        Some(pool),
        &project_id.to_string(),
        member_type,
        &episode_id.to_string(),
        &record_ids,
        None,
    )
    .await;
}

/// What an incident episode's reopen by its grouping rule says in its state timeline (Node's
/// `EPISODE_REOPENED_BY_NEW_INCIDENT`, which the Dashboard shows in its reader's language:
/// `packages/Common/Utils/Monitor/StatusChangeNotes.ts`).
pub const EPISODE_REOPENED_BY_NEW_INCIDENT: &str =
    "Reopened because a new incident joined it within its reopen window.";

/// What an alert episode's reopen by its grouping rule says (Node's `EPISODE_REOPENED_BY_NEW_ALERT`).
pub const EPISODE_REOPENED_BY_NEW_ALERT: &str =
    "Reopened because a new alert joined it within its reopen window.";

/// The misc prop that makes a row of an episode's state timeline OneUptime's reopen of it for its
/// grouping rule's reopen window: the one move back up the project's list of states the timeline
/// allows, and only on OneUptime's own create (Node's `createReopen`).
pub const GROUPING_RULE_REOPEN_KEY: &str = "isGroupingRuleReopen";

/// Reopens a resolved episode its grouping rule put a record in within its reopen window, as
/// Node's `IncidentEpisodeService.reopenEpisode` and `AlertEpisodeService.reopenEpisode` did: a row
/// of its state timeline in the project's created state, created through `service` as OneUptime's
/// reopen, so that the timeline's hooks run - the episode takes the state and is no longer
/// resolved, its feed says so, its owners are told unless `notify_owners` is false, its on-call
/// runs follow it, and its records stay where they are - then its resolved times are cleared, and
/// an alert episode's reopen is counted. An episode already in the created state (reopened another
/// way since the rule found it) is left as it is. A failure is logged, as Node logged a failed
/// step of grouping a record.
async fn reopen_episode(
    service: &PgService,
    pool: &PgPool,
    meta: PgEpisodeMeta,
    project_id: Uuid,
    episode_id: Uuid,
    created_state_id: Uuid,
    notify_owners: bool,
) {
    let (state_col, root_cause) = match meta.kind {
        EpisodeKind::Incident => ("incidentStateId", EPISODE_REOPENED_BY_NEW_INCIDENT),
        EpisodeKind::Alert => ("alertStateId", EPISODE_REOPENED_BY_NEW_ALERT),
    };
    let (Some(timelines), Some(episodes)) = (
        find_table(meta.ep_timeline_table),
        find_table(meta.ep_table),
    ) else {
        return;
    };
    let latest_state: Result<Option<Option<Uuid>>, sqlx::Error> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{state_col}" FROM "{timeline}"
               WHERE "{ep_col}" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
            timeline = meta.ep_timeline_table,
            ep_col = meta.ep_col,
        )))
        .bind(episode_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await;
    let reopen_count: Result<Option<i32>, sqlx::Error> = match meta.kind {
        EpisodeKind::Incident => Ok(None),
        EpisodeKind::Alert => {
            sqlx::query_scalar(
                r#"SELECT COALESCE("reopenCount", 0) FROM "AlertEpisode" WHERE "_id" = $1"#,
            )
            .bind(episode_id)
            .fetch_optional(pool)
            .await
        }
    };
    let (latest_state, reopen_count) = match (latest_state, reopen_count) {
        (Ok(latest_state), Ok(reopen_count)) => (latest_state.flatten(), reopen_count),
        (Err(error), _) | (_, Err(error)) => {
            tracing::error!(
                episode_id = %episode_id,
                error = %error,
                "an episode its grouping rule reopens could not be read"
            );
            return;
        }
    };
    if latest_state == Some(created_state_id) {
        return;
    }

    let row = PgRow::from_iter([
        ("projectId".to_string(), json!(project_id.to_string())),
        (meta.ep_col.to_string(), json!(episode_id.to_string())),
        (state_col.to_string(), json!(created_state_id.to_string())),
        ("isOwnerNotified".to_string(), json!(!notify_owners)),
        ("rootCause".to_string(), json!(root_cause)),
    ]);
    let mut create_by = CreateBy::new(row, InteractionProps::root());
    create_by
        .misc_data_props
        .insert(GROUPING_RULE_REOPEN_KEY.to_string(), json!(true));
    if let Err(error) = service.create_with(timelines, create_by).await {
        tracing::error!(
            episode_id = %episode_id,
            error = %error,
            "an episode its grouping rule reopens could not be moved into its created state"
        );
        return;
    }

    let mut cleared = PgRow::from_iter([
        ("resolvedAt".to_string(), Value::Null),
        (meta.all_resolved_col.to_string(), Value::Null),
    ]);
    if let Some(count) = reopen_count {
        cleared.insert("reopenCount".to_string(), json!(count.saturating_add(1)));
    }
    if let Err(error) = service
        .update_one_by_id(
            episodes,
            episode_id,
            cleared,
            None,
            &InteractionProps::root(),
        )
        .await
    {
        tracing::error!(
            episode_id = %episode_id,
            error = %error,
            "the resolved times of an episode its grouping rule reopened could not be cleared"
        );
    }
}
