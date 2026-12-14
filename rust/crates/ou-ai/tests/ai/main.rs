//! The AI stores, over memory, PostgreSQL and Valkey, and the routes and hooks they serve; and
//! what a model is given of a record's text.

mod api;
mod billing;
mod common;
mod daily_usage;
mod hooks;
mod prompt_text;
mod service;
mod stores;
mod units;
mod usage;
