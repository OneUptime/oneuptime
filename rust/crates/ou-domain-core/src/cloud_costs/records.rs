//! What a read of a connection's costs brings back (Node's `CloudConnectorTypes`: a
//! `CloudCostRecord` per day and series, a `CloudCostAccountOutcome` per account), the days
//! a read covers (`getCloudCostWindow`) and what one read may take (`CloudReadBudget`).

use crate::cloud_budgets::costs::{add_days, add_months, start_of_month, CostBasis};
use crate::cloud_savings::cloud::CloudError;
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use ou_workers::execution::JobDeadline;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// A cost read by a currency of none is in US dollars (`CLOUD_COST_DEFAULT_CURRENCY`).
pub const CLOUD_COST_DEFAULT_CURRENCY: &str = "USD";

/// What reading the accounts' costs may take each time it is due: a few pages of each
/// cloud's billing per account (`CLOUD_COSTS_MAX_REQUESTS`, `CLOUD_COSTS_MAX_DURATION_MS`).
pub const CLOUD_COSTS_MAX_REQUESTS: u32 = 60;
/// How long one read of costs may take.
pub const CLOUD_COSTS_MAX_DURATION: Duration = Duration::from_secs(120);

/// Whether a connection could read an account's costs (`CloudCostState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CostState {
    /// It did.
    Reading,
    /// Its access may not read them yet.
    NotAllowed,
    /// The cloud has nothing to read until someone sets it up.
    NotSetUp,
    /// The cloud answered with an error; the next read tries again.
    Failed,
    /// Its first figures wait their turn: its cloud limits how fast costs are read.
    Queued,
}

impl CostState {
    /// How a summary says it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reading => "reading",
            Self::NotAllowed => "not-allowed",
            Self::NotSetUp => "not-set-up",
            Self::Failed => "failed",
            Self::Queued => "queued",
        }
    }

    /// A summary's state, read back.
    pub fn read(text: &str) -> Option<Self> {
        match text {
            "reading" => Some(Self::Reading),
            "not-allowed" => Some(Self::NotAllowed),
            "not-set-up" => Some(Self::NotSetUp),
            "failed" => Some(Self::Failed),
            "queued" => Some(Self::Queued),
            _ => None,
        }
    }
}

/// Days from `start` to before `end`, in UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Window {
    /// The first day.
    pub start: NaiveDate,
    /// The day after the last.
    pub end: NaiveDate,
}

/// `getCloudCostWindow`: the days a read of costs covers. A first read goes back to the start
/// of the month before last, so this month, last month and the one before are there to compare
/// from the start. After that it reads the last week - a cloud corrects recent days for a
/// while - and, in the first days of a month, the whole of last month, which is still being
/// finalised.
pub fn cost_window(today: NaiveDate, is_first_read: bool) -> Window {
    let end = add_days(today, 1);
    if is_first_read {
        return Window {
            start: add_months(start_of_month(today), -2),
            end,
        };
    }
    let week_back = add_days(today, -7);
    let last_month = add_months(start_of_month(today), -1);
    let start = if today.day() <= 5 && last_month < week_back {
        last_month
    } else {
        week_back
    };
    Window { start, end }
}

/// One day's cost of one series of a connection's account, as the cloud's billing reports it,
/// on each basis (`CloudCostRecord`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CostRecord {
    /// The account billed for it: an AWS account, a subscription, a project.
    pub account_id: String,
    /// The UTC day, "2026-11-02".
    pub day: String,
    /// The service, as the cloud's billing names it.
    pub service: String,
    /// The Region; empty for a cost with none.
    pub region: String,
    /// The resource; empty when not one resource.
    pub resource_id: String,
    /// Its currency.
    pub currency: String,
    /// Billed: before credits and refunds.
    pub amount: f64,
    /// Amortized; `None` means the same as billed.
    pub amortized_amount: Option<f64>,
    /// Net; `None` means the same as billed.
    pub net_amount: Option<f64>,
    /// The billed figure in US dollars, as the cloud converted it.
    pub amount_in_usd: Option<f64>,
    /// The amortized figure in US dollars.
    pub amortized_amount_in_usd: Option<f64>,
    /// The net figure in US dollars.
    pub net_amount_in_usd: Option<f64>,
    /// The cost's tags.
    pub tags: BTreeMap<String, String>,
    /// The whole of its account, day, service and Region, resources' costs stored apart
    /// included: the writer keeps the resources' rows and brings the rest in line with it.
    pub is_service_total: bool,
}

