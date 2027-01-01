//! Judges a filter by more than the check it is judged on: over a window of the monitor's
//! checks, by how many of them matched, or beside the check before
//! (`MonitorCriteriaEvaluator.isMonitorInstanceCriteriaFiltersMet`).

use super::words::quoted::in_short;
use super::*;
use ou_runtime::turns::Turns;
use parking_lot::Mutex;
use std::collections::btree_map::Entry;

/// The check a step is judged on, and what the filters that keep a history of their matches
/// made of it.
#[derive(Debug)]
pub(super) struct StepCheck {
    checked_at: DateTime<Utc>,
    /// Whether it was judged before and is only read back, for what its probe found.
    is_stored: bool,
    /// Whether it matched, by the filter's key.
    matches: BTreeMap<String, bool>,
    /// The turns of the step's filters.
    turns: Mutex<Turns>,
}

impl StepCheck {
    /// Between two filters, each of which may go through all of a large body: lets others have
    /// their turn, once those of the step have taken long enough.
    pub(super) async fn next_turn(&self) {
        let mut turns = *self.turns.lock();
        turns.next().await;
        *self.turns.lock() = turns;
    }

    /// A check that was just made. Every filter of an enabled criteria that keeps a history of
    /// its matches is judged on it first, also one whose criteria is not reached or is outside
    /// its active hours: its window would have a hole otherwise (`judgeMatchHistoryFilters`).
    pub(super) async fn made_now(
        ctx: &AsyncJudgeContext<'_>,
        step_id: &str,
        step_scope: &MonitorStepSeriesScope,
        criteria: &[&Map<String, Value>],
        response: &Value,
    ) -> Result<Self, NotJudged> {
        let mut check = Self {
            checked_at: ctx.monitor.now,
            is_stored: false,
            matches: BTreeMap::new(),
            turns: Mutex::new(Turns::start()),
        };
        let filters: Vec<&Map<String, Value>> = criteria
            .iter()
            .filter(|criteria| criteria.get("isEnabled") != Some(&Value::Bool(false)))
            .flat_map(|criteria| ["filters", "recoveryFilters"].map(|key| criteria.get(key)))
            .flatten()
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(Value::as_object)
            .collect();
        for filter in filters {
            if !keeps_match_history(ctx.monitor.monitor_type, filter) {
                continue;
            }
            check.next_turn().await;
            let filter_key = match_history_filter_key(step_id, filter);
            if let Entry::Vacant(is_matched) = check.matches.entry(filter_key) {
                let judged = judge_filter_alone(ctx, step_scope, response, filter, false).await?;
                // What was not read did neither match nor fail to: the window is without it.
                if !judged.is_unread {
                    is_matched.insert(judged.is_met);
                }
            }
        }
        Ok(check)
    }

    /// A check that was judged when it was made, at the time it says it was.
    pub(super) fn read_back(ctx: &AsyncJudgeContext<'_>, response: &Value) -> Self {
        Self {
            checked_at: date_at(response.get("monitoredAt")).unwrap_or(ctx.monitor.now),
            is_stored: true,
            matches: BTreeMap::new(),
            turns: Mutex::new(Turns::start()),
        }
    }

    /// Keeps whether each filter matched for the checks to come.
    pub(super) async fn keep_matches(&self, ctx: &AsyncJudgeContext<'_>, step_id: &str) {
        let Some(reader) = ctx.series_reader.filter(|_| !self.matches.is_empty()) else {
            return;
        };
        let matches: Vec<(String, bool, DateTime<Utc>)> = self
            .matches
            .iter()
            .map(|(filter_key, matched)| (filter_key.clone(), *matched, self.checked_at))
            .collect();
        let kept = reader
            .record_match_history(
                ctx.project_id,
                ctx.monitor_id,
                ctx.probe_id,
                Some(step_id),
                &matches,
            )
            .await;
        if let Err(error) = kept {
            tracing::warn!(
                project_id = %ctx.project_id,
                monitor_id = %ctx.monitor_id,
                %error,
                "whether a monitor's criteria filters matched could not be kept"
            );
        }
    }
}

/// Whether `filter` is judged over a window of its own matches (`isJudgedFromHistory`).
fn keeps_match_history(monitor_type: &str, filter: &Map<String, Value>) -> bool {
    is_judged_over_time(filter)
        && has_match_history(monitor_type, text_of(filter, "checkOn"))
        && FilterWindow::of_filter(filter, monitor_type).minutes > 0.0
}

