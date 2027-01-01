//! What a check holds in memory until it is judged, and what all checks of a server hold at once.
//!
//! One query reads up to [`MAX_METRIC_QUERY_ROWS`](crate::infra_scoping::MAX_METRIC_QUERY_ROWS)
//! data points, and a step has several. So a check counts what it holds as it grows: the data
//! points as they were read, each series once it is packed (`packed_series`), and what a series
//! takes while it is judged. One that would take more than there is for one check judges nothing
//! and says so.
//!
//! All checks together share what each has beyond a little of its own, and those of one project
//! leave a part of it to the others. A check that finds nothing left is tried again later.
//!
//! The groups of logs and spans and the answer to a PromQL expression have limits of their own.
//! They are counted in what all checks share, and refuse nothing.

use crate::criteria::NotJudged;
use crate::evaluator::EvaluationError;
use crate::metric_formula::SeriesAttributes;
use crate::packed_series::size_packed;
use ou_config::{ConfigWarning, EnvSource};
use ou_runtime::shared_memory::{AllHeld, MemoryShare, SharedMemory};
use serde_json::Value;
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;

/// What each check holds at once: more than those of most monitors ever need.
const OWN_MEGABYTES: usize = 4;
/// What one check may hold: two queries that each read all they may, with a formula of both,
/// whether that is a week of a few hundred series or one data point of each of 100,000.
const MOST_MEGABYTES: usize = 384;
/// What all checks share beyond what each has of its own. Together with one that may hold more
/// than its project's part, and with what 25 at once have of their own, it is less than the
/// smallest worker of the Helm chart has left when it does nothing else.
const SHARED_MEGABYTES: usize = 256;
/// The least and the most that either can be set to.
const MEGABYTES_SET: [i64; 2] = [16, 65_536];

/// How long a check waits for memory with an answer half read: ClickHouse gives up a client that
/// reads nothing for half a minute.
const LONGEST_WAIT: Duration = Duration::from_secs(20);

/// What a data point takes as it was read, beside the labels of its series.
const POINT_BYTES: usize = 144;
/// What a series takes beside the texts of its labels while its data points are read, and each
/// of these labels.
const SERIES_BYTES: usize = KIB;
const LABEL_BYTES: usize = 128;
/// What a packed series takes beside its texts. A text takes an eighth more than it is long:
/// memory is given out in certain sizes.
const PACKED_BYTES: usize = 320;
/// What is made of a series when it is judged, and kept of it when it meets a criteria, beside
/// its labels. These are there so many times more by then.
const JUDGED_BYTES: usize = 7 * KIB / 4;
const COPIES_OF_LABELS: usize = 2;
/// What a data point takes as a value of JSON.
const RESULT_BYTES: usize = 2 * KIB;
/// What it takes to know what is normal for a series in one hour, as one condition asks for it.
const BASELINE_BYTES: usize = KIB / 2;
/// What a group of logs or spans takes until it is judged, and a series of a PromQL expression,
/// and how often the texts of its labels are there.
const GROUP_BYTES: usize = 6 * KIB;
const COPIES_OF_TEXT: usize = 4;
/// What a data point takes that a PromQL expression answers.
const ANSWERED_BYTES: usize = KIB / 2;

static OF_ALL_CHECKS: SharedMemory = SharedMemory::of_megabytes(OWN_MEGABYTES, SHARED_MEGABYTES);

/// How much memory the checks of a server may hold.
#[derive(Debug, Clone, Copy)]
pub struct CheckMemory {
    most_megabytes: usize,
    of_all: &'static SharedMemory,
}

impl Default for CheckMemory {
    fn default() -> Self {
        Self {
            most_megabytes: MOST_MEGABYTES,
            of_all: &OF_ALL_CHECKS,
        }
    }
}

impl CheckMemory {
    /// One check may hold `most_mb`, and all of them share `shared_mb`, for as long as the server
    /// runs.
    pub fn of_megabytes(most_mb: usize, shared_mb: usize) -> Self {
        let of_all = SharedMemory::of_megabytes(OWN_MEGABYTES, shared_mb);
        Self {
            most_megabytes: most_mb,
            of_all: Box::leak(Box::new(of_all)),
        }
    }

