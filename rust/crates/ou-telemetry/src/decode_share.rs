//! The share that a request has of the memory for those that are read at the same time.
//!
//! The requests of most protocols are read by many functions. A layer around their routes gives
//! each request its share ([`in_its_share`]), which it has until it is answered: it waits for room
//! before its body is read, and what its records take beyond that is added as they are counted.

use crate::decode_budget::{
    DecodeByteLease, TelemetryDecodeBudgetTimeoutError, TelemetryDecodeByteBudget,
    DEFAULT_DECODE_BUDGET_TIMEOUT,
};
use parking_lot::Mutex;
use std::future::Future;
use std::sync::Arc;

/// How much more a request takes at a time once it comes to more than its share.
const STEP_BYTES: usize = 1024 * 1024;

tokio::task_local! {
    // The share of the request that is worked on.
    static SHARE: Arc<Mutex<Share>>;
}

struct Share {
    budget: TelemetryDecodeByteBudget,
    /// Whose request it is, once that is known.
    project: Option<Arc<str>>,
    lease: DecodeByteLease,
    /// What the request takes as far as it is counted.
    counted: usize,
    /// Whether its body is being unpacked. That says itself what the request takes.
    is_unpacking: bool,
    /// Whether there was no room for it.
    is_refused: bool,
}

impl Share {
    /// What it is a share of, and whose.
    fn of_whom(&self) -> (TelemetryDecodeByteBudget, Option<Arc<str>>) {
        (self.budget.clone(), self.project.clone())
    }

    /// Gives back what it has.
    fn give_back(&mut self) {
        self.counted = 0;
        self.lease = self.budget.empty_lease(self.project.as_deref());
    }

    /// Counts `bytes` more. `false` where that is more than it has and there is no room for them.
    fn take(&mut self, bytes: usize) -> bool {
        if self.is_unpacking {
            return true;
        }
        self.counted = self.counted.saturating_add(bytes);
        let has_room = self.counted <= self.lease.bytes()
            || self.lease.grow(self.counted.saturating_add(STEP_BYTES));
        self.is_refused |= !has_room;
        has_room
    }
}

/// Works on `request`, which has its share of `budget` until it is answered. Says beside the
/// answer whether there was no room for it.
pub async fn in_its_share<F: Future>(
    budget: &TelemetryDecodeByteBudget,
    request: F,
) -> (F::Output, bool) {
    let share = Arc::new(Mutex::new(Share {
        budget: budget.clone(),
        project: None,
        lease: budget.empty_lease(None),
        counted: 0,
        is_unpacking: false,
        is_refused: false,
    }));
    let answer = SHARE.scope(Arc::clone(&share), request).await;
    let is_refused = share.lock().is_refused;
    (answer, is_refused)
}

/// Says that the request that is worked on is one of `project_id`: all of a project's requests
/// leave a part of the budget to the others.
pub fn share_is_of(project_id: &str) {
    let _ = SHARE.try_with(|share| share.lock().project = Some(Arc::from(project_id)));
}

/// `work`, to be done on another thread, with the share of the request that is worked on here.
pub fn in_this_share<T>(work: impl FnOnce() -> T) -> impl FnOnce() -> T {
    let share = SHARE.try_with(Arc::clone);
    move || match share {
        Ok(share) => SHARE.sync_scope(share, work),
        Err(_) => work(),
    }
}

/// Waits until there is room for `bytes` of the request that is worked on, in place of what it
/// has. What is read outside of [`in_its_share`] does not wait.
pub async fn wait_for_share(bytes: usize) -> Result<(), TelemetryDecodeBudgetTimeoutError> {
    let Ok(share) = SHARE.try_with(Arc::clone) else {
        return Ok(());
    };
    // Two requests that kept what they have could wait for each other.
    share.lock().give_back();
    let (budget, project) = share.lock().of_whom();
    let timeout = Some(DEFAULT_DECODE_BUDGET_TIMEOUT);
    let lease = budget.acquire_of(project.as_deref(), bytes, timeout).await;
    let mut share = share.lock();
    share.is_refused = lease.is_err();
    share.lease = lease?;
    Ok(())
}

/// Unpacks a body with `unpacking`, which says how much room its request needs, and waits for
/// that. Few are unpacked before there is room for them. One that cannot be unpacked waits for
/// nothing more.
pub async fn unpack_in_share<T, E>(
    unpacking: impl Future<Output = Result<(T, usize), E>>,
) -> Result<Result<T, E>, TelemetryDecodeBudgetTimeoutError> {
    let Ok(share) = SHARE.try_with(Arc::clone) else {
        return Ok(unpacking.await.map(|(unpacked, _)| unpacked));
    };
    share.lock().give_back();
    let (budget, project) = share.lock().of_whom();
    let place = budget.place_to_unpack(project.as_deref()).await;
    share.lock().is_refused = place.is_err();
    let _place = place?;
    share.lock().is_unpacking = true;
    let unpacked = unpacking.await;
    share.lock().is_unpacking = false;
    let (unpacked, bytes) = match unpacked {
        Ok(unpacked) => unpacked,
        Err(error) => return Ok(Err(error)),
    };
    wait_for_share(bytes).await?;
    Ok(Ok(unpacked))
}

