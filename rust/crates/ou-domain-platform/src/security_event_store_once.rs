//! Records more than one way brings in, stored once (`SecurityEventStoreOnce.ts`).
//!
//! Some records reach OneUptime two ways, each giving a record the same `eventUid`:
//! - Microsoft Entra ID sign-ins, directory changes, and risk detections (Graph connector + logs).
//! - AWS CloudTrail, Google Cloud Audit Logs, and Azure Activity Log records (Cloud Audit Logs
//!   from a connected cloud account + logs / cloud streams).
//! - Azure Key Vault, Storage, and SQL resource audit logs.
//!
//! Whichever way stores a record second looks its id (and aliases) up first and skips it under
//! a per-project, per-product lock (`Semaphore`, namespace `SecurityEventProductStore`), then
//! inserts synchronously so concurrent writers cannot miss each other.

use crate::security_event_dedupe::{
    find_existing_event_uids, lookup_of, stored_time_range, DedupeSource, KeepLock, LookupOptions,
};
use chrono::{DateTime, Utc};
use ou_cache::redis_semaphore::{HeldLock, LockRequest, Semaphore};
use ou_cache::ValkeyCacheBackend;
use ou_db_ch::ClickHouseClient;
use ou_security::connector_normalizers::microsoft_entra_id::PRODUCT_NAME as ENTRA_ID_PRODUCT_NAME;
use ou_security::log_parsers::format::SecurityLogFormat;
use ou_security::normalized_event::NormalizedEvent;
use ou_security_connectors::catalog::Provider;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Products whose audit records Cloud audit logs also reads from a connected cloud account
/// and stores stamped with when they were stored (`STAMPED_WHEN_STORED_PRODUCT_NAMES`).
pub const STAMPED_WHEN_STORED_PRODUCT_NAMES: [&str; 3] = [
    "AWS CloudTrail",
    "Google Cloud Audit Logs",
    "Azure Activity Log",
];

/// Azure resource audit log product names (`AZURE_RESOURCE_LOG_PRODUCT_NAMES`).
pub const AZURE_RESOURCE_LOG_PRODUCT_NAMES: [&str; 3] =
    ["Azure Key Vault", "Azure Storage", "Azure SQL"];

/// Products whose records more than one way can bring in (`SHARED_RECORD_PRODUCT_NAMES`).
pub const SHARED_RECORD_PRODUCT_NAMES: [&str; 7] = [
    ENTRA_ID_PRODUCT_NAME,
    "AWS CloudTrail",
    "Google Cloud Audit Logs",
    "Azure Activity Log",
    "Azure Key Vault",
    "Azure Storage",
    "Azure SQL",
];

/// Semaphore namespace for per-product store locks (`SECURITY_EVENT_PRODUCT_LOCK_NAMESPACE`).
pub const SECURITY_EVENT_PRODUCT_LOCK_NAMESPACE: &str = "SecurityEventProductStore";

/// How long one product lock lease lasts (`PRODUCT_LOCK_TIMEOUT_MS`).
pub const PRODUCT_LOCK_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a writer waits to take the product lock (`PRODUCT_LOCK_ACQUIRE_TIMEOUT_MS`).
pub const PRODUCT_LOCK_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(15);
/// Minimum interval between manual lock renewals (`PRODUCT_LOCK_KEEP_AFTER_MS`).
pub const PRODUCT_LOCK_KEEP_AFTER: Duration = Duration::from_secs(10);
const PRODUCT_LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(100);

fn has_record_id(event: &NormalizedEvent) -> bool {
    !event.event_uid.is_empty() && !event.event_uid.starts_with("log:")
}

/// Whether more than one way stores this product's records (`isSharedProduct`).
pub fn is_shared_product(product_name: &str) -> bool {
    SHARED_RECORD_PRODUCT_NAMES.contains(&product_name)
}

/// Whether a copy of this product's record can have any time up to now (`isStampedWhenStored`).
pub fn is_stamped_when_stored(product_name: &str) -> bool {
    STAMPED_WHEN_STORED_PRODUCT_NAMES.contains(&product_name)
        || [
            SecurityLogFormat::AwsCloudTrail.product_name(),
            SecurityLogFormat::GoogleCloudAudit.product_name(),
            SecurityLogFormat::AzureActivity.product_name(),
        ]
        .contains(&product_name)
}