/// Days a read brought in full on some bases (`CloudCostWrite`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostWrite {
    /// The days.
    pub window: Window,
    /// The bases; every basis when `None`.
    pub bases: Option<Vec<CostBasis>>,
}

/// What a read of costs made of one account (`CloudCostAccountOutcome`): read, and so in
/// full, or why it could not be.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountOutcome {
    /// The account's id in its cloud.
    pub account_id: String,
    /// Whether it was read.
    pub state: CostState,
    /// Why not, in words the person can act on.
    pub message: Option<String>,
    /// Queued: when it may be read, as an ISO time.
    pub retry_at: Option<String>,
    /// Read over other days than the read was asked for: an account's first read.
    pub window: Option<Window>,
    /// The bases this read brought for it, when not all three.
    pub bases: Option<Vec<CostBasis>>,
    /// What this read brought in full for it, when it was not one window on one set of bases.
    pub writes: Option<Vec<CostWrite>>,
}

impl AccountOutcome {
    /// An account read, or not read with a message.
    pub fn new(account_id: &str, state: CostState, message: Option<&str>) -> Self {
        Self {
            account_id: account_id.to_string(),
            state,
            message: message.map(str::to_string),
            retry_at: None,
            window: None,
            bases: None,
            writes: None,
        }
    }

    /// `outcomesOf`: every one of `accounts` in the same state.
    pub fn all(accounts: &[String], state: CostState, message: Option<&str>) -> Vec<Self> {
        accounts
            .iter()
            .map(|account| Self::new(account, state, message))
            .collect()
    }
}

/// What a connector's read of costs brought (`CloudCostsResult`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CostsRead {
    /// The costs read.
    pub records: Vec<CostRecord>,
    /// Each account's outcome.
    pub accounts: Vec<AccountOutcome>,
    /// What the read could not do, said for the connection's list.
    pub warnings: Vec<String>,
    /// Whether it read everything it was asked for.
    pub complete: bool,
    /// Whether it did not because the days asked for have more costs than one read takes.
    pub is_too_large: bool,
    /// The days the records cover, when the connector read further back than asked.
    pub window: Option<Window>,
    /// Per account, whether its costs per resource could be read.
    pub resource_costs: Option<Vec<AccountOutcome>>,
    /// When the costs per resource were read in full by this read.
    pub resource_costs_read_at: Option<String>,
    /// Where the connector's own read got to, kept on the connection once what it read is
    /// written (`CloudCostsResult.progress`).
    pub progress: Option<Map<String, Value>>,
}

/// Why a read could not go on.
#[derive(Debug, Clone, PartialEq)]
pub enum ReadError {
    /// The cloud's answer, or that it gave none.
    Cloud(CloudError),
    /// The read reached its limit of requests or time (`CloudReadBudgetSpent`).
    BudgetSpent,
}

impl From<CloudError> for ReadError {
    fn from(error: CloudError) -> Self {
        Self::Cloud(error)
    }
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cloud(error) => f.write_str(&error.message),
            Self::BudgetSpent => f.write_str("The read reached its limit of requests or time."),
        }
    }
}

/// What one read may take: so many requests, for so long (`CloudReadBudget`). Every try of a
/// request is a request of it.
#[derive(Debug)]
pub struct ReadBudget {
    max_requests: u32,
    used: AtomicU32,
    deadline: Instant,
    /// The job it reads in, which ends when the server stops.
    job: JobDeadline,
}

