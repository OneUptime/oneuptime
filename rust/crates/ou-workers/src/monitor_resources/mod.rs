//! What the incidents and alerts a monitor opens are about besides the monitor (Node's
//! `MonitorResourceContext` and the modules beside it, `Common/Server/Utils/Monitor` of
//! `9d77202ce4e`): the resources its configuration names, those someone linked it to by hand,
//! the network devices it reports on, and what a breaching series' labels name. A resource's
//! Activity tab, the Affected Resources card and every owner or label rule that inherits from a
//! host, a cluster or a service read these links on the record.
//!
//! The server's record creation (`ou-monitor`'s records) links them to each incident and alert
//! it opens, and Setup Health (`ou-domain-incidents`' who is told) reads the same to say whom a
//! record's rules reach, so the two can never disagree.
//!
//! - [`kinds`]: the kinds of resource, the relation a record is linked to each by, its table,
//!   the column a name of it is matched on and the attribute keys that name one.
//! - [`refs`]: the identifiers an attribute map names (`SeriesResourceLabels`).
//! - [`steps`]: what a monitor's steps name (`MonitorStepResourceIdentity`), on the current
//!   value of the resource each is bound to (`InfrastructureResourceBinding`).
//! - [`resolve`]: the project's rows they are (`SeriesResourceLinker`).

pub mod kinds;
pub mod refs;
pub mod resolve;
pub mod steps;

pub use kinds::{ResolvedResources, ResourceKind};
pub use refs::ResourceRefs;
pub use resolve::{
    configured_resources, linked_by_hand, linked_resources, network_devices_reported_on,
    resolve_many_series, resolve_refs, series_resources, NameMatch,
};
pub use steps::{device_id_for_monitor, steps_on_current_values, watched_parts};
