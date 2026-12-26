//! The receipts of the pushes that Expo took. Expo first takes a push, and says later whether Apple
//! or Google took it too: that the app was removed from a phone, or that the credentials for Apple
//! are wrong. Its receipt is looked for 15 minutes after the push, as Expo asks for, and again
//! while it is not there (Node `ExpoPushReceiptQueue` and `ExpoPushReceiptService`).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use ou_cache::{CacheBackend, CacheError};
use ou_db_pg::PgService;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::delivery_reports::count_push_receipt;
use crate::email_log::clip_text;
use crate::messaging_push::{
    expo_device_gone_message, ExpoPushClient, ExpoPushReceipt, MessagingError,
    EXPO_DEVICE_NOT_REGISTERED,
};
use crate::notification_records::{record_provider_report, PROVIDER_REPORT_MOVES_ON_FROM};
use crate::push_support::{
    build_expo_push_client, classify_push_device_type, deactivate_gone_push_device,
    PushTransportKind, SinglePushDispatchResult, DEFAULT_PUSH_NOTIFICATION_RELAY_URL,
    EXPO_DIRECT_RECEIPTS_URL, EXPO_DIRECT_SEND_URL, EXPO_PUSH_PENDING_KEY,
};
use crate::push_switch::is_push_turned_off;
use crate::sending_health::record_server_delivery;
use crate::server_delivery_reports::{push_reports, PushReceiptRead};

const MINUTE_MS: i64 = 60 * 1000;
/// How long after its push a receipt is looked for.
const FIRST_LOOK_MS: i64 = 15 * MINUTE_MS;
/// The least time until it is looked for again.
const NEXT_LOOK_MS: i64 = 5 * MINUTE_MS;
/// How long Expo has a receipt.
const EXPO_KEEPS_MS: i64 = 24 * 60 * MINUTE_MS;
const KEPT_FOR: Duration = Duration::from_secs(2 * 24 * 60 * 60);

/// How many are open at most. Past that, the ones that are due first make way.
const MOST_OPEN: usize = 100_000;
/// The same without Valkey, where each change writes the whole list.
const MOST_OPEN_HERE: usize = 10_000;

/// How many are asked for at once.
const ASKED_AT_ONCE: usize = 300;
/// How many one run reads at most, and for how long it goes on: the rest is the next one's.
const MOST_IN_A_RUN: usize = 9_000;
const LONGEST_RUN: Duration = Duration::from_secs(3 * 60);

/// What is said of a push whose phone was gone then and is back.
const REGISTERED_AGAIN: &str = "Expo said this device was not registered for push notifications when it was sent (DeviceNotRegistered). The mobile app has registered the device again since then, so it still receives notifications.";

/// Without Valkey there is this process alone, which changes its list one change at a time.
static ONE_CHANGE_AT_A_TIME: Mutex<()> = Mutex::const_new(());

/// Where a push went out, and where its receipt is then.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum SentVia {
    Expo,
    Relay,
}

/// A push that Expo took, whose receipt is still to be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingExpoPushReceipt {
    /// What Expo calls the push and its receipt.
    receipt_id: String,
    device_token: String,
    /// The kind of phone it went to, `ios` or `android`. An older release did not keep it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device_type: Option<String>,
    via: SentVia,
    /// The push relay it went through. The Node release did not keep it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relay_url: Option<String>,
    /// When Expo took it, in milliseconds.
    sent_at: i64,
    /// How often its receipt was looked for.
    attempts: u32,
    /// Whether its receipt was read and counted, and only what it says could not be written.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    is_delivery_counted: bool,
    /// The row of the push's log.
    #[serde(
        rename = "pushNotificationLogId",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub push_log_id: Option<Uuid>,
    /// The notification of an on-call page, when the push was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_on_call_log_timeline_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<Uuid>,
}

impl PendingExpoPushReceipt {
    /// The receipt to read of the push that `client` sent at `sent_at` to `device_token`, a phone
    /// of the kind `device_type`. None when Expo did not take it, or has no receipt for it.
    pub fn of(
        sent: &SinglePushDispatchResult,
        client: &ExpoPushClient,
        (device_type, device_token): (Option<&str>, &str),
        sent_at: DateTime<Utc>,
    ) -> Option<Self> {
        let receipt_id = sent.ticket_id.as_deref().map(str::trim);
        let receipt_id = receipt_id.filter(|id| sent.accepted && !id.is_empty())?;
        let is_relay = client.is_relay();
        Some(Self {
            receipt_id: receipt_id.to_owned(),
            device_token: device_token.to_owned(),
            device_type: kind_of_phone(device_type, device_token).map(str::to_owned),
            via: if is_relay {
                SentVia::Relay
            } else {
                SentVia::Expo
            },
            relay_url: is_relay.then(|| client.send_url.clone()),
            sent_at: sent_at.timestamp_millis(),
            attempts: 0,
            is_delivery_counted: false,
            push_log_id: None,
            user_on_call_log_timeline_id: None,
            project_id: None,
        })
    }

