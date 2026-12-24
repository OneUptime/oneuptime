//! What a program that wrote a drop filter is told about it (Node's `DropFilterAPI`). A person's
//! form asks before it saves a filter that takes what others read; a script or Terraform has
//! nobody to ask, so its filter is saved and the answer says what it takes, in counts.

use super::{
    dashboard_pg_service, find_impact, read_request, selecting, Action, CountState, Request, Signal,
};
use crate::state::PlatformDomainState;
use async_trait::async_trait;
use chrono::Utc;
use ou_base_api::{WriteWarnings, Written};
use ou_db_pg::InteractionProps;
use ou_schema_ir::PgTableDescriptor;
use ou_telemetry::budget_gate::format_with_commas;
use serde_json::{Map, Value};
use std::sync::Arc;
use std::time::Duration;

/// How long the answer to a write waits to be told what the filter takes: longer than the count
/// of its records may run, and well within the time a client waits for an answer.
const TIME_LIMIT: Duration = Duration::from_secs(20);

/// The fields that change what a filter takes.
const WHAT_IT_TAKES: [&str; 4] = ["filterQuery", "action", "samplePercentage", "isEnabled"];

/// The kinds of reader, the most important first, by the name the answer has them under and what
/// one and several are called.
const READERS: [(&str, &str, &str); 5] = [
    ("Monitor", "monitor", "monitors"),
    ("ServiceLevelObjective", "SLO", "SLOs"),
    ("Dashboard", "dashboard", "dashboards"),
    ("RecordingRule", "recording rule", "recording rules"),
    ("SavedView", "saved view", "saved views"),
];

/// Tells what a log or trace drop filter that was just written takes from Security Events,
/// monitors, SLOs, dashboards, recording rules and saved views.
#[derive(Debug)]
pub struct DropFilterWarnings {
    state: Arc<PlatformDomainState>,
}

impl DropFilterWarnings {
    /// What the databases of `state` say.
    pub fn new(state: Arc<PlatformDomainState>) -> Self {
        Self { state }
    }

    async fn of_filter(
        &self,
        signal: Signal,
        table: &'static PgTableDescriptor,
        written: Written<'_>,
        props: &InteractionProps,
    ) -> Option<String> {
        let filter = self.filter_left(table, written, props).await?;
        // A filter that is off takes nothing. Turning it on is a write too.
        if filter.get("isEnabled") == Some(&Value::Bool(false)) {
            return None;
        }
        let project = filter.get("projectId")?.as_str()?.to_owned();
        let request = read_request(&Value::Object(filter), signal).ok()?;
        // The Master API Key need not name the project, which the filter does.
        let mut props = props.clone();
        props.tenant_id = Some(project.clone());
        let pool = self.state.store.pg_pool()?;
        let now = Utc::now();
        // Refused only for a share or a project that no saved filter has.
        let impact = find_impact(&self.state, pool, &props, &project, &request, now);
        describe(&impact.await.ok()?, &request)
    }

    /// The filter as the write leaves it: none when the write changes nothing of what the filter
    /// takes, and none for a caller who may not read it.
    async fn filter_left(
        &self,
        table: &'static PgTableDescriptor,
        written: Written<'_>,
        props: &InteractionProps,
    ) -> Option<Map<String, Value>> {
        let (id, fields) = match written {
            Written::Created(filter) => return Some(filter.clone()),
            Written::Updated { id, fields } => (id, fields),
        };
        if !WHAT_IT_TAKES
            .iter()
            .any(|field| fields.contains_key(*field))
        {
            return None;
        }
        let mut select = selecting(&WHAT_IT_TAKES);
        select.extend(selecting(&["name", "projectId"]));
        let service = dashboard_pg_service(self.state.store.pg_pool()?, &self.state);
        let filter = service.find_one_by_id(table, id, Some(&select), props);
        filter.await.unwrap_or_else(|error| {
            tracing::warn!(%error, table = table.table_name, "a drop filter was saved, and what it takes could not be told: it could not be read");
            None
        })
    }
}

#[async_trait]
impl WriteWarnings for DropFilterWarnings {
    async fn warning(
        &self,
        table: &'static PgTableDescriptor,
        written: Written<'_>,
        props: &InteractionProps,
    ) -> Option<String> {
        let mut signals = [Signal::Log, Signal::Trace].into_iter();
        let signal = signals.find(|signal| signal.filter_table() == table.table_name)?;
        let warning = self.of_filter(signal, table, written, props);
        tokio::time::timeout(TIME_LIMIT, warning)
            .await
            .unwrap_or_else(|_| {
                tracing::warn!(
                    table = table.table_name,
                    "a drop filter was saved, and what it takes could not be told in time"
                );
                None
            })
    }
}

