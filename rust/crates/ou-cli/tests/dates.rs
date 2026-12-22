//! A date flag without an offset is the machine's own time, as Node's `new Date` read it
//! (#14472, finding 12): run again in a child whose time zone is two hours east of UTC
//! (`TZ=XYZ-2`), as a test may not change its own environment.

use ou_cli::js_date::{parse, to_iso_string};
use ou_cli::js_value::JsValue;
use ou_cli::telemetry::build_change_event;
use ou_http_kit::testing::{run_again, TestError};
use std::ffi::OsString;

/// Set in the child.
const CHILD: &str = "OU_CLI_DATES_CHILD";

fn iso(text: &str) -> Option<String> {
    parse(text).map(|instant| to_iso_string(&instant))
}

#[tokio::test]
async fn a_date_and_time_without_an_offset_is_read_in_the_machines_time_zone(
) -> Result<(), TestError> {
    if std::env::var_os(CHILD).is_some() {
        // A date and time without an offset: two hours east of UTC.
        assert_eq!(
            iso("2026-07-01T10:00").as_deref(),
            Some("2026-07-01T08:00:00.000Z")
        );
        assert_eq!(
            iso("2026/07/01 10:00").as_deref(),
            Some("2026-07-01T08:00:00.000Z")
        );
        assert_eq!(
            iso("Jul 1 2026 10:00").as_deref(),
            Some("2026-07-01T08:00:00.000Z")
        );
        // A date alone is UTC, and an offset or a zone is kept.
        assert_eq!(
            iso("2026-07-01").as_deref(),
            Some("2026-07-01T00:00:00.000Z")
        );
        assert_eq!(
            iso("2026-07-01T10:00Z").as_deref(),
            Some("2026-07-01T10:00:00.000Z")
        );
        assert_eq!(
            iso("Jul 1 2026 10:00 GMT").as_deref(),
            Some("2026-07-01T10:00:00.000Z")
        );
        // `deploy --time` reads it the same way.
        let event = build_change_event(
            "deployment",
            None,
            Some("checkout"),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some("2026-07-01T10:00"),
            &[],
        )?;
        assert_eq!(
            event.get("time").and_then(JsValue::as_str),
            Some("2026-07-01T08:00:00.000Z")
        );
        return Ok(());
    }
    run_again(
        "a_date_and_time_without_an_offset_is_read_in_the_machines_time_zone",
        &[
            (CHILD, OsString::from("1")),
            ("TZ", OsString::from("XYZ-2")),
        ],
        &[],
    )
    .await?;
    Ok(())
}