    /// When it is looked for after that many attempts: twice as long after the push each time,
    /// and never once Expo has deleted it.
    fn next_look(&self, now_ms: i64) -> Option<i64> {
        let after = FIRST_LOOK_MS << self.attempts.min(7);
        let at = (self.sent_at + after).max(now_ms + NEXT_LOOK_MS);
        (at <= self.sent_at + EXPO_KEEPS_MS).then_some(at)
    }
}

fn kind_of_phone(device_type: Option<&str>, device_token: &str) -> Option<&'static str> {
    let device_type = device_type.filter(|kind| !kind.trim().is_empty())?;
    match classify_push_device_type(Some(device_type), device_token) {
        PushTransportKind::ExpoIos => Some("ios"),
        PushTransportKind::ExpoAndroid => Some("android"),
        PushTransportKind::WebPush | PushTransportKind::UnifiedPush => None,
    }
}

/// The pushes whose receipts are still to be read, each with the time it is looked for next.
#[derive(Clone)]
pub struct ExpoPushReceiptQueue {
    cache: Arc<dyn CacheBackend>,
    key: String,
}

impl std::fmt::Debug for ExpoPushReceiptQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExpoPushReceiptQueue")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl ExpoPushReceiptQueue {
    pub fn new(cache: Arc<dyn CacheBackend>) -> Self {
        Self {
            cache,
            key: EXPO_PUSH_PENDING_KEY.to_owned(),
        }
    }

    /// A queue of its own, for tests that share a Valkey.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_key(self, key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            ..self
        }
    }

    /// Keeps `receipts` to be read. The pushes are out: where the cache does not take them, nobody
    /// hears whether these were delivered, and that is all.
    pub async fn add(&self, receipts: &[PendingExpoPushReceipt]) {
        let due = receipts
            .iter()
            .map(|receipt| (receipt.sent_at + FIRST_LOOK_MS, receipt.clone()));
        if let Err(error) = self.keep(due.collect(), Utc::now()).await {
            tracing::warn!(
                %error,
                "The receipts of {} pushes to phones could not be noted, so whether these were delivered is not known.",
                receipts.len()
            );
        }
    }

    async fn keep(
        &self,
        receipts: Vec<(i64, PendingExpoPushReceipt)>,
        now: DateTime<Utc>,
    ) -> Result<(), CacheError> {
        let oldest = now.timestamp_millis() - EXPO_KEEPS_MS;
        let Some(valkey) = self.cache.as_valkey() else {
            return self
                .change(|open| {
                    open.extend(receipts);
                    open.retain(|(due, _)| *due >= oldest);
                    open.sort_by_key(|(due, _)| *due);
                    open.drain(..open.len().saturating_sub(MOST_OPEN_HERE));
                })
                .await;
        };
        let members = receipts
            .iter()
            .map(|(due, receipt)| Ok((*due, serde_json::to_string(receipt)?)))
            .collect::<Result<Vec<_>, serde_json::Error>>()
            .map_err(|error| CacheError::Backend(error.to_string()))?;
        valkey
            .sorted_add_kept(&self.key, &members, oldest, MOST_OPEN, KEPT_FOR)
            .await
    }

    /// Takes out the receipts that are due, those that wait longest first. Each goes to one server
    /// alone. None when nothing is due.
    async fn take_due(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Option<Vec<PendingExpoPushReceipt>>, CacheError> {
        let now = now.timestamp_millis();
        let Some(valkey) = self.cache.as_valkey() else {
            let due = self
                .change(|open| {
                    let due = open.iter().take(ASKED_AT_ONCE);
                    let due = due.take_while(|(due, _)| *due <= now).count();
                    let due = open.drain(..due).map(|(_, receipt)| receipt);
                    due.collect::<Vec<_>>()
                })
                .await?;
            return Ok((!due.is_empty()).then_some(due));
        };
        let taken = valkey.sorted_take(&self.key, now, ASKED_AT_ONCE).await?;
        let read = taken.iter().filter_map(|receipt| {
            serde_json::from_str(receipt)
                .inspect_err(|error| tracing::warn!(%error, "A receipt that was noted for a push to a phone cannot be read."))
                .ok()
        });
        let due = read.collect::<Vec<_>>();
        Ok((!taken.is_empty()).then_some(due))
    }

    /// Puts back `receipts`, to be looked for again later. How many are: Expo has deleted the
    /// others by then.
    async fn look_again(&self, receipts: Vec<PendingExpoPushReceipt>, now: DateTime<Utc>) -> usize {
        let again = receipts.into_iter().filter_map(|mut receipt| {
            receipt.attempts += 1;
            let at = receipt.next_look(now.timestamp_millis())?;
            Some((at, receipt))
        });
        let again = again.collect::<Vec<_>>();
        let count = again.len();
        if count > 0 {
            if let Err(error) = self.keep(again, now).await {
                tracing::warn!(%error, "{count} receipts of pushes to phones could not be kept to be read later.");
                return 0;
            }
        }
        count
    }

    /// Changes the list of a server without Valkey. A list that cannot be read is not written
    /// again: it would be lost with all that is in it.
    async fn change<T>(
        &self,
        change: impl FnOnce(&mut Vec<(i64, PendingExpoPushReceipt)>) -> T,
    ) -> Result<T, CacheError> {
        let _alone = ONE_CHANGE_AT_A_TIME.lock().await;
        let written = self.cache.get(&self.key).await?;
        let mut open = written
            .and_then(|open| serde_json::from_str(&open).ok())
            .unwrap_or_default();
        let answer = change(&mut open);
        let open =
            serde_json::to_string(&open).map_err(|error| CacheError::Backend(error.to_string()))?;
        self.cache.set(&self.key, open, KEPT_FOR).await?;
        Ok(answer)
    }
}

