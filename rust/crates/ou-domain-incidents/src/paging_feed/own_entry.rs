//! The order of a page's entries in a feed: first its own, which says who is paged, then what
//! became of its notifications. These are on their way before the own entry is written, and a
//! mail server that refuses at once is quicker than that.

use ou_runtime::job_places::WaitsOutside;
use std::future::Future;
use tokio::sync::watch;

tokio::task_local! {
    /// The own entry of the page of which the task sends a notification.
    static OWN_ENTRY: OwnEntry;
}

/// The own entry of a page that starts, for those who send its notifications meanwhile.
#[derive(Debug, Clone)]
pub(crate) struct OwnEntry(watch::Receiver<()>);

impl OwnEntry {
    /// An entry that is to come until the sender beside it is dropped.
    pub(crate) fn to_come() -> (watch::Sender<()>, Self) {
        let (to_come, own_entry) = watch::channel(());
        (to_come, Self(own_entry))
    }
}

/// Runs `sending`, which sends a notification of a page: what the feed is told of it waits for
/// the page's `own_entry`, when that is to come.
pub(crate) async fn after<F: Future>(own_entry: Option<OwnEntry>, sending: F) -> F::Output {
    match own_entry {
        Some(own_entry) => OWN_ENTRY.scope(own_entry, sending).await,
        None => sending.await,
    }
}

/// Waits until the own entry is written of the page of which this task sends a notification.
pub(super) async fn written() {
    if let Ok(OwnEntry(mut own_entry)) = OWN_ENTRY.try_with(OwnEntry::clone) {
        // Nothing is ever sent: it ends as the sender is dropped.
        let _ = own_entry.changed().outside().await;
    }
}
