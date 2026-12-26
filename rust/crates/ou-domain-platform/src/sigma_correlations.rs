//! The groups a Sigma correlation matches (`CorrelationQueries.ts`, `CorrelationRuleMatcher.ts`):
//! one that counts events or values over a rolling time span, one whose rules must match
//! together or in order, one that fires on a value its group has not shown before. Each read
//! answers the groups the events a judgement is for completed, so a group fires once however
//! its events arrive.

use crate::detection_reads::{
    push_second, read_number, read_rows, read_text, read_texts, ArrivedEvents, DetectionArrival,
    DetectionMatchGroup,
};
use crate::security_kept_matches::Failure;
use crate::sigma_clickhouse::{compile, distinct_count_expression, field_expression};
use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_db_ch::{format_clickhouse_datetime64, ChParamType, ClickHouseClient, Statement};
use ou_security::sigma::rule_set::{describe_timespan, minimum_count};
use ou_security::sigma::timeline::{
    count_step_times, find_ordered_chain, find_together_window, CorrelationMatch,
};
use ou_security::sigma::{
    SigmaComparison, SigmaComparisonOperator, SigmaCorrelation, SigmaCorrelationStep,
    SigmaCorrelationType,
};
use serde_json::Value;
use std::collections::BTreeSet;
use uuid::Uuid;

/// The times of each step a read takes, the latest of them.
const STEP_TIMES_LIMIT: usize = 500;
/// The groups a temporal correlation looks through in one read, the most recently active first.
pub const TEMPORAL_CANDIDATE_LIMIT: usize = 2000;
const NEW_VALUES_PER_GROUP: usize = 10;
/// The steps a rolling count's time span is cut into.
const ROLLING_STEPS_PER_TIMESPAN: i64 = 60;
const GROUP_VALUE_SEPARATOR: &str = " / ";
const DAY_IN_SECONDS: i64 = 24 * 60 * 60;

/// A correlation and the rules it reads.
#[derive(Debug, Clone, Copy)]
pub struct Correlation<'a> {
    /// The correlation.
    pub correlation: &'a SigmaCorrelation,
    /// Its rules.
    pub steps: &'a [SigmaCorrelationStep],
}

/// What a correlation is judged over.
#[derive(Debug, Clone)]
pub struct CorrelationRead<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The earliest an event that completes a match happened.
    pub start: DateTime<Utc>,
    /// The latest, exclusive.
    pub end: DateTime<Utc>,
    /// What else its events must be.
    pub restrict_to: Option<&'a Statement>,
    /// The events it is judged for.
    pub arrival: Option<&'a DetectionArrival>,
    /// Now: events whose time to be kept is over are not counted, whether or not they are gone.
    pub kept_at: DateTime<Utc>,
    /// The days the project keeps security events.
    pub retention_in_days: i64,
    /// The most groups to answer.
    pub max_groups: usize,
}

/// The groups it matched.
#[derive(Debug, Clone, Default)]
pub struct CorrelationMatches {
    /// Them.
    pub groups: Vec<DetectionMatchGroup>,
    /// Whether there were more groups than one read looks through.
    pub is_capped: bool,
}

fn sql(text: impl Into<String>) -> Statement {
    Statement::from_sql(text)
}

fn push_moment(stmt: &mut Statement, at: DateTime<Utc>) {
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(at));
}

fn push_count(stmt: &mut Statement, count: usize) {
    stmt.push_param(ChParamType::Int64, count.max(1).to_string());
}

/// `parts`, each written by `push`, with commas between.
fn listed<T>(stmt: &mut Statement, parts: &[T], push: impl Fn(&mut Statement, usize, &T)) {
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            stmt.push_sql(", ");
        }
        push(stmt, index, part);
    }
}

fn any_of(parts: &[Statement]) -> Statement {
    let mut stmt = Statement::new();
    for (index, part) in parts.iter().enumerate() {
        stmt.push_sql(if index > 0 { " OR (" } else { "(" });
        stmt.append(part);
        stmt.push_sql(")");
    }
    stmt
}

fn push_comparisons(stmt: &mut Statement, column: &str, comparisons: &[SigmaComparison]) {
    for (index, comparison) in comparisons.iter().enumerate() {
        if index > 0 {
            stmt.push_sql(" AND ");
        }
        stmt.push_sql(&format!("{column} {} ", comparison.operator.sql()));
        stmt.push_param(ChParamType::Int64, comparison.value.to_string());
    }
}

fn group_names(count: usize) -> Vec<String> {
    (0..count).map(|index| format!("__g{index}")).collect()
}

fn all_have_values(columns: &[String]) -> String {
    columns
        .iter()
        .map(|column| format!("{column} != ''"))
        .collect::<Vec<_>>()
        .join(" AND ")
}

