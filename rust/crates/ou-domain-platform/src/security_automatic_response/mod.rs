//! Automatic response (#10350 in Node): challenge or block an attacking address as the detection
//! is made, before anybody triages the case, under guardrails that make it safe to leave on - a
//! trial run first, never the project's own or a protected address, never an address a signed-in
//! user used, the repeat-offender ladder and an hourly limit.
//!
//! - [`policy`]: what a policy matches, does and for how long, and what it did about an address;
//! - [`decide`]: the screen of each detection as it is recorded, and the decision its job makes;
//! - [`recorder`]: what a policy's block came to, and the case's line once it takes hold;
//! - [`doubt`]: a block lifted once a signed-in user is seen from its address;
//! - [`trial`]: a policy's week of trial run, finished and summed up;
//! - [`signed_in`]: whether a signed-in user used an address lately, and who;
//! - [`repeat_offenders`]: how often an address was blocked lately, and the ladder's next length;
//! - [`markdown`]: what a case's timeline says of it;
//! - [`owners`]: the project's security owners, whom the hourly limit pages.

pub mod decide;
pub mod doubt;
pub mod markdown;
pub mod overview;
pub mod owners;
pub mod policy;
pub mod recorder;
pub mod repeat_offenders;
pub mod rules;
pub mod signed_in;
pub mod trial;
