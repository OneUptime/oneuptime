//! The CLI against a real OneUptime API (`support::RealServer`): each test runs the command as
//! a person or a script does, then checks what it printed, the code it exits with, and what
//! the server holds afterwards.

mod actions;
mod data_checks;
mod deploy;
mod explore;
mod prompts;
mod reads;
mod support;
