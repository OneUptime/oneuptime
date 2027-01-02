//! How much a project's rules may add to a record, and how long they may read it.
//!
//! Scrub rules, pipelines and metric rules write texts of the project's own into the records they
//! match, and each reads what those before it wrote. What they add is counted, so that a record
//! stays in proportion to what was sent. Each of a project's rules reads the record, so they share
//! the time that there is for one.

use super::{evaluate_while, CompiledFilter, RowFieldLookup};
use crate::long_readings::BYTES_BESIDES;
use crate::otlp_codec::{LogItemV3, SpanItemV3};
use crate::unpacked::{note_rules_held_back, texts_bytes, PART_BYTES, RECORD_BYTES};
use ou_runtime::turns::WorkTime;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io;
use std::time::Duration;

/// How many times what a record comes to itself its rules may add to it.
const TIMES_A_RECORD: usize = 16;

/// The most they may add to any record.
const MOST_ADDED_BYTES: usize = 32 * 1024 * 1024;

/// How long the rules of one kind may work on a record. Those that have no time any more are left
/// out, and scrub rules hide what they would have read.
pub(super) const LONGEST_FOR_A_RECORD: Duration = Duration::from_secs(10);

/// How much rules read before the time is looked at again.
const BYTES_AT_ONCE: usize = 64 * 1024;

/// The time that a project's rules have for all that they read.
#[derive(Debug)]
pub(super) struct TimeToRead {
    time: WorkTime,
    is_over: bool,
    /// How much is read until the time is looked at again.
    until_next_look: usize,
}

impl TimeToRead {
    pub(super) fn of(longest: Duration) -> Self {
        Self {
            time: WorkTime::up_to(longest),
            is_over: false,
            until_next_look: 0,
        }
    }

    /// Whether there is time for a rule to read `bytes` more.
    pub(super) fn is_left_for(&mut self, bytes: usize) -> bool {
        let read = bytes.saturating_add(BYTES_BESIDES);
        if let Some(until_next_look) = self.until_next_look.checked_sub(read) {
            self.until_next_look = until_next_look;
        } else {
            self.until_next_look = BYTES_AT_ONCE;
            self.is_over = self.is_over || self.time.is_over();
        }
        !self.is_over
    }

    /// Whether there was none left for something.
    pub(super) fn is_over(&self) -> bool {
        self.is_over
    }
}

/// What a project's rules may still add to a record, and the time they have for it.
#[derive(Debug)]
pub(super) struct RoomForRules {
    left: usize,
    /// What the texts of the record take.
    texts: usize,
    time: TimeToRead,
    is_held_back: bool,
}

impl RoomForRules {
    /// The room in a record whose texts take `texts` bytes.
    pub(super) fn in_a_record(texts: usize) -> Self {
        Self::for_up_to(LONGEST_FOR_A_RECORD, texts)
    }

    /// As [`Self::in_a_record`], for rules that have `longest` for it.
    pub(super) fn for_up_to(longest: Duration, texts: usize) -> Self {
        let record = RECORD_BYTES.saturating_add(texts);
        Self {
            left: record.saturating_mul(TIMES_A_RECORD).min(MOST_ADDED_BYTES),
            texts,
            time: TimeToRead::of(longest),
            is_held_back: false,
        }
    }

    /// Whether there is time to read the record once more.
    pub(super) fn has_time(&mut self) -> bool {
        self.has_time_for(self.texts)
    }

    /// Whether there is time to read `bytes` of it.
    pub(super) fn has_time_for(&mut self, bytes: usize) -> bool {
        let has_time = self.time.is_left_for(bytes);
        self.is_held_back |= !has_time;
        has_time
    }

    /// Whether `filter` takes `row`. None does any more once there is no time.
    pub(super) fn takes<R: RowFieldLookup>(&mut self, filter: &CompiledFilter, row: &R) -> bool {
        evaluate_while(row, filter, &mut || self.has_time()).unwrap_or_default()
    }

    /// Whether there is room for `bytes` more, which they then take.
    pub(super) fn take(&mut self, bytes: usize) -> bool {
        let left = self.left.checked_sub(bytes);
        self.is_held_back |= left.is_none();
        self.left = left.unwrap_or(self.left);
        left.is_some()
    }

    /// A copy of a rule's `text`, if there is room for it.
    pub(super) fn copy(&mut self, text: &str) -> Option<String> {
        self.take(text.len()).then(|| text.to_string())
    }

    /// Writes an attribute if there is room for it, over one that is there only if it `replaces`.
    /// Its key is given in parts, which are put together only if there is room.
    pub(super) fn write(
        &mut self,
        attributes: &mut BTreeMap<String, String>,
        key: &[&str],
        value: impl AsRef<str> + Into<String>,
        replaces: bool,
    ) {
        let key_bytes: usize = key.iter().map(|part| part.len()).sum();
        if !self.take(2 * PART_BYTES + key_bytes + value.as_ref().len()) {
            return;
        }
        let key = key.concat();
        if replaces || !attributes.contains_key(&key) {
            attributes.insert(key, value.into());
        }
    }