/// Whether more than one way can bring in `event`'s record (`isSharedRecord`).
pub fn is_shared_record(event: &NormalizedEvent) -> bool {
    is_shared_product(&event.product_name) && has_record_id(event)
}

/// Every id `event` may be stored under: its own `event_uid` followed by non-empty aliases
/// (`getStoredUidsOf`).
pub fn get_stored_uids_of(event: &NormalizedEvent) -> Vec<&str> {
    let mut uids = Vec::with_capacity(1 + event.event_uid_aliases.len());
    uids.push(event.event_uid.as_str());
    for alias in &event.event_uid_aliases {
        if !alias.is_empty() {
            uids.push(alias.as_str());
        }
    }
    uids
}

/// Whether `event` is already stored under its own id or an alias within its valid stored time
/// range (`isStoredAlready`).
pub fn is_stored_already(
    event: &NormalizedEvent,
    existing: &HashSet<String>,
    stored_at: &HashMap<String, Vec<DateTime<Utc>>>,
    now: DateTime<Utc>,
    stored_until_now: bool,
) -> bool {
    if existing.contains(&event.event_uid) {
        return true;
    }

    let found_aliases: Vec<&str> = get_stored_uids_of(event)
        .into_iter()
        .skip(1)
        .filter(|uid| existing.contains(*uid))
        .collect();
    if found_aliases.is_empty() {
        return false;
    }

    let range = stored_time_range(
        event,
        &LookupOptions {
            now,
            stored_until_now,
            also_stored_between: None,
        },
    );

    found_aliases.into_iter().any(|uid| {
        let Some(times) = stored_at.get(uid) else {
            return true;
        };
        let Some(range) = range else {
            return true;
        };
        if times.is_empty() {
            return true;
        }
        times
            .iter()
            .any(|time| *time >= range.start && *time <= range.end)
    })
}

/// One vendor/product group of records that must be deduplicated under the product lock
/// (`SharedRecordGroup`).
#[derive(Debug, Clone)]
pub struct SharedRecordGroup {
    /// Vendor name (`vendorName`).
    pub vendor_name: String,
    /// Product name (`productName`).
    pub product_name: String,
    /// Events belonging to this group, in arrival order.
    pub events: Vec<NormalizedEvent>,
}

/// Result of [`split`]: deduplicated groups plus the remaining events.
#[derive(Debug, Clone, Default)]
pub struct SplitEvents {
    /// Shared-product records grouped by `(vendorName, productName)` in first-seen order.
    pub shared: Vec<SharedRecordGroup>,
    /// Records only one way brings in (or without a source id).
    pub rest: Vec<NormalizedEvent>,
}

/// Splits `events` into shared-product groups and the rest, preserving order (`split`).
pub fn split(events: Vec<NormalizedEvent>) -> SplitEvents {
    let mut index_by_key: HashMap<(String, String), usize> = HashMap::new();
    let mut shared: Vec<SharedRecordGroup> = Vec::new();
    let mut rest: Vec<NormalizedEvent> = Vec::new();

    for event in events {
        if !is_shared_record(&event) {
            rest.push(event);
            continue;
        }
        let key = (event.vendor_name.clone(), event.product_name.clone());
        if let Some(&idx) = index_by_key.get(&key) {
            shared[idx].events.push(event);
        } else {
            let idx = shared.len();
            index_by_key.insert(key, idx);
            shared.push(SharedRecordGroup {
                vendor_name: event.vendor_name.clone(),
                product_name: event.product_name.clone(),
                events: vec![event],
            });
        }
    }

    SplitEvents { shared, rest }
}

/// The product lock key for `(project_id, product_name)`, identical to Node's
/// `SecurityEventStoreOnce.lockKey`.
pub fn lock_key(project_id: Uuid, product_name: &str) -> String {
    let connector = Provider::ALL
        .iter()
        .find(|provider| provider.definition().product_name == product_name);
    match connector {
        Some(provider) => format!("{project_id}:{}", provider.as_str()),
        None => format!("{project_id}:product:{product_name}"),
    }
}

