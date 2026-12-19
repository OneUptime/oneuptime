//! The risk of each user, host, address and data store a project's detections name (Node's
//! `SecurityEntityRiskScore` and `SecurityEntityRiskRecorder`):
//!
//! - [`score`]: how an entity's risk is worked out from its sources and the clock;
//! - [`recorder`]: the sources' findings written as risk, the refresh every 15 minutes, the
//!   recompute of a project whose Entity Criticality list changed, and the entities forgotten
//!   once quiet for a month.

pub mod recorder;
pub mod score;