/// What reading the receipts found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExpoReceiptSweepSummary {
    /// Receipts that were there.
    pub checked: usize,
    pub delivered: usize,
    /// Pushes that did not reach their phone.
    pub errors: usize,
    pub devices_unverified: u64,
    /// Looked for again later: not there yet, not to be had now, or not written down.
    pub again: usize,
}

/// Reads the receipts that are due at `now`, from Expo or from the push relay the push went
/// through: `relay_url` where the push does not say which. A push that was not delivered is
/// written on its log and on its on-call page, and the phone without the app is not sent another.
/// While push is turned off for the whole server nobody is asked, and the receipts wait.
pub async fn read_due_expo_push_receipts(
    pool: &PgPool,
    service: &PgService,
    queue: &ExpoPushReceiptQueue,
    expo_access_token: Option<&str>,
    relay_url: Option<&str>,
    now: DateTime<Utc>,
) -> Result<ExpoReceiptSweepSummary, String> {
    let started = Instant::now();
    let mut summary = ExpoReceiptSweepSummary::default();
    let sends_through_relay = expo_access_token.is_none_or(|token| token.trim().is_empty());
    let is_push_off = is_push_turned_off(pool).await;
    if is_push_off.map_err(|error| error.to_string())? {
        return Ok(summary);
    }
    let mut asked_for = 0;
    while asked_for < MOST_IN_A_RUN && started.elapsed() < LONGEST_RUN {
        let now = now + started.elapsed();
        let due = queue
            .take_due(now)
            .await
            .map_err(|error| error.to_string())?;
        let Some(due) = due else {
            break;
        };
        asked_for += ASKED_AT_ONCE;
        let mut by_relay = BTreeMap::<Option<String>, Vec<_>>::new();
        for receipt in due {
            let relay = (receipt.via == SentVia::Relay).then(|| {
                let sent_through = receipt.relay_url.as_deref().or(relay_url);
                sent_through
                    .unwrap_or(DEFAULT_PUSH_NOTIFICATION_RELAY_URL)
                    .to_owned()
            });
            by_relay.entry(relay).or_default().push(receipt);
        }
        for (relay, receipts) in by_relay {
            let client = match relay {
                Some(relay) => build_expo_push_client(None, Some(&relay)),
                None => ExpoPushClient::new(
                    EXPO_DIRECT_SEND_URL,
                    EXPO_DIRECT_RECEIPTS_URL,
                    expo_access_token.map(str::to_owned),
                ),
            };
            let is_as_now = client.is_relay() == sends_through_relay;
            let (again, read) = read_receipts(pool, service, &client, receipts, &mut summary).await;
            summary.again += queue.look_again(again, now).await;
            // How pushes went that were sent another way than the server's are now says nothing
            // of these.
            if is_as_now {
                for report in push_reports(&read, sends_through_relay) {
                    if let Err(error) = record_server_delivery(pool, &report).await {
                        tracing::warn!(%error, "Whether the server's pushes arrive could not be written down.");
                    }
                }
            }
        }
    }
    Ok(summary)
}

