//! What the rules of one kind may take at one record.
//!
//! A project can hold thousands of rules of a kind, and each asks its patterns about every new
//! record. A pattern has a limit of its own, in line with the text it reads. All rules of one kind
//! share the time there is for a record besides, as the rules that read telemetry do, and each text
//! that they read adds to it. Each kind has its own: labels take nothing from the rules that page
//! people. Rules that work for long are asked apart from what else the server does.
//!
//! A pattern that was stopped, or not asked any more, has no answer: the text may match it. Its rule
//! is left out then, whether its condition says what a text matches or what it does not. It does
//! nothing, unless something else is the careful side:
//!
//! - a privacy rule keeps the record private;
//! - a monitor stays on a status page and in an SLO, or off them;
//! - a rule that excludes devices from the automatic import excludes the device;
//! - OneUptime AI does nothing that such a rule may keep out, and asks first where it may ask.

use ou_runtime::turns::{set_apart, SharedTime, WorkTime};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// How long the rules of one kind may work on a record. As many rules as are read, ten thousand,
/// are done sooner with a plain pattern each, and so is one rule at as many records.
const LONGEST: Duration = Duration::from_secs(5);

/// What each byte of a text adds to it when a rule reads the text first: some hundred plain patterns
/// read one in that time.
const FOR_A_BYTE: Duration = Duration::from_micros(1);

/// How many texts add to it. One rule at many records reads more.
const MOST_TEXTS: usize = 1_024;

/// How much of a text's beginning and of its end tells it from others.
const BYTES_OF_AN_END: usize = 64;

/// How long nothing more is logged about a project's rules of one kind.
const QUIET_FOR: Duration = Duration::from_secs(60);

thread_local! {
    /// How many patterns gave this thread no answer.
    static UNANSWERED: Cell<usize> = const { Cell::new(0) };
}

tokio::task_local! {
    /// What the rule that is asked has.
    static ASKED: Asked;
}

struct Asked {
    /// How long it may still take.
    time: Cell<WorkTime>,
    shared: Arc<Shared>,
}

/// What the rules of one evaluation share.
#[derive(Debug)]
struct Shared {
    time: SharedTime,
    for_a_byte: Duration,
    /// The texts that they have read, as [`mark_of`] tells them apart.
    texts: Mutex<HashSet<u64>>,
}

impl Shared {
    /// Adds what a text needs to the time, once.
    fn read(&self, text: &str, now: &mut WorkTime) {
        let mut texts = self.texts.lock().unwrap_or_else(PoisonError::into_inner);
        if texts.len() < MOST_TEXTS && texts.insert(mark_of(text)) {
            let bytes = u32::try_from(text.len()).unwrap_or(u32::MAX);
            self.time.add(self.for_a_byte.saturating_mul(bytes), now);
        }
    }
}

/// Tells a text from others, by its length and its ends. Two that are taken for one add once.
fn mark_of(text: &str) -> u64 {
    let bytes = text.as_bytes();
    let of_an_end = bytes.len().min(BYTES_OF_AN_END);
    let beginning = bytes.get(..of_an_end);
    let end = bytes.get(bytes.len() - of_an_end..);
    let mut mark = DefaultHasher::new();
    (bytes.len(), beginning, end).hash(&mut mark);
    mark.finish()
}

/// Whether there is time to ask a pattern, about `text` when it is known. There always is outside a
/// [`RuleEvaluation`].
fn has_time(text: Option<&str>) -> bool {
    let has_time = |asked: &Asked| {
        let mut now = asked.time.get();
        if let Some(text) = text {
            asked.shared.read(text, &mut now);
        }
        let is_over = now.is_over();
        asked.time.set(now);
        !is_over
    };
    ASKED.try_with(has_time).unwrap_or(true)
}

/// Whether the rules have worked for long.
fn is_long() -> bool {
    let is_long = |asked: &Asked| asked.shared.time.is_long(&asked.time.get());
    ASKED.try_with(is_long).unwrap_or(false)
}