    /// As the environment of the server sets it.
    pub fn from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Self {
        let [least, most] = MEGABYTES_SET.map(Some);
        let most_mb = env.parse_int(
            "TELEMETRY_MONITOR_EVALUATION_MAX_MEGABYTES_PER_CHECK",
            MOST_MEGABYTES as i64,
            least,
            most,
            warnings,
        );
        let shared_mb = env.parse_int(
            "TELEMETRY_MONITOR_EVALUATION_SHARED_MEGABYTES",
            SHARED_MEGABYTES as i64,
            least,
            most,
            warnings,
        );
        Self::of_megabytes(most_mb as usize, shared_mb as usize)
    }

    /// What one check of a project holds, from its first query until it is judged.
    pub(super) fn of_check(&self, project_id: Uuid) -> StepMemory {
        StepMemory {
            share: self.of_all.share_of(project_id.as_u128()),
            most: self.most_megabytes.saturating_mul(MIB),
            read: 0,
            labels: 0,
            kept: 0,
            points: 0,
            began: Instant::now(),
            waited: Duration::ZERO,
            waits_since: None,
        }
    }
}

/// What one check holds, until it is judged.
#[derive(Debug)]
pub(super) struct StepMemory {
    share: MemoryShare,
    most: usize,
    /// What its queries read, until its series are packed.
    read: usize,
    /// What the labels of its series take once.
    labels: usize,
    /// What is there until it is judged.
    kept: usize,
    points: usize,
    began: Instant,
    /// How long it waited for others to give something back, and since when it waits now.
    waited: Duration,
    waits_since: Option<Instant>,
}

impl StepMemory {
    /// Holds what one more data point takes that a query read.
    pub(super) async fn hold_point(&mut self) -> Result<(), EvaluationError> {
        self.points += 1;
        self.read = self.read.saturating_add(POINT_BYTES);
        self.hold().await
    }

    /// Holds what the labels take that a query read, which the data points of a series share.
    pub(super) async fn hold_labels(
        &mut self,
        labels: &SeriesAttributes,
    ) -> Result<(), EvaluationError> {
        let texts = labels
            .iter()
            .map(|(label, value)| label.len() + value.len());
        let of_labels = texts.map(|text| LABEL_BYTES + text).sum::<usize>();
        self.labels = self.labels.saturating_add(of_labels);
        self.read = self.read.saturating_add(SERIES_BYTES + of_labels);
        self.hold().await
    }

    /// Holds a packed series of the check.
    pub(super) async fn hold_packed(&mut self, series: &Value) -> Result<(), EvaluationError> {
        let texts = size_packed(series).unwrap_or_default();
        self.keep(PACKED_BYTES + texts + texts / 8).await
    }

    /// Holds what so many data points take as values in the results of a check.
    pub(super) async fn hold_results(&mut self, points: usize) -> Result<(), EvaluationError> {
        self.keep(points.saturating_mul(RESULT_BYTES)).await
    }

    /// Holds what so many baselines take, each of one series in one hour.
    pub(super) async fn hold_baselines(&mut self, count: usize) -> Result<(), EvaluationError> {
        self.keep(count.saturating_mul(BASELINE_BYTES)).await
    }

    /// Holds what is made of so many series when they are judged, in the place of what the queries
    /// read: the check has that by now.
    pub(super) async fn hold_judged(&mut self, series: usize) -> Result<(), EvaluationError> {
        self.read = 0;
        let of_labels = self.labels.saturating_mul(COPIES_OF_LABELS);
        let of_series = series.saturating_mul(JUDGED_BYTES);
        let of_series = of_series.saturating_add(of_labels);
        self.share.give_back_to(self.kept.saturating_add(of_series));
        self.keep(of_series).await
    }

