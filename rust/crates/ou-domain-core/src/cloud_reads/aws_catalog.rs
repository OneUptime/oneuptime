//! Re-export of the shared AWS key-metric catalog from [`ou_telemetry::aws_catalog`], used by
//! both AWS Firehose stream shaping (`ou-ingest`) and AWS CloudWatch connection reads
//! (`ou-domain-core`).

pub use ou_telemetry::aws_catalog::*;
