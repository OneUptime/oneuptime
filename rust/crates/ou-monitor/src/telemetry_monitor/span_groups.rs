//! The groups of a trace monitor with "Group By": how many spans each of them has. A device that
//! stopped has no span to make a group of, so a monitor that is to say so ("fewer than 1 span")
//! is also judged on the groups of the week before that sent nothing in its window
//! (`TraceGroupAbsence.ts`).

use super::groups::{left_out, of_all, GroupedMonitor, MAX_GROUPS, MAX_NAMED};
use super::step_memory::StepMemory;
use super::*;
use crate::anomaly::kept_reads::KeptReads;
use crate::criteria_types::is_met_without_spans;
use crate::grouping::compute_series_fingerprint;
use crate::infra_scoping::{ch_ts, non_empty_str};
use crate::json::truthy;
use crate::retry_hints::judged_criteria;
use ou_db_ch::attribute_keys;
use std::collections::HashSet;
use std::time::Duration;

/// How long a group that went silent is still expected.
const EXPECTED_FOR_DAYS: i64 = 7;
/// A week of spans is read once in this time for a monitor: a device that is expected ten minutes
/// late is still expected.
const EXPECTED_KEPT_FOR: Duration = Duration::from_secs(600);
/// How much a group takes of the room for what is kept, in entries of about 100 bytes.
const ENTRIES_OF_A_GROUP: usize = 3;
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
    pub(super) of: GroupedMonitor<'a>,
    /// Which spans it is about, whenever they were sent.
    pub(super) spans: String,
    pub(super) start: DateTime<Utc>,
    pub(super) end: DateTime<Utc>,
}

/// One group of spans, such as those of one device.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct SpanGroup {
    /// What its spans have for each of the attributes that the groups are made by.
    values: Vec<String>,
    /// What they said last of the device they are of.
    context: Vec<(&'static str, String)>,
    /// The number ClickHouse knows the group by.
    key: String,
}

/// The groups a monitor expects to hear from.
#[derive(Debug, Default)]
pub(super) struct ExpectedGroups {
    /// Those that were silent when they were read come before the others, and each time the one
    /// heard last comes first.
    groups: Vec<SpanGroup>,
    /// How many more were silent then.
    not_read: u64,
}

/// The groups each monitor expects to hear from.
pub(super) type KeptGroups = KeptReads<ExpectedGroups>;

