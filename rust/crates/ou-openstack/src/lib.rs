//! What the Node server worked out of an OpenStack cloud on its own, without asking anything:
//! Node's `Common/Types/OpenStack` and the pure parts of `Common/Server/Utils/OpenStack`
//! (`9d77202ce4e`), ported so the server writes what Node wrote.
//!
//! - [`capacity`]: how many more of a flavor fit, host by host, and what a zone, an aggregate,
//!   a region and a cloud add up to (`OpenStackCapacity.ts`).
//! - [`capacity_snapshot`]: the one row the Capacity page reads, from the inventory's rows
//!   (`OpenStackCapacitySnapshot.ts`).
//! - [`capacity_series`]: the series the capacity alert templates read, written from the
//!   snapshot (`OpenStackCapacitySeries.ts`).
//! - [`forecast`]: when something fills up, at its recent growth (`OpenStackForecast.ts`,
//!   `Capacity/GrowthForecast.ts`).
//! - [`capacity_refresh`]: what `OpenStack:RefreshCapacity` works out of one cloud from what it
//!   read (`OpenStackCapacityRefresh.ts`); the reads themselves are the job's.
//! - [`instance_metrics`]: which instances' series a cloud keeps, and the busiest instances of a
//!   hypervisor (`OpenStackInstanceMetrics.ts`).
//! - [`usage`]: what each project used, reading by reading (`OpenStackProjectUsage.ts`).
//! - [`price_list`]: what that comes to by a cloud's price list (`OpenStackPriceList.ts`).
//! - [`spend`]: what the Spend page reads of it (`OpenStackSpendSnapshot.ts`).
//! - [`waste`]: what could be reclaimed (`OpenStackWaste.ts`).
//! - [`usage_refresh`]: what `OpenStack:RefreshUsage` works out of one cloud from what it read
//!   (`OpenStackUsageRefresh.ts`); the reads and the save are the job's.
//! - [`blast_radius`]: what a failed part takes with it, and whose it is (`OpenStackBlastRadius.ts`).
//! - [`project_notice`]: who a part's project notices tell, and why the rest are not
//!   (`OpenStackProjectNotice.ts`, and what `OpenStackProjectNotices` writes of it).
//! - [`status_page_service`]: which status page service a part is in, and how a project calls it
//!   (`OpenStackStatusPageService.ts`).
//! - [`status_page_plan`]: what making a status page for a cloud, or for one of its projects, will
//!   do (`OpenStackStatusPagePlan.ts`).
//! - [`maintenance_part`]: the hosts and zones a maintenance event is on (`OpenStackMaintenancePart.ts`).
//! - [`alert_context`]: which part a monitor's series is about (`OpenStackAlertContext.ts`).
//! - [`ceph`]: which Ceph cluster a Cinder pool is on (`OpenStackLinks.ts`).
//! - [`notice_text`]: what a project's notice says, from the facts its delivery keeps
//!   (`OpenStackProjectNoticeText.ts`).
//!
//! Pure: no store is read or written here, so each answer is held to what Node's own code
//! answered for the same input (`tests/node_parity.rs`).

pub mod alert_context;
pub mod blast_radius;
pub mod capacity;
pub mod capacity_refresh;
pub mod capacity_series;
pub mod capacity_snapshot;
pub mod ceph;
pub mod check_findings;
pub mod control_plane;
pub mod forecast;
pub mod health_rules;
pub mod instance_metrics;
pub mod js;
pub mod links;
pub mod maintenance_part;
pub mod notice_text;
pub mod price_list;
pub mod project_notice;
pub mod spend;
pub mod status_page_plan;
pub mod status_page_service;
pub mod usage;
pub mod usage_refresh;
pub mod waste;