/// What a filter comes to on one check alone.
async fn judge_filter_alone(
    ctx: &AsyncJudgeContext<'_>,
    step_scope: &MonitorStepSeriesScope,
    response: &Value,
    filter: &Map<String, Value>,
    criteria_already_in_effect: bool,
) -> Result<CheckJudgement, NotJudged> {
    let judged = judge_filter_instantaneous(
        ctx,
        step_scope,
        response,
        filter,
        criteria_already_in_effect,
    )
    .await?;
    Ok(unless_not_read(ctx, response, filter, judged))
}

/// `judged`, unless the filter is only not met because the check did not read what it asks for.
fn unless_not_read(
    ctx: &AsyncJudgeContext<'_>,
    response: &Value,
    filter: &Map<String, Value>,
    judged: CheckJudgement,
) -> CheckJudgement {
    if judged.is_met || judged.is_unread {
        return judged;
    }
    let why = why_not_read(ctx.monitor.monitor_type, response, filter);
    why.map_or(judged, CheckJudgement::unread)
}

/// Judges one filter, with the checks before this one where it asks for them. What it found is
/// kept beside that of every other filter of the step, so it is short.
pub(super) async fn judge_filter_async(
    ctx: &AsyncJudgeContext<'_>,
    criteria: &AsyncCriteriaEvalInput<'_>,
    filter: &Map<String, Value>,
) -> Result<CheckJudgement, NotJudged> {
    criteria.check.next_turn().await;
    let judged = judge_one_filter(ctx, criteria, filter).await?;
    Ok(CheckJudgement {
        message: judged.message.map(in_short),
        ..judged
    })
}

async fn judge_one_filter(
    ctx: &AsyncJudgeContext<'_>,
    criteria: &AsyncCriteriaEvalInput<'_>,
    filter: &Map<String, Value>,
) -> Result<CheckJudgement, NotJudged> {
    let is_of_metric = is_metric_backed_monitor_type(ctx.monitor.monitor_type)
        && text_of(filter, "checkOn") == extra_check_on::METRIC_VALUE;
    if is_of_metric {
        return Ok(judge_metric_value(
            ctx.monitor.monitor_type,
            criteria.response,
            filter,
            criteria.criteria_already_in_effect,
        ));
    }
    if !is_judged_over_time(filter) {
        return judge_filter_alone(
            ctx,
            criteria.step_scope,
            criteria.response,
            filter,
            criteria.criteria_already_in_effect,
        )
        .await;
    }

    let no_checks = InMemoryMonitorSeriesReader::default();
    let judge = OverTimeJudge {
        ctx,
        criteria,
        filter,
        check_on: text_of(filter, "checkOn"),
        window: FilterWindow::of_filter(filter, ctx.monitor.monitor_type),
        check: JudgedCheck {
            reader: ctx.series_reader.unwrap_or(&no_checks),
            project_id: ctx.project_id,
            monitor_id: ctx.monitor_id,
            probe_id: ctx.probe_id,
            step_scope: criteria.step_scope,
            monitoring_interval: ctx.monitoring_interval,
            now: ctx.monitor.now,
            checked_at: criteria.check.checked_at,
            is_stored: criteria.check.is_stored,
        },
    };
    let judged = judge.judge().await?;
    // Of a server or a device that is not heard of, the checks before say how it was.
    let is_of_the_past = is_unheard_of(criteria.response);
    Ok(if is_of_the_past {
        unless_not_read(ctx, criteria.response, filter, judged)
    } else {
        judged
    })
}

/// What a filter asks of the checks in its window.
#[derive(Debug, Clone, Copy)]
enum Question {
    /// What they measured.
    Values,
    /// How many of them matched.
    Count,
    /// What the one before this one was.
    Previous,
}

/// A filter that is judged with the checks before the one it is judged on.
struct OverTimeJudge<'a> {
    ctx: &'a AsyncJudgeContext<'a>,
    criteria: &'a AsyncCriteriaEvalInput<'a>,
    filter: &'a Map<String, Value>,
    check_on: &'a str,
    window: FilterWindow,
    check: JudgedCheck<'a>,
}

