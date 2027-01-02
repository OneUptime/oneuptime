//! The turns of a project's rules at the records that they read for long.
//!
//! Each of a project's rules reads each of its records, which takes less than a millisecond a
//! record for nearly every project. A longer reading waits for its turn, so that all of them take a
//! part of the processors only and those of one project a smaller one, and it is done apart from
//! what else the server does. The readings that go on also share the memory that rules take for
//! long texts: one that needs more than is left waits until others are done.

use crate::pipelines::{
    compiled_grok_cached, CategoryRule, CompiledScrubRule, DropFilterRule, LogPipeline,
    LogPipelineProcessor, MetricFilterConditionType as Condition, MetricPipelineRule,
    ScrubRulesUnreadableError, TracePipeline, TracePipelineProcessor,
};
use ou_model_hooks::linear_pattern::steps_of;
use ou_runtime::keyed_limiter::{KeyedLimiter, KeyedLimits, KeyedSlot};
use ou_runtime::shared_memory::{AllHeld, MemoryShare, SharedMemory};
use ou_runtime::turns::set_apart;
use std::fmt;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

/// From how many bytes in all a reading is a long one: some ten milliseconds.
const LONG: usize = 20_000_000;

/// What a rule does with a record besides, as the bytes it could read meanwhile.
pub(crate) const BYTES_BESIDES: usize = 500;

/// What it takes to compile a rule for a batch, as the bytes it could read meanwhile.
pub(crate) const TO_COMPILE: usize = 500;

/// About how much of a filter's text one of its comparisons is.
const BYTES_OF_A_COMPARISON: usize = 16;

/// A pattern reads a text several times as long as a comparison does, and is compiled again when a
/// project has more of them than are kept. A larger one may look at many of its steps for each
/// character: these come on top.
const TIMES_OF_A_PATTERN: usize = 30;

/// How many mappings are taken up in the time that any other rule is compiled in.
const MAPPINGS_AT_A_TIME: usize = 2;

/// What it takes to tell how large a pattern is, as the bytes that could be read meanwhile.
const TO_WEIGH_A_PATTERN: usize = 400_000;

/// How long a batch waits for its first turn.
const LONGEST_WAIT: Duration = Duration::from_secs(30);

/// When a batch asks again for a turn where so many wait that it cannot wait with them.
const ASKED_AGAIN_AFTER: Duration = Duration::from_secs(1);

/// The long readings that go on, for all projects.
static READINGS: LazyLock<Arc<KeyedLimiter>> = LazyLock::new(|| {
    let processors = std::thread::available_parallelism().map_or(1, usize::from);
    KeyedLimiter::new(KeyedLimits {
        max_running: (processors / 2).max(1),
        max_running_per_key: (processors / 4).max(1),
        max_waiting: 1_000,
        max_waiting_per_key: 100,
        max_wait: LONGEST_WAIT,
    })
});

/// About how many bytes a rule takes to read each byte of a text: it makes a copy of the text for
/// every way to read it, and notes where the values and the escapes in it are.
const MEMORY_OF_A_BYTE: usize = 40;

/// What the readings that go on take for that: 16 MB each, and 512 MB that they share.
static OF_ALL_READINGS: SharedMemory = SharedMemory::of_megabytes(16, 512);

/// A rule of a project, which reads its records.
pub(crate) trait ReadsRecords {
    /// About how many times it goes over the texts of one.
    fn times(&self) -> usize;

    /// How many patterns are looked at to tell that.
    fn patterns(&self) -> usize {
        0
    }

    /// How many values it puts others in the place of.
    fn mappings(&self) -> usize {
        0
    }
}

/// About how many times `rules` go over the texts of a record.
pub(crate) fn times_read_by<R: ReadsRecords>(rules: &[R]) -> usize {
    let patterns = rules.iter().map(R::patterns).sum();
    read_now(patterns, TO_WEIGH_A_PATTERN, || {
        rules.iter().map(R::times).sum()
    })
}

/// About how many times more it takes to compile `rules` for a batch than they go over a record:
/// each value they put another in the place of is taken up once for the batch, and is found in a
/// record however many there are.
pub(crate) fn times_of_mappings<R: ReadsRecords>(rules: &[R]) -> usize {
    rules.iter().map(R::mappings).sum::<usize>() / MAPPINGS_AT_A_TIME
}