    /// Holds what an answer takes that has a limit of its own: so many groups or series, with so
    /// many data points, and the labels of all of them. It may have to wait for others, but is
    /// never too much itself.
    pub(super) async fn hold_answer<'a>(
        &mut self,
        (groups, points): (usize, usize),
        labels: impl Iterator<Item = (&'a str, &'a str)>,
    ) -> Result<(), EvaluationError> {
        let of_groups = groups.saturating_mul(GROUP_BYTES);
        let of_points = points.saturating_mul(ANSWERED_BYTES);
        let bytes = labels.fold(
            of_groups.saturating_add(of_points),
            |bytes, (label, value)| {
                let texts = (label.len() + value.len()).saturating_mul(COPIES_OF_TEXT);
                bytes.saturating_add(LABEL_BYTES).saturating_add(texts)
            },
        );
        let left = self.most.saturating_sub(self.read + self.kept);
        self.keep(bytes.min(left)).await
    }

    /// How long it had to wait for others to give something back.
    pub(super) fn waited(&self) -> Duration {
        let now = self.waits_since.map(|since| since.elapsed());
        self.waited + now.unwrap_or_default()
    }

    /// Whether the check took `longest` so far without what it waited.
    pub(super) fn took(&self, longest: Duration) -> bool {
        self.began.elapsed().saturating_sub(self.waited()) >= longest
    }

    async fn keep(&mut self, more: usize) -> Result<(), EvaluationError> {
        self.kept = self.kept.saturating_add(more);
        self.hold().await
    }

    async fn hold(&mut self) -> Result<(), EvaluationError> {
        let bytes = self.read.saturating_add(self.kept);
        if bytes > self.most {
            return Err(EvaluationError::OverLimit(NotJudged(format!(
                "The queries of this monitor found more than one check can hold: {} data points so far. Shorten the time range, add filters, group by fewer attributes, or split the queries across more monitors.",
                self.points
            ))));
        }
        if self.share.hold_at_least(bytes).is_ok() {
            return Ok(());
        }
        self.waits_since = Some(Instant::now());
        let held = self.share.hold(bytes, LONGEST_WAIT).await;
        self.waited = self.waited();
        self.waits_since = None;
        match held {
            Ok(_) => Ok(()),
            Err(AllHeld) => Err(EvaluationError::Busy),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infra_scoping::MAX_METRIC_QUERY_ROWS;
    use crate::packed_series::packed;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test(start_paused = true)]
    async fn a_check_that_finds_no_memory_is_put_off_until_others_are_judged() -> TestResult {
        let memory = CheckMemory::of_megabytes(64, 16);
        let projects = [(); 3].map(|()| Uuid::new_v4());
        let [mut one, mut beyond, mut other] = projects.map(|of| memory.of_check(of));
        // 8 MB, of which 4 are shared, and then 12.
        one.hold_results(4_000).await?;
        beyond.hold_results(6_000).await?;
        assert_eq!(one.waited() + beyond.waited(), Duration::ZERO);
        let put_off = other.hold_results(6_000).await;
        assert!(matches!(put_off, Err(EvaluationError::Busy)), "{put_off:?}");
        assert_eq!(other.waited(), LONGEST_WAIT);

        drop((one, beyond));
        memory.of_check(Uuid::new_v4()).hold_results(6_000).await?;
        Ok(())
    }

    #[tokio::test]
    async fn the_checks_of_one_project_leave_memory_to_those_of_the_others() -> TestResult {
        let memory = CheckMemory::of_megabytes(64, 32);
        let greedy = Uuid::new_v4();
        let mut of_greedy = Vec::new();
        for points in [9_000, 9_000] {
            let mut check = memory.of_check(greedy);
            check.hold_results(points).await?;
            of_greedy.push(check);
        }
        for _ in 0..3 {
            let mut of_another = memory.of_check(Uuid::new_v4());
            of_another.hold_results(4_000).await?;
            assert_eq!(of_another.waited(), Duration::ZERO);
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn what_a_check_waits_for_others_is_no_time_that_it_took() -> TestResult {
        let memory = CheckMemory::of_megabytes(64, 0);
        let [ten, twenty] = [10, 20].map(Duration::from_secs);
        let [mut one, mut waits, mut ends] = [(); 3].map(|()| memory.of_check(Uuid::new_v4()));
        one.hold_results(4_000).await?;
        let gives_back = async {
            tokio::time::sleep(ten).await;
            drop(one);
        };
        let (held, ()) = tokio::join!(waits.hold_results(4_000), gives_back);
        held?;
        tokio::time::sleep(ten).await;
        assert_eq!(waits.waited(), ten);
        assert!(waits.took(ten) && !waits.took(twenty));

        // One whose time is over while it waits.
        let is_over = tokio::time::timeout(ten, ends.hold_results(4_000)).await;
        assert!(is_over.is_err());
        assert_eq!(ends.waited(), ten);
        assert!(ends.took(twenty) && !ends.took(twenty + ten));
        Ok(())
    }

    #[tokio::test]
    async fn what_a_check_holds_is_all_that_is_there_of_it_at_once() -> TestResult {
        let memory = CheckMemory::of_megabytes(16, 64);
        let mut check = memory.of_check(Uuid::new_v4());
        for _ in 0..1_000 {
            let labels = SeriesAttributes::from([("host.name".to_string(), "web-1".to_string())]);
            check.hold_labels(&labels).await?;
            check.hold_point().await?;
        }
        assert!(check.read > 1_000 * (SERIES_BYTES + POINT_BYTES));
        let series = packed(json!({ "fingerprint": "one", "labels": { "a": "x".repeat(1_000) } }));
        check.hold_packed(&series).await?;
        assert!(check.kept > 1_000 && check.kept < 2_000);
        // What was read is gone once the series are packed.
        let packed = check.kept;
        check.hold_judged(1_000).await?;
        assert_eq!(check.read, 0);
        let of_judged = 1_000 * (JUDGED_BYTES + COPIES_OF_LABELS * LABEL_BYTES);
        assert!(check.kept > packed + of_judged);

        let refused = check.hold_baselines(32_000).await;
        let why = refused.err().ok_or("it was held")?;
        assert!(matches!(why, EvaluationError::OverLimit(_)), "{why:?}");
        assert!(why.to_string().contains(" 1000 data points"), "{why}");

        // What has a limit of its own takes as much as there is for a check, and no more.
        let labels = std::iter::repeat_n(("host.name", "web-1"), 1_000_000);
        let mut whole = memory.of_check(Uuid::new_v4());
        whole.hold_answer((1_000_000, 0), labels).await?;
        assert_eq!(whole.kept, 16 * MIB);
        Ok(())
    }

    /// As much as two queries read at most, of few series and of many, and a formula of both.
    #[tokio::test]
    async fn one_check_may_hold_two_queries_that_read_all_they_may() -> TestResult {
        for (points, labels) in [(1, 3), (2, 10), (5, 25), (168, 25)] {
            let series = MAX_METRIC_QUERY_ROWS / points;
            let label = |place| {
                let value = "ip-10-0-0-1.eu-west-1.compute.internal";
                (format!("resource.label.{place}"), value.to_string())
            };
            let labels: SeriesAttributes = (0..labels).map(label).collect();
            let point = json!({
                "attributes": labels,
                "timestamp": "2027-01-01T00:00:00+00:00",
                "value": 42.25,
            });
            let result = json!({ "alias": "a", "data": vec![point; points] });
            let packed = packed(json!({
                "fingerprint": "f".repeat(64),
                "labels": labels,
                "aggregatedResults": vec![result; 3],
            }));
            let of_all = CheckMemory::of_megabytes(MOST_MEGABYTES, 1_024);
            let mut check = of_all.of_check(Uuid::new_v4());
            for _ in 0..series {
                check.hold_labels(&labels).await?;
                for _ in 0..2 * points {
                    check.hold_point().await?;
                }
            }
            for _ in 0..series {
                check.hold_packed(&packed).await?;
            }
            check.hold_judged(series).await?;
        }
        Ok(())
    }

    #[test]
    fn a_server_says_how_much_its_checks_may_hold() {
        let settings = [
            ("TELEMETRY_MONITOR_EVALUATION_MAX_MEGABYTES_PER_CHECK", "96"),
            ("TELEMETRY_MONITOR_EVALUATION_SHARED_MEGABYTES", "1"),
        ];
        let mut warnings = Vec::new();
        let set = CheckMemory::from_env(&EnvSource::from_pairs(settings), &mut warnings);
        assert_eq!(set.most_megabytes, 96);
        // One that is out of its range is said to be.
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        let others = EnvSource::from_pairs([("TELEMETRY_MONITOR_EVALUATION_CONCURRENCY", "8")]);
        let unset = CheckMemory::from_env(&others, &mut warnings);
        assert_eq!(unset.most_megabytes, MOST_MEGABYTES);
        assert_eq!(warnings.len(), 1);
    }
}
