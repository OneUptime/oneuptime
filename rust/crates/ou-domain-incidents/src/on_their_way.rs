//! What pages people behind whoever asked for it: a run that pages its first level, each
//! notification that is sent, and what follows a page, such as the chat message that says how
//! far its run is. Nobody waits for them, neither the request that opens an incident nor the job
//! that runs every minute, so a provider that does not answer holds up nobody else's page. Node
//! never waits for one either. What follows for the members of an episode and the alerts linked to
//! an incident, once somebody moved it, is done here too.
//!
//! A server that stops waits for them, and for what else tells people ([`finish`]). A notification
//! it cannot wait for stays "Sending", and the job that runs every minute sends it again, here or
//! on another server (`policy_runs::user_on_call_pending`).

use crate::live_notifications::DispatchChannel;
use ou_runtime::on_their_way::OnTheirWay;
use ou_workers::notices_on_their_way;
use std::future::Future;
use std::sync::LazyLock;

/// How many notifications of one channel are sent at the same time.
const SENT_AT_ONCE: usize = 100;

/// How many of all that are being sent use the database at the same time.
const AT_THE_DATABASE: usize = 4;

static ON_THEIR_WAY: LazyLock<OnTheirWay<DispatchChannel>> =
    LazyLock::new(|| OnTheirWay::new(SENT_AT_ONCE, AT_THE_DATABASE));

/// Does `work` behind whoever asks for it.
pub(crate) fn start(work: impl Future<Output = ()> + Send + 'static) {
    ON_THEIR_WAY.start(work);
}

/// Does what follows a page behind whoever pages: draws its run's chat message again, tells its
/// policy's owners. The pages come first.
pub(crate) fn after_pages(work: impl Future<Output = ()> + Send + 'static) {
    ON_THEIR_WAY.start_after_sent(work);
}

/// Sends a notification of `channel` behind whoever pages, once it is its turn.
pub(crate) fn send(channel: DispatchChannel, sending: impl Future<Output = ()> + Send + 'static) {
    ON_THEIR_WAY.send(channel, sending);
}

/// How many are not done yet, pages and notices.
pub fn left() -> usize {
    ON_THEIR_WAY.left() + notices_on_their_way::left()
}

/// Waits until all are done, those they start themselves too: the pages, then what else tells
/// people, which may tell of a page.
pub async fn finish() {
    ON_THEIR_WAY.finish().await;
    notices_on_their_way::finish().await;
}