/// Asks a pattern, about `text` when it is known, if there is time for it. Once the rules have
/// worked for long, what else waits for their thread goes on with another one meanwhile.
pub(crate) fn in_time<T>(text: Option<&str>, ask: impl FnOnce() -> T) -> Option<T> {
    if !has_time(text) {
        return None;
    }
    Some(if is_long() { set_apart(ask) } else { ask() })
}

/// Notes that a pattern gave no answer.
pub(crate) fn note_unanswered() {
    UNANSWERED.set(UNANSWERED.get().wrapping_add(1));
}

/// Whether a condition holds, as `holds` says, or `None` when it may: it does not, and a pattern
/// that it asked gave no answer.
pub fn answered(holds: impl FnOnce() -> bool) -> Option<bool> {
    let before = UNANSWERED.get();
    let holds = holds();
    (holds || UNANSWERED.get() == before).then_some(holds)
}

/// One evaluation of a project's rules of one kind at one record, or of one rule at many.
#[derive(Debug)]
pub struct RuleEvaluation<'a> {
    rules: &'a str,
    project_id: Option<Uuid>,
    shared: Arc<Shared>,
    left_out: AtomicUsize,
}

impl<'a> RuleEvaluation<'a> {
    /// Of the rules in the table `rules`. Their project is none where nothing depends on them, as
    /// in a preview.
    pub fn of(rules: &'a str, project_id: Option<Uuid>) -> Self {
        Self::with(LONGEST, FOR_A_BYTE, rules, project_id)
    }

    fn with(
        longest: Duration,
        for_a_byte: Duration,
        rules: &'a str,
        project_id: Option<Uuid>,
    ) -> Self {
        Self {
            rules,
            project_id,
            shared: Arc::new(Shared {
                time: SharedTime::of(longest),
                for_a_byte,
                texts: Mutex::default(),
            }),
            left_out: AtomicUsize::new(0),
        }
    }

    /// Whether a rule matches, as `matches` says. One that is left out does not.
    pub fn matches(&self, matches: impl FnOnce() -> bool) -> bool {
        self.ask(|| answered(matches)) == Some(true)
    }

    /// The same of a rule that answers `None` when it may match ([`answered`]): it is left out.
    pub fn ask(&self, rule: impl FnOnce() -> Option<bool>) -> Option<bool> {
        let answer = self.work(rule);
        if answer.is_none() {
            self.left_out.fetch_add(1, Ordering::Relaxed);
        }
        answer
    }

    /// Of `rules`, those that match, as `answer_of` says, and those that are left out.
    pub fn part<'r, R>(
        &self,
        rules: &'r [R],
        answer_of: impl Fn(&R) -> Option<bool>,
    ) -> (Vec<&'r R>, Vec<&'r R>) {
        let (mut matching, mut left_out) = (Vec::new(), Vec::new());
        for rule in rules {
            match self.ask(|| answer_of(rule)) {
                Some(true) => matching.push(rule),
                Some(false) => {}
                None => left_out.push(rule),
            }
        }
        (matching, left_out)
    }

    /// Does what the rules need besides, such as to read their conditions, in the time they share.
    pub fn work<T>(&self, work: impl FnOnce() -> T) -> T {
        self.shared.time.work(|time| {
            let asked = Asked {
                time: Cell::new(time),
                shared: Arc::clone(&self.shared),
            };
            ASKED.sync_scope(asked, work)
        })
    }
}

#[cfg(any(test, feature = "testing"))]
impl RuleEvaluation<'static> {
    /// One for a test, whose rules have no time left: no pattern is asked.
    pub fn without_time() -> Self {
        Self::with(Duration::ZERO, Duration::ZERO, "the rules of a test", None)
    }
}

