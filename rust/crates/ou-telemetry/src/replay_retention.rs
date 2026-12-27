//! How long a session replay is kept: as its application says, whatever the project keeps its
//! other telemetry for.

/// The days that a replay may be kept for, which are the ones the Dashboard offers
/// (`SESSION_REPLAY_ALLOWED_RETENTION_DAYS`).
const ALLOWED_DAYS: [i64; 5] = [1, 7, 14, 30, 90];

/// The days of an application that asks for none.
const DEFAULT_DAYS: i64 = 7;

/// The days that the replays of an application are kept which asks for `requested`
/// (`sessionReplayRetentionInDays`): the next that a replay may be kept for, at most the longest.
pub fn session_replay_retention_in_days(requested: Option<i64>) -> i64 {
    let Some(requested) = requested.filter(|days| *days > 0) else {
        return DEFAULT_DAYS;
    };
    ALLOWED_DAYS
        .into_iter()
        .find(|allowed| requested <= *allowed)
        .unwrap_or(ALLOWED_DAYS[ALLOWED_DAYS.len() - 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replay_is_kept_for_the_next_retention_that_a_replay_may_have() {
        for (requested, days) in [
            (None, 7),
            (Some(i64::MIN), 7),
            (Some(-1), 7),
            (Some(0), 7),
            (Some(1), 1),
            (Some(2), 7),
            (Some(7), 7),
            (Some(8), 14),
            (Some(14), 14),
            (Some(15), 30),
            (Some(30), 30),
            (Some(31), 90),
            (Some(90), 90),
            (Some(91), 90),
            (Some(i64::MAX), 90),
        ] {
            let kept = session_replay_retention_in_days(requested);
            assert_eq!(kept, days, "{requested:?}");
        }
    }
}
