//! The hooks of tables the Dashboard writes through the generic API, asked as it asks them:
//! each create, edit and delete goes through the API (`BaseApiRouter`) over this crate's hooks,
//! and the tests read what it answers and what is saved.

mod checks;
mod monitor_rules;
mod recording_rules;
mod saved_views;
mod support;
mod teams_and_calls;
