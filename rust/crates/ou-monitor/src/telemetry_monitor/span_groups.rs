//! The groups of a trace monitor with "Group By": how many spans each of them has. A device that
//! stopped has no span to make a group of, so a monitor that is to say so ("fewer than 1 span")
//! is also judged on the groups of the week before that sent nothing in its window
//! (`TraceGroupAbsence.ts`).

use super::*;
use crate::anomaly::kept_reads::KeptReads;
use crate::criteria_types::is_met_without_spans;
use crate::grouping::compute_series_fingerprint;
use crate::infra_scoping::{ch_ts, non_empty_str};
use crate::json::truthy;
use crate::retry_hints::judged_criteria;
use std::collections::HashSet;
use std::time::Duration;

/// How long a group that went silent is still expected.
const EXPECTED_FOR_DAYS: i64 = 7;
/// The most groups that are expected, those seen last before the others: a fleet of devices, not
/// the audience of an app.
const MAX_EXPECTED_GROUPS: usize = 1_000;
/// A week of spans is read once in this time for a monitor: a device that is expected ten minutes
/// late is still expected.
const EXPECTED_KEPT_FOR: Duration = Duration::from_secs(600);
/// A read has its whole answer within this time or none: part of the groups would read as devices
/// that went silent.
const READ_LIMITS: &str = "SETTINGS max_execution_time = 45, timeout_overflow_mode = 'throw'";

/// The attributes that each name one device of a mobile app.
const DEVICE_KEYS: [&str; 2] = ["resource.app.installation.id", "resource.device.id"];
/// What the records of a device say of it beside the id it is grouped by, and the attribute that
/// is read from. Of two for the same, the first one with a value.
const TOLD_OF_A_DEVICE: [(&str, &str); 3] = [
    ("device.name", "resource.host.name"),
    ("device.model.name", "resource.device.model.name"),
    ("device.model.name", "resource.device.model.identifier"),
];

/// What a trace monitor with "Group By" asks.
pub(super) struct GroupedSpans<'a> {
    pub(super) monitor_id: Uuid,
    pub(super) step: &'a Map<String, Value>,
    pub(super) group_by: &'a [String],
    /// Which spans it is about, whenever they were sent.
    pub(super) spans: String,
    pub(super) start: DateTime<Utc>,
    pub(super) end: DateTime<Utc>,
}

/// One group of spans, such as those of one device.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct SpanGroup {
    fingerprint: String,
    labels: Map<String, Value>,
    /// What its spans said last of the device they are of.
    context: Map<String, Value>,
    /// The number ClickHouse knows the group by.
    key: String,
}

/// The groups each monitor expects to hear from.
pub(super) type KeptGroups = KeptReads<Vec<SpanGroup>>;

impl SpanGroup {
    fn listed(&self, count: u64, is_quiet: bool) -> Value {
        let mut group = json!({
            "fingerprint": self.fingerprint,
            "labels": self.labels,
            "count": count,
            "spanCount": count,
        });
        if let Some(group) = group.as_object_mut() {
            if is_quiet {
                group.insert("isQuiet".to_string(), Value::Bool(true));
            }
            if !self.context.is_empty() {
                let context = Value::Object(self.context.clone());
                group.insert("context".to_string(), context);
            }
        }
        group
    }
}

