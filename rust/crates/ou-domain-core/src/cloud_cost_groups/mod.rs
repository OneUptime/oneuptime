//! Cost views and their groups, as they are written (Node's `CloudCostGroupService`,
//! `CloudCostViewService` and `CloudCostViewSync`). What a view allocates is read by
//! `ou_analytics_api::cloud_cost::allocation`.
//!
//! - [`hooks`]: a group checked and tidied as it is written, and a view whose groups OneUptime
//!   makes getting them right after it is saved.
//! - [`sync`]: those groups - one per value of a tag, or per team that owns cloud resources -
//!   made as the values and the owners appear.
//! - `grouping`: what they are made per, and which of them give way when that is changed.
//! - [`job`]: `Cloud:MakeCloudCostGroups`, which keeps them in step every hour.
//! - [`routes`]: `POST /cloud-cost-view/:viewId/make-groups`, for whoever does not wait.

mod grouping;
pub mod hooks;
pub mod job;
pub mod routes;
pub mod sync;
