//! An owner for every sensitive data store (Node's `Server/Utils/AI/DataSecurity/DataStoreOwner*`,
//! `Owners/*` and their pure halves in `Types/DataSecurity` and `Utils/DataSecurity`, at
//! `9d77202ce4e`).
//!
//! Everything in Data Security is routed to a store's owners, and a store with none has nobody to
//! tell. OneUptime AI proposes owners from the evidence of who owns it, read by plain code
//! ([`reader`], [`evidence`]) and asked of the project's model in OneUptime's words ([`prompt`]),
//! its answer held to that evidence ([`answer`]) before it becomes a change a person approves
//! ([`planner`]): for a store's "Nobody owns this sensitive store" issue, as the engine's Judge
//! work, and once a day for the stores that are new ([`run`]). Where three or more stores' owners
//! rest on the same fact, the owner rule that says so is proposed too ([`rule_groups`],
//! [`rules`]). [`proposal`] holds what all of them say. Approving a proposal adds its owners, or
//! makes its rule, as the person who approved ([`actions`], [`writes`]).

pub mod actions;
pub mod answer;
pub mod evidence;
pub mod planner;
pub mod prompt;
pub mod proposal;
pub mod reader;
pub mod rule_groups;
pub mod rules;
pub mod run;
pub mod writes;