/// Reads the receipts of `pushes` from `client` and writes down what they say of each push. The
/// ones to be read again later, and what the others say of the server's pushes.
async fn read_receipts(
    pool: &PgPool,
    service: &PgService,
    client: &ExpoPushClient,
    pushes: Vec<PendingExpoPushReceipt>,
    summary: &mut ExpoReceiptSweepSummary,
) -> (Vec<PendingExpoPushReceipt>, Vec<PushReceiptRead>) {
    let ids: Vec<String> = pushes.iter().map(|push| push.receipt_id.clone()).collect();
    let receipts = match client.poll_receipts(&ids).await {
        Ok(receipts) => receipts,
        // Older than receipts, or of another making: asking again would not help.
        Err(MessagingError::Provider {
            status_code: 404 | 405,
            ..
        }) if client.is_relay() => {
            tracing::warn!("The push relay (PUSH_NOTIFICATION_RELAY_URL) does not answer receipts, so whether the {} pushes it took were delivered is not known.", ids.len());
            return (Vec::new(), Vec::new());
        }
        Err(error) => {
            tracing::warn!(%error, "The receipts of {} pushes to phones cannot be read now; they are looked for again later.", ids.len());
            return (pushes, Vec::new());
        }
    };
    let receipts: BTreeMap<&str, &ExpoPushReceipt> = receipts
        .iter()
        .map(|receipt| (receipt.ticket_id.as_str(), receipt))
        .collect();
    let (mut again, mut read) = (Vec::new(), Vec::new());
    for push in pushes {
        let Some(receipt) = receipts.get(push.receipt_id.as_str()) else {
            again.push(push);
            continue;
        };
        summary.checked += 1;
        let is_delivered = receipt.status.eq_ignore_ascii_case("ok");
        // What Apple or Google did with it, for OneUptime Health > Delivery.
        if !push.is_delivery_counted {
            count_push_receipt(
                is_delivered,
                receipt.error_code.as_deref(),
                push.via == SentVia::Relay,
                push.user_on_call_log_timeline_id.is_some(),
                push.project_id.map(|id| id.to_string()).as_deref(),
            );
            read.push(PushReceiptRead {
                device_type: push.device_type.clone(),
                sent_at: push.sent_at,
                is_delivered,
                code: receipt.error_code.clone(),
            });
        }
        if is_delivered {
            summary.delivered += 1;
            continue;
        }
        summary.errors += 1;
        if let Err(error) = settle_not_delivered(pool, service, &push, receipt, summary).await {
            tracing::warn!(%error, "That a push did not reach its phone could not be written down; its receipt is read again later.");
            again.push(PendingExpoPushReceipt {
                is_delivery_counted: true,
                ..push
            });
        }
    }
    (again, read)
}

/// Does what follows from a push that did not reach its phone: a phone that is gone gets no more
/// of them, and the log of the push and its on-call page say why.
async fn settle_not_delivered(
    pool: &PgPool,
    service: &PgService,
    push: &PendingExpoPushReceipt,
    receipt: &ExpoPushReceipt,
    summary: &mut ExpoReceiptSweepSummary,
) -> Result<(), String> {
    let why = if receipt.error_code.as_deref() == Some(EXPO_DEVICE_NOT_REGISTERED) {
        let sent_at = DateTime::from_timestamp_millis(push.sent_at);
        summary.devices_unverified +=
            deactivate_gone_push_device(pool, &push.device_token, sent_at)
                .await
                .map_err(|error| error.to_string())?;
        if is_back(pool, push)
            .await
            .map_err(|error| error.to_string())?
        {
            REGISTERED_AGAIN.to_owned()
        } else {
            expo_device_gone_message()
        }
    } else {
        why_undeliverable(receipt)
    };
    let why = clip_text(&format!("Push notification not delivered. {why}"), 500);
    write_not_delivered(pool, service, push, &why).await
}

