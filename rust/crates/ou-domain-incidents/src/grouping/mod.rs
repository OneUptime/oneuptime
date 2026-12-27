//! Episode grouping: the keys that put records in one group ([`EpisodeGroupingKey`]), and the
//! engine that opens, reopens and fills the episodes of a project's grouping rules
//! ([`group_record_in_postgres_with_grouping_options`]).

use crate::hooks::{
    gather_episode_members_added_post, raise_episode_severity_via_service,
    NO_CREATED_ALERT_STATE_MESSAGE, NO_CREATED_INCIDENT_STATE_MESSAGE,
};
use crate::record_on_call::{is_paged_by_episode, queue_pages_of_new_texts};
use crate::rules::{
    episode_grouping_lock, episode_membership_lock, load_rule_subject, load_state_definitions,
    matches_rule, record_grouping_lock, LegacyRuleFilter, RuleLocks, RuleRecordKind,
};
use crate::state::{is_resolved_among, DomainError, EpisodeKind};
use crate::state_timeline::NumberPrefixUtil;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{find_table, CreateBy, InteractionProps, PgRow, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::alert_episode_feed::AlertEpisodeFeedEventType;
use ou_model_hooks::episode_members::joined_entry;
use ou_model_hooks::feed::YELLOW_500;
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use ou_model_hooks::record_follow_up;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Postgres, Row, Transaction};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Maximum episode title length (`ColumnLength.LongText` = 500 characters).
pub const EPISODE_TITLE_MAX_LENGTH: usize = 500;

/// Label under which the private-title HMAC key is derived from `ENCRYPTION_SECRET`.
pub const TITLE_HASH_KEY_DERIVATION_LABEL: &str = "oneuptime-episode-grouping-key-title";
/// Prefix used when a grouping key exceeds `MAX_GROUPING_KEY_LENGTH` (`500`).
pub const FITTED_KEY_PREFIX: &str = "sha256:";
/// Column length limit matching `ColumnLength.LongText` (500 characters).
pub const MAX_GROUPING_KEY_LENGTH: usize = 500;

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
        format!(
            "{FITTED_KEY_PREFIX}{}",
            ou_crypto::sha256_hex(grouping_key.as_bytes())
        )
    }

    /// Wait-buffer key written to `Incident.groupingWaitKey` / `Alert.groupingWaitKey`
    /// (`VARCHAR(100)`), matching Node's `getGroupingWaitKey`:
    /// `SHA-256("<ruleId>:<rawGroupingKey>")` as 64 lowercase hex characters.
    ///
    /// Hashing the un-obfuscated grouping key keeps public and private records of the same group
    /// in one wait bucket without storing private titles, and always fits `VARCHAR(100)`.
    pub fn wait_key(rule_id: &str, raw_grouping_key: &str) -> String {
        ou_crypto::sha256_hex(format!("{rule_id}:{raw_grouping_key}").as_bytes())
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
    ou_crypto::hmac_sha256_bytes(key, data)
}

/// Outcome of evaluating grouping rules for an incoming record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupingOutcome {
    /// No enabled rule matched the record.
    NoRuleMatched,
    /// The project allows one episode for each record, and the record is in one: it stays there.
    HeldByEpisode {
        /// Episode UUID.
        episode_id: String,
    },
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

mod episode_texts;
mod memberships;
mod not_opened;
mod pg_grouping;
mod pg_helpers;
mod resources;

pub use episode_texts::{EpisodeTemplateVariables, EpisodeTemplates, EpisodeTexts, NamedAfter};
use memberships::hold_memberships;
pub(crate) use memberships::{
    add_refusal, episode_in_the_way, lock_key as membership_lock_key, mark_first_membership,
    new_episode_refusal, rejoin_refusal,
};
pub use not_opened::GroupingFailure;
pub(crate) use pg_grouping::grouping_keys_of;
use pg_grouping::*;
#[cfg(any(test, feature = "testing"))]
pub use pg_grouping::{group_record_in_postgres, group_record_in_postgres_with_options};
pub use pg_grouping::{group_record_in_postgres_with_grouping_options, PgGroupingOptions};
use pg_helpers::*;
pub(crate) use pg_helpers::{
    read_episode_reopened_for, sorted_ids, GROUPING_RULE_ORDER, OPENING_ENTRIES_APART_MS,
};
pub use pg_helpers::{
    EPISODE_MEMBERS_ADDED_TOGETHER, EPISODE_REOPENED_BY_NEW_ALERT,
    EPISODE_REOPENED_BY_NEW_INCIDENT, GROUPING_RULE_ADDITIONS_KEY, GROUPING_RULE_REOPEN_KEY,
};
use resources::*;
pub(crate) use resources::{read_resources, resources_key_part};