impl GroupedSpans<'_> {
    /// Whether a criteria that opens something can be met by a group without a span. The routes
    /// that nobody called are of no interest to "more than 10 errors for a route".
    fn expects_groups(&self) -> bool {
        judged_criteria(self.step).into_iter().any(|criteria| {
            let opens =
                truthy(criteria.get("createAlerts")) || truthy(criteria.get("createIncidents"));
            let filters = criteria.get("filters").and_then(Value::as_array);
            let mut filters = filters.into_iter().flatten().filter_map(Value::as_object);
            opens && filters.any(is_met_without_spans)
        })
    }

    /// What is told of the device of each group; nothing for a group that is no device, such as a
    /// route. Not what the groups are made by already.
    fn told(&self) -> Vec<(&'static str, &'static str)> {
        let is_device = DEVICE_KEYS
            .iter()
            .any(|key| self.group_by.iter().any(|by| by == key));
        TOLD_OF_A_DEVICE
            .into_iter()
            .filter(|(_, attribute)| is_device && !self.group_by.iter().any(|by| by == attribute))
            .collect()
    }

    fn group_aliases(&self) -> String {
        let aliases = (0..self.group_by.len()).map(|index| format!("__group_{index}"));
        aliases.collect::<Vec<_>>().join(", ")
    }

    /// What a span has for each of the attributes the groups are made by.
    fn group_values(&self) -> Vec<String> {
        let values = self.group_by.iter();
        values
            .map(|key| format!("substringUTF8(attributes[{}], 1, 256)", ch_quote(key)))
            .collect()
    }

    /// The groups between two times, with `measured` of each.
    fn select(&self, measured: &str, from: DateTime<Utc>, until: DateTime<Utc>) -> String {
        let told = self.told();
        let told = told.iter().enumerate().map(|(index, (_, attribute))| {
            let attribute = ch_quote(attribute);
            format!(
                ", argMaxIf(substringUTF8(attributes[{attribute}], 1, 256), startTime, \
                 attributes[{attribute}] != '') AS __told_{index}"
            )
        });
        let values = self.group_values();
        let columns = values.iter().enumerate();
        let columns = columns.map(|(index, value)| format!(", {value} AS __group_{index}"));
        let aliases = self.group_aliases();
        format!(
            "SELECT {measured}, toString(cityHash64({aliases})) AS __key{}{} FROM SpanItemV3 \
             WHERE {} GROUP BY {aliases}",
            columns.collect::<String>(),
            told.collect::<String>(),
            self.sent_between(from, until),
        )
    }

    /// The condition for the spans of the monitor between two times.
    fn sent_between(&self, from: DateTime<Utc>, until: DateTime<Utc>) -> String {
        let (from, until) = (ch_ts(from), ch_ts(until));
        let spans = &self.spans;
        format!("{spans} AND startTime >= {from} AND startTime < {until}")
    }

    fn group_of(&self, row: &Value) -> SpanGroup {
        let labels = extract_group_row_labels(row, self.group_by);
        let mut context = Map::new();
        for (index, (name, _)) in self.told().into_iter().enumerate() {
            if let Some(told) = non_empty_str(row.get(format!("__told_{index}"))) {
                context
                    .entry(name)
                    .or_insert_with(|| Value::String(told.to_string()));
            }
        }
        SpanGroup {
            fingerprint: compute_series_fingerprint(&labels),
            labels,
            context,
            key: non_empty_str(row.get("__key"))
                .unwrap_or_default()
                .to_string(),
        }
    }
}

/// The groups of `expected` that sent nothing in the window, in their order. `heard` are the keys
/// of those that did.
fn silent<'a>(expected: &'a [SpanGroup], heard: &HashSet<String>) -> Vec<&'a SpanGroup> {
    expected
        .iter()
        .filter(|group| !heard.contains(&group.key))
        .collect()
}

/// The check of a grouped monitor: the silent groups first, so that no busy one takes the place
/// of one that the monitor is for. While nothing at all was sent it is the whole app that went
/// silent, not one device, and no group is judged: nobody is paged for each of them.
fn check_of_groups(
    in_window: &[(SpanGroup, u64)],
    total: u64,
    silent: &[&SpanGroup],
    at: DateTime<Utc>,
) -> Value {
    let is_quiet_window = total == 0 && !silent.is_empty();
    let silent = silent.iter().map(|group| group.listed(0, true));
    let heard = in_window
        .iter()
        .map(|(group, count)| group.listed(*count, false));
    let groups: Vec<Value> = if is_quiet_window {
        Vec::new()
    } else {
        silent.chain(heard).take(MAX_TELEMETRY_GROUPS).collect()
    };
    json!({
        "spanCount": total,
        "groupBreakdown": groups,
        "isQuietWindow": is_quiet_window,
        "evaluatedAt": at.to_rfc3339(),
    })
}

