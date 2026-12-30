//! What a criteria on a metric waits for, which every value meets but not a whole window of them
//! (`MetricWindowCoverage.describeWait`): "Waiting for 15 minutes of data: 2 of 15 minutes so far."

use super::lengths::{length_before_a_noun, length_of, part_of};
use crate::metric_eval::{WindowShortfall, WindowWait};

/// The window that is waited for, in milliseconds.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AwaitedWindow {
    /// From where its data is whole to its end.
    pub(crate) length: i64,
    /// The time range of the monitor, when a check reads the newest part of it only.
    pub(crate) cut_from: Option<i64>,
    /// How late its data arrives, when that is worth telling.
    pub(crate) lag: Option<f64>,
}

pub(crate) fn waiting(window: AwaitedWindow, wait: WindowWait) -> String {
    let length = length_of(window.length as f64);
    let has_stopped = wait.shortfall == WindowShortfall::Stale;
    let progress = if has_stopped {
        let silence = length_of(wait.silent_ms);
        format!("no new data point for the last {silence}")
    } else {
        let covered = part_of(wait.covered_ms as f64, window.length as f64);
        match wait.hole_ms {
            Some(hole) => {
                let gap = length_before_a_noun(hole as f64);
                format!("{covered} so far, since a {gap} gap in its data")
            }
            None => format!("{covered} so far"),
        }
    };
    let mut told = format!("Waiting for {length} of data: {progress}.");
    if let Some(range) = window.cut_from {
        let range = length_before_a_noun(range as f64);
        told.push_str(&format!(
            " Only the newest {length} of the {range} time range could be read: it holds more \
             data points than one check reads."
        ));
    }
    // A late series fills its window late. One that stopped does not fill it at all.
    if let Some(lag) = window.lag.filter(|_| !has_stopped) {
        let lag = length_of(lag);
        told.push_str(&format!(" Its data arrives about {lag} late."));
    }
    told
}
