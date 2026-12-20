use super::screenshots::*;
use super::trimming::*;
use super::*;
use serde_json::json;
use uuid::Uuid;

#[test]
fn screenshots_leave_a_synthetic_run_saying_so_and_keep_everything_else() {
    let log = json!({
        "syntheticMonitorResponse": [
            {"logMessages": ["ok"], "screenshots": {"chrome": "aGVsbG8="}},
            {"logMessages": ["no images"], "screenshots": {}},
        ],
        "customCodeMonitorResponse": {"screenshots": {"mine": "x"}},
    });
    let Some(without) = leave_out_screenshots(&log) else {
        unreachable!("the log has screenshots");
    };
    assert_eq!(
        without,
        json!({
            "syntheticMonitorResponse": [
                {"logMessages": ["ok"], "areScreenshotsOmitted": true},
                {"logMessages": ["no images"], "screenshots": {}},
            ],
            "customCodeMonitorResponse": {"screenshots": {"mine": "x"}},
        })
    );
    // A Custom Code script's own screenshots, and no screenshots at all, stay.
    assert_eq!(
        leave_out_screenshots(&json!({"customCodeMonitorResponse": {"screenshots": {"a": "b"}}})),
        None
    );
    assert_eq!(leave_out_screenshots(&json!([1, 2])), None);
}

#[test]
fn a_read_batch_takes_ten_rows_and_32_mb_at_most_a_bigger_row_alone() {
    let row = |stored_bytes| Candidate {
        id: Uuid::new_v4(),
        stored_bytes,
    };
    let rows: Vec<Candidate> = [5, 5, 30, 1, 1].into_iter().map(row).collect();
    let sizes = |batches: Vec<Vec<Candidate>>| {
        batches
            .into_iter()
            .map(|batch| {
                batch
                    .into_iter()
                    .map(|c| c.stored_bytes)
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        sizes(to_read_batches(&rows, 10, 20)),
        vec![vec![5, 5], vec![30], vec![1, 1]]
    );
    assert_eq!(
        sizes(to_read_batches(&rows, 2, 1000)),
        vec![vec![5, 5], vec![30, 1], vec![1]]
    );
}

#[test]
fn a_cursor_time_is_utc_to_the_microsecond_at_most() {
    for good in [
        "2026-12-16T09:30:00Z",
        "2026-12-16T09:30:00.5Z",
        "2026-12-16T09:30:00.123456Z",
    ] {
        assert!(is_cursor_time(good), "{good}");
    }
    for bad in [
        "",
        "2026-12-16T09:30:00",
        "2026-12-16T09:30:00.1234567Z",
        "2026-12-16 09:30:00Z",
        "2026-12-16T09:30:00.Z",
        "2026-12-16T09:30:00+00:00",
    ] {
        assert!(!is_cursor_time(bad), "{bad}");
    }
}

#[test]
fn cursors_order_by_age_to_the_microsecond_then_by_id() {
    let at = |at: &str, id: Uuid| AgedCursor {
        at: at.to_string(),
        id,
    };
    let low = Uuid::from_u128(1);
    let high = Uuid::from_u128(2);
    let a = at("2026-12-16T09:30:00.000002Z", low);
    let b = at("2026-12-16T09:30:00.000001Z", high);
    assert!(a.is_after(Some(&b)));
    assert!(!b.is_after(Some(&a)));
    assert!(
        at("2026-12-16T09:30:00.5Z", high).is_after(Some(&at("2026-12-16T09:30:00.500000Z", low)))
    );
    assert!(a.is_after(None));
    let read = AgedCursor::read(&a.to_text());
    assert_eq!(read, Some(a));
    assert_eq!(AgedCursor::read(r#"{"at":"yesterday","id":"x"}"#), None);
}

#[test]
fn sizes_read_with_their_unit() {
    assert_eq!(format_stored_bytes(512 * 1024), "512\u{a0}KB");
    assert_eq!(format_stored_bytes(3_565_158), "3.4\u{a0}MB");
    assert_eq!(format_stored_bytes(2_254_857_830), "2.1\u{a0}GB");
}