impl TelemetryMonitorEvaluator {
    /// Counts the spans of each group of a trace monitor.
    pub(super) async fn count_span_groups(
        &self,
        asked: &GroupedSpans<'_>,
    ) -> Result<Value, EvaluationError> {
        let busiest = format!(
            "{} ORDER BY groupCount DESC, {} LIMIT {MAX_TELEMETRY_GROUPS} {READ_LIMITS}",
            asked.select(
                "count() AS groupCount, sum(count()) OVER () AS totalCount, \
                 count() OVER () AS totalGroupCount",
                asked.start,
                asked.end,
            ),
            asked.group_aliases(),
        );
        let rows = self.query_rows(&busiest).await?;
        let of_all = |field: &str| rows.first().and_then(|row| json_u64(row.get(field)));
        let total = of_all("totalCount").unwrap_or(0);
        let is_cut = of_all("totalGroupCount").unwrap_or(0) > rows.len() as u64;
        let in_window: Vec<(SpanGroup, u64)> = rows
            .iter()
            .map(|row| {
                let count = json_u64(row.get("groupCount")).unwrap_or(0);
                (asked.group_of(row), count)
            })
            .collect();

        let expected = if asked.expects_groups() {
            self.expected_span_groups(asked).await?
        } else {
            Arc::default()
        };
        let heard = in_window.iter().map(|(group, _)| group.key.clone());
        let mut heard: HashSet<String> = heard.collect();
        if is_cut {
            let not_listed = silent(&expected, &heard);
            heard.extend(self.span_groups_heard(asked, &not_listed).await?);
        }
        let silent = silent(&expected, &heard);
        Ok(check_of_groups(&in_window, total, &silent, asked.end))
    }

    /// The groups a monitor expects to hear from: those of the week before its window, the one
    /// seen last first. A span that says nothing of what they are grouped by is of no group.
    async fn expected_span_groups(
        &self,
        asked: &GroupedSpans<'_>,
    ) -> Result<Arc<Vec<SpanGroup>>, EvaluationError> {
        let key = format!(
            "{}\n{}\n{}\n{}",
            self.clickhouse.database(),
            asked.monitor_id,
            asked.group_values().join(", "),
            asked.spans,
        );
        if let Some(kept) = self.kept_span_groups.get(&key) {
            return Ok(kept);
        }
        let since = asked.start - ChronoDuration::days(EXPECTED_FOR_DAYS);
        let is_a_group: Vec<String> = (0..asked.group_by.len())
            .map(|index| format!("__group_{index} != ''"))
            .collect();
        let statement = format!(
            "{} HAVING {} ORDER BY lastSeen DESC LIMIT {MAX_EXPECTED_GROUPS} {READ_LIMITS}",
            asked.select("max(startTime) AS lastSeen", since, asked.start),
            is_a_group.join(" OR "),
        );
        let rows = self.query_rows(&statement).await?;
        let expected: Vec<SpanGroup> = rows.iter().map(|row| asked.group_of(row)).collect();
        let expected = Arc::new(expected);
        self.kept_span_groups
            .keep(&key, &expected, expected.len(), EXPECTED_KEPT_FOR);
        Ok(expected)
    }

