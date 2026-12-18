//! What a cloud connection's read reads besides its costs (#14927, Node's
//! `CloudConnectionPullRunner` and each cloud's connector `read`): the resources of its
//! accounts and their key metrics since the last read, handed to the metrics ingest as a
//! collector's cloud receiver would send them, with the resources kept as Cloud Resources
//! linked to the connection before their metrics land.
//!
//! - [`aws_read`]: an AWS account, from CloudWatch ([`aws_cloudwatch`]), with what it reads
//!   and files ([`aws_catalog`], [`monitored`]);
//! - [`windows`]: which stretch of time each read asks for, so nothing is written twice;
//! - [`payload`]: the OTLP/JSON the metrics ingest takes;
//! - [`resource_sync`]: the connection's resources, kept in step.

pub mod aws_catalog;
pub mod aws_cloudwatch;
pub mod aws_read;
pub mod monitored;
pub mod payload;
pub mod resource_sync;
pub mod windows;