/// How a rolling count cuts its time span (`getCorrelationRollingWindow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RollingWindow {
    bucket_seconds: i64,
    preceding: i64,
    start_bucket: i64,
    read_from: DateTime<Utc>,
}

fn rolling_window(timespan_in_seconds: i64, start: DateTime<Utc>) -> RollingWindow {
    let timespan = timespan_in_seconds.max(1);
    let bucket_seconds = (timespan / ROLLING_STEPS_PER_TIMESPAN).max(1);
    let preceding = timespan.div_euclid(bucket_seconds)
        + i64::from(timespan.rem_euclid(bucket_seconds) > 0)
        - 1;
    let start_bucket = start.timestamp().div_euclid(bucket_seconds);
    RollingWindow {
        bucket_seconds,
        preceding,
        start_bucket,
        read_from: Utc
            .timestamp_opt((start_bucket - preceding) * bucket_seconds, 0)
            .single()
            .unwrap_or(start),
    }
}

impl<'a> Correlation<'a> {
    fn step_conditions(&self) -> Result<Vec<Statement>, String> {
        self.steps
            .iter()
            .map(|step| match (&step.rule, &step.count) {
                (Some(rule), _) => compile(rule),
                (None, Some(count)) => count
                    .rules
                    .iter()
                    .map(compile)
                    .collect::<Result<Vec<_>, _>>()
                    .map(|rules| any_of(&rules)),
                (None, None) => Err(format!(
                    "Correlation step \"{}\" is not resolved to a rule.",
                    step.reference
                )),
            })
            .collect()
    }

    /// What the group by `field` is of an event (`buildGroupExpression`): for an alias, the field
    /// the event's own rule keeps it in.
    fn group_expression(&self, field: &str, conditions: &[Statement]) -> Statement {
        let Some(aliases) = self.correlation.aliases.get(field) else {
            return field_expression(field);
        };
        let mut stmt = sql("multiIf(");
        for (step, condition) in self.steps.iter().zip(conditions) {
            stmt.push_sql("(");
            stmt.append(condition);
            stmt.push_sql("), ");
            let kept_in = aliases.get(&step.reference).map_or(field, String::as_str);
            stmt.append(&field_expression(kept_in));
            stmt.push_sql(", ");
        }
        stmt.push_sql("'')");
        stmt
    }

    fn groups(&self, conditions: &[Statement]) -> Vec<Statement> {
        self.correlation
            .group_by
            .iter()
            .map(|field| self.group_expression(field, conditions))
            .collect()
    }

    /// Every event it reads, and the group each is of (`buildCorrelationEventsRead`).
    ///
    /// # Errors
    ///
    /// When one of its rules cannot be compiled.
    pub fn events_read(&self) -> Result<(Statement, Option<Statement>), String> {
        let conditions = self.step_conditions()?;
        let mut condition = sql("(");
        condition.append(&any_of(&conditions));
        condition.push_sql(")");
        let groups = self.groups(&conditions);
        if groups.is_empty() {
            return Ok((condition, None));
        }
        let mut group = sql("arrayStringConcat([");
        listed(&mut group, &groups, |stmt, _, expression| {
            stmt.push_sql("toString(");
            stmt.append(expression);
            stmt.push_sql(")");
        });
        group.push_sql(&format!("], '{GROUP_VALUE_SEPARATOR}')"));
        Ok((condition, Some(group)))
    }

    /// How far back its events reach before `start` (`getCorrelationMatchedEventsStart`).
    pub fn reads_from(&self, start: DateTime<Utc>) -> DateTime<Utc> {
        match self.correlation.correlation_type {
            SigmaCorrelationType::EventCount | SigmaCorrelationType::ValueCount => {
                rolling_window(self.correlation.timespan_in_seconds, start).read_from
            }
            SigmaCorrelationType::Temporal | SigmaCorrelationType::TemporalOrdered => {
                start - Duration::seconds(self.lookback_in_seconds())
            }
            SigmaCorrelationType::NewValue => start,
        }
    }

    /// How far back a run of it reads events (`getDetectionRuleLookbackInSeconds`).
    pub fn lookback_in_seconds(&self) -> i64 {
        let of_steps = self
            .steps
            .iter()
            .filter_map(|step| step.count.as_ref())
            .map(|count| count.correlation.timespan_in_seconds)
            .max()
            .unwrap_or(0);
        self.correlation.timespan_in_seconds
            + if self.correlation.correlation_type.is_temporal() {
                of_steps
            } else {
                0
            }
    }

    fn group_fields(&self, values: &[String]) -> Vec<(String, String)> {
        self.correlation
            .group_by
            .iter()
            .zip(values)
            .filter(|(_, value)| !value.is_empty())
            .map(|(field, value)| (field.clone(), value.clone()))
            .collect()
    }