/// Counts `bytes` more that the request that is worked on takes. `false` where that is more than
/// its share and there is no room for a larger one.
pub(crate) fn take_of_share(bytes: usize) -> bool {
    let has_room = SHARE.try_with(|share| share.lock().take(bytes));
    has_room.unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::future::join_all;
    use std::error::Error;
    use std::time::Duration;

    const MB: usize = 1024 * 1024;

    #[tokio::test]
    async fn a_request_has_its_share_until_it_is_answered() -> Result<(), Box<dyn Error>> {
        let budget = TelemetryDecodeByteBudget::new(8 * MB);
        let others = budget.acquire(4 * MB, None).await?;
        let request = async {
            wait_for_share(2 * MB).await?;
            assert_eq!(budget.in_flight_bytes(), 6 * MB);
            // What it waited for is enough for this.
            assert!(take_of_share(MB));
            assert_eq!(budget.in_flight_bytes(), 6 * MB);
            // What is read already may take as much again as the budget has.
            assert!(take_of_share(8 * MB));
            assert_eq!(budget.in_flight_bytes(), 14 * MB);
            // Its share goes with it to another thread.
            let elsewhere = tokio::task::spawn_blocking(in_this_share(|| take_of_share(8 * MB)));
            Ok::<_, Box<dyn Error>>(elsewhere.await?)
        };
        let (has_room, is_refused) = in_its_share(&budget, request).await;
        assert!(!has_room? && is_refused);
        assert_eq!(budget.in_flight_bytes(), 4 * MB);

        // One that waits again gives back what it has, and starts anew.
        let request = async {
            wait_for_share(3 * MB).await?;
            assert!(take_of_share(8 * MB) && !take_of_share(8 * MB));
            wait_for_share(MB).await?;
            assert_eq!(budget.in_flight_bytes(), 5 * MB);
            Ok::<_, TelemetryDecodeBudgetTimeoutError>(take_of_share(MB))
        };
        let (has_room, is_refused) = in_its_share(&budget, request).await;
        assert!(has_room? && !is_refused);
        drop(others);
        assert_eq!(budget.in_flight_bytes(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn few_requests_are_unpacked_before_there_is_room_for_them() -> Result<(), Box<dyn Error>>
    {
        let budget = TelemetryDecodeByteBudget::new(8 * MB);
        let others = budget.acquire(8 * MB, None).await?;
        let unpacked = Mutex::new(0);
        let request = || {
            let unpacking = async {
                *unpacked.lock() += 1;
                // Counted, but not taken: it is waited for.
                assert!(take_of_share(100 * MB));
                Ok::<_, &str>(((), MB))
            };
            in_its_share(&budget, unpack_in_share(unpacking))
        };
        let requests = join_all((0..6).map(|_| request()));
        tokio::pin!(requests);
        let waiting = tokio::time::timeout(Duration::from_millis(50), &mut requests).await;
        assert!(waiting.is_err(), "they did not wait");
        assert_eq!((*unpacked.lock(), budget.waiting_count()), (4, 6));
        drop(others);
        for (answer, is_refused) in requests.await {
            assert_eq!((answer, is_refused), (Ok(Ok(())), false));
        }
        assert_eq!((*unpacked.lock(), budget.in_flight_bytes()), (6, 0));

        // One that cannot be unpacked is answered at once, however little room there is.
        let _others = budget.acquire(8 * MB, None).await?;
        let unpacking = async { Err::<((), usize), _>("a broken body") };
        let (answer, is_refused) = in_its_share(&budget, unpack_in_share(unpacking)).await;
        assert_eq!((answer, is_refused), (Ok(Err("a broken body")), false));
        Ok(())
    }

    #[tokio::test]
    async fn a_request_waits_for_the_others_of_its_project() -> Result<(), Box<dyn Error>> {
        let budget = TelemetryDecodeByteBudget::new(8 * MB);
        // As much as one project may have, of what is read and of the places to unpack.
        let others = budget.acquire_of(Some("shop"), 6 * MB, None).await?;
        let mut places = Vec::new();
        for _ in 0..3 {
            places.push(budget.place_to_unpack(Some("shop")).await?);
        }
        let waits = |project: &'static str, is_packed: bool| {
            let request = async move {
                share_is_of(project);
                if is_packed {
                    let unpacking = async { Ok::<_, &str>(((), MB)) };
                    unpack_in_share(unpacking).await.is_ok()
                } else {
                    wait_for_share(MB).await.is_ok()
                }
            };
            let answered = in_its_share(&budget, request);
            async {
                tokio::time::timeout(Duration::from_millis(50), answered)
                    .await
                    .is_err()
            }
        };
        for is_packed in [false, true] {
            assert!(waits("shop", is_packed).await);
            assert!(!waits("bank", is_packed).await);
        }
        drop((others, places));
        assert_eq!(budget.in_flight_bytes(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn what_is_read_outside_of_a_share_does_not_wait() -> Result<(), Box<dyn Error>> {
        wait_for_share(100 * MB).await?;
        let unpacking = async { Ok::<_, &str>((1, 100 * MB)) };
        assert_eq!(unpack_in_share(unpacking).await, Ok(Ok(1)));
        assert!(take_of_share(100 * MB) && in_this_share(|| take_of_share(100 * MB))());
        Ok(())
    }
}
