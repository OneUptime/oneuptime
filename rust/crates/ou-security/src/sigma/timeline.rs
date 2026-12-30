//! When a correlation's steps happened (`CorrelationTimeline.ts`): from the times each of its
//! rules matched for one group, whether they all did within its time span - in order, or together
//! - and the latest time they did.

/// A group's match: when its first and last step happened, and each step's own time (`None` for
/// one that did not, where not all must).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorrelationMatch {
    /// The first step's time, in milliseconds.
    pub start: i64,
    /// The last step's.
    pub end: i64,
    /// Each step's.
    pub step_times: Vec<Option<i64>>,
}

fn sorted(times: &[i64]) -> Vec<i64> {
    let mut times = times.to_vec();
    times.sort_unstable();
    times
}

/// When a step that takes `minimum` events within `window_ms` happened: the time of each event
/// that made it (`countStepTimes`).
pub fn count_step_times(times: &[i64], window_ms: i64, minimum: usize) -> Vec<i64> {
    let times = sorted(times);
    let (needed, window) = (minimum.max(1), window_ms.max(1));
    let mut happened = Vec::new();
    let mut left = 0;
    for (right, end) in times.iter().copied().enumerate() {
        while times[left] <= end - window {
            left += 1;
        }
        if right - left + 1 >= needed {
            happened.push(end);
        }
    }
    happened
}

/// The latest time every step happened in order within `window_ms`, its last step no earlier
/// than `not_before` (`findOrderedChain`).
pub fn find_ordered_chain(
    step_times: &[Vec<i64>],
    window_ms: i64,
    not_before: i64,
) -> Option<CorrelationMatch> {
    let steps: Vec<Vec<i64>> = step_times.iter().map(|times| sorted(times)).collect();
    let (last, before) = steps.split_last()?;
    for end in last.iter().rev().copied() {
        if end < not_before {
            return None;
        }
        let mut chain = vec![end];
        let mut current = end;
        for times in before.iter().rev() {
            let Some(at) = times
                .partition_point(|time| *time <= current)
                .checked_sub(1)
            else {
                break;
            };
            current = times[at];
            chain.push(current);
        }
        if chain.len() == steps.len() && end - current <= window_ms {
            chain.reverse();
            return Some(CorrelationMatch {
                start: current,
                end,
                step_times: chain.into_iter().map(Some).collect(),
            });
        }
    }
    None
}

/// The latest time at least `minimum_steps` of the steps happened within `window_ms`, in any
/// order, the last event of them no earlier than `not_before` (`findTogetherWindow`).
pub fn find_together_window(
    step_times: &[Vec<i64>],
    window_ms: i64,
    minimum_steps: usize,
    not_before: i64,
) -> Option<CorrelationMatch> {
    let needed = minimum_steps.max(1).min(step_times.len());
    let mut events: Vec<(i64, usize)> = step_times
        .iter()
        .enumerate()
        .flat_map(|(step, times)| times.iter().map(move |time| (*time, step)))
        .collect();
    events.sort_unstable();
    let mut counts = vec![0_usize; step_times.len()];
    let (mut distinct, mut left) = (0, 0);
    let mut best = None;
    for (right, (time, step)) in events.iter().copied().enumerate() {
        if counts[step] == 0 {
            distinct += 1;
        }
        counts[step] += 1;
        while events[left].0 < time - window_ms {
            let leaving = events[left].1;
            counts[leaving] -= 1;
            if counts[leaving] == 0 {
                distinct -= 1;
            }
            left += 1;
        }
        if distinct >= needed && time >= not_before {
            best = Some((left, right));
        }
    }
    let (left, right) = best?;
    let mut matched = vec![None; step_times.len()];
    for (time, step) in &events[left..=right] {
        matched[*step] = matched[*step].max(Some(*time));
    }
    Some(CorrelationMatch {
        start: events[left].0,
        end: events[right].0,
        step_times: matched,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_step_of_many_events_happens_each_time_enough_are_close() {
        assert_eq!(count_step_times(&[30, 10, 20, 100], 25, 3), [30]);
        assert_eq!(count_step_times(&[10, 20, 30, 40], 21, 2), [20, 30, 40]);
        // An event a whole window before is outside it.
        assert_eq!(count_step_times(&[10, 20], 10, 2), Vec::<i64>::new());
        assert_eq!(count_step_times(&[5], 10, 0), [5]);
    }

    #[test]
    fn steps_in_order_are_found_at_their_latest() -> TestResult {
        let steps = vec![vec![10, 50], vec![20, 60], vec![30, 70]];
        let found = find_ordered_chain(&steps, 20, 0).ok_or("a match")?;
        assert_eq!((found.start, found.end), (50, 70));
        assert_eq!(found.step_times, [Some(50), Some(60), Some(70)]);
        // Two steps of one moment are in order.
        assert!(find_ordered_chain(&[vec![5], vec![5]], 0, 0).is_some());
        // The other way round, too far apart, or over before the run.
        assert!(find_ordered_chain(&[vec![20], vec![10]], 100, 0).is_none());
        assert!(find_ordered_chain(&[vec![10], vec![40]], 20, 0).is_none());
        assert!(find_ordered_chain(&steps, 20, 71).is_none());
        // The latest end is too far from its start, and an earlier one is not.
        let gap = vec![vec![10], vec![20, 900]];
        assert_eq!(
            find_ordered_chain(&gap, 20, 0).map(|found| found.end),
            Some(20)
        );
        assert!(find_ordered_chain(&[], 10, 0).is_none());
        Ok(())
    }

    #[test]
    fn steps_together_are_found_in_any_order_and_not_all_where_fewer_do() -> TestResult {
        let steps = vec![vec![100], vec![90], vec![500]];
        assert!(find_together_window(&steps, 20, 3, 0).is_none());
        let found = find_together_window(&steps, 20, 2, 0).ok_or("a match")?;
        assert_eq!((found.start, found.end), (90, 100));
        assert_eq!(found.step_times, [Some(100), Some(90), None]);
        assert!(find_together_window(&steps, 20, 2, 101).is_none());
        assert_eq!(
            find_together_window(&steps, 1000, 3, 0).map(|found| found.end),
            Some(500)
        );
        assert!(find_together_window(&[], 10, 1, 0).is_none());
        Ok(())
    }
}
