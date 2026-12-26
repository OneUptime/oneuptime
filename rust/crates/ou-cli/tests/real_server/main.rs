//! The CLI against a real OneUptime API (`support::RealServer`): each test runs the command as
//! a person or a script does, then checks what it printed, the code it exits with, and what
//! the server holds afterwards.

mod actions;
mod client;
mod crud;
mod data_checks;
mod deploy;
mod left_out;
mod prompts;
mod reads;
mod session;
mod support;
mod telemetry;
mod tour;
