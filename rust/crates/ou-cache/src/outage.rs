//! While Valkey is away: its connection is down, or it does not answer.
//!
//! fred keeps a command that is given while its connection is down until the connection is up
//! again, however long that takes, and everybody who asked waits with it: pages, API calls,
//! telemetry and paging stood still for as long as Valkey was away. [`follow_connection`] has
//! such a command refused at once instead, so that who asked can go on without Valkey.
//!
//! A Valkey that hangs closes no connection, and new ones to it are accepted: its machine
//! stands still or swaps, a firewall drops its packets, or one long script keeps it. Only an
//! answer says that it is there, so it is asked for one all the time ([`until_it_hangs`]), and
//! it is back when it has given one.
//!
//! What was to be replaced or deleted in Valkey meanwhile is out of date there. It is deleted
//! as soon as Valkey is back, before anything is read from it again ([`OutOfDate`]): the
//! permissions of somebody who left a project while Valkey was away do not come back with it.

use crate::valkey_backend::RELEASE_LOCK_LUA;
use crate::{CacheError, DistributedLock, LocalCacheBackend, LockLease};
use async_trait::async_trait;
use fred::error::{Error, ErrorKind};
use fred::prelude::{Client, ClientLike, KeysInterface};
use fred::types::config::{Options, Server};
use fred::types::{ClusterHash, CustomCommand};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::sync::broadcast::Receiver;
use tokio::sync::Notify;

/// What fred tells of the connections it loses, and of the tries that fail to make one again.
pub(crate) type LostConnections = Receiver<(Error, Option<Server>)>;

/// How long a command waits while Valkey is away: not zero, which is no limit to fred.
const WAIT_WHILE_AWAY: Duration = Duration::from_millis(1);

/// How often the connection is looked at while Valkey is away.
const LOOK_EVERY: Duration = Duration::from_millis(100);

/// How long after an answer Valkey is asked for the next one.
const ASK_EVERY: Duration = Duration::from_millis(500);

/// How long it has for an answer when it owes one: this process may have stood still itself.
const SECOND_LOOK: Duration = Duration::from_millis(250);

/// How long an answer may take, where commands have no limit of their own.
const ANSWERED_WITHIN: Duration = Duration::from_secs(5);

/// How long a Valkey that hung must have answered before it counts as back. It first carries
/// out what it was sent before, on the connection that was given up: a value that is out of
/// date must not be written after its deletion.
const SETTLED_AFTER: Duration = Duration::from_secs(1);

/// How many keys are deleted at once.
const DELETED_AT_ONCE: usize = 200;

/// How many keys are remembered at most while Valkey is away.
const MOST_REMEMBERED: usize = 200_000;

/// What [`follow_connection`] finds, for those who ask Valkey and for the subscriber.
#[derive(Debug, Default)]
pub(crate) struct Outage {
    is_away: AtomicBool,
    hangs: Notify,
}

impl Outage {
    /// That of a client that is connected, or not yet.
    pub(crate) fn starting(is_connected: bool) -> Self {
        Self {
            is_away: AtomicBool::new(!is_connected),
            hangs: Notify::new(),
        }
    }

    /// Whether Valkey is away: nothing is to be asked of it.
    pub(crate) fn is_now(&self) -> bool {
        self.is_away.load(Ordering::Acquire)
    }

    /// Ends when Valkey was found to hang: a connection to it is of no use, though it is up.
    pub(crate) async fn is_a_hang(&self) {
        self.hangs.notified().await;
    }
}

/// How Valkey went away.
enum Away {
    /// It was never there; fred goes on trying to connect.
    NotYet,
    /// Its connection is down; fred makes it again.
    Lost,
    /// Its connection is up, and it gives no answer, or says that it cannot.
    Hangs(Error),
}