/// What the filter takes, in one sentence with counts and without a record's name, and where to
/// ask for which (`describeDropFilterImpact`); none when nothing reads what it takes.
fn describe(impact: &Value, request: &Request) -> Option<String> {
    if impact["isQueryReadable"].as_bool() == Some(false) {
        return None;
    }
    let (record, records, path) = match request.signal {
        Signal::Log => ("log", "logs", "logs"),
        Signal::Trace => ("span", "spans", "traces"),
    };
    let mut parts = Vec::new();
    let count = &impact["count"];
    let read = count["securityEventsRead"].as_u64().unwrap_or(0);
    let is_told = count["state"] == CountState::Counted.name()
        && impact["securityEvents"]["keepsWhatSecurityEventsReads"].as_bool() != Some(true);
    if is_told && read > 0 {
        let matched = counted(count["matched"].as_u64().unwrap_or(0), record, records);
        let read = format_with_commas(read);
        parts.push(format!(
            "Security Events read {read} of the {matched} this filter matched in the last day"
        ));
    }
    let readers: Vec<String> = READERS
        .iter()
        .filter_map(|(kind, one, several)| {
            let of_kind = &impact["readers"][*kind];
            let named = of_kind["readers"].as_array().map_or(0, Vec::len);
            let all = of_kind["hiddenCount"].as_u64().unwrap_or(0) + named as u64;
            (all > 0).then(|| counted(all, one, several))
        })
        .collect();
    if let Some((last, others)) = readers.split_last() {
        let readers = if others.is_empty() {
            last.clone()
        } else {
            format!("{} and {last}", others.join(", "))
        };
        let takes = match request.action {
            Action::Drop => "drops".to_owned(),
            Action::Sample => format!("keeps only {}% of", impact["keepPercentage"]),
        };
        parts.push(format!("{readers} read {records} this filter {takes}"));
    }
    (!parts.is_empty()).then(|| {
        format!(
            "{}. Ask POST /api/telemetry/{path}/drop-filter-impact with the filter for which.",
            parts.join(", and ")
        )
    })
}

/// `1 monitor`, `1,240 logs`.
fn counted(count: u64, one: &str, several: &str) -> String {
    let noun = if count == 1 { one } else { several };
    format!("{} {noun}", format_with_commas(count))
}

#[cfg(test)]
mod tests {
    use super::super::{readers, RecordCount};
    use super::*;
    use serde_json::json;

    /// The answer for a drop filter that matched `matched` records, of which Security Events
    /// reads `security`, and whose readers are `named` and `hidden` by kind.
    fn impact(matched: u64, security: Option<u64>, by_kind: &[(&str, usize, u64)]) -> Value {
        let count = RecordCount {
            state: CountState::Counted,
            total: 50_000,
            matched,
            security_events_read: security,
            is_scoped: false,
        };
        let mut impact = json!({
            "isQueryReadable": true,
            "keepPercentage": 0,
            "count": count.to_json(),
            "readers": readers(true),
            "securityEvents": { "keepsWhatSecurityEventsReads": false },
        });
        for (kind, named, hidden) in by_kind {
            impact["readers"][*kind]["readers"] = json!(vec![json!({ "name": "Mine" }); *named]);
            impact["readers"][*kind]["hiddenCount"] = json!(hidden);
        }
        impact
    }

    fn request(signal: Signal, action: Action) -> Request {
        Request {
            signal,
            filter_query: "severityText = 'Error'".to_string(),
            action,
            sample_percentage: None,
            name: None,
        }
    }

    #[test]
    fn a_warning_says_in_counts_what_a_filter_takes() {
        let drops_logs = request(Signal::Log, Action::Drop);
        for (impact, warning) in [
            (
                impact(45_300, Some(1_240), &[]),
                "Security Events read 1,240 of the 45,300 logs this filter matched in the last day. Ask POST /api/telemetry/logs/drop-filter-impact with the filter for which.",
            ),
            (
                impact(40, None, &[("Monitor", 0, 2)]),
                "2 monitors read logs this filter drops. Ask POST /api/telemetry/logs/drop-filter-impact with the filter for which.",
            ),
            // The most important kind first, whoever may read them.
            (
                impact(
                    12,
                    Some(12),
                    &[("SavedView", 1, 0), ("Dashboard", 2, 1), ("Monitor", 1, 0)],
                ),
                "Security Events read 12 of the 12 logs this filter matched in the last day, and 1 monitor, 3 dashboards and 1 saved view read logs this filter drops. Ask POST /api/telemetry/logs/drop-filter-impact with the filter for which.",
            ),
        ] {
            assert_eq!(describe(&impact, &drops_logs).as_deref(), Some(warning));
        }

        let mut sampled = impact(
            1,
            Some(1),
            &[("ServiceLevelObjective", 1, 1), ("RecordingRule", 1, 0)],
        );
        sampled["keepPercentage"] = json!(10);
        assert_eq!(
            describe(&sampled, &request(Signal::Trace, Action::Sample)).as_deref(),
            Some("Security Events read 1 of the 1 span this filter matched in the last day, and 2 SLOs and 1 recording rule read spans this filter keeps only 10% of. Ask POST /api/telemetry/traces/drop-filter-impact with the filter for which.")
        );
    }

    #[test]
    fn a_filter_that_takes_nothing_anybody_reads_has_no_warning() {
        let drops_logs = request(Signal::Log, Action::Drop);
        assert_eq!(describe(&impact(45_300, Some(0), &[]), &drops_logs), None);
        // One of OneUptime's own, which keeps the lines Security Events reads.
        let mut own = impact(40, Some(7), &[]);
        own["securityEvents"]["keepsWhatSecurityEventsReads"] = json!(true);
        assert_eq!(describe(&own, &drops_logs), None);
        // A count that did not end counts for nothing.
        let mut uncounted = impact(40, Some(7), &[]);
        uncounted["count"]["state"] = json!(CountState::TimedOut.name());
        assert_eq!(describe(&uncounted, &drops_logs), None);
        // A query that ingest cannot read drops nothing.
        let mut unreadable = impact(40, Some(7), &[("Monitor", 1, 0)]);
        unreadable["isQueryReadable"] = json!(false);
        assert_eq!(describe(&unreadable, &drops_logs), None);
    }
}