impl ReadBudget {
    /// A budget of `max_requests` requests over `max_duration` from now.
    pub fn new(max_requests: u32, max_duration: Duration) -> Self {
        Self {
            max_requests,
            used: AtomicU32::new(0),
            deadline: Instant::now() + max_duration,
            job: JobDeadline::none(),
        }
    }

    /// The same, with nothing left as soon as `job` ends.
    #[must_use]
    pub fn within(mut self, job: &JobDeadline) -> Self {
        self.job = job.clone();
        self
    }

    /// Whether the job it reads in has ended: what was not read is left to the next read.
    pub fn has_stopped(&self) -> bool {
        self.job.has_passed()
    }

    /// Waits as long as `wait` does, but no longer than the job runs.
    pub async fn or_end(&self, wait: impl Future<Output = ()>) {
        tokio::select! {
            () = wait => {}
            () = self.job.cancelled() => {}
        }
    }

    /// Takes one request: `false` when none is left, or the time is up.
    pub fn take(&self) -> bool {
        if self.remaining().is_zero() {
            return false;
        }
        self.used
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |used| {
                (used < self.max_requests).then_some(used + 1)
            })
            .is_ok()
    }

    /// The time left (`getRemainingMs`).
    pub fn remaining(&self) -> Duration {
        if self.has_stopped() {
            return Duration::ZERO;
        }
        self.deadline.saturating_duration_since(Instant::now())
    }

    /// The requests taken.
    pub fn used(&self) -> u32 {
        self.used.load(Ordering::SeqCst)
    }

    /// Whether nothing is left: every request taken, or the time up (`isSpent`).
    pub fn is_spent(&self) -> bool {
        self.remaining().is_zero() || self.used() >= self.max_requests
    }

    /// Takes one request, or says the read is spent.
    pub fn spend(&self) -> Result<(), ReadError> {
        if self.take() {
            Ok(())
        } else {
            Err(ReadError::BudgetSpent)
        }
    }
}

/// What a read that ran out of its budget tells each account it did not reach.
pub const BUDGET_SPENT_MESSAGE: &str =
    "The read reached its limit before the costs: they are read again shortly.";

/// The most accounts of an organization - AWS accounts, Google Cloud projects, Azure
/// subscriptions - one connection reads (`CLOUD_MAX_ORGANIZATION_ACCOUNTS`). An organization
/// with more is read for its first ones, and its reads say so.
pub const CLOUD_MAX_ORGANIZATION_ACCOUNTS: usize = 50;

/// An organization's accounts in the order a read takes them (`orderLeastRecentlyRead`): the
/// one read least recently first, and one never read before any other, so that a read that
/// stops at its limit reaches the rest the next time rather than starting over at the first.
/// Accounts read at the same time keep the order they were listed in.
pub fn order_least_recently_read<T>(
    accounts: Vec<T>,
    read_at: impl Fn(&T) -> Option<DateTime<Utc>>,
) -> Vec<T> {
    let mut ordered: Vec<(Option<DateTime<Utc>>, usize, T)> = accounts
        .into_iter()
        .enumerate()
        .map(|(index, account)| (read_at(&account), index, account))
        .collect();
    // Never read (`None`) sorts before any time.
    ordered.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    ordered.into_iter().map(|(_, _, account)| account).collect()
}