/// Has `client` refuse its commands at once while Valkey is away: fred never sends a command
/// later that was refused so. Once Valkey is back, `out_of_date` is deleted first, then the
/// commands get their own time limit back. `lost` is `client`'s, taken before it connected.
pub(crate) async fn follow_connection(
    client: Client,
    out_of_date: Arc<OutOfDate>,
    outage: Arc<Outage>,
    mut lost: LostConnections,
) {
    let own_limit = client.perf_config().default_command_timeout;
    let mut starts_without = outage.is_now();
    loop {
        let away = if std::mem::take(&mut starts_without) {
            Away::NotYet
        } else {
            match until_away(&client, &out_of_date, &mut lost, own_limit).await {
                Some(away) => away,
                None => return,
            }
        };
        outage.is_away.store(true, Ordering::Release);
        limit_commands(&client, WAIT_WHILE_AWAY);
        match &away {
            Away::NotYet => {
                tracing::warn!("Valkey is not there yet: this server starts without it.");
            }
            Away::Lost => {
                tracing::warn!("The connection to Valkey is lost: this server goes on without it.");
            }
            Away::Hangs(error) => {
                tracing::warn!(%error, "Valkey does not answer: this server goes on without it.");
            }
        }
        let is_hanging = matches!(away, Away::Hangs(_));
        until_back(
            &client,
            &out_of_date,
            &outage,
            &mut lost,
            own_limit,
            is_hanging,
        )
        .await;
        outage.is_away.store(false, Ordering::Release);
        limit_commands(&client, own_limit);
        tracing::info!("Valkey is back.");
    }
}

/// Ends when Valkey is away, and says how; `None` when `client` is gone. What is out of date is
/// deleted as long as it is there.
async fn until_away(
    client: &Client,
    out_of_date: &OutOfDate,
    lost: &mut LostConnections,
    own_limit: Duration,
) -> Option<Away> {
    let error = tokio::select! {
        told = lost.recv() => {
            return (!matches!(told, Err(RecvError::Closed))).then_some(Away::Lost);
        }
        error = until_it_hangs(client, own_limit) => error,
        error = out_of_date.delete_while_it_answers(client, answered_within(own_limit)) => error,
    };
    if client.is_connected() && !was_told(lost) {
        Some(Away::Hangs(error))
    } else {
        Some(Away::Lost)
    }
}

/// Ends when Valkey leaves a command unanswered for as long as a command may take, on a
/// connection that is up. Never, where commands have no limit.
async fn until_it_hangs(client: &Client, own_limit: Duration) -> Error {
    if own_limit.is_zero() {
        return std::future::pending().await;
    }
    loop {
        tokio::time::sleep(ASK_EVERY).await;
        if !client.is_connected() || ask(client, own_limit).await.is_ok() {
            continue;
        }
        if let Err(error) = ask(client, SECOND_LOOK).await {
            return error;
        }
    }
}

/// Ends when Valkey is back: it is connected, it answers, and what is out of date there is
/// gone. While it hangs, its connections are made anew: it may have been replaced by another,
/// which only a new connection finds.
async fn until_back(
    client: &Client,
    out_of_date: &OutOfDate,
    outage: &Outage,
    lost: &mut LostConnections,
    own_limit: Duration,
    mut is_hanging: bool,
) {
    let limit = answered_within(own_limit);
    let mut has_hung = false;
    let mut answers_since: Option<Instant> = None;
    loop {
        if std::mem::take(&mut is_hanging) {
            has_hung = true;
            answers_since = None;
            outage.hangs.notify_one();
            if let Err(error) = client.force_reconnection().await {
                tracing::debug!(%error, "The connection to Valkey could not be made anew.");
            }
        }
        tokio::time::sleep(LOOK_EVERY).await;
        // Every try to connect again that fails is told too, and that a connection is lost is
        // told a moment before the client says that it is not connected.
        if was_told(lost) || !client.is_connected() {
            answers_since = None;
            continue;
        }
        if ask(client, limit).await.is_err() {
            answers_since = None;
            is_hanging = client.is_connected() && !was_told(lost);
            continue;
        }
        let since = *answers_since.get_or_insert_with(Instant::now);
        if has_hung && since.elapsed() < SETTLED_AFTER {
            continue;
        }
        let is_deleted = out_of_date.delete_from(client, limit).await.is_ok();
        if was_told(lost) {
            continue;
        }
        if is_deleted {
            return;
        }
        is_hanging = client.is_connected();
    }
}

/// How long an answer may take: as long as a command, or [`ANSWERED_WITHIN`] where that is no
/// limit.
fn answered_within(own_limit: Duration) -> Duration {
    if own_limit.is_zero() {
        ANSWERED_WITHIN
    } else {
        own_limit
    }
}