/// Whether the app registered the phone of a push again since the push was sent. The devices it did
/// not register again are marked by now.
async fn is_back(pool: &PgPool, push: &PendingExpoPushReceipt) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "UserPush"
               WHERE "deviceToken" = $1 AND "isVerified" = TRUE AND "deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR "projectId" = $2))"#,
    )
    .bind(push.device_token.trim())
    .bind(push.project_id)
    .fetch_one(pool)
    .await
}

/// Why Expo could not deliver a push that it took, in its own words where it says any.
fn why_undeliverable(receipt: &ExpoPushReceipt) -> String {
    let given = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    let code = given(&receipt.error_code).map(|code| format!(" ({code})"));
    let said = given(&receipt.message).map(|said| format!(": {said}"));
    format!(
        "Expo could not deliver it to the device{}{}",
        code.unwrap_or_default(),
        said.as_deref().unwrap_or(".")
    )
}

/// Writes on the log of a push and on its on-call page that it did not reach the phone, where they
/// still say that it was sent.
async fn write_not_delivered(
    pool: &PgPool,
    service: &PgService,
    push: &PendingExpoPushReceipt,
    why: &str,
) -> Result<(), String> {
    let on_its_page = match push.user_on_call_log_timeline_id {
        Some(page) => {
            // A push does not ring.
            let from = &PROVIDER_REPORT_MOVES_ON_FROM[..2];
            record_provider_report(service, page, "Error", why, from)
                .await
                .map(|_| ())
        }
        None => Ok(()),
    };
    if let Some(log) = push.push_log_id {
        sqlx::query(
            r#"UPDATE "PushNotificationLog"
               SET "status" = 'Error', "statusMessage" = $2,
                   "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $1 AND "status" = 'Success' AND "deletedAt" IS NULL"#,
        )
        .bind(log)
        .bind(why)
        .execute(pool)
        .await
        .map_err(|error| error.to_string())?;
    }
    on_its_page.map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;

    fn taken(receipt_id: String, sent_at: i64) -> PendingExpoPushReceipt {
        PendingExpoPushReceipt {
            receipt_id,
            device_token: "ExponentPushToken[ada]".to_owned(),
            device_type: Some("ios".to_owned()),
            via: SentVia::Expo,
            relay_url: None,
            sent_at,
            attempts: 0,
            is_delivery_counted: false,
            push_log_id: None,
            user_on_call_log_timeline_id: None,
            project_id: None,
        }
    }

    #[tokio::test]
    async fn a_server_without_valkey_notes_the_last_ten_thousand_pushes() -> Result<(), CacheError>
    {
        let queue = ExpoPushReceiptQueue::new(Arc::new(LocalCacheBackend::new(4)));
        let now = Utc::now().timestamp_millis();
        let pushes = (0..10_005).map(|push| taken(push.to_string(), now + push));
        queue.add(&pushes.collect::<Vec<_>>()).await;
        let open = queue.change(std::mem::take).await?;
        assert_eq!(open.len(), 10_000);
        assert_eq!(open[0].1.receipt_id, "5");
        Ok(())
    }

    #[test]
    fn a_push_that_expo_could_not_deliver_says_why_in_expos_words() {
        for (code, message, says) in [
            (
                Some("MessageTooBig"),
                Some("The notification is too big."),
                " (MessageTooBig): The notification is too big.",
            ),
            (Some("InvalidCredentials"), None, " (InvalidCredentials)."),
            (None, Some("Apple is away."), ": Apple is away."),
            (Some(""), Some(""), "."),
            (None, None, "."),
        ] {
            let receipt = ExpoPushReceipt {
                ticket_id: "push".to_owned(),
                status: "error".to_owned(),
                error_code: code.map(str::to_owned),
                message: message.map(str::to_owned),
            };
            let why = format!("Expo could not deliver it to the device{says}");
            assert_eq!(why_undeliverable(&receipt), why);
        }
    }

    #[test]
    fn a_receipt_is_looked_for_after_longer_and_longer_for_a_day() {
        let mut push = taken("push".to_owned(), 0);
        let mut looks = Vec::new();
        let mut now = FIRST_LOOK_MS;
        loop {
            push.attempts += 1;
            let Some(at) = push.next_look(now) else {
                break;
            };
            looks.push(at / MINUTE_MS);
            now = at;
        }
        assert_eq!(looks, [30, 60, 120, 240, 480, 960]);
        // A server that was away for an hour waits a moment too.
        push.attempts = 1;
        assert_eq!(push.next_look(70 * MINUTE_MS), Some(75 * MINUTE_MS));
        assert_eq!(push.next_look(EXPO_KEEPS_MS), None);
    }
}