/// A pattern of so many steps does so many times.
fn times_of_pattern(steps: usize) -> usize {
    TIMES_OF_A_PATTERN.saturating_add(steps)
}

/// A filter does once for each of its comparisons.
fn times_of_filter(query: &str) -> usize {
    1 + query.len() / BYTES_OF_A_COMPARISON
}

impl ReadsRecords for DropFilterRule {
    fn times(&self) -> usize {
        times_of_filter(&self.filter_query)
    }
}

impl ReadsRecords for CategoryRule {
    fn times(&self) -> usize {
        times_of_filter(&self.filter_query)
    }
}

impl ReadsRecords for CompiledScrubRule {
    fn times(&self) -> usize {
        let own = self.own_pattern.as_ref();
        2 + own.map_or(0, |own| times_of_pattern(own.steps()))
    }
}

impl ReadsRecords for LogPipeline {
    fn times(&self) -> usize {
        let processors = self.processors.iter().map(|processor| match processor {
            LogPipelineProcessor::CategoryProcessor { categories, .. } => times_read_by(categories),
            LogPipelineProcessor::GrokParser { pattern, .. } => {
                times_of_pattern(compiled_grok_cached(pattern).map_or(0, |grok| grok.steps()))
            }
            _ => 1,
        });
        times_of_filter(&self.filter_query) + processors.sum::<usize>()
    }

    fn patterns(&self) -> usize {
        let processors = self.processors.iter();
        let groks = processors.filter(|one| matches!(one, LogPipelineProcessor::GrokParser { .. }));
        groks.count()
    }

    fn mappings(&self) -> usize {
        let of_each = self.processors.iter().map(|processor| match processor {
            LogPipelineProcessor::SeverityRemapper { mappings, .. } => mappings.len(),
            _ => 0,
        });
        of_each.sum()
    }
}

impl ReadsRecords for TracePipeline {
    fn times(&self) -> usize {
        let processors = self.processors.iter().map(|processor| match processor {
            TracePipelineProcessor::CategoryProcessor { categories, .. } => {
                times_read_by(categories)
            }
            _ => 1,
        });
        times_of_filter(&self.filter_query) + processors.sum::<usize>()
    }

    fn mappings(&self) -> usize {
        let of_each = self.processors.iter().map(|processor| match processor {
            TracePipelineProcessor::SpanNameRemapper { mappings, .. } => mappings.len(),
            TracePipelineProcessor::StatusRemapper { mappings, .. } => mappings.len(),
            TracePipelineProcessor::SpanKindRemapper { mappings, .. } => mappings.len(),
            _ => 0,
        });
        of_each.sum()
    }
}

impl ReadsRecords for MetricPipelineRule {
    fn times(&self) -> usize {
        let filters = self
            .filters
            .iter()
            .map(|filter| match filter.condition_type {
                Condition::MatchesRegex | Condition::DoesNotMatchRegex => {
                    let pattern = filter.value.as_deref().unwrap_or_default();
                    times_of_pattern(steps_of(pattern, false))
                }
                _ => 1,
            });
        1 + filters.sum::<usize>()
    }

    fn patterns(&self) -> usize {
        self.filters.len()
    }
}

/// Whether going over `bytes` that many `times` takes long.
fn is_long(times: usize, bytes: usize) -> bool {
    times.saturating_mul(bytes.saturating_add(BYTES_BESIDES)) >= LONG
}

/// Does a reading of `bytes`, `times` over, where it cannot wait for a turn: a long one apart from
/// what else the server does.
pub(crate) fn read_now<T>(times: usize, bytes: usize, reading: impl FnOnce() -> T) -> T {
    if is_long(times, bytes) {
        set_apart(reading)
    } else {
        reading()
    }
}

/// A place among the long readings, however long that takes.
async fn place_among(readings: &Arc<KeyedLimiter>, project_id: &str) -> KeyedSlot {
    loop {
        match readings.acquire(project_id).await {
            Ok(place) => return place,
            Err(refused) if refused.is_queue_full() => {
                tokio::time::sleep(ASKED_AGAIN_AFTER).await;
            }
            Err(_) => {}
        }
    }
}

