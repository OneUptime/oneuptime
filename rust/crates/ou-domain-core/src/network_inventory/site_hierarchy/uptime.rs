//! How much of a time a site was up, work planned on it left out (Node's `SiteUptimeUtil`).

/// A stretch of time, in milliseconds. One without an end still runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Stretch {
    pub start: i64,
    pub end: Option<i64>,
}

/// What of the stretches lies between two moments, in order and without overlaps.
fn within(stretches: &[Stretch], from: i64, to: i64) -> Vec<(i64, i64)> {
    let mut parts: Vec<(i64, i64)> = stretches
        .iter()
        .map(|stretch| {
            let end = stretch.end.unwrap_or(to);
            (stretch.start.max(from), end.min(to))
        })
        .filter(|(start, end)| end > start)
        .collect();
    parts.sort_unstable();
    let mut merged: Vec<(i64, i64)> = Vec::with_capacity(parts.len());
    for (start, end) in parts {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

fn length(parts: &[(i64, i64)]) -> i64 {
    parts.iter().map(|(start, end)| end - start).sum()
}

/// How long two lists, each in order and without overlaps, have in common.
fn common(first: &[(i64, i64)], second: &[(i64, i64)]) -> i64 {
    let (mut in_first, mut in_second, mut shared) = (0, 0, 0);
    while let (Some(a), Some(b)) = (first.get(in_first), second.get(in_second)) {
        shared += (a.1.min(b.1) - a.0.max(b.0)).max(0);
        if a.1 <= b.1 {
            in_first += 1;
        } else {
            in_second += 1;
        }
    }
    shared
}

/// The share of the time from `from` to `to` that was not `down`, in percent. The time work was
/// `planned` counts neither way; when that was all of it there is nothing to say.
pub(super) fn uptime_percent(
    down: &[Stretch],
    planned: &[Stretch],
    from: i64,
    to: i64,
) -> Option<f64> {
    let planned = within(planned, from, to);
    let measured = to - from - length(&planned);
    if measured <= 0 {
        return None;
    }
    let down = within(down, from, to);
    let down = length(&down) - common(&down, &planned);
    let percent = (measured - down) as f64 / measured as f64 * 100.0;
    Some(percent.clamp(0.0, 100.0))
}

/// Whether work is planned at this moment.
pub(super) fn is_planned_at(planned: &[Stretch], at: i64) -> bool {
    planned
        .iter()
        .any(|stretch| at >= stretch.start && stretch.end.is_none_or(|end| at < end))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3_600_000;

    fn stretch(start: i64, end: impl Into<Option<i64>>) -> Stretch {
        Stretch {
            start: start * HOUR,
            end: end.into().map(|end| end * HOUR),
        }
    }

    fn percent(down: &[Stretch], planned: &[Stretch]) -> Option<f64> {
        uptime_percent(down, planned, 0, 100 * HOUR)
    }

    #[test]
    fn time_down_counts_once_and_only_within_the_time() {
        assert_eq!(percent(&[], &[]), Some(100.0));
        assert_eq!(percent(&[stretch(-5, 10)], &[]), Some(90.0));
        assert_eq!(percent(&[stretch(80, None)], &[]), Some(80.0));
        assert_eq!(
            percent(&[stretch(10, 30), stretch(20, 40), stretch(12, 14)], &[]),
            Some(70.0)
        );
        assert_eq!(percent(&[stretch(-10, 200)], &[]), Some(0.0));
        assert_eq!(percent(&[stretch(200, 300)], &[]), Some(100.0));
        assert_eq!(uptime_percent(&[], &[], HOUR, HOUR), None);
    }

    #[test]
    fn planned_work_counts_neither_as_up_nor_as_down() {
        // Down for 20 hours, 10 of them planned: 10 of the 80 that count.
        let planned = [stretch(20, 40)];
        assert_eq!(percent(&[stretch(10, 30)], &planned), Some(87.5));
        assert_eq!(percent(&[stretch(25, 35)], &planned), Some(100.0));
        let twice = [stretch(20, 30), stretch(25, 40), stretch(-9, 0)];
        assert_eq!(percent(&[stretch(10, 30)], &twice), Some(87.5));
        assert_eq!(percent(&[stretch(10, 30)], &[stretch(0, None)]), None);
        assert!(is_planned_at(&planned, 20 * HOUR));
        assert!(!is_planned_at(&planned, 40 * HOUR));
        assert!(is_planned_at(&[stretch(1, None)], 99 * HOUR));
    }
}
