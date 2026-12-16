//! What a cloud connection's accounts cost, read within the connection's read
//! (`CloudConnection:Read`) as Node's `CloudConnectionLanes.runCosts` read it: twice a day,
//! from the cloud's billing, kept exactly in `CloudCostV1` and summed up on each account.
//!
//! - [`records`]: what a read of costs brings back, the days it covers and what it may take.
//! - [`writer`]: the costs kept exactly - only the difference from what is stored is written.
//! - [`summary`]: each account's costs at a glance (`CloudAccount.costSummary`).
//! - [`accounts`]: the accounts a connection reaches, kept as `CloudAccount` rows.
//! - [`aws`]: AWS Cost Explorer, and an organization's accounts.
//! - [`gcp`]: Google Cloud's billing export to BigQuery.
//! - [`lane`]: the lane itself - when the costs are due, what is kept, and the budgets
//!   checked after.
//!
//! Azure's Cost Management is not read by this server yet (#14468): each subscription's
//! summary says so.

pub mod accounts;
pub mod aws;
pub mod gcp;
pub mod lane;
pub mod records;
pub mod summary;
pub mod writer;
