//! What a check does not carry of the series its query found.

use super::grouped::GroupedCheck;
use super::*;

/// How many series were judged in all, on a check that carries only some of them.
const JUDGED: &str = "seriesJudged";
/// How many series are left out that may have to be acted on.
const LEFT_OUT: &str = "seriesLeftOut";
/// Which of those have an incident or alert open.
const OPEN_LEFT_OUT: &str = "openSeriesLeftOut";

/// The series that a check does not carry.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct LeftOut {
    /// How many series were judged in all; `None` when the check carries every one that was.
    pub(crate) judged: Option<usize>,
    /// How many are left out that may have to be acted on.
    pub(crate) count: usize,
    /// Those of them with an incident or alert open, which stays open.
    pub(crate) open: Vec<String>,
}

impl LeftOut {
    /// Writes them into the check of a query.
    pub(crate) fn write_in(&self, check: &mut Map<String, Value>) {
        if let Some(judged) = self.judged {
            check.insert(JUDGED.to_string(), json!(judged));
        }
        if self.count > 0 {
            check.insert(LEFT_OUT.to_string(), json!(self.count));
        }
        if !self.open.is_empty() {
            check.insert(OPEN_LEFT_OUT.to_string(), json!(self.open));
        }
    }

    /// Those that the check of a query says it leaves out.
    pub(super) fn of(check: &Value) -> Self {
        let number = |key: &str| {
            let number = check.get(key).and_then(Value::as_u64)?;
            usize::try_from(number).ok()
        };
        let open = check.get(OPEN_LEFT_OUT).and_then(Value::as_array);
        let open = open.into_iter().flatten().filter_map(Value::as_str);
        Self {
            judged: number(JUDGED),
            count: number(LEFT_OUT).unwrap_or(0),
            open: open.map(str::to_string).collect(),
        }
    }

    /// How many series were judged beside the `carried` ones.
    pub(super) fn judged_beside(&self, carried: usize) -> usize {
        self.judged.unwrap_or(0).saturating_sub(carried)
    }

    /// What the evaluation says of them.
    pub(super) fn event(
        &self,
        check: GroupedCheck,
        now: DateTime<Utc>,
    ) -> Option<MonitorEvaluationEvent> {
        let count = self.count;
        if count == 0 {
            return None;
        }
        let (title, message) = match check {
            GroupedCheck::Metric => (
                "Series left out",
                format!(
                    "More series meet a criteria, or have an incident or alert open, than one \
                     check can act on. {count} of them were left out: nothing opened or resolved \
                     for them. Aggregate the expression, add label matchers, or shorten its time \
                     range."
                ),
            ),
            GroupedCheck::Logs | GroupedCheck::Spans => {
                let sent = if check == GroupedCheck::Logs {
                    "logs"
                } else {
                    "spans"
                };
                (
                    "Groups left out",
                    format!(
                        "The monitor has more groups than one check can judge. {count} of them, \
                         with the fewest {sent}, were left out: nothing opened or resolved for \
                         them. Narrow the monitor's filters, or group by attributes with fewer \
                         values."
                    ),
                )
            }
        };
        Some(MonitorEvaluationEvent {
            event_type: "series-left-out".to_string(),
            title: title.to_string(),
            message: Some(message),
            at: Some(now),
            related_status_id: None,
            related_incident_id: None,
            related_alert_id: None,
            series_fingerprint: None,
            not_evaluated_reason: None,
        })
    }
}