    /// Says in the log that the rules of a project were held back, if they were.
    pub(super) fn say(&self, project_id: &str) {
        if self.is_held_back {
            note_rules_held_back(project_id);
        }
    }
}

/// What the texts of a log take.
pub(crate) fn bytes_of_log(log: &LogItemV3) -> usize {
    texts_bytes(log.body.as_deref()) + bytes_of_attributes(&log.attributes)
}

/// What the texts of a span take, without those of its events and links.
pub(super) fn bytes_of_span_alone(span: &SpanItemV3) -> usize {
    let own = [span.name.as_deref(), span.status_message.as_deref()];
    texts_bytes(own.into_iter().flatten()) + bytes_of_attributes(&span.attributes)
}

/// What the texts of a span take.
pub(crate) fn bytes_of_span(span: &SpanItemV3) -> usize {
    bytes_of_span_alone(span) + bytes_of_json(&span.events) + bytes_of_json(&span.links)
}

/// What the keys and values of `attributes` take.
pub(crate) fn bytes_of_attributes(attributes: &BTreeMap<String, String>) -> usize {
    texts_bytes(
        attributes
            .iter()
            .flat_map(|(key, value)| [key.as_str(), value.as_str()]),
    )
}

/// How long the JSON text of `values` is.
fn bytes_of_json(values: &[Value]) -> usize {
    struct Length(usize);
    impl io::Write for Length {
        fn write(&mut self, text: &[u8]) -> io::Result<usize> {
            self.0 += text.len();
            Ok(text.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut length = Length(0);
    // Nothing is written anywhere, so nothing can fail.
    let _ = serde_json::to_writer(&mut length, values);
    length.0
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;
    use crate::otlp_codec::{
        log_record_to_row, metric_to_rows, span_to_row, NumberDataPoint, NumberValue,
        OtlpLogRecord, OtlpMetric, OtlpMetricData, OtlpSpan, RowMaterializeContext,
        ScalarEntityKeys,
    };
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const NO_TIME: Duration = Duration::ZERO;

    fn context() -> RowMaterializeContext {
        RowMaterializeContext {
            project_id: "project".to_string(),
            primary_entity_id: "service".to_string(),
            primary_entity_type: "OpenTelemetry".to_string(),
            entity_keys: Vec::new(),
            scalar_entity_keys: ScalarEntityKeys::default(),
            resource_stamps: BTreeMap::new(),
            retention_days: 15,
            now: Utc::now(),
        }
    }

    fn attributes() -> BTreeMap<String, String> {
        let attributes = [("env", "dev"), ("user", "ada@example.com"), ("empty", "")];
        let owned = attributes.map(|(key, value)| (key.to_string(), value.to_string()));
        BTreeMap::from(owned)
    }

    fn log() -> LogItemV3 {
        let mut log = log_record_to_row(&OtlpLogRecord::default(), None, None, &context());
        log.body = Some("Signed in".to_string());
        log.attributes = attributes();
        log
    }

    fn span() -> SpanItemV3 {
        let mut span = span_to_row(&OtlpSpan::default(), None, None, &context());
        span.name = Some("GET /".to_string());
        span.attributes = attributes();
        span.events = vec![json!({"name": "exception", "attributes": {"mail": "ada@example.com"}})];
        span.links = vec![json!({"attributes": {"mail": "ada@example.com"}})];
        span
    }

    fn metric() -> Option<MetricItemV3> {
        let metric = OtlpMetric {
            name: "cpu".to_string(),
            data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                value: Some(NumberValue::Double(1.0)),
                ..NumberDataPoint::default()
            }]),
            ..OtlpMetric::default()
        };
        metric_to_rows(&metric, None, None, &context()).pop()
    }

    fn drop_filter(query: &str) -> Vec<DropFilterRule> {
        vec![DropFilterRule {
            id: "filter".to_string(),
            name: "Development".to_string(),
            filter_query: query.to_string(),
            action: DropFilterAction::Drop,
            sample_percentage: None,
            sort_order: 0,
        }]
    }

    fn category() -> Vec<CategoryRule> {
        vec![CategoryRule {
            name: "people".to_string(),
            filter_query: "attributes.env = 'dev'".to_string(),
        }]
    }

    /// A rule that hides addresses of e-mails, for one service or for all.
    fn scrub_rule(id: &str, service_id: Option<&str>) -> Vec<CompiledScrubRule> {
        compile_scrub_rules(vec![ScrubRule {
            id: id.to_string(),
            name: "E-mails".to_string(),
            pattern_type: ScrubPatternType::Email,
            custom_regex: None,
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Both,
            attribute_keys: Vec::new(),
            service_id: service_id.map(str::to_string),
            service_name: None,
            sort_order: 0,
        }])
    }

    #[test]
    fn drop_filters_without_time_drop_nothing() {
        let compiled = LogDropFilterService::compile(drop_filter("attributes.env = 'dev'"), false);
        let dropping = |room| {
            LogDropFilterService::dropping_filter_with(&log(), &compiled, room, &mut || 0.0)
                .is_some()
        };
        assert!(dropping(RoomForRules::in_a_record(0)));
        assert!(!dropping(RoomForRules::for_up_to(NO_TIME, 0)));

        // Nor does one that asks for what is not so.
        let compiled = TraceDropFilterService::compile(drop_filter("NOT (attributes.env = 'x')"));
        let dropping = |room| {
            TraceDropFilterService::dropping_filter_with(&span(), &compiled, room, &mut || 0.0)
                .is_some()
        };
        assert!(dropping(RoomForRules::in_a_record(0)));
        assert!(!dropping(RoomForRules::for_up_to(NO_TIME, 0)));
    }

    #[test]
    fn pipelines_without_time_leave_a_record_as_it_is() {
        let mut read = log();
        let pipelines = LogPipelineService::compile(vec![LogPipeline {
            id: "pipeline".to_string(),
            name: "Categories".to_string(),
            filter_query: String::new(),
            sort_order: 0,
            processors: vec![LogPipelineProcessor::CategoryProcessor {
                target_key: "about".to_string(),
                categories: category(),
            }],
        }]);
        LogPipelineService::process_within(NO_TIME, &mut read, &pipelines);
        assert_eq!(read.attributes, attributes());
        LogPipelineService::process(&mut read, &pipelines);
        assert_eq!(
            read.attributes.get("about").map(String::as_str),
            Some("people")
        );

        let mut read = span();
        let pipelines = TracePipelineService::compile(vec![TracePipeline {
            id: "pipeline".to_string(),
            name: "Categories".to_string(),
            filter_query: String::new(),
            sort_order: 0,
            processors: vec![TracePipelineProcessor::CategoryProcessor {
                target_key: "about".to_string(),
                categories: category(),
            }],
        }]);
        let no_prices = LlmPriceOverrides::default();
        TracePipelineService::process_within(NO_TIME, &mut read, &pipelines, &no_prices);
        assert_eq!(read.attributes, attributes());
        TracePipelineService::process(&mut read, &pipelines, &no_prices);
        assert_eq!(
            read.attributes.get("about").map(String::as_str),
            Some("people")
        );
    }

    #[test]
    fn metric_rules_without_time_leave_a_point_as_it_is() -> TestResult {
        let point = metric().ok_or("a point")?;
        let rules: Vec<MetricPipelineRule> = serde_json::from_value(json!([{
            "id": "rule", "ruleType": "Filter", "filterCondition": "All", "sortOrder": 0,
            "filters": [{"checkOn": "MetricName", "conditionType": "Equals", "value": "memory"}],
        }]))?;
        let kept = |longest| {
            MetricPipelineRuleService::apply_rules_within(
                longest,
                point.clone(),
                &rules,
                &mut || 0.0,
            )
        };
        assert_eq!(kept(LONGEST_FOR_A_RECORD), None);
        assert_eq!(kept(NO_TIME), Some(point.clone()));
        Ok(())
    }

    #[test]
    fn what_scrub_rules_have_no_time_to_read_is_hidden() {
        let now = Utc::now();
        let scrubbed = |longest, rules: &[CompiledScrubRule]| {
            let (mut log, mut span) = (log(), span());
            let mut sidecars = ScrubSidecars::default();
            LogScrubRuleService::scrub_within(longest, &mut log, rules, "s", now, &mut sidecars);
            TraceScrubRuleService::scrub_within(longest, &mut span, rules, "s", now, &mut sidecars);
            let counted = sidecars.value_counts.len();
            (log, span, counted)
        };

        // With the time they have, they hide what they are for.
        let (read, spanned, counted) = scrubbed(LONGEST_FOR_A_RECORD, &scrub_rule("all", None));
        assert_eq!(read.body.as_deref(), Some("Signed in"));
        assert_eq!(read.attributes["env"], "dev");
        assert_ne!(read.attributes["user"], "ada@example.com");
        assert_eq!((spanned.events.len(), spanned.links.len()), (1, 1));
        assert_eq!(counted, 2);

        // Without, every text goes that they would have read.
        let hidden = Some(SCRUB_REDACTED_TEXT);
        let (read, spanned, counted) = scrubbed(NO_TIME, &scrub_rule("all", None));
        assert_eq!(read.body.as_deref(), hidden);
        assert_eq!(spanned.name.as_deref(), hidden);
        assert!(spanned.events.is_empty() && spanned.links.is_empty());
        for attributes in [&read.attributes, &spanned.attributes] {
            assert_eq!(attributes.get("env").map(String::as_str), hidden);
            assert_eq!(attributes.get("user").map(String::as_str), hidden);
            assert_eq!(attributes.get("empty").map(String::as_str), Some(""));
        }
        assert_eq!(counted, 2);

        // The rules of another service would have read nothing.
        let (read, spanned, counted) = scrubbed(NO_TIME, &scrub_rule("other", Some("other")));
        assert_eq!(read.body, log().body);
        assert_eq!(
            (read.attributes, spanned.attributes),
            (attributes(), attributes())
        );
        assert_eq!(counted, 0);
    }
}