    fn match_group(&self, row: &Value) -> DetectionMatchGroup {
        let values: Vec<String> = group_names(self.correlation.group_by.len())
            .iter()
            .map(|name| read_text(row.get(name)))
            .collect();
        DetectionMatchGroup {
            group_value: values
                .iter()
                .filter(|value| !value.is_empty())
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(GROUP_VALUE_SEPARATOR),
            match_count: read_number(row.get("matchCount")),
            sample_message: read_text(row.get("sampleMessage")),
            sample_observables: read_texts(row.get("sampleObservables")),
            group_fields: Some(self.group_fields(&values)),
            ..DetectionMatchGroup::default()
        }
    }
}

impl CorrelationRead<'_> {
    fn push_table(stmt: &mut Statement, clickhouse: &ClickHouseClient) {
        stmt.push_sql(" FROM ");
        stmt.push_identifier(clickhouse.database());
        stmt.push_sql(".SecurityEventItemV1 WHERE ");
    }

    fn push_window(&self, stmt: &mut Statement, from: DateTime<Utc>, until: DateTime<Utc>) {
        stmt.push_sql("projectId = ");
        stmt.push_param(ChParamType::String, self.project_id.to_string());
        stmt.push_sql(" AND time >= ");
        push_moment(stmt, from);
        stmt.push_sql(" AND time < ");
        push_moment(stmt, until);
    }

    /// The events from `from` until `until` this read may count (`baseWhere`).
    fn push_events(&self, stmt: &mut Statement, from: DateTime<Utc>, until: DateTime<Utc>) {
        self.push_window(stmt, from, until);
        if let Some(restrict_to) = self.restrict_to {
            stmt.push_sql(" AND (");
            stmt.append(restrict_to);
            stmt.push_sql(")");
        }
        if let Some(arrival) = self.arrival {
            stmt.push_sql(" AND ");
            stmt.append(&arrival.arrived_by());
        }
        stmt.push_sql(" AND retentionDate >= ");
        push_second(stmt, self.kept_at);
    }

    /// Only the groups an event the judgement is for is of (`appendArrivalGroups`).
    fn push_arrived_groups(
        &self,
        stmt: &mut Statement,
        groups: &[Statement],
        clickhouse: &ClickHouseClient,
    ) {
        let Some(arrival) = self.arrival.filter(|_| !groups.is_empty()) else {
            return;
        };
        let push_groups = |stmt: &mut Statement| {
            listed(stmt, groups, |stmt, _, group| {
                stmt.push_sql("toString(");
                stmt.append(group);
                stmt.push_sql(")");
            });
        };
        stmt.push_sql(" AND (");
        push_groups(stmt);
        stmt.push_sql(") IN (SELECT ");
        push_groups(stmt);
        Self::push_table(stmt, clickhouse);
        self.push_window(stmt, arrival.candidate_start, arrival.candidate_end);
        stmt.push_sql(" AND ");
        stmt.append(&arrival.is_candidate());
        stmt.push_sql(")");
    }

    /// `buildCountStatement`.
    fn count_statement(
        &self,
        rule: &Correlation<'_>,
        clickhouse: &ClickHouseClient,
    ) -> Result<Statement, String> {
        let correlation = rule.correlation;
        let counts_values = correlation.correlation_type == SigmaCorrelationType::ValueCount;
        let conditions = rule.step_conditions()?;
        let groups = rule.groups(&conditions);
        let columns = group_names(groups.len());
        let rolling = rolling_window(correlation.timespan_in_seconds, self.start);
        let arrival = self.arrival;

        let mut inner = sql("SELECT ");
        for (group, column) in groups.iter().zip(&columns) {
            inner.push_sql("toString(");
            inner.append(group);
            inner.push_sql(&format!(") AS {column}, "));
        }
        inner.push_sql(&format!(
            "intDiv(toUnixTimestamp(time), {}) AS __b, count() AS __c, any(message) AS __m, arrayDistinct(arrayFlatten(groupArray(5)(observables))) AS __o",
            rolling.bucket_seconds
        ));
        if let Some(arrival) = arrival {
            inner.push_sql(", countIf(");
            inner.append(&arrival.arrived_before());
            inner.push_sql(") AS __cb, countIf(");
            inner.append(&arrival.is_candidate());
            inner.push_sql(") AS __k");
        }
        if counts_values {
            let values: Vec<Statement> = correlation
                .condition
                .fields
                .iter()
                .map(|field| {
                    let mut stmt = sql("toString(ifNull(");
                    stmt.append(&distinct_count_expression(field));
                    stmt.push_sql(", ''))");
                    stmt
                })
                .collect();
            let mut push_distinct = |name: &str, before: Option<&DetectionArrival>| {
                inner.push_sql(", uniqExactStateIf(");
                if values.len() > 1 {
                    inner.push_sql("tuple(");
                }
                listed(&mut inner, &values, |stmt, _, value| {
                    stmt.append(value);
                });
                if values.len() > 1 {
                    inner.push_sql(")");
                }
                for (index, value) in values.iter().enumerate() {
                    inner.push_sql(if index > 0 { " AND " } else { ", " });
                    inner.append(value);
                    inner.push_sql(" != ''");
                }
                if let Some(arrival) = before {
                    inner.push_sql(" AND ");
                    inner.append(&arrival.arrived_before());
                }
                inner.push_sql(&format!(") AS {name}"));
            };
            push_distinct("__s", None);
            if arrival.is_some() {
                push_distinct("__sb", arrival);
            }
        }
        Self::push_table(&mut inner, clickhouse);
        self.push_events(&mut inner, rolling.read_from, self.end);
        inner.push_sql(" AND (");
        inner.append(&any_of(&conditions));
        inner.push_sql(")");
        self.push_arrived_groups(&mut inner, &groups, clickhouse);
        let mut grouped = columns.clone();
        grouped.push("__b".to_string());
        inner.push_sql(&format!(" GROUP BY {}", grouped.join(", ")));

        let partition = if columns.is_empty() {
            String::new()
        } else {
            format!("PARTITION BY {} ", columns.join(", "))
        };
        let frame = format!(
            "({partition}ORDER BY __b ASC RANGE BETWEEN {} PRECEDING AND CURRENT ROW)",
            rolling.preceding
        );
        grouped.extend(["__c", "__m", "__o"].map(str::to_string));
        if arrival.is_some() {
            grouped.extend(["__cb", "__k"].map(str::to_string));
        }
        grouped.push(format!("sum(__c) OVER {frame} AS __rolling"));
        if arrival.is_some() {
            grouped.push(format!("sum(__cb) OVER {frame} AS __rollingBefore"));
        }
        if counts_values {
            grouped.push(format!(
                "uniqExactMerge(__s) OVER {frame} AS __rollingDistinct"
            ));
            if arrival.is_some() {
                grouped.push(format!(
                    "uniqExactMerge(__sb) OVER {frame} AS __rollingDistinctBefore"
                ));
            }
        }

        let distinct = |suffix: &str| {
            if counts_values {
                format!("max(__rollingDistinct{suffix})")
            } else {
                "0".to_string()
            }
        };
        let prefix: String = columns.iter().map(|column| format!("{column}, ")).collect();
        let mut stmt = sql(format!(
            "SELECT {prefix}max(__rolling) AS matchCount, {} AS distinctCount, sum(__c) AS eventsInRun, ",
            distinct("")
        ));
        if arrival.is_some() {
            stmt.push_sql(&format!(
                "max(__rollingBefore) AS matchCountBefore, {} AS distinctCountBefore, sum(__cb) AS eventsBefore, sum(__k) AS candidateEvents, ",
                distinct("Before")
            ));
        }
        stmt.push_sql(&format!(
            "any(__m) AS sampleMessage, arrayDistinct(arrayFlatten(groupArray(4)(__o))) AS sampleObservables FROM (SELECT {} FROM (",
            grouped.join(", ")
        ));
        stmt.append(&inner);
        stmt.push_sql(&format!(")) WHERE __b >= {}", rolling.start_bucket));
        if !columns.is_empty() {
            stmt.push_sql(&format!(" GROUP BY {}", columns.join(", ")));
        }
        stmt.push_sql(" HAVING ");
        if !columns.is_empty() {
            stmt.push_sql(&format!("{} AND ", all_have_values(&columns)));
        }
        stmt.push_sql("eventsInRun > 0 AND ");
        let counted = if counts_values {
            "distinctCount"
        } else {
            "matchCount"
        };
        push_comparisons(&mut stmt, counted, &correlation.condition.comparisons);
        if arrival.is_some() {
            stmt.push_sql(" AND candidateEvents > 0 AND NOT (eventsBefore > 0 AND ");
            push_comparisons(
                &mut stmt,
                &format!("{counted}Before"),
                &correlation.condition.comparisons,
            );
            stmt.push_sql(")");
        }
        stmt.push_sql(&format!(" ORDER BY {counted} DESC LIMIT "));
        push_count(&mut stmt, self.max_groups);
        Ok(stmt)
    }

    async fn count_matches(
        &self,
        rule: &Correlation<'_>,
        clickhouse: &ClickHouseClient,
    ) -> Result<CorrelationMatches, Failure> {
        let stmt = self
            .count_statement(rule, clickhouse)
            .map_err(Failure::of_what_is_wrong)?;
        let counts_values = rule.correlation.correlation_type == SigmaCorrelationType::ValueCount;
        let span = describe_timespan(rule.correlation.timespan_in_seconds);
        let fields = rule
            .correlation
            .condition
            .fields
            .join(GROUP_VALUE_SEPARATOR);
        let s = |count: i64| if count == 1 { "" } else { "s" };
        let rows = read_rows(clickhouse, &stmt, "The correlation's groups").await?;
        Ok(CorrelationMatches {
            groups: rows
                .iter()
                .map(|row| {
                    let mut group = rule.match_group(row);
                    let events = format!("{} event{}", group.match_count, s(group.match_count));
                    group.summary = Some(if counts_values {
                        group.distinct_count = read_number(row.get("distinctCount"));
                        let values = group.distinct_count;
                        format!(
                            "{values} different {fields} value{} in {span} ({events})",
                            s(values)
                        )
                    } else {
                        format!("{events} in {span}")
                    });
                    group
                })
                .collect(),
            is_capped: false,
        })
    }

    /// `buildTemporalStatement`.
    fn temporal_statement(
        &self,
        rule: &Correlation<'_>,
        step_minimums: &[usize],
        minimum_steps: usize,
        clickhouse: &ClickHouseClient,
    ) -> Result<Statement, String> {
        let conditions = rule.step_conditions()?;
        let groups = rule.groups(&conditions);
        let columns = group_names(groups.len());
        let mut stmt = sql("SELECT ");
        for (group, column) in groups.iter().zip(&columns) {
            stmt.push_sql("toString(");
            stmt.append(group);
            stmt.push_sql(&format!(") AS {column}, "));
        }
        // The latest times of each step, negated to sort the latest first.
        let latest =
            format!("groupArraySortedIf({STEP_TIMES_LIMIT})(0 - toUnixTimestamp64Milli(time), (");
        for (index, condition) in conditions.iter().enumerate() {
            stmt.push_sql("countIf(");
            stmt.append(condition);
            stmt.push_sql(&format!(") AS __n{index}, {latest}"));
            stmt.append(condition);
            stmt.push_sql(&format!(")) AS __t{index}, "));
            if let Some(arrival) = self.arrival {
                stmt.push_sql(&latest);
                stmt.append(condition);
                stmt.push_sql(") AND ");
                stmt.append(&arrival.arrived_before());
                stmt.push_sql(&format!(") AS __tb{index}, "));
            }
        }
        if let Some(arrival) = self.arrival {
            stmt.push_sql("countIf(");
            stmt.append(&arrival.is_candidate());
            stmt.push_sql(") AS __k, ");
        }
        stmt.push_sql("count() AS matchCount, max(time) AS lastMatchAt, any(message) AS sampleMessage, arrayDistinct(arrayFlatten(groupArray(20)(observables))) AS sampleObservables");
        Self::push_table(&mut stmt, clickhouse);
        self.push_events(&mut stmt, rule.reads_from(self.start), self.end);
        stmt.push_sql(" AND (");
        stmt.append(&any_of(&conditions));
        stmt.push_sql(")");
        self.push_arrived_groups(&mut stmt, &groups, clickhouse);
        if !columns.is_empty() {
            stmt.push_sql(&format!(" GROUP BY {}", columns.join(", ")));
        }
        stmt.push_sql(" HAVING ");
        if !columns.is_empty() {
            stmt.push_sql(&format!("{} AND ", all_have_values(&columns)));
        }
        if self.arrival.is_some() {
            stmt.push_sql("__k > 0 AND ");
        }
        stmt.push_sql("lastMatchAt >= ");
        push_moment(&mut stmt, self.start);
        stmt.push_sql(" AND (");
        for (index, minimum) in step_minimums.iter().enumerate() {
            stmt.push_sql(if index > 0 { " + (" } else { "(" });
            stmt.push_sql(&format!("__n{index} >= "));
            push_count(&mut stmt, *minimum);
            stmt.push_sql(")");
        }
        stmt.push_sql(") >= ");
        push_count(&mut stmt, minimum_steps);
        stmt.push_sql(" ORDER BY lastMatchAt DESC LIMIT ");
        push_count(&mut stmt, TEMPORAL_CANDIDATE_LIMIT);
        Ok(stmt)
    }

    async fn temporal_matches(
        &self,
        rule: &Correlation<'_>,
        clickhouse: &ClickHouseClient,
    ) -> Result<CorrelationMatches, Failure> {
        let correlation = rule.correlation;
        let is_ordered = correlation.correlation_type == SigmaCorrelationType::TemporalOrdered;
        let timespan_ms = correlation.timespan_in_seconds * 1000;
        let step_minimums: Vec<usize> = rule
            .steps
            .iter()
            .map(|step| {
                step.count.as_ref().map_or(1, |count| {
                    usize::try_from(minimum_count(&count.correlation.condition.comparisons))
                        .unwrap_or(usize::MAX)
                })
            })
            .collect();
        let at_least = correlation
            .condition
            .comparisons
            .iter()
            .find(|comparison| comparison.operator == SigmaComparisonOperator::Gte)
            .and_then(|comparison| usize::try_from(comparison.value).ok())
            .filter(|count| *count > 0 && !is_ordered);
        let minimum_steps = at_least.map_or(rule.steps.len(), |count| count.min(rule.steps.len()));
        let stmt = self
            .temporal_statement(rule, &step_minimums, minimum_steps, clickhouse)
            .map_err(Failure::of_what_is_wrong)?;
        let rows = read_rows(clickhouse, &stmt, "The correlation's groups").await?;

        let not_before = self.start.timestamp_millis();
        let find = |row: &Value, column: &str| -> Option<CorrelationMatch> {
            let happened: Vec<Vec<i64>> = rule
                .steps
                .iter()
                .zip(&step_minimums)
                .enumerate()
                .map(|(index, (step, minimum))| {
                    let times: Vec<i64> = row
                        .get(format!("{column}{index}"))
                        .and_then(Value::as_array)
                        .map(|times| times.iter().map(|time| -read_number(Some(time))).collect())
                        .unwrap_or_default();
                    match &step.count {
                        Some(count) => count_step_times(
                            &times,
                            count.correlation.timespan_in_seconds * 1000,
                            *minimum,
                        ),
                        None => times,
                    }
                })
                .collect();
            if is_ordered {
                find_ordered_chain(&happened, timespan_ms, not_before)
            } else {
                find_together_window(&happened, timespan_ms, minimum_steps, not_before)
            }
        };
        let groups = rows
            .iter()
            .filter_map(|row| {
                let found = find(row, "__t")?;
                // One the events before had completed fired with them.
                if self.arrival.is_some() && find(row, "__tb").is_some() {
                    return None;
                }
                let steps: Vec<String> = rule
                    .steps
                    .iter()
                    .zip(&found.step_times)
                    .filter(|(_, time)| time.is_some())
                    .map(|(step, _)| step_label(step))
                    .collect();
                let gap = describe_gap(found.end - found.start);
                let mut group = rule.match_group(row);
                group.summary = Some(if is_ordered {
                    format!("{}, {gap} apart", steps.join(", then "))
                } else {
                    format!("{}, within {gap}", steps.join(", "))
                });
                Some(group)
            })
            .take(self.max_groups)
            .collect();
        Ok(CorrelationMatches {
            groups,
            is_capped: rows.len() >= TEMPORAL_CANDIDATE_LIMIT,
        })
    }

    /// `buildNewValueStatement`: the pairs of a group and a value the run's events show, of the
    /// groups the history before them knows, less the pairs it shows. A group it does not know
    /// has shown nothing before to tell a new value from.
    fn new_value_statement(
        &self,
        rule: &Correlation<'_>,
        clickhouse: &ClickHouseClient,
    ) -> Result<Statement, String> {
        let correlation = rule.correlation;
        let conditions = rule.step_conditions()?;
        let condition = any_of(&conditions);
        let groups = rule.groups(&conditions);
        let values: Vec<Statement> = correlation
            .condition
            .fields
            .iter()
            .map(|field| distinct_count_expression(field))
            .collect();
        let named = |prefix: &str, count: usize| -> Vec<String> {
            (0..count).map(|index| format!("{prefix}{index}")).collect()
        };
        let (group_columns, value_columns) =
            (named("__g", groups.len()), named("__v", values.len()));
        let (history_groups, history_values) =
            (named("__h", groups.len()), named("__hv", values.len()));
        let (answers, questions) = (named("__ha", values.len()), named("__q", values.len()));
        let pair: Vec<String> = [group_columns.clone(), value_columns.clone()].concat();
        let pair_expressions: Vec<Statement> = [groups.clone(), values].concat();
        let push_as_text = |stmt: &mut Statement, expressions: &[Statement], names: &[String]| {
            listed(stmt, expressions, |stmt, index, expression| {
                stmt.push_sql("toString(ifNull(");
                stmt.append(expression);
                stmt.push_sql(", ''))");
                if let Some(name) = names.get(index) {
                    stmt.push_sql(&format!(" AS {name}"));
                }
            });
        };

        let mut stmt = sql("WITH __recent AS (SELECT ");
        push_as_text(&mut stmt, &pair_expressions, &pair);
        stmt.push_sql(", min(time) AS __firstSeenAt, count() AS __matchCount, any(message) AS __sampleMessage, groupArray(5)(observables) AS __sampleObservables");
        if let Some(arrival) = self.arrival {
            stmt.push_sql(match arrival.events {
                ArrivedEvents::Run { .. } => ", min(createdAt) AS __firstArrivedAt, countIf(",
                ArrivedEvents::Write { .. } => ", min(_id) AS __firstArrivalId, countIf(",
            });
            stmt.append(&arrival.is_candidate());
            stmt.push_sql(") AS __k");
        }
        Self::push_table(&mut stmt, clickhouse);
        self.push_events(&mut stmt, self.start, self.end);
        stmt.push_sql(" AND (");
        stmt.append(&condition);
        stmt.push_sql(")");
        self.push_arrived_groups(&mut stmt, &groups, clickhouse);
        stmt.push_sql(&format!(
            " GROUP BY {} HAVING {}",
            pair.join(", "),
            all_have_values(&pair)
        ));
        match self.arrival.map(|arrival| &arrival.events) {
            Some(ArrivedEvents::Run { after, .. }) => {
                stmt.push_sql(" AND __k > 0 AND __firstArrivedAt > ");
                push_second(&mut stmt, *after);
            }
            Some(ArrivedEvents::Write { first_id, .. }) => {
                stmt.push_sql(" AND __k > 0 AND __firstArrivalId >= ");
                stmt.push_param(ChParamType::String, first_id.as_str());
            }
            None => {}
        }

        let value = match value_columns.as_slice() {
            [only] => only.clone(),
            several => format!(
                "arrayStringConcat([{}], '{GROUP_VALUE_SEPARATOR}')",
                several.join(", ")
            ),
        };
        let run_pair: Vec<String> = pair.iter().map(|name| format!("__run.{name}")).collect();
        let selected: Vec<String> = pair
            .iter()
            .zip(&run_pair)
            .map(|(name, run)| format!("{run} AS {name}"))
            .collect();
        let by_group = group_columns.join(", ");
        stmt.push_sql(&format!(
            ") SELECT {by_group}, groupArray({NEW_VALUES_PER_GROUP})({value}) AS newValues, count() AS newValueCount, sum(__pairMatchCount) AS matchCount, min(__pairFirstSeenAt) AS firstSeenAt, any(__pairSampleMessage) AS sampleMessage, arrayDistinct(arrayFlatten(groupArray(4)(arrayFlatten(__pairSampleObservables)))) AS sampleObservables FROM (SELECT {}, min(__run.__firstSeenAt) AS __pairFirstSeenAt, any(__run.__matchCount) AS __pairMatchCount, any(__run.__askedSampleMessage) AS __pairSampleMessage, any(__run.__askedSampleObservables) AS __pairSampleObservables FROM (",
            selected.join(", ")
        ));

        // The history, each of its rows twice: the pair it shows, and its group alone.
        let answered = history_values
            .iter()
            .zip(&answers)
            .map(|(name, answer)| format!("if(__historyGroupAlone = 1, '', {name}) AS {answer}"));
        let selected: Vec<String> = history_groups.iter().cloned().chain(answered).collect();
        stmt.push_sql(&format!("SELECT {} FROM (SELECT ", selected.join(", ")));
        let history_pair: Vec<String> = [history_groups.clone(), history_values].concat();
        push_as_text(&mut stmt, &pair_expressions, &history_pair);
        Self::push_table(&mut stmt, clickhouse);
        self.push_events(
            &mut stmt,
            self.start - Duration::seconds(correlation.timespan_in_seconds),
            self.start,
        );
        stmt.push_sql(" AND (");
        stmt.append(&condition);
        stmt.push_sql(") AND (");
        push_as_text(&mut stmt, &groups, &[]);
        stmt.push_sql(&format!(
            ") IN (SELECT {by_group} FROM __recent)) ARRAY JOIN [0, 1] AS __historyGroupAlone"
        ));

        // The run's pairs, each asked twice the same way: a pair is new when its group is known
        // and the pair is not.
        let asked = value_columns
            .iter()
            .zip(&questions)
            .map(|(name, question)| format!("if(__groupAlone = 1, '', {name}) AS {question}"));
        let run: Vec<String> = pair
            .iter()
            .cloned()
            .chain(["__groupAlone".to_string()])
            .chain(asked)
            .chain(
                [
                    "__firstSeenAt",
                    "__matchCount",
                    "if(__groupAlone = 1, __sampleMessage, '') AS __askedSampleMessage",
                    "if(__groupAlone = 1, __sampleObservables, []) AS __askedSampleObservables",
                ]
                .map(str::to_string),
            )
            .collect();
        let joined_on: Vec<String> = history_groups
            .iter()
            .zip(&group_columns)
            .chain(answers.iter().zip(&questions))
            .map(|(history, run)| format!("__history.{history} = __run.{run}"))
            .collect();
        stmt.push_sql(&format!(
            ") AS __history RIGHT SEMI JOIN (SELECT {} FROM __recent ARRAY JOIN [0, 1] AS __groupAlone) AS __run ON {} GROUP BY {} HAVING min(__run.__groupAlone) = 1) GROUP BY {by_group} ORDER BY firstSeenAt DESC LIMIT ",
            run.join(", "),
            joined_on.join(" AND "),
            run_pair.join(", ")
        ));
        push_count(&mut stmt, self.max_groups);
        Ok(stmt)
    }

    async fn new_value_matches(
        &self,
        rule: &Correlation<'_>,
        clickhouse: &ClickHouseClient,
    ) -> Result<CorrelationMatches, Failure> {
        let stmt = self
            .new_value_statement(rule, clickhouse)
            .map_err(Failure::of_what_is_wrong)?;
        let rows = read_rows(clickhouse, &stmt, "The correlation's new values").await?;
        let fields = rule
            .correlation
            .condition
            .fields
            .join(GROUP_VALUE_SEPARATOR);
        let kept = self.retention_in_days.saturating_mul(DAY_IN_SECONDS);
        let span = describe_timespan(rule.correlation.timespan_in_seconds.min(kept));
        Ok(CorrelationMatches {
            groups: rows
                .iter()
                .map(|row| {
                    let mut group = rule.match_group(row);
                    let new_values = read_texts(row.get("newValues"));
                    group.distinct_count = read_number(row.get("newValueCount"));
                    let shown: Vec<&str> = new_values.iter().take(5).map(String::as_str).collect();
                    let more = group.distinct_count - i64::try_from(shown.len()).unwrap_or(0);
                    let and_more = if more > 0 {
                        format!(" and {more} more")
                    } else {
                        String::new()
                    };
                    group.summary = Some(format!(
                        "First {fields} in {span}: {}{and_more}",
                        shown.join(", ")
                    ));
                    let mut seen = BTreeSet::new();
                    group.sample_observables = new_values
                        .iter()
                        .flat_map(|value| value.split(GROUP_VALUE_SEPARATOR))
                        .map(str::to_string)
                        .chain(std::mem::take(&mut group.sample_observables))
                        .filter(|value| seen.insert(value.clone()))
                        .collect();
                    group
                })
                .collect(),
            is_capped: false,
        })
    }

    /// The groups the correlation matches (`CorrelationRuleMatcher.findMatches`).
    ///
    /// # Errors
    ///
    /// When one of its rules cannot be compiled, or its events cannot be read.
    pub async fn find_matches(
        &self,
        rule: &Correlation<'_>,
        clickhouse: &ClickHouseClient,
    ) -> Result<CorrelationMatches, Failure> {
        match rule.correlation.correlation_type {
            SigmaCorrelationType::EventCount | SigmaCorrelationType::ValueCount => {
                self.count_matches(rule, clickhouse).await
            }
            SigmaCorrelationType::Temporal | SigmaCorrelationType::TemporalOrdered => {
                self.temporal_matches(rule, clickhouse).await
            }
            SigmaCorrelationType::NewValue => self.new_value_matches(rule, clickhouse).await,
        }
    }
}

