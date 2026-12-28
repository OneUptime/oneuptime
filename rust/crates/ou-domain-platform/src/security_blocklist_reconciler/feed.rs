//! Firewall blocklist feed destination (`SecurityBlocklistFeedDestination.ts`).

use super::types::{
    provider_name, BlockEntry, DestinationAdapter, DestinationCapacity, DestinationError, HeldItem,
    SupportVerdict, WriteResult,
};
use crate::security_data::{blocked_without_a_place, feed_full_reason};
use crate::security_data_hooks::network_address_block::AddressFamily;
use crate::security_data_hooks::security_block_rules::{read_value, Action, IndicatorType};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use uuid::Uuid;

/// Prefix for feed destination keys (`SECURITY_BLOCKLIST_FEED_DESTINATION_KEY_PREFIX`).
pub const FEED_DESTINATION_KEY_PREFIX: &str = "Feed:";

/// Destination adapter for one `"SecurityBlocklistFeed"` row.
#[derive(Debug)]
pub struct FeedDestination {
    pool: PgPool,
    feed_id: Uuid,
    key: String,
    name: String,
    family: String,
    /// What is blocked and has no place in the feed, as `capacity` read it last.
    without_a_place: Mutex<HashSet<String>>,
}

impl FeedDestination {
    /// Creates a feed destination adapter.
    pub fn new(pool: PgPool, feed_id: Uuid, name: &str, family: Option<&str>) -> Self {
        let display_name = if name.trim().is_empty() {
            "Blocklist feed".to_string()
        } else {
            name.chars().take(100).collect()
        };
        Self {
            pool,
            feed_id,
            key: format!("{FEED_DESTINATION_KEY_PREFIX}{feed_id}"),
            name: display_name,
            family: family.unwrap_or("Both").to_string(),
            without_a_place: Mutex::new(HashSet::new()),
        }
    }
}

#[async_trait]
impl DestinationAdapter for FeedDestination {
    fn key(&self) -> &str {
        &self.key
    }

    fn provider(&self) -> &'static str {
        provider_name::FEED
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn connection_id(&self) -> Option<Uuid> {
        Some(self.feed_id)
    }

    fn can_challenge(&self) -> bool {
        false
    }

    fn reads_back_from_oneuptime(&self) -> bool {
        true
    }

    fn supports(
        &self,
        indicator_type: IndicatorType,
        action: Action,
        value: &str,
    ) -> SupportVerdict {
        if action == Action::Challenge {
            return SupportVerdict::Unsupported {
                reason: format!("{} cannot challenge", self.name),
                reason_sentence: None,
            };
        }

        let read = read_value(value);
        let Some(block) = read.and_then(|r| r.block) else {
            return SupportVerdict::Unsupported {
                reason: format!("{} serves IP addresses and ranges only", self.name),
                reason_sentence: None,
            };
        };

        if !matches!(
            indicator_type,
            IndicatorType::IpAddress | IndicatorType::IpRange
        ) {
            return SupportVerdict::Unsupported {
                reason: format!("{} serves IP addresses and ranges only", self.name),
                reason_sentence: None,
            };
        }

        let family_ok = match self.family.as_str() {
            "IPv4" => block.family == AddressFamily::V4,
            "IPv6" => block.family == AddressFamily::V6,
            _ => true,
        };
        if !family_ok {
            let reason = if self.family == "IPv4" {
                format!("{} serves IPv4 only", self.name)
            } else {
                format!("{} serves IPv6 only", self.name)
            };
            return SupportVerdict::Unsupported {
                reason,
                reason_sentence: None,
            };
        }
        if self.without_a_place.lock().contains(value) {
            let full = feed_full_reason(&self.name);
            return SupportVerdict::Unsupported {
                reason: full.fill_english(),
                reason_sentence: Some(full),
            };
        }

        SupportVerdict::Supported
    }

    /// A feed says itself which blocks its places go to, as each fetch makes its list anew: what
    /// has none is read here, and `supports` says it.
    async fn capacity(&self) -> Result<DestinationCapacity, DestinationError> {
        let without_a_place = blocked_without_a_place(&self.pool, self.feed_id)
            .await
            .map_err(|error| DestinationError::plain(error.to_string()))?;
        *self.without_a_place.lock() = without_a_place;
        Ok(DestinationCapacity::default())
    }

    async fn apply(&self, entries: &[BlockEntry]) -> Result<Vec<WriteResult>, DestinationError> {
        Ok(entries
            .iter()
            .map(|entry| WriteResult {
                value: entry.value.clone(),
                action: entry.action.as_str().to_string(),
                is_done: true,
                provider_ref: None,
                error: None,
                error_sentence: None,
            })
            .collect())
    }

    async fn remove(&self, items: &[HeldItem]) -> Result<Vec<WriteResult>, DestinationError> {
        Ok(items
            .iter()
            .map(|item| WriteResult {
                value: item.value.clone(),
                action: item.action.clone(),
                is_done: true,
                provider_ref: None,
                error: None,
                error_sentence: None,
            })
            .collect())
    }

    async fn read_back(&self) -> Result<Vec<HeldItem>, DestinationError> {
        let row = sqlx::query(
            r#"SELECT "servedValues", "servedConfirmedAt"
               FROM "SecurityBlocklistFeed"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(self.feed_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DestinationError::plain(e.to_string()))?;

        let Some(row) = row else {
            return Ok(Vec::new());
        };

        let confirmed_at: Option<DateTime<Utc>> = row.try_get("servedConfirmedAt").ok().flatten();
        let served_values: Option<Value> = row.try_get("servedValues").ok().flatten();
        let (Some(confirmed_at), Some(Value::Array(items))) = (confirmed_at, served_values) else {
            return Ok(Vec::new());
        };

        let mut held = Vec::new();
        for raw in items {
            let Some(text) = raw.as_str() else {
                continue;
            };
            if let Some(read) = read_value(text) {
                held.push(HeldItem {
                    value: read.value,
                    action: Action::Block.as_str().to_string(),
                    provider_ref: None,
                    confirmed_at: Some(confirmed_at),
                    is_propagating: false,
                    expires_at: None,
                    not_in_force_reason: None,
                    not_in_force_sentence: None,
                });
            }
        }
        Ok(held)
    }
}

/// Lists all non-deleted firewall blocklist feed destinations for `project_id`.
pub async fn find_feed_destinations(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<Box<dyn DestinationAdapter>>, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "family"
           FROM "SecurityBlocklistFeed"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT 1000"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to load SecurityBlocklistFeed rows: {e}"))?;

    let mut out: Vec<Box<dyn DestinationAdapter>> = Vec::with_capacity(rows.len());
    for row in rows {
        let feed_id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
        let name: String = row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default();
        let family: Option<String> = row.try_get("family").ok().flatten();
        out.push(Box::new(FeedDestination::new(
            pool.clone(),
            feed_id,
            &name,
            family.as_deref(),
        )));
    }
    Ok(out)
}
