//! The worker driver (`WorkerRuntime::run`) and what it stands on, on
//! PostgreSQL: scheduled runs, the queues' workers, the no-drop rule and
//! shutdown.

mod clocks;
mod no_drop;
mod places;
mod queues;
mod scheduling;
mod shutdown;
mod silent_database;
mod support;