/// How far apart two moments are, in words (`describeGap`).
fn describe_gap(milliseconds: i64) -> String {
    let seconds = milliseconds.max(0) / 1000;
    let (count, unit) = match seconds {
        0 => return "less than a second".to_string(),
        1..=59 => (seconds, "second"),
        60..=3599 => (seconds / 60, "minute"),
        _ => (seconds / 3600, "hour"),
    };
    format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

fn step_label(step: &SigmaCorrelationStep) -> String {
    match &step.count {
        None => step.title.clone(),
        Some(count) => format!(
            "{} ({}+ events in {})",
            step.title,
            minimum_count(&count.correlation.condition.comparisons),
            describe_timespan(count.correlation.timespan_in_seconds)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rolling_count_cuts_its_time_span_into_steps_on_the_clock() {
        let start = DateTime::from_timestamp(1_000_000_007, 0).unwrap_or_default();
        let of_ten_minutes = rolling_window(600, start);
        assert_eq!(
            of_ten_minutes,
            RollingWindow {
                bucket_seconds: 10,
                preceding: 59,
                start_bucket: 100_000_000,
                read_from: DateTime::from_timestamp(999_999_410, 0).unwrap_or_default(),
            }
        );
        // Shorter than its steps, it is read second by second; a span no step divides, over.
        assert_eq!(rolling_window(30, start).preceding, 29);
        let over = rolling_window(125, start);
        assert_eq!((over.bucket_seconds, over.preceding), (2, 62));
    }

    #[test]
    fn gaps_are_said_in_their_largest_unit() {
        for (milliseconds, words) in [
            (-5, "less than a second"),
            (999, "less than a second"),
            (1000, "1 second"),
            (59_999, "59 seconds"),
            (60_000, "1 minute"),
            (7_200_000, "2 hours"),
        ] {
            assert_eq!(describe_gap(milliseconds), words);
        }
    }
}
