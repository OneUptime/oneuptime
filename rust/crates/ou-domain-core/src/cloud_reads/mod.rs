//! What a cloud connection's read reads besides its costs (#14927, Node's
//! `CloudConnectionPullRunner` and each cloud's connector `read`): the resources of its
//! accounts and their key metrics since the last read, handed to the metrics ingest as a
//! collector's cloud receiver would send them, with the resources kept as Cloud Resources
//! linked to the connection before their metrics land.
//!
//! - [`aws_read`]: an AWS account, from CloudWatch ([`aws_cloudwatch`]), with what it reads
//!   ([`aws_catalog`]) and the metrics people added ([`aws_added`]), each series filed by the metrics ingest's own resolver
//!   (`ou_telemetry::discovery::cloud_monitored`);
//! - [`azure_read`]: an Azure connection's subscriptions, from Resource Manager and Azure
//!   Monitor ([`azure_metrics`], [`azure_catalog`]), its calls made by [`azure_metric_reads`]
//!   and what they could not read remembered by [`azure_metric_memory`];
//! - [`gcp_read`]: a Google Cloud connection's projects, from Cloud Monitoring
//!   ([`gcp_catalog`]), with the metrics people added ([`gcp_added`]) and their split reads
//!   ([`gcp_split`]);
//! - [`added_metric_readers`]: what reads an added cloud metric before it is removed, and which
//!   resources a type-wide addition can be kept for alone;
//! - [`collection`]: how a resource's metrics were collected, from what the reads kept;
//! - [`unreported`]: why a key metric did not report, and when ClickHouse last saw it;
//! - [`windows`]: which stretch of time each read asks for, so nothing is written twice;
//! - [`payload`]: the OTLP/JSON the metrics ingest takes;
//! - [`streamed`]: what a read leaves to a stream that delivers it;
//! - [`collector_queues`]: the queues and topics a collector reads, which a read leaves to it;
//! - [`resource_sync`]: the connection's resources, kept in step;
//! - [`holders`]: which connection an account belongs to, with everything in it;
//! - [`account_reads`]: what a read can tell of each account, for what decides that a resource
//!   nothing was seen of is gone;
//! - [`lanes`]: what a read does on slower beats of its own - the inventory, every resource of
//!   the accounts with its tags, properties, relationships and endpoints ([`inventory`]), of an
//!   Azure connection's subscriptions from Resource Graph ([`azure_inventory`]), of a Google
//!   Cloud connection's projects from Cloud Asset Inventory ([`gcp_inventory`]) and of an AWS
//!   account from Cloud Control and its services' own lists ([`aws_inventory`],
//!   [`aws_inventory_catalog`], [`aws_service_listings`]);
//! - [`readings`]: what each resource's newest metrics say of it, judged by [`health`];
//! - [`lanes`]: the inventory and what changed in the accounts, kept as change events: CloudTrail
//!   and AWS Health ([`aws_changes`]), the Azure Activity Log ([`azure_changes`]), Google Cloud's
//!   audit log and Service Health ([`gcp_changes`]), written once each ([`changes`]) from where
//!   the last read stopped ([`change_window`]);
//! - [`look_back`]: the same, read for an investigation as it starts;
//! - [`first_look`]: what a test of a connection finds of all this before the first read.

pub mod account_reads;
pub mod added_metric_readers;
pub mod ai_change_attribution;
pub mod aws_added;
pub mod aws_catalog;
pub mod aws_changes;
pub mod aws_cloudwatch;
pub mod aws_inventory;
pub mod aws_inventory_catalog;
pub mod aws_read;
pub mod aws_service_listings;
pub mod azure_catalog;
pub mod azure_changes;
pub mod azure_inventory;
pub mod azure_metric_memory;
pub mod azure_metric_reads;
pub mod azure_metrics;
pub mod azure_read;
pub mod azure_subscriptions;
pub mod change_window;
pub mod changes;
pub mod collection;
pub mod collector_queues;
pub mod first_look;
pub mod gcp_added;
pub mod gcp_catalog;
pub mod gcp_changes;
pub mod gcp_inventory;
pub mod gcp_read;
pub mod gcp_split;
pub mod health;
pub mod holders;
pub mod inventory;
pub mod lanes;
pub mod look_back;
pub mod oneuptime_aws_sessions;
pub mod payload;
pub mod published_metrics;
pub mod readings;
pub mod resource_sync;
pub mod streamed;
pub mod unreported;
pub mod windows;