/// Asks Valkey for an answer, whatever it is: an error when it gives none within `limit`, or
/// says that it cannot answer anything yet.
async fn ask(client: &Client, limit: Duration) -> Result<(), Error> {
    let options = Options {
        timeout: Some(limit),
        ..Options::default()
    };
    match client.with_options(&options).ping::<()>(None).await {
        Err(error) if is_away(&error) => Err(error),
        _ => Ok(()),
    }
}

/// Whether the loss of a connection was told since this was asked last.
fn was_told(lost: &mut LostConnections) -> bool {
    let mut is_told = false;
    while !matches!(
        lost.try_recv(),
        Err(TryRecvError::Empty | TryRecvError::Closed)
    ) {
        is_told = true;
    }
    is_told
}

/// Every command `client` is given from now on takes at most `limit`.
fn limit_commands(client: &Client, limit: Duration) {
    let mut config = client.perf_config();
    config.default_command_timeout = limit;
    client.update_perf_config(config);
}

/// Whether `error` says that Valkey is away, and nothing about what was asked: the connection
/// failed, no answer came in time, or Valkey cannot answer anything yet (it is starting, or its
/// primary is being replaced).
pub(crate) fn is_away(error: &Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::IO | ErrorKind::Timeout | ErrorKind::Canceled | ErrorKind::Backpressure
    ) || ["LOADING ", "MASTERDOWN ", "READONLY "]
        .iter()
        .any(|answer| error.details().starts_with(answer))
}

/// A lock among the installation's servers for work that must not stop while Valkey is away:
/// it is taken in this process alone then, as on a server without Valkey.
#[derive(Clone)]
pub struct LockWhileAwayToo {
    shared: Arc<dyn DistributedLock>,
    own: Arc<LocalCacheBackend>,
}

impl fmt::Debug for LockWhileAwayToo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LockWhileAwayToo").finish_non_exhaustive()
    }
}

impl LockWhileAwayToo {
    /// `shared`, and `own`, this process's, while it says that Valkey is away.
    pub fn new(shared: Arc<dyn DistributedLock>, own: Arc<LocalCacheBackend>) -> Self {
        Self { shared, own }
    }
}

#[async_trait]
impl DistributedLock for LockWhileAwayToo {
    async fn acquire(&self, key: &str, ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        // Taken here while Valkey was away, and Valkey, back since, knows nothing of it.
        if self.own.is_locked(key) {
            return Ok(None);
        }
        match self.shared.acquire(key, ttl).await {
            Err(error) if error.is_away() => self.own.acquire(key, ttl).await,
            answer => answer,
        }
    }

    async fn release(&self, lease: &LockLease) -> Result<bool, CacheError> {
        if self.own.release(lease).await? {
            return Ok(true);
        }
        self.shared.release(lease).await
    }

    async fn extend(&self, lease: &LockLease, ttl: Duration) -> Result<bool, CacheError> {
        if self.own.extend(lease, ttl).await? {
            return Ok(true);
        }
        self.shared.extend(lease, ttl).await
    }

    fn supports_extend(&self) -> bool {
        self.shared.supports_extend()
    }
}

/// The keys whose value in Valkey is out of date: a change to them did not reach it.
#[derive(Debug, Default)]
pub(crate) struct OutOfDate {
    keys: Mutex<Remembered>,
    remembered: Notify,
}

#[derive(Debug, Default)]
struct Remembered {
    /// Each key, with the value it is deleted for alone (a lock's owner), or `None` when it is
    /// deleted whatever it holds.
    keys: HashMap<String, Option<String>>,
    /// Those being deleted now: out of date until Valkey has said that they are gone.
    being_deleted: Vec<(String, Option<String>)>,
    /// Whether more changed than is remembered: said once an outage.
    is_full: bool,
}

impl OutOfDate {
    /// Whether what `key` holds in Valkey must not be read: it is out of date.
    pub(crate) fn holds(&self, key: &str) -> bool {
        let remembered = self.keys.lock();
        remembered.keys.contains_key(key)
            || remembered.being_deleted.iter().any(|(name, _)| name == key)
    }

    /// Remembers that `key` is to be deleted; with `only_if`, only while it holds that value.
    pub(crate) fn remember(&self, key: &str, only_if: Option<&str>) {
        self.keys.lock().remember(key, only_if);
        self.remembered.notify_one();
    }

