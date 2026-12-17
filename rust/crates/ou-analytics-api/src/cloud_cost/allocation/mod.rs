//! What a cost view allocates (`Server/Utils/CloudCost/CloudCostAllocation`): each group's
//! spend, what no group takes, and how the shared groups are split - read when asked, from the
//! rules as they are now, so a changed rule restates every month the costs are kept for and
//! nothing is written per cost.
//!
//! A view ("By team") sorts a project's cloud spend into groups that never overlap: every cost
//! falls into the first group whose rules match it, and what none matches is the view's
//! unallocated spend. A shared group's costs - a support plan, a shared cluster - are split
//! across the others, and custom line items add what a bill does not carry.
//!
//! Budgets, reports, the breakdown by cost group and the Dashboard's pages all read it here.
//!
//! - [`query`]: the rules as ClickHouse reads them.
//! - [`place`]: the same rules for what is not in ClickHouse - a line item, a namespace.
//! - [`split`]: line items' days and the shared groups' splits.
//! - [`kubernetes`]: what a cluster's namespaces cost, which a shared cluster is split by.
//! - [`read`]: the read itself.

pub mod kubernetes;
pub mod place;
pub mod query;
pub mod read;
pub mod split;

pub use read::{Allocation, AllocationReader, AllocationRequest, Extras, GroupAllocation};
