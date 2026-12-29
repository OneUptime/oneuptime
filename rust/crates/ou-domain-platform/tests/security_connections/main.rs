//! A project's connections to security products, on the test PostgreSQL and ClickHouse with a fake
//! product behind them: what their jobs and routes leave in both. Node's
//! `SecurityEventConnectionPoller`, `SecurityEventConnectionRunExecutor`,
//! `SecurityEventConnectionTester` and `SecurityEventConnectionAPI` suites are the reference.

#[path = "../common/mod.rs"]
mod common;

mod aws_sign_in;
mod handed_on;
mod imports;
mod pushed;
mod real_time;
mod routes;
mod runs;
mod source_alerts;
mod support;
mod waiting;