    /// Deletes them as they come. Ends when Valkey is away.
    async fn delete_while_it_answers(&self, client: &Client, limit: Duration) -> Error {
        loop {
            self.remembered.notified().await;
            if let Err(error) = self.delete_from(client, limit).await {
                return error;
            }
        }
    }

    /// Deletes them from Valkey, within `limit` each: an error when it is away, and some are
    /// left. One Valkey refuses to delete for another reason is logged and given up. None is
    /// forgotten when this is not carried through.
    async fn delete_from(&self, client: &Client, limit: Duration) -> Result<(), Error> {
        let options = Options {
            timeout: Some(limit),
            ..Options::default()
        };
        let client = client.with_options(&options);
        loop {
            let some = self.keys.lock().next_to_delete();
            if some.is_empty() {
                return Ok(());
            }
            let deletions = some.iter().map(|(key, only_if)| {
                let client = &client;
                async move {
                    match only_if {
                        None => client.del::<i64, _>(key.as_str()).await,
                        Some(value) => {
                            // The key is the third argument: it says which server has it.
                            let delete =
                                CustomCommand::new_static("EVAL", ClusterHash::Offset(2), false);
                            let arguments = vec![RELEASE_LOCK_LUA, "1", key, value];
                            client.custom::<i64, _>(delete, arguments).await
                        }
                    }
                }
            });
            let deleted = futures::future::join_all(deletions).await;
            let mut remembered = self.keys.lock();
            remembered.being_deleted.clear();
            let mut away = None;
            for (deleted, (key, only_if)) in deleted.into_iter().zip(&some) {
                match deleted {
                    Ok(_) => {}
                    Err(error) if is_away(&error) => {
                        remembered.remember(key, only_if.as_deref());
                        away = Some(error);
                    }
                    Err(error) => {
                        tracing::error!(%key, %error, "A value that is out of date could not be deleted from Valkey: it is served until it runs out.");
                    }
                }
            }
            if let Some(error) = away {
                return Err(error);
            }
        }
    }
}

impl Remembered {
    fn remember(&mut self, key: &str, only_if: Option<&str>) {
        if self.keys.len() >= MOST_REMEMBERED && !self.keys.contains_key(key) {
            if !std::mem::replace(&mut self.is_full, true) {
                tracing::error!("More than {MOST_REMEMBERED} values changed while Valkey was away: some of those it holds stay out of date until they run out.");
            }
            return;
        }
        match self.keys.get(key) {
            // Deleted whatever it holds: that covers the one value too.
            Some(None) => {}
            _ => {
                self.keys
                    .insert(key.to_string(), only_if.map(str::to_string));
            }
        }
    }