impl OverTimeJudge<'_> {
    async fn judge(&self) -> Result<CheckJudgement, NotJudged> {
        // Only this walk says what a table has: a row that is gone leaves nothing to look back on
        // (`SnmpMonitorCriteria.ts:586-615`).
        if matches!(
            self.check_on,
            extra_check_on::SNMP_TABLE_VALUE
                | extra_check_on::SNMP_TABLE_ROW_COUNT
                | extra_check_on::SNMP_TABLE_ROW_UNHEALTHY
        ) {
            return self.judge_alone(self.filter).await;
        }
        let has_window = self.window.minutes > 0.0;
        match self.window.kind.filter(|_| has_window) {
            Some(OverTimeType::PreviousCheck) => {
                return self.judge_each_disk(Question::Previous).await
            }
            Some(kind) if kind.is_counted() => return self.judge_each_disk(Question::Count).await,
            _ => {}
        }
        if let Some(filter_key) = self.match_history_key() {
            if !has_window {
                return self.judge_alone(self.filter).await;
            }
            return Ok(match self.match_of_this_check(&filter_key).await? {
                Ok(this_check) => {
                    judge_match_history(&self.check, self.filter, self.window, this_check).await
                }
                Err(not_read) => not_read,
            });
        }
        // A DNS answer is kept to be compared with the next one, and measures nothing.
        let is_measured = self.check_on != extra_check_on::DNS_RECORD_VALUE
            && metric_name_for_filter(self.filter).is_some();
        if !is_measured {
            return self.judge_alone(self.filter).await;
        }
        self.judge_each_disk(Question::Values).await
    }

    /// Judges the filter, and one on disk usage disk by disk: any of them meets it, and a report
    /// without a disk does not. When none does, it says what it made of the first, or of one
    /// whose checks could not be read.
    async fn judge_each_disk(&self, question: Question) -> Result<CheckJudgement, NotJudged> {
        let filter_key = self.match_history_key();
        let matched = match &filter_key {
            Some(filter_key) => match self.match_of_this_check(filter_key).await? {
                Ok(matched) => Some(matched),
                Err(not_read) => return Ok(not_read),
            },
            None => None,
        };
        let disks: Vec<Option<String>> = if self.check_on == extra_check_on::DISK_USAGE_PERCENT {
            let paths = agent_disk_paths(self.criteria.response, self.filter);
            paths.into_iter().map(Some).collect()
        } else {
            vec![None]
        };
        let mut not_met: Option<CheckJudgement> = None;
        for disk_path in &disks {
            let disk_path = disk_path.as_deref();
            let mut judgement = match question {
                Question::Values => self.judge_values(disk_path).await?,
                Question::Previous => self.judge_with_previous(matched, disk_path).await?,
                Question::Count => {
                    judge_counted_checks(&self.check, self.filter, self.window, matched, disk_path)
                        .await
                }
            };
            if let Some(disk_path) = disk_path.filter(|_| disks.len() > 1) {
                judgement = judgement.of_disk(disk_path);
            }
            if judgement.is_met {
                return Ok(judgement);
            }
            if not_met
                .as_ref()
                .is_none_or(|kept| judgement.is_unread && !kept.is_unread)
            {
                not_met = Some(judgement);
            }
        }
        Ok(not_met.unwrap_or_else(CheckJudgement::not_found))
    }

    /// Judges the filter by what the checks of its window measured.
    async fn judge_values(&self, disk_path: Option<&str>) -> Result<CheckJudgement, NotJudged> {
        let monitor_type = self.ctx.monitor.monitor_type;
        let response = self.criteria.response;
        if monitor_type == monitor_type::NETWORK_DEVICE
            && device_says_nothing_of(response, self.check_on)
        {
            return Ok(CheckJudgement::not_found());
        }
        let attributes = match disk_path {
            Some(path) => Some(vec![(DISK_PATH_ATTRIBUTE.to_string(), path.to_string())]),
            None => resolve_over_time_extra_attrs(self.check_on, response, self.filter),
        };
        let Some(attributes) = attributes else {
            return self.judge_alone(self.filter).await;
        };
        // Whether a server or a database is online is known from this check too, so a window
        // with too few of them does not hide that it is down
        // (`DatabaseMonitorCriteria.ts:69-87`).
        let is_known_from_this_check = matches!(
            (monitor_type, self.check_on),
            (monitor_type::SERVER, check_on::IS_ONLINE)
                | (monitor_type::DATABASE, extra_check_on::DATABASE_IS_ONLINE)
        );
        // Nothing was measured since a server's agent went silent. While its window still holds
        // what was before, "CPU over 90 %" would go on being met, and hide that the server is
        // down (`ServerMonitorCriteria.ts:227`).
        let is_of_the_past = monitor_type == monitor_type::SERVER
            && self.check_on != check_on::IS_ONLINE
            && is_only_missed(response);
        match judge_window(&self.check, self.filter, self.window, &attributes).await {
            OverTimeOutcome::Data(_) if is_of_the_past => Ok(CheckJudgement::not_found()),
            OverTimeOutcome::NoData(_)
                if is_of_the_past && self.window.no_data == NoDataPolicy::TreatAsZero =>
            {
                Ok(CheckJudgement::not_found())
            }
            OverTimeOutcome::Data(finding) => Ok(finding.into()),
            OverTimeOutcome::NoData(finding)
                if !is_known_from_this_check
                    || self.window.no_data == NoDataPolicy::TreatAsZero =>
            {
                Ok(finding.into())
            }
            OverTimeOutcome::Unread if !is_known_from_this_check => {
                Ok(CheckJudgement::unread(format!(
                    "The checks of the last {} could not be read, so {} was not judged over them.",
                    describe_minutes(self.window.minutes),
                    self.check_on
                )))
            }
            OverTimeOutcome::NoData(_) | OverTimeOutcome::Unread => {
                self.judge_alone(self.filter).await
            }
        }
    }

    /// Judges the filter beside the check its probe made before this one.
    async fn judge_with_previous(
        &self,
        matched: Option<CheckMatch<'_>>,
        disk_path: Option<&str>,
    ) -> Result<CheckJudgement, NotJudged> {
        let monitor_type = self.ctx.monitor.monitor_type;
        let comparison = PreviousCheckComparison::read(
            &self.check,
            self.filter,
            monitor_type,
            self.window,
            matched,
            disk_path,
        )
        .await;
        let comparison = match comparison {
            Ok(comparison) => comparison,
            Err(cannot_compare) => return Ok(cannot_compare),
        };
        if self.check_on == extra_check_on::DNS_RECORD_VALUE {
            let dns = self.criteria.response.get("dnsResponse");
            let answer = dns.and_then(dns_answer_fingerprint);
            return Ok(comparison.judge_answer(answer.as_ref()));
        }
        if is_judged_check_by_check(monitor_type, self.check_on) {
            let is_met_now = match matched {
                Some(matched) => matched.matched,
                None => self.judge_alone(self.filter).await?.is_met,
            };
            return Ok(comparison.judge_yes_or_no(is_met_now, matched.is_some()));
        }
        let finding = match comparison.filter_for_this_check(disk_path) {
            Some(filter) => {
                let judged = self.judge_alone(&filter).await?;
                if judged.is_unread {
                    return Ok(judged);
                }
                judged.finding()
            }
            None => None,
        };
        Ok(comparison.judge_value(finding))
    }

    /// The key the filter's matches are kept under, when it keeps a history of them.
    fn match_history_key(&self) -> Option<String> {
        has_match_history(self.ctx.monitor.monitor_type, self.check_on)
            .then(|| match_history_filter_key(self.criteria.step_id, self.filter))
    }

    /// Whether this check matched the filter whose matches are kept under `filter_key`, or, as an
    /// error, that it did not read what the filter asks for.
    async fn match_of_this_check<'k>(
        &self,
        filter_key: &'k str,
    ) -> Result<Result<CheckMatch<'k>, CheckJudgement>, NotJudged> {
        let matched = match self.criteria.check.matches.get(filter_key) {
            Some(matched) => *matched,
            None => {
                let judged = self.judge_alone(self.filter).await?;
                if judged.is_unread {
                    return Ok(Err(judged));
                }
                judged.is_met
            }
        };
        Ok(Ok(CheckMatch {
            filter_key,
            matched,
        }))
    }

    /// What `filter` comes to on this check alone.
    async fn judge_alone(&self, filter: &Map<String, Value>) -> Result<CheckJudgement, NotJudged> {
        judge_filter_alone(
            self.ctx,
            self.criteria.step_scope,
            self.criteria.response,
            filter,
            self.criteria.criteria_already_in_effect,
        )
        .await
    }
}

/// The paths the agent reports the disks of a filter on disk usage under: every disk's for
/// "*", none when it reports none (`ServerMonitorCriteria.getAgentDiskPaths`).
fn agent_disk_paths(response: &Value, filter: &Map<String, Value>) -> Vec<String> {
    let typed_path = filter
        .get("serverMonitorOptions")
        .and_then(|options| options.get("diskPath"))
        .and_then(Value::as_str);
    let disks = response
        .pointer("/basicInfrastructureMetrics/diskMetrics")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let path_of = |disk: &Value| {
        let path = disk.get("diskPath").and_then(Value::as_str)?;
        (!path.is_empty()).then(|| path.to_string())
    };
    if typed_path.is_some_and(|path| path.trim() == EVERY_ENTITY) {
        return disks.iter().filter_map(path_of).collect();
    }
    let found = find_disk_metric(disks, typed_path).and_then(path_of);
    vec![found.unwrap_or_else(|| to_agent_disk_path(typed_path))]
}

#[cfg(test)]
mod tests;