/// The warning an organization with more accounts than one connection reads gets: how many
/// it has, how many are read, and what to do (`getOrganizationLimitWarning`).
pub fn organization_limit_warning(total: usize, noun: &str) -> Option<String> {
    (total > CLOUD_MAX_ORGANIZATION_ACCOUNTS).then(|| {
        format!(
            "The organization has {total} {noun}: this connection reads the first {CLOUD_MAX_ORGANIZATION_ACCOUNTS}. Connect the others with a connection of their own."
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_workers::execution::DeadlineReason;

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap_or_default()
    }

    #[test]
    fn a_first_read_goes_back_to_the_month_before_last() {
        assert_eq!(
            cost_window(day("2026-12-16"), true),
            Window {
                start: day("2026-10-01"),
                end: day("2026-12-17")
            }
        );
    }

    #[test]
    fn a_later_read_reads_the_last_week_and_early_in_a_month_all_of_last_month() {
        assert_eq!(
            cost_window(day("2026-12-16"), false),
            Window {
                start: day("2026-12-09"),
                end: day("2026-12-17")
            }
        );
        assert_eq!(
            cost_window(day("2026-12-03"), false),
            Window {
                start: day("2026-11-01"),
                end: day("2026-12-04")
            }
        );
        // The 6th: a week back is in this month, last month is not read again.
        assert_eq!(
            cost_window(day("2026-12-06"), false).start,
            day("2026-11-29")
        );
    }

    #[test]
    fn a_budget_runs_out_of_requests() {
        let budget = ReadBudget::new(2, Duration::from_secs(60));
        assert!(budget.take());
        assert!(budget.spend().is_ok());
        assert!(!budget.take());
        assert_eq!(budget.spend(), Err(ReadError::BudgetSpent));
        assert_eq!(budget.used(), 2);
        let spent = ReadBudget::new(5, Duration::ZERO);
        assert!(!spent.take());
    }

    #[tokio::test]
    async fn a_budget_ends_with_its_job() {
        let job = JobDeadline::none();
        let budget = ReadBudget::new(5, Duration::from_secs(60)).within(&job);
        assert!(budget.take());
        job.end(DeadlineReason::Shutdown("the server stops".to_string()));
        budget.or_end(std::future::pending()).await;
        assert!(budget.has_stopped() && budget.is_spent());
        assert_eq!(budget.spend(), Err(ReadError::BudgetSpent));
        assert_eq!((budget.used(), budget.remaining()), (1, Duration::ZERO));
    }

    #[test]
    fn states_read_back_as_they_are_written() {
        for state in [
            CostState::Reading,
            CostState::NotAllowed,
            CostState::NotSetUp,
            CostState::Failed,
            CostState::Queued,
        ] {
            assert_eq!(CostState::read(state.as_str()), Some(state));
        }
        assert_eq!(CostState::read("other"), None);
        let outcomes = AccountOutcome::all(
            &["a".to_string(), "b".to_string()],
            CostState::NotSetUp,
            Some("why"),
        );
        assert_eq!(outcomes.len(), 2);
        assert_eq!(outcomes[1].message.as_deref(), Some("why"));
        assert_eq!(
            ReadError::from(CloudError::settings("no")).to_string(),
            "no"
        );
        assert!(ReadError::BudgetSpent.to_string().contains("limit"));
    }

    #[test]
    fn the_least_recently_read_go_first() {
        let read_at: BTreeMap<&str, DateTime<Utc>> = [
            ("b", "2026-12-15T00:00:00.000Z"),
            ("c", "2026-12-14T00:00:00.000Z"),
            ("e", "2026-12-14T00:00:00.000Z"),
        ]
        .into_iter()
        .filter_map(|(id, at)| {
            DateTime::parse_from_rfc3339(at)
                .ok()
                .map(|at| (id, at.with_timezone(&Utc)))
        })
        .collect();
        // Never read first, as listed; then the oldest read; read at the same time, as listed.
        assert_eq!(
            order_least_recently_read(vec!["b", "e", "c", "a", "d"], |id| read_at.get(id).copied()),
            vec!["a", "d", "e", "c", "b"]
        );
        assert!(order_least_recently_read(Vec::<&str>::new(), |_| None).is_empty());
    }

    #[test]
    fn an_organization_past_the_limit_is_told_what_is_read() {
        assert_eq!(organization_limit_warning(50, "accounts"), None);
        assert_eq!(
            organization_limit_warning(51, "projects").as_deref(),
            Some("The organization has 51 projects: this connection reads the first 50. Connect the others with a connection of their own.")
        );
    }
}
