//! The hooks of ou-domain-incidents over Node's tables (`OU_TEST_PG_URL`; skipped without it
//! unless `OU_TEST_REQUIRE_SERVICES=1`), one module per domain: a write through `PgService`,
//! as the CRUD API makes one, does what the same write does through Node's service.

mod calendar_feeds;
mod common;
mod external_calendars;
mod holidays;
mod incident_templates;
mod incidents;
mod oncall;
mod records;
mod shift_reminder_logs;
mod state_lists;
mod states_on_update;