/// Takes what rules that go over a text of `bytes` so many `times` need of `memory`, unless others
/// hold it for longer than a batch waits.
async fn hold_for(memory: &mut MemoryShare, times: usize, bytes: usize) -> Result<(), AllHeld> {
    let read = if times == 0 { 0 } else { bytes };
    let needed = read.saturating_mul(MEMORY_OF_A_BYTE);
    memory.hold(needed, LONGEST_WAIT).await.map(drop)
}

/// The turn of a project's rules at one of its records, which they have for as long as this is
/// held.
#[derive(Debug)]
pub struct RulesTurn {
    /// A long reading's place among those that go on.
    long: Option<KeyedSlot>,
    /// What it takes of the memory that all of them share.
    memory: MemoryShare,
}

impl RulesTurn {
    /// The first turn of a batch, to go over `bytes` that many `times`, which a long reading
    /// waits for.
    ///
    /// # Errors
    /// When too many wait already, or the turn did not come in time: nothing of the batch is
    /// stored yet, so it is to be sent again.
    pub(crate) async fn at(
        project_id: &str,
        signal: &str,
        times: usize,
        bytes: usize,
    ) -> Result<Self, ScrubRulesUnreadableError> {
        let memory = OF_ALL_READINGS.share();
        if !is_long(times, bytes) {
            return Ok(Self { long: None, memory });
        }
        let slot = READINGS.acquire(project_id).await;
        let slot = slot.map_err(|refused| busy(project_id, signal, &refused))?;
        let long = Some(slot);
        Ok(Self { long, memory })
    }

    /// As [`Self::at`], at a record in the middle of a batch: a part of it may be stored
    /// already, so it waits until its turn comes.
    pub(crate) async fn within_a_batch(project_id: &str, times: usize, bytes: usize) -> Self {
        let long = if is_long(times, bytes) {
            Some(place_among(&READINGS, project_id).await)
        } else {
            None
        };
        let mut memory = OF_ALL_READINGS.share();
        while hold_for(&mut memory, times, bytes).await.is_err() {}
        Self { long, memory }
    }

    /// Does a part of the reading.
    pub(crate) fn read<T>(&self, part: impl FnOnce() -> T) -> T {
        if self.long.is_some() {
            set_apart(part)
        } else {
            part()
        }
    }
}

/// That a batch did not get its turn in time.
fn busy(project_id: &str, signal: &str, why: &dyn fmt::Display) -> ScrubRulesUnreadableError {
    ScrubRulesUnreadableError {
        project_id: project_id.to_string(),
        signal: signal.to_string(),
        reason: format!("the project's rules read other records for long ({why})"),
    }
}

/// How many times as much as its length a piece of a session replay is to read: it is made of
/// short texts, and a rule begins anew with each.
const TIMES_ITS_LENGTH: usize = 12;

