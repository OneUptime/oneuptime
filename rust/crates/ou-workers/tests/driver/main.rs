//! The worker driver (`WorkerRuntime::run`) and what it stands on, on
//! PostgreSQL: scheduled runs, the queues' workers, the no-drop rule and
//! shutdown.

mod beside_node;
mod clocks;
mod large_jobs;
mod no_drop;
mod places;
mod queues;
mod scheduling;
mod shutdown;
mod silent_database;
mod support;