    /// Which of `groups` sent something in the window after all, but less than the busiest.
    async fn span_groups_heard(
        &self,
        asked: &GroupedSpans<'_>,
        groups: &[&SpanGroup],
    ) -> Result<Vec<String>, EvaluationError> {
        let keys: Vec<&str> = groups.iter().map(|group| group.key.as_str()).collect();
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let key = format!("cityHash64({})", asked.group_values().join(", "));
        let statement = format!(
            "SELECT DISTINCT toString({key}) AS __key FROM SpanItemV3 \
             WHERE {} AND {key} IN ({}) {READ_LIMITS}",
            asked.sent_between(asked.start, asked.end),
            keys.join(", "),
        );
        let rows = self.query_rows(&statement).await?;
        let keys = rows
            .iter()
            .filter_map(|row| non_empty_str(row.get("__key")));
        Ok(keys.map(str::to_string).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::items;

    const INSTALL: &str = "resource.app.installation.id";

    fn grouped<'a>(step: &'a Map<String, Value>, group_by: &'a [String]) -> GroupedSpans<'a> {
        GroupedSpans {
            monitor_id: Uuid::nil(),
            step,
            group_by,
            spans: String::new(),
            start: DateTime::UNIX_EPOCH,
            end: DateTime::UNIX_EPOCH,
        }
    }

    /// Whether a monitor with one criteria on a condition expects the groups of the week.
    fn expects(filter: Value, opens_alerts: bool) -> bool {
        let criteria = json!({ "createAlerts": opens_alerts, "filters": [filter] });
        let criteria = json!({ "value": {
            "monitorCriteriaInstanceArray": [{ "value": criteria }]
        } });
        let step = Map::from_iter([("monitorCriteria".to_string(), criteria)]);
        grouped(&step, &[]).expects_groups()
    }

    /// The cases of Node's `TraceGroupAbsence.test.ts`.
    #[test]
    fn only_a_condition_that_silence_meets_expects_the_groups_of_the_week() {
        for (filter_type, value, expected) in [
            ("Less Than", json!(1), true),
            ("Less Than Or Equal To", json!(0), true),
            ("Equal To", json!("0"), true),
            ("Less Than", json!(5), true),
            ("Greater Than", json!(10), false),
            ("Greater Than Or Equal To", json!(1), false),
            ("Greater Than", json!(0), false),
            ("Anomalously Low", Value::Null, false),
        ] {
            let filter = |check_on: &str| json!({ "checkOn": check_on, "filterType": filter_type, "value": value });
            let of_spans = expects(filter("Span Count"), true);
            assert_eq!(of_spans, expected, "{filter_type} {value}");
            // One that opens nothing brings a monitor back, and has nothing to say of silence.
            assert!(!expects(filter("Span Count"), false));
            assert!(!expects(filter("Log Count"), true));
        }
    }

    fn group(name: &str) -> SpanGroup {
        let labels = Map::from_iter([(INSTALL.to_string(), json!(name))]);
        SpanGroup {
            fingerprint: compute_series_fingerprint(&labels),
            labels,
            context: Map::new(),
            key: name.to_string(),
        }
    }

    #[test]
    fn the_silent_groups_come_first_and_are_no_groups_while_everything_is_silent() {
        let expected: Vec<SpanGroup> = ["a", "b", "c"].map(group).into();
        let heard = HashSet::from(["b".to_string()]);
        let quiet = silent(&expected, &heard);
        assert_eq!(quiet, [&expected[0], &expected[2]]);

        let busy: Vec<(SpanGroup, u64)> = (0..100u64)
            .map(|index| (group(&format!("busy-{index}")), 200 - index))
            .collect();
        let check = check_of_groups(&busy, 15_050, &quiet, DateTime::UNIX_EPOCH);
        let listed: Vec<(&Value, &Value, bool)> = items(check.get("groupBreakdown"))
            .iter()
            .map(|group| {
                let is_quiet = group["isQuiet"] == true;
                (&group["labels"][INSTALL], &group["spanCount"], is_quiet)
            })
            .collect();
        assert_eq!(listed.len(), 100);
        assert_eq!(
            listed[..3],
            [
                (&json!("a"), &json!(0), true),
                (&json!("c"), &json!(0), true),
                (&json!("busy-0"), &json!(200), false),
            ]
        );
        assert_eq!(
            (&check["spanCount"], &check["isQuietWindow"]),
            (&json!(15_050), &json!(false))
        );

        let check = check_of_groups(&[], 0, &quiet, DateTime::UNIX_EPOCH);
        assert_eq!(check["groupBreakdown"], json!([]));
        assert_eq!(check["isQuietWindow"], true);
        // Nothing was expected either: that is a monitor without a group, not a silent app.
        let check = check_of_groups(&[], 0, &[], DateTime::UNIX_EPOCH);
        assert_eq!(check["isQuietWindow"], false);
    }

    /// A device is told by its host name and its model, whichever of two attributes has it, and
    /// not by what it is grouped by already. A route has no device.
    #[test]
    fn what_is_told_of_a_device_is_its_name_and_its_model() {
        let told = |group_by: &[&str], row: Value| {
            let step = Map::new();
            let group_by: Vec<String> = group_by.iter().map(ToString::to_string).collect();
            Value::Object(grouped(&step, &group_by).group_of(&row).context)
        };
        let row = json!({ "__told_0": " Store 7 ", "__told_1": "", "__told_2": "iPhone15,2" });
        assert_eq!(
            told(&[INSTALL], row.clone()),
            json!({ "device.name": "Store 7", "device.model.name": "iPhone15,2" })
        );
        let row_of_both = json!({ "__told_1": "Pixel 7", "__told_2": "panther" });
        assert_eq!(
            told(&["resource.device.id"], row_of_both),
            json!({ "device.model.name": "Pixel 7" })
        );
        assert_eq!(
            told(
                &[INSTALL, "resource.host.name"],
                json!({ "__told_0": "Pixel 7" })
            ),
            json!({ "device.model.name": "Pixel 7" })
        );
        assert_eq!(told(&["http.route"], row), json!({}));
    }
}