impl GroupedSpans<'_> {
    /// Whether a criteria that opens something can be met by a group without a span. The routes
    /// that nobody called are of no interest to "more than 10 errors for a route".
    fn expects_groups(&self) -> bool {
        judged_criteria(self.of.step).into_iter().any(|criteria| {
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
        let group_by = self.of.group_by;
        let is_device = group_by.iter().any(|by| DEVICE_KEYS.contains(&by.as_str()));
        // `host.name` is read of the resource as well.
        let known: Vec<String> = group_by.iter().flat_map(|by| attribute_keys(by)).collect();
        TOLD_OF_A_DEVICE
            .into_iter()
            .filter(|(_, attribute)| is_device && !known.iter().any(|key| key == attribute))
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
        let (columns, aliases) = (self.of.columns(), self.of.aliases());
        format!(
            "SELECT {measured}, toString(cityHash64({aliases})) AS __key, {columns}{} \
             FROM SpanItemV3 WHERE {} GROUP BY {aliases}",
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
        let mut context: Vec<(&'static str, String)> = Vec::new();
        for (index, (name, _)) in self.told().into_iter().enumerate() {
            let is_told = context.iter().any(|(told, _)| *told == name);
            let told = non_empty_str(row.get(format!("__told_{index}")));
            if let Some(told) = told.filter(|_| !is_told) {
                context.push((name, told.to_string()));
            }
        }
        SpanGroup {
            values: self.of.values_of(row),
            context,
            key: non_empty_str(row.get("__key"))
                .unwrap_or_default()
                .to_string(),
        }
    }

    /// A group as a check lists it, with how many spans it sent.
    fn listed(&self, group: &SpanGroup, count: u64, is_quiet: bool) -> Value {
        let labels = self.of.labels(&group.values);
        let mut listed = json!({
            "fingerprint": compute_series_fingerprint(&labels),
            "labels": labels,
            "count": count,
            "spanCount": count,
        });
        if let Some(listed) = listed.as_object_mut() {
            if is_quiet {
                listed.insert("isQuiet".to_string(), Value::Bool(true));
            }
            if !group.context.is_empty() {
                let context = group.context.iter();
                let context = context.map(|(name, told)| (name.to_string(), json!(told)));
                listed.insert("context".to_string(), context.collect());
            }
        }
        listed
    }

    /// The groups of a check: the silent ones first, and then those that sent something.
    fn listed_groups(&self, in_window: &[(SpanGroup, u64)], silent: &[&SpanGroup]) -> Vec<Value> {
        let silent = silent.iter().map(|group| self.listed(group, 0, true));
        let in_window = in_window.iter();
        let heard = in_window.map(|(group, count)| self.listed(group, *count, false));
        silent.chain(heard).collect()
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

impl TelemetryMonitorEvaluator {
    /// Counts the spans of each group of a trace monitor. While nothing at all was sent it is the
    /// whole app that went silent, not one device, and no group is judged: nobody is paged for
    /// each of them.
    pub(super) async fn count_span_groups(
        &self,
        asked: &GroupedSpans<'_>,
        memory: &mut StepMemory,
    ) -> Result<Value, EvaluationError> {
        let of = asked.of;
        let busiest = |first: &str| {
            format!(
                "{} ORDER BY {first}groupCount DESC, {} LIMIT {MAX_GROUPS} {READ_LIMITS}",
                asked.select(
                    "count() AS groupCount, sum(count()) OVER () AS totalCount, \
                     count() OVER () AS totalGroupCount",
                    asked.start,
                    asked.end,
                ),
                of.aliases(),
            )
        };
        let found = self.read_groups(&of, busiest, memory).await?;
        let total = of_all(found.rows.first(), "totalCount");
        let sent_something = of_all(found.rows.first(), "totalGroupCount");
        let in_window: Vec<(SpanGroup, u64)> = found
            .rows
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
        if sent_something > in_window.len() as u64 {
            let not_listed = silent(&expected.groups, &heard);
            heard.extend(self.span_groups_heard(asked, &not_listed).await?);
        }
        let silent = silent(&expected.groups, &heard);

        let is_quiet_window = total == 0 && !silent.is_empty();
        let entry = |key: &str, value: Value| (key.to_string(), value);
        let mut check = Map::from_iter([
            entry("spanCount", json!(total)),
            entry("groupBreakdown", json!([])),
            entry("isQuietWindow", json!(is_quiet_window)),
            entry("evaluatedAt", json!(asked.end.to_rfc3339())),
        ]);
        if is_quiet_window {
            return Ok(Value::Object(check));
        }
        let labels = silent
            .iter()
            .flat_map(|group| of.group_by.iter().zip(&group.values));
        let labels = labels.map(|(label, value)| (label.as_str(), value.as_str()));
        memory.hold_answer((silent.len(), 0), labels).await?;
        let groups = asked.listed_groups(&in_window, &silent);
        let count = sent_something + silent.len() as u64 + expected.not_read;
        let open = if expected.not_read == 0 {
            found.not_named
        } else {
            // One that is not listed may be among the silent ones that were not read.
            let ids = (of.project_id, of.monitor_id);
            let open = self.series_acted_on(ids, of.step).await?;
            open.into_iter().collect()
        };
        left_out(count, &groups, open).write_in(&mut check);
        check.insert("groupBreakdown".to_string(), Value::Array(groups));
        Ok(Value::Object(check))
    }

    /// The groups a monitor expects to hear from: those that sent something in its window or in
    /// the week before. A span that says nothing of what they are grouped by is of no group.
    async fn expected_span_groups(
        &self,
        asked: &GroupedSpans<'_>,
    ) -> Result<Arc<ExpectedGroups>, EvaluationError> {
        let key = format!(
            "{}\n{}\n{}\n{}",
            self.clickhouse.database(),
            asked.of.monitor_id,
            asked.of.values().join(", "),
            asked.spans,
        );
        if let Some(kept) = self.kept_span_groups.get(&key) {
            return Ok(kept);
        }
        let since = asked.start - ChronoDuration::days(EXPECTED_FOR_DAYS);
        let is_a_group: Vec<String> = (0..asked.of.group_by.len())
            .map(|index| format!("__group_{index} != ''"))
            .collect();
        let measured = format!(
            "max(startTime) AS lastSeen, lastSeen < {} AS isSilent, \
             countIf(isSilent) OVER () AS silentCount",
            ch_ts(asked.start),
        );
        let statement = format!(
            "{} HAVING {} ORDER BY isSilent DESC, lastSeen DESC LIMIT {MAX_GROUPS} {READ_LIMITS}",
            asked.select(&measured, since, asked.end),
            is_a_group.join(" OR "),
        );
        let rows = self.query_rows(&statement).await?;
        let silent = rows
            .iter()
            .filter(|row| json_u64(row.get("isSilent")) == Some(1));
        let expected = Arc::new(ExpectedGroups {
            groups: rows.iter().map(|row| asked.group_of(row)).collect(),
            not_read: of_all(rows.first(), "silentCount").saturating_sub(silent.count() as u64),
        });
        let entries = expected.groups.len() * ENTRIES_OF_A_GROUP;
        self.kept_span_groups
            .keep(&key, &expected, entries, EXPECTED_KEPT_FOR);
        Ok(expected)
    }

    /// Which of `groups` sent something in the window after all, but less than the busiest.
    async fn span_groups_heard(
        &self,
        asked: &GroupedSpans<'_>,
        groups: &[&SpanGroup],
    ) -> Result<Vec<String>, EvaluationError> {
        let key = format!("cityHash64({})", asked.of.values().join(", "));
        let mut heard = Vec::new();
        for named in groups.chunks(MAX_NAMED) {
            let keys: Vec<&str> = named.iter().map(|group| group.key.as_str()).collect();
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
            heard.extend(keys.map(str::to_string));
        }
        Ok(heard)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INSTALL: &str = "resource.app.installation.id";

    fn grouped<'a>(step: &'a Map<String, Value>, group_by: &'a [String]) -> GroupedSpans<'a> {
        GroupedSpans {
            of: GroupedMonitor {
                project_id: Uuid::nil(),
                monitor_id: Uuid::nil(),
                step,
                group_by,
            },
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
        SpanGroup {
            values: vec![name.to_string()],
            context: vec![("device.name", format!("Store {name}"))],
            key: name.to_string(),
        }
    }

    #[test]
    fn the_silent_groups_come_first_and_every_group_is_listed() {
        let expected: Vec<SpanGroup> = ["a", "b", "c"].map(group).into();
        let heard = HashSet::from(["b".to_string()]);
        let quiet = silent(&expected, &heard);
        assert_eq!(quiet, [&expected[0], &expected[2]]);

        let busy: Vec<(SpanGroup, u64)> = (0..150u64)
            .map(|index| (group(&format!("busy-{index}")), 200 - index))
            .collect();
        let step = Map::new();
        let group_by = [INSTALL.to_string()];
        let groups = grouped(&step, &group_by).listed_groups(&busy, &quiet);
        let listed: Vec<(&Value, &Value, bool)> = groups
            .iter()
            .map(|group| {
                let is_quiet = group["isQuiet"] == true;
                (&group["labels"][INSTALL], &group["spanCount"], is_quiet)
            })
            .collect();
        assert_eq!(listed.len(), 152);
        assert_eq!(
            listed[..3],
            [
                (&json!("a"), &json!(0), true),
                (&json!("c"), &json!(0), true),
                (&json!("busy-0"), &json!(200), false),
            ]
        );
        // One that is silent keeps the fingerprint its incident has from when it was not, and
        // what is told of its device is no part of it.
        let labels = Map::from_iter([(INSTALL.to_string(), json!("a"))]);
        assert_eq!(
            groups[0]["fingerprint"],
            compute_series_fingerprint(&labels).as_str()
        );
        assert_eq!(groups[0]["context"], json!({ "device.name": "Store a" }));
    }

    /// A device is told by its host name and its model, whichever of two attributes has it, and
    /// not by what it is grouped by already. A route has no device.
    #[test]
    fn what_is_told_of_a_device_is_its_name_and_its_model() {
        let told = |group_by: &[&str], row: Value| {
            let step = Map::new();
            let group_by: Vec<String> = group_by.iter().map(ToString::to_string).collect();
            let grouped = grouped(&step, &group_by);
            let listed = grouped.listed(&grouped.group_of(&row), 1, false);
            listed.get("context").cloned()
        };
        let row = json!({ "__told_0": " Store 7 ", "__told_1": "", "__told_2": "iPhone15,2" });
        assert_eq!(
            told(&[INSTALL], row.clone()),
            Some(json!({ "device.name": "Store 7", "device.model.name": "iPhone15,2" }))
        );
        let row_of_both = json!({ "__told_1": "Pixel 7", "__told_2": "panther" });
        assert_eq!(
            told(&["resource.device.id"], row_of_both),
            Some(json!({ "device.model.name": "Pixel 7" }))
        );
        for host in ["resource.host.name", "host.name"] {
            let model = json!({ "__told_0": "Pixel 7" });
            let expected = json!({ "device.model.name": "Pixel 7" });
            assert_eq!(told(&[INSTALL, host], model), Some(expected), "{host}");
        }
        assert_eq!(told(&["http.route"], row), None);
    }
}
