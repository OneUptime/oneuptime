//! Where a read that stopped early got to, for a product that lists what it made oldest first.

use crate::FetchWindow;
use chrono::{DateTime, Utc};

/// Records came out of the order they were asked for in, so nothing says that every one before
/// the last was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OutOfOrder;

/// When the last record read was created, where the next poll goes on from: `created` is when each
/// was, in the order they came. A time outside the window says nothing of it, as the product was
/// asked for none.
pub(crate) fn resume_point(
    created: impl IntoIterator<Item = Option<DateTime<Utc>>>,
    window: FetchWindow,
) -> Result<Option<DateTime<Utc>>, OutOfOrder> {
    let mut latest: Option<DateTime<Utc>> = None;
    for created in created.into_iter().flatten() {
        if !(window.start..window.end).contains(&created) {
            continue;
        }
        if latest.is_some_and(|latest| created < latest) {
            return Err(OutOfOrder);
        }
        latest = Some(created);
    }
    Ok(latest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn a_read_resumes_after_the_last_record_of_the_window_and_never_past_one_out_of_order() {
        let start = DateTime::<Utc>::UNIX_EPOCH;
        let at = |minutes: i64| Some(start + Duration::minutes(minutes));
        let window = FetchWindow {
            start,
            end: start + Duration::hours(1),
        };
        for (created, resume) in [
            (vec![], Ok(None)),
            (vec![None], Ok(None)),
            (vec![at(1), None, at(5), at(5)], Ok(at(5))),
            // Outside the window, before and after it.
            (vec![at(-5), at(10), at(60)], Ok(at(10))),
            (vec![at(5), at(4)], Err(OutOfOrder)),
        ] {
            assert_eq!(resume_point(created.clone(), window), resume, "{created:?}");
        }
    }
}