/// Waits until a project's rules may read a piece of a session replay that is `bytes` long.
///
/// # Errors
/// When too many wait already, or the turn did not come in time: the piece is to be sent again.
pub async fn turn_at_a_replay(
    project_id: &str,
    rules: &[CompiledScrubRule],
    bytes: usize,
) -> Result<RulesTurn, ScrubRulesUnreadableError> {
    const SIGNAL: &str = "session replay";
    let times = times_read_by(rules);
    let read = bytes.saturating_mul(TIMES_ITS_LENGTH);
    let mut turn = RulesTurn::at(project_id, SIGNAL, times, read).await?;
    // One of its texts may be nearly all of it.
    let held = hold_for(&mut turn.memory, times, bytes).await;
    held.map_err(|all_held| busy(project_id, SIGNAL, &all_held))?;
    Ok(turn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipelines::{
        compile_scrub_rules, DropFilterAction, ScrubActionType, ScrubFieldsTarget,
        ScrubPatternType, ScrubRule, SeverityMapping, SpanKindMapping, SpanNameMapping,
        SpanStatusMapping,
    };
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn usual_filters(count: usize) -> Vec<DropFilterRule> {
        let filter = DropFilterRule {
            id: "f1".to_string(),
            name: "Health checks".to_string(),
            filter_query: "severityText = 'DEBUG' AND attributes.http.route = '/health'"
                .to_string(),
            action: DropFilterAction::Drop,
            sample_percentage: None,
            sort_order: 0,
        };
        vec![filter; count]
    }

    #[tokio::test]
    async fn only_a_long_reading_waits_for_its_turn() -> TestResult {
        let usual = times_read_by(&usual_filters(100));
        let turn = RulesTurn::at("project", "logs", usual, 10_000).await?;
        assert!(turn.long.is_none());
        assert_eq!(turn.read(|| 1), 1);

        let many = times_read_by(&usual_filters(10_000));
        let turn = RulesTurn::at("project", "logs", many, 10_000).await?;
        assert!(turn.long.is_some());
        assert_eq!(turn.read(|| 1), 1);
        Ok(())
    }

    /// About how many times twenty rules of each kind that has patterns go over a record with this one.
    fn times_of_twenty(pattern: &str) -> Result<[usize; 3], serde_json::Error> {
        let scrub_rule = ScrubRule {
            id: "rule".to_string(),
            name: "Rule".to_string(),
            pattern_type: ScrubPatternType::Custom,
            custom_regex: Some(pattern.to_string()),
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: Vec::new(),
            sort_order: 0,
        };
        let pipeline = LogPipeline {
            id: "pipeline".to_string(),
            name: "Pipeline".to_string(),
            filter_query: String::new(),
            sort_order: 0,
            processors: vec![LogPipelineProcessor::GrokParser {
                source: "body".to_string(),
                pattern: pattern.to_string(),
                target_prefix: None,
            }],
        };
        let metric_rule: MetricPipelineRule = serde_json::from_value(json!({
            "id": "rule", "ruleType": "Filter", "filterCondition": "All", "sortOrder": 0,
            "filters": [{
                "checkOn": "MetricName", "conditionType": "MatchesRegex", "value": pattern,
            }],
        }))?;
        Ok([
            times_read_by(&compile_scrub_rules(vec![scrub_rule; 20])),
            times_read_by(&vec![pipeline; 20]),
            times_read_by(&vec![metric_rule; 20]),
        ])
    }

    #[test]
    fn a_larger_pattern_reads_a_record_for_longer() -> TestResult {
        for times in times_of_twenty("EMP-[0-9]{6}")? {
            assert!(!is_long(times, 1_000), "{times}");
        }
        for times in times_of_twenty("b(?:a?){900}")? {
            assert!(is_long(times, 1_000), "{times}");
        }
        Ok(())
    }

    fn log_pipeline_of(mappings: usize) -> LogPipeline {
        let mapping = SeverityMapping {
            match_value: "warn".to_string(),
            severity_text: "Warning".to_string(),
        };
        LogPipeline {
            id: "pipeline".to_string(),
            name: "Pipeline".to_string(),
            filter_query: String::new(),
            sort_order: 0,
            processors: vec![LogPipelineProcessor::SeverityRemapper {
                source_key: "level".to_string(),
                mappings: vec![mapping; mappings],
            }],
        }
    }

    /// With a third of them for each that a span has mapped.
    fn trace_pipeline_of(mappings: usize) -> TracePipeline {
        let (source_key, match_value) = (|| "from".to_string(), || "a".to_string());
        let name = SpanNameMapping {
            match_value: match_value(),
            new_name: "b".to_string(),
        };
        let status = SpanStatusMapping {
            match_value: match_value(),
            status_code: 2,
            status_message: None,
        };
        let kind = SpanKindMapping {
            match_value: match_value(),
            kind: "SPAN_KIND_SERVER".to_string(),
        };
        let of_each = mappings / 3;
        TracePipeline {
            id: "pipeline".to_string(),
            name: "Pipeline".to_string(),
            filter_query: String::new(),
            sort_order: 0,
            processors: vec![
                TracePipelineProcessor::SpanNameRemapper {
                    source_key: source_key(),
                    mappings: vec![name; of_each],
                },
                TracePipelineProcessor::StatusRemapper {
                    source_key: source_key(),
                    mappings: vec![status; of_each],
                },
                TracePipelineProcessor::SpanKindRemapper {
                    source_key: source_key(),
                    mappings: vec![kind; of_each],
                },
            ],
        }
    }

    /// Many mappings are taken up once for a batch, which then waits for its turn. A record does
    /// not: it has its value looked up.
    #[test]
    fn a_batch_waits_for_its_many_mappings_and_a_record_does_not() {
        for (mappings, takes_long) in [(300, false), (90_000, true)] {
            let of_logs = vec![log_pipeline_of(mappings)];
            let of_spans = vec![trace_pipeline_of(mappings)];
            for (times, more) in [
                (times_read_by(&of_logs), times_of_mappings(&of_logs)),
                (times_read_by(&of_spans), times_of_mappings(&of_spans)),
            ] {
                assert_eq!(is_long(times + more, TO_COMPILE), takes_long, "{mappings}");
                assert!(!is_long(times, 1_000_000), "{mappings}: {times}");
            }
        }
    }

    fn email_rule() -> ScrubRule {
        ScrubRule {
            id: "email".to_string(),
            name: "Email".to_string(),
            pattern_type: ScrubPatternType::Email,
            custom_regex: None,
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: Vec::new(),
            sort_order: 0,
        }
    }

    #[tokio::test]
    async fn a_piece_of_a_recording_that_is_read_for_long_has_its_turn() -> TestResult {
        for (count, is_long) in [(5, false), (5_000, true)] {
            let rules = compile_scrub_rules(vec![email_rule(); count]);
            let turn = turn_at_a_replay("project", &rules, 50_000).await?;
            assert_eq!(turn.long.is_some(), is_long, "{count}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_batch_that_has_begun_waits_until_its_turn_comes() {
        let readings = KeyedLimiter::new(KeyedLimits {
            max_running: 1,
            max_running_per_key: 1,
            max_waiting: 1,
            max_waiting_per_key: 1,
            max_wait: Duration::from_millis(1),
        });
        let before_it = readings.try_acquire("project");
        assert!(before_it.is_some());
        let mut waiting = Box::pin(place_among(&readings, "project"));
        let came = tokio::time::timeout(Duration::from_millis(50), &mut waiting).await;
        assert!(came.is_err(), "it did not wait");
        drop(before_it);
        drop(waiting.await);

        assert!(RulesTurn::within_a_batch("project", 10_000, 10_000)
            .await
            .long
            .is_some());
        assert!(RulesTurn::within_a_batch("project", 10, 10_000)
            .await
            .long
            .is_none());
    }

    /// However many long texts arrive at once, their readings share the memory they take.
    #[tokio::test(start_paused = true)]
    async fn long_texts_are_read_in_the_memory_that_all_readings_share() -> TestResult {
        // One text for which all that is shared is needed, and the one that may take more.
        let long = 13_800_000;
        let (mut one, mut longest) = (OF_ALL_READINGS.share(), OF_ALL_READINGS.share());
        hold_for(&mut one, 2, long).await?;
        hold_for(&mut longest, 2, 10 * long).await?;

        // A usual record has its memory at once, and so has one that no rule reads.
        for (times, bytes) in [(2, 100_000), (0, long)] {
            let turn = RulesTurn::within_a_batch("project", times, bytes).await;
            assert!(!turn.memory.has_more_than_its_own(), "{times} {bytes}");
        }

        // A record in the middle of its batch waits for as long as it takes. A piece of a replay
        // is to be sent again.
        let mut waiting = Box::pin(RulesTurn::within_a_batch("project", 2, long));
        let came = tokio::time::timeout(10 * LONGEST_WAIT, &mut waiting).await;
        assert!(came.is_err(), "it did not wait");
        let rules = compile_scrub_rules(vec![email_rule()]);
        let refused = turn_at_a_replay("another", &rules, 600_000).await;
        let refused = refused.err().ok_or("there was memory for the piece")?;
        assert!(
            refused.reason.contains("others hold all the memory"),
            "{}",
            refused.reason
        );

        drop(one);
        assert!(waiting.await.memory.has_more_than_its_own());
        drop(longest);
        let piece = turn_at_a_replay("another", &rules, 600_000).await?;
        assert!(piece.memory.has_more_than_its_own());
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn others_go_on_while_rules_read_for_long() -> TestResult {
        let (done, is_done) = std::sync::mpsc::channel();
        let reading = tokio::spawn(async move {
            let turn = RulesTurn::at("project", "logs", 10_000, 10_000).await?;
            // The runtime's only thread reads, and waits for what another task does.
            tokio::spawn(async move { done.send(true) });
            let others = turn.read(|| is_done.recv_timeout(Duration::from_secs(60)));
            Ok::<_, ScrubRulesUnreadableError>(others)
        });
        assert_eq!(reading.await??, Ok(true));
        Ok(())
    }
}
