//! Cloud budgets, as Node's `CloudBudgetEvaluator` checks them (`Cloud:EvaluateCloudBudgets`):
//! each budget compared with what its own scope cost - every account of the project, one
//! account, or the costs its filter's rules match - over its own period (a month, a quarter or
//! a fiscal year, or a month of a yearly plan), on its own basis and in its own currency.
//!
//! - [`words`]: amounts, days and months as Node writes them in an alert.
//! - [`costs`]: cost bases, a month on course, unusual days and the forecast of the months
//!   ahead (`Types/Cloud/CloudCost*`).
//! - [`budget`]: a budget's scope, period, plan and window, and its own rule of an unusual day
//!   (`Types/Cloud/CloudBudget`).
//! - [`decide`]: which alerts a check raises, what the budget remembers (`alertState`) and the
//!   words of each alert.
//! - [`rules`]: a filter's rules, read and turned into ClickHouse SQL.
//! - [`spend_reader`]: what a scope cost, read from ClickHouse - a failed read is an error,
//!   never zero.
//! - [`summaries`]: what the accounts' own summaries say, for a budget checked from them.
//! - [`notices`]: a threshold below 100% told to the budget's people.
//! - [`alerts`]: the alerts raised and resolved, through the alerts' own service.
//! - [`ou_workers::rotation`]: where a run starts, so one cut short by its deadline is carried
//!   on.
//! - [`evaluator`]: the job itself.
//! - [`commitments`]: `Cloud:EvaluateCloudCommitments`, the alerts of reserved instances,
//!   savings plans and committed use discounts - their end, their use and their coverage.
//! - [`forecast`]: what a scope's spend is on course to cost, month by month, with a likely
//!   range and a what-if (`Types/Cloud/CloudCostForecast`).
//! - [`page`]: what a budget's page and the Forecast page read (`Types/Cloud/CloudBudgetReads`).
//! - `stored`: a budget's row on a day, and what its months cost up to it, as its page and
//!   the cost reports that name it say it.
//! - [`routes`]: `POST /cloud-budget/:budgetId/spend` and `POST /cloud-budget/forecast`, read
//!   as the person asking may read them (`CloudBudgetAPI`).
//! - [`hooks`]: a budget as it is written - checked, tidied and checked again right after
//!   (`CloudBudgetService`).

pub mod alerts;
pub mod budget;
pub mod commitments;
pub mod costs;
pub mod decide;
pub mod evaluator;
pub mod forecast;
pub mod hooks;
pub mod notices;
pub mod page;
pub mod routes;
/// The rules a filter budget and a cost group sort costs by.
pub use ou_analytics_api::cloud_cost::rules;
pub mod spend_reader;
pub(crate) mod stored;
pub mod summaries;
pub mod words;

use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::ExecutorDeps;

/// The issue the cloud budgets' port is tracked by: what the Rust server cannot do yet says so.
pub const ISSUE: &str = "#14468";

/// Puts the cloud budgets' jobs on the worker's executors, reading and writing through `deps`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    evaluator::register_executors(registry, deps);
    commitments::register_executors(registry, deps);
}