/// Says how often rules were left out, once a minute for a project's rules of one kind: a rule that
/// does nothing without a word looks like one that is wrong.
impl Drop for RuleEvaluation<'_> {
    fn drop(&mut self) {
        static LOGGED: LazyLock<Mutex<Logged>> = LazyLock::new(Mutex::default);
        let left_out = *self.left_out.get_mut();
        if left_out == 0 {
            return;
        }
        let mut logged = LOGGED.lock().unwrap_or_else(PoisonError::into_inner);
        if logged.is_news(self.project_id, self.rules, Instant::now()) {
            tracing::warn!(
                project_id = self.project_id.map(|id| id.to_string()),
                rules = self.rules,
                left_out,
                "Rules were left out {left_out} times, as their patterns gave no answer: a pattern may take only so long, and all rules of one kind share {} seconds of work at a record, and more where its texts are long. A rule that is left out does nothing, and a privacy rule keeps the record private. Fewer or simpler patterns help. This is logged once a minute for each project and kind of rules",
                LONGEST.as_secs()
            );
        }
    }
}

/// When it was last said of which project's rules, and of which kind.
#[derive(Debug, Default)]
struct Logged(HashMap<(Option<Uuid>, String), Instant>);

impl Logged {
    /// Whether nothing was said about them lately. If so, it is said now.
    fn is_news(&mut self, project_id: Option<Uuid>, rules: &str, now: Instant) -> bool {
        self.0
            .retain(|_, at| now.saturating_duration_since(*at) < QUIET_FOR);
        let of_these = (project_id, rules.to_string());
        if self.0.contains_key(&of_these) {
            return false;
        }
        self.0.insert(of_these, now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rule_matching::RuleQuestions;
    use crate::rule_patterns::{
        ask_pattern, is_supported_pattern, matches, test_pattern, NoAnswer,
    };
    use ou_db_pg::PgRow;
    use serde_json::{json, Value};

    const RULES: &str = "IncidentLabelRule";

    fn left_out(evaluation: &RuleEvaluation<'_>) -> usize {
        evaluation.left_out.load(Ordering::Relaxed)
    }

    /// A pattern that takes longer on this text than a pattern may.
    fn slow() -> (&'static str, String) {
        ("b(?=a)(?:a?){900}", format!("b{}", "a".repeat(6_000)))
    }

    #[test]
    fn a_pattern_has_an_answer_while_there_is_time() {
        let evaluation = RuleEvaluation::of(RULES, Some(Uuid::from_u128(1)));
        assert!(evaluation.matches(|| matches(Some("checkout-api"), Some("api$"))));
        assert!(!evaluation.matches(|| matches(Some("checkout-api"), Some("^api"))));
        assert_eq!(left_out(&evaluation), 0);
        // Another pattern takes nothing from it.
        let (pattern, text) = slow();
        assert_eq!(
            evaluation.ask(|| answered(|| test_pattern(pattern, &text) == Some(true))),
            None
        );
        assert_eq!(left_out(&evaluation), 1);
        assert!(evaluation.matches(|| matches(Some("checkout-api"), Some("api$"))));
    }

    #[test]
    fn without_time_no_pattern_is_asked_and_the_other_rules_are() {
        let evaluation = RuleEvaluation::without_time();
        for pattern in ["api$", "^api", "[unclosed"] {
            assert_eq!(
                evaluation.ask(|| answered(|| matches(Some("checkout-api"), Some(pattern)))),
                None,
                "{pattern}"
            );
        }
        assert!(evaluation.matches(|| true));
        assert_eq!(evaluation.ask(|| answered(|| false)), Some(false));
        evaluation.matches(|| {
            assert_eq!(ask_pattern("api", "api"), Err(NoAnswer::NotAsked));
            // It is not known to be wrong, so that its rule is left out and not read as wrong.
            assert!(is_supported_pattern("[unclosed"));
            true
        });
        assert_eq!(left_out(&evaluation), 3);
        // The next one has its own time, and so has a question outside any.
        assert!(
            RuleEvaluation::of(RULES, None).matches(|| test_pattern("api", "api") == Some(true))
        );
        assert_eq!(ask_pattern("api", "api"), Ok(true));
        assert!(!is_supported_pattern("[unclosed"));
    }

    /// The first rule takes the time of all of them.
    #[test]
    fn the_rules_of_one_kind_share_their_time() {
        let evaluation = RuleEvaluation::with(Duration::from_millis(1), FOR_A_BYTE, RULES, None);
        let (pattern, text) = slow();
        assert!(evaluation.matches(|| {
            while has_time(None) {
                let _ = test_pattern(pattern, &text);
            }
            true
        }));
        assert!(!evaluation.matches(|| test_pattern("api", "api") == Some(true)));
        assert_eq!(left_out(&evaluation), 1);
    }

    #[test]
    fn a_text_adds_to_the_time_when_a_rule_reads_it_first() {
        let evaluation = RuleEvaluation::of(RULES, None);
        let left_after = |text: &str| {
            evaluation.matches(|| matches(Some(text), Some("api")));
            evaluation.shared.time.left()
        };
        // Of a million bytes each, and a second for each: more than reading them takes.
        let [one, other] = ["a", "b"].map(|text| text.repeat(1_000_000));
        let after_one = left_after(&one);
        assert!(after_one > LONGEST, "{after_one:?}");
        let again = left_after(&one);
        assert!(again < after_one, "{again:?} {after_one:?}");
        let after_other = left_after(&other);
        assert!(after_other > again, "{after_other:?} {again:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn others_go_on_while_rules_work_for_long() -> Result<(), tokio::task::JoinError> {
        let (done, is_done) = std::sync::mpsc::channel();
        let answer = tokio::spawn(async move {
            // The runtime's only thread asks the rules, which wait for what another task does.
            tokio::spawn(async move { done.send(true) });
            RuleEvaluation::of(RULES, None).work(|| {
                while !is_long() {
                    std::hint::spin_loop();
                }
                in_time(None, || is_done.recv_timeout(Duration::from_secs(60)))
            })
        });
        assert_eq!(answer.await?, Some(Ok(true)));
        Ok(())
    }

    /// What a text does not match is not known either when its pattern has no answer.
    #[test]
    fn a_condition_without_an_answer_holds_neither_way() {
        let columns = ["namePattern"];
        let rule = |operator: &str, value: &str| -> PgRow {
            let filter = json!({ "field": "namePattern", "operator": operator, "value": value });
            PgRow::from_iter([(
                "criteria".to_string(),
                json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [filter] }),
            )])
        };
        let is_met = |rule: &PgRow, name: &str| {
            RuleQuestions::of(rule, &columns, true).matches(&|asked: &PgRow| {
                let pattern = asked.get("namePattern").and_then(Value::as_str);
                Some(matches(Some(name), pattern))
            }) == Some(true)
        };
        let (pattern, text) = slow();
        for operator in ["MatchesPattern", "DoesNotMatchPattern"] {
            let rule = rule(operator, pattern);
            assert_eq!(answered(|| is_met(&rule, &text)), None, "{operator}");
        }
        for (operator, holds) in [("Contains", true), ("DoesNotContain", false)] {
            let rule = rule(operator, "api");
            assert_eq!(is_met(&rule, "checkout-api"), holds, "{operator}");
            assert_eq!(is_met(&rule, "checkout"), !holds, "{operator}");
            let evaluation = RuleEvaluation::without_time();
            assert!(!evaluation.matches(|| is_met(&rule, "checkout-api")));
            assert!(!evaluation.matches(|| is_met(&rule, "checkout")));
        }
    }

    #[test]
    fn what_was_left_out_is_logged_once_a_minute_for_a_project_and_a_kind() {
        let mut logged = Logged::default();
        let (project, other) = (Some(Uuid::from_u128(1)), Some(Uuid::from_u128(2)));
        let now = Instant::now();
        assert!(logged.is_news(project, RULES, now));
        assert!(!logged.is_news(project, RULES, now + QUIET_FOR / 2));
        assert!(logged.is_news(project, "IncidentPrivacyRule", now));
        assert!(logged.is_news(other, RULES, now));
        assert!(logged.is_news(project, RULES, now + QUIET_FOR));
        assert_eq!(logged.0.len(), 1);
    }
}