    /// Some to delete next, kept in `being_deleted` too; none when all are gone.
    fn next_to_delete(&mut self) -> Vec<(String, Option<String>)> {
        // Nobody has said that these are gone.
        for (key, only_if) in std::mem::take(&mut self.being_deleted) {
            self.remember(&key, only_if.as_deref());
        }
        let names: Vec<String> = self.keys.keys().take(DELETED_AT_ONCE).cloned().collect();
        self.being_deleted = names
            .into_iter()
            .filter_map(|name| self.keys.remove_entry(&name))
            .collect();
        if self.being_deleted.is_empty() {
            self.is_full = false;
        }
        self.being_deleted.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A lock of the servers whose Valkey is away while `is_away` says so.
    #[derive(Clone)]
    struct Shared {
        locks: LocalCacheBackend,
        is_away: Arc<Mutex<bool>>,
    }

    impl Shared {
        fn reached(&self) -> Result<&LocalCacheBackend, CacheError> {
            if *self.is_away.lock() {
                Err(CacheError::Away("it is not connected".to_string()))
            } else {
                Ok(&self.locks)
            }
        }
    }

    #[async_trait]
    impl DistributedLock for Shared {
        async fn acquire(&self, key: &str, ttl: Duration) -> Result<Option<LockLease>, CacheError> {
            self.reached()?.acquire(key, ttl).await
        }

        async fn release(&self, lease: &LockLease) -> Result<bool, CacheError> {
            self.reached()?.release(lease).await
        }

        async fn extend(&self, lease: &LockLease, ttl: Duration) -> Result<bool, CacheError> {
            self.reached()?.extend(lease, ttl).await
        }

        fn supports_extend(&self) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn work_that_must_not_stop_takes_its_lock_while_valkey_is_away(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let is_away = Arc::new(Mutex::new(false));
        let shared = Shared {
            locks: LocalCacheBackend::new(10),
            is_away: Arc::clone(&is_away),
        };
        let own = Arc::new(LocalCacheBackend::new(10));
        let lock = LockWhileAwayToo::new(Arc::new(shared.clone()), own);
        let ttl = Duration::from_secs(60);
        // Valkey is there: the servers' own lock, which another server sees.
        let lease = lock.acquire("m", ttl).await?.ok_or("free")?;
        assert_eq!(shared.locks.acquire("m", ttl).await?, None);
        assert!(lock.extend(&lease, ttl).await?);
        assert!(lock.release(&lease).await?);

        *is_away.lock() = true;
        let lease = lock.acquire("m", ttl).await?.ok_or("free here")?;
        assert_eq!(lock.acquire("m", ttl).await?, None);
        assert!(lock.extend(&lease, ttl).await?);
        // Back before the work is done: it is still held in this process.
        *is_away.lock() = false;
        assert_eq!(lock.acquire("m", ttl).await?, None);
        assert!(lock.extend(&lease, ttl).await?);
        assert!(lock.release(&lease).await?);
        assert!(!lock.release(&lease).await?);
        assert!(lock.acquire("m", ttl).await?.is_some());
        assert!(lock.supports_extend());
        assert!(format!("{lock:?}").starts_with("LockWhileAwayToo"));
        Ok(())
    }

    #[test]
    fn what_valkey_answers_about_a_command_does_not_say_that_it_is_away() {
        let kinds = [
            (ErrorKind::IO, "Connection closed.", true),
            (ErrorKind::Timeout, "No answer came in time.", true),
            (ErrorKind::Canceled, "Connection closed unexpectedly.", true),
            (
                ErrorKind::Backpressure,
                "Max number of in-flight commands reached.",
                true,
            ),
            (
                ErrorKind::Unknown,
                "LOADING Valkey is loading the dataset in memory",
                true,
            ),
            (
                ErrorKind::Unknown,
                "READONLY You can't write against a read only replica.",
                true,
            ),
            (
                ErrorKind::InvalidArgument,
                "WRONGTYPE Operation against a key",
                false,
            ),
            (
                ErrorKind::Unknown,
                "OOM command not allowed when used memory > 'maxmemory'.",
                false,
            ),
            (ErrorKind::Auth, "NOAUTH Authentication required.", false),
        ];
        for (kind, details, expected) in kinds {
            assert_eq!(is_away(&Error::new(kind, details)), expected, "{details}");
        }
    }

    #[test]
    fn no_more_keys_are_remembered_than_fit() {
        let mut remembered = Remembered::default();
        for number in 0..=MOST_REMEMBERED {
            remembered.remember(&number.to_string(), None);
        }
        assert_eq!(remembered.keys.len(), MOST_REMEMBERED);
        assert!(remembered.is_full);
        remembered.remember("0", Some("one that is remembered already"));
        assert_eq!(remembered.keys.len(), MOST_REMEMBERED);
        remembered.keys.clear();
        assert!(remembered.next_to_delete().is_empty());
        assert!(!remembered.is_full);
    }

    #[test]
    fn a_key_out_of_date_whatever_it_holds_stays_so() {
        let keys = OutOfDate::default();
        keys.remember("a", Some("owner"));
        keys.remember("a", None);
        keys.remember("a", Some("other"));
        keys.remember("b", Some("owner"));
        assert!(keys.holds("a") && keys.holds("b") && !keys.holds("c"));
        let mut remembered = keys.keys.lock();
        assert_eq!(remembered.keys.get("a"), Some(&None));
        assert_eq!(remembered.keys.get("b"), Some(&Some("owner".to_string())));
        // They are out of date until Valkey has said that they are gone, and deleted again when
        // it has not.
        assert_eq!(remembered.next_to_delete().len(), 2);
        assert!(remembered.keys.is_empty());
        drop(remembered);
        assert!(keys.holds("a"));
        assert_eq!(keys.keys.lock().next_to_delete().len(), 2);
        keys.keys.lock().being_deleted.clear();
        assert!(keys.keys.lock().next_to_delete().is_empty());
        assert!(!keys.holds("a"));
    }
}