/// State held while renewing a product lock between dedupe pages and before insert.
struct ProductLockKeeper {
    semaphore: Semaphore,
    project_id: Uuid,
    product_name: String,
    state: Mutex<LockKeeperState>,
}

struct LockKeeperState {
    held: Option<Arc<HeldLock>>,
    kept_at: Instant,
}

impl ProductLockKeeper {
    async fn keep(&self) {
        let lock = {
            let mut guard = self.state.lock();
            if guard.kept_at.elapsed() < PRODUCT_LOCK_KEEP_AFTER {
                return;
            }
            let Some(lock) = guard.held.clone() else {
                return;
            };
            guard.kept_at = Instant::now();
            lock
        };

        match self.semaphore.keep_lock(&lock).await {
            Ok(true) => {}
            Ok(false) => {
                self.state.lock().held = None;
                tracing::warn!(
                    project_id = %self.project_id,
                    product = %self.product_name,
                    "SecurityEventStoreOnce: the product lock ran out before records were stored; storing them without it."
                );
            }
            Err(error) => {
                tracing::warn!(
                    project_id = %self.project_id,
                    product = %self.product_name,
                    error = %error,
                    "SecurityEventStoreOnce: could not keep the product lock."
                );
            }
        }
    }
}

/// Deduplicates `group` against existing ClickHouse rows under the product lock and hands only
/// the fresh events to `insert`, returning the stored events (`SecurityEventStoreOnce.storeNew`).
///
/// # Errors
///
/// When ClickHouse cannot answer the dedupe lookup or `insert` fails.
pub async fn store_new<F, Fut>(
    clickhouse: &ClickHouseClient,
    cluster: &str,
    valkey: Option<&ValkeyCacheBackend>,
    project_id: Uuid,
    group: SharedRecordGroup,
    insert: F,
) -> Result<Vec<NormalizedEvent>, String>
where
    F: FnOnce(Vec<NormalizedEvent>) -> Fut,
    Fut: Future<Output = Result<(), String>>,
{
    let mut seen = HashSet::new();
    let unique: Vec<NormalizedEvent> = group
        .events
        .into_iter()
        .filter(|event| seen.insert(event.event_uid.clone()))
        .collect();

    if unique.is_empty() {
        return Ok(Vec::new());
    }

    let semaphore = Semaphore::from_backend(valkey);
    let mut lock_request = LockRequest::new(
        SECURITY_EVENT_PRODUCT_LOCK_NAMESPACE,
        lock_key(project_id, &group.product_name),
    );
    lock_request.lock_timeout = Some(PRODUCT_LOCK_TIMEOUT);
    lock_request.acquire_timeout = Some(PRODUCT_LOCK_ACQUIRE_TIMEOUT);
    lock_request.retry_interval = Some(PRODUCT_LOCK_RETRY_INTERVAL);
    // Never keep on a background timer: renewed explicitly between reads and before insert.
    lock_request.refresh_interval = Some(Duration::ZERO);

    let mutex: Option<Arc<HeldLock>> = match semaphore.lock(lock_request).await {
        Ok(lock) => Some(Arc::new(lock)),
        Err(error) => {
            tracing::warn!(
                project_id = %project_id,
                product = %group.product_name,
                error = %error,
                "SecurityEventStoreOnce: storing records without the product lock."
            );
            None
        }
    };

    let keeper = Arc::new(ProductLockKeeper {
        semaphore: semaphore.clone(),
        project_id,
        product_name: group.product_name.clone(),
        state: Mutex::new(LockKeeperState {
            held: mutex.clone(),
            kept_at: Instant::now(),
        }),
    });

    let work_result = async {
        let now = Utc::now();
        let stored_until_now = is_stamped_when_stored(&group.product_name);
        let with_stored_at = unique
            .iter()
            .any(|event| get_stored_uids_of(event).len() > 1);
        let lookup = lookup_of(
            &unique,
            &LookupOptions {
                now,
                stored_until_now,
                also_stored_between: None,
            },
        );
        let source = DedupeSource {
            project_id,
            vendor_name: &group.vendor_name,
            product_name: &group.product_name,
            cluster,
        };
        let keep_fn: Box<KeepLock<'_>> = Box::new({
            let keeper = Arc::clone(&keeper);
            move || -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
                let keeper = Arc::clone(&keeper);
                Box::pin(async move {
                    keeper.keep().await;
                    Ok(())
                })
            }
        });
        let existing = find_existing_event_uids(
            clickhouse,
            &source,
            &lookup,
            Some(keep_fn.as_ref()),
            with_stored_at,
        )
        .await
        .map_err(|error| error.to_string())?;

        let fresh: Vec<NormalizedEvent> = unique
            .into_iter()
            .filter(|event| {
                !is_stored_already(
                    event,
                    &existing.ids,
                    &existing.stored_at,
                    now,
                    stored_until_now,
                )
            })
            .collect();

        if !fresh.is_empty() {
            keeper.keep().await;
            insert(fresh.clone()).await?;
        }

        Ok(fresh)
    }
    .await;

    if let Some(lock) = mutex {
        if let Err(error) = semaphore.release(&lock).await {
            tracing::error!(
                error = %error,
                "SecurityEventStoreOnce: could not release the product lock."
            );
        }
    }

    work_result
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;

    fn event(vendor: &str, product: &str, uid: &str) -> NormalizedEvent {
        NormalizedEvent {
            vendor_name: vendor.to_owned(),
            product_name: product.to_owned(),
            event_uid: uid.to_owned(),
            time: Utc::now(),
            ..NormalizedEvent::default()
        }
    }

    #[test]
    fn splits_shared_products_by_vendor_and_product_and_leaves_rest_intact() {
        let batch = vec![
            event("AWS", "AWS CloudTrail", "cloudtrail:1"),
            event("OpenSSH", "SSH", "log:line-1"),
            event("AWS", "AWS CloudTrail", "cloudtrail:2"),
            event("Microsoft", "Azure Activity Log", "log:fallback-only"),
            event("Microsoft", "Azure Activity Log", "azure-activity:abc"),
        ];
        let SplitEvents { shared, rest } = split(batch);
        assert_eq!(shared.len(), 2);
        assert_eq!(shared[0].product_name, "AWS CloudTrail");
        assert_eq!(shared[0].events.len(), 2);
        assert_eq!(shared[1].product_name, "Azure Activity Log");
        assert_eq!(shared[1].events.len(), 1);
        assert_eq!(rest.len(), 2);
    }

    #[test]
    fn lock_key_uses_connector_provider_for_entra_and_product_prefix_for_cloud_audit() {
        let project = Uuid::nil();
        assert_eq!(
            lock_key(project, "Microsoft Entra ID"),
            format!("{project}:microsoft-entra-id")
        );
        assert_eq!(
            lock_key(project, "AWS CloudTrail"),
            format!("{project}:product:AWS CloudTrail")
        );
    }

    #[test]
    fn is_stored_already_checks_primary_uid_and_time_bounded_aliases() {
        let now = Utc::now();
        let mut ev = event("Microsoft", "Azure Activity Log", "azure-activity:new");
        ev.time = now - ChronoDuration::minutes(5);
        ev.event_uid_aliases = vec!["azure-activity:legacy".to_owned()];

        let existing: HashSet<String> = ["azure-activity:legacy".to_owned()].into_iter().collect();
        let mut stored_at = HashMap::new();
        // Copy stored 2 hours before the event happened -> different change, not this one.
        stored_at.insert(
            "azure-activity:legacy".to_owned(),
            vec![now - ChronoDuration::hours(2)],
        );
        assert!(!is_stored_already(&ev, &existing, &stored_at, now, true));

        // Copy stored between record time and now -> this record, already stored!
        stored_at.insert(
            "azure-activity:legacy".to_owned(),
            vec![now - ChronoDuration::minutes(2)],
        );
        assert!(is_stored_already(&ev, &existing, &stored_at, now, true));
    }
}
