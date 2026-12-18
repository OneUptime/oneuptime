//! How much OneUptime AI may do without asking, as its record earns it
//! (`AI:EvaluateAdaptiveAutonomy`, Node's `AdaptiveAutonomyEvaluator`).
//!
//! Every hour, for each project with OneUptime AI on:
//! - a rule that fixes without asking and whose fixes stopped helping asks again. Its owners
//!   are emailed, and the incident or alert of its last fix says so on its feed;
//! - a rule that asks, and whose fixes people approve and that help, is kept as ready to stop
//!   asking: nobody but a person ever makes it;
//! - each detector of AI Insights is tuned by people's verdicts on what it filed;
//! - investigations whose root causes turn out wrong too often are warned of in the server's
//!   log.
//!
//! What is remembered between ticks - what a rule was turned down for, how a detector is tuned,
//! which rules are ready - is in the shared cache, under the keys Node kept it under.
//!
//! - [`rules`]: what a rule's fixes say of it, and what is told of it.
//! - [`detectors`]: what verdicts say of a detector.
//! - [`kept`]: what is remembered.
//! - [`evaluator`]: the hourly sweep.

pub mod detectors;
pub mod evaluator;
pub mod kept;
pub mod rules;

pub use evaluator::{evaluate_all, AutonomyReport, AutonomyServices, JOB_NAME};
