//! What a scan says of a telemetry store: what it read, by name, what it found, and what the
//! store's settings leave out.

use super::*;
use chrono::DateTime;

const CHECKOUT: &str = "00000000-0000-4000-8000-000000000001";

fn sample_of(kind: &'static str, is_rum_application: bool) -> StoreSample {
    StoreSample::new(CHECKOUT.to_string(), kind, is_rum_application, 500, false)
}

/// Adds a value of an attribute.
fn add(sample: &mut StoreSample, location: &str, value: &str) {
    let mut bytes_left = 1_000_000;
    let kind = DataStoreLocationKind::Attribute;
    sample.add_value(location, kind, value, &mut bytes_left, None);
}

fn places(result: &ContentScanResult) -> Vec<&str> {
    let mut places: Vec<&str> = result
        .locations
        .iter()
        .map(|found| found.location.as_str())
        .collect();
    places.sort_unstable();
    places
}

#[test]
fn a_scan_says_by_name_what_it_read() -> TestResult {
    let at = |text: &str| DateTime::parse_from_rfc3339(text).map(|at| at.to_utc());
    let window = TelemetryReadWindow {
        project_id: Uuid::nil(),
        since: at("2026-12-26T03:00:00Z")?,
        until: at("2026-12-26T04:00:00Z")?,
    };
    let setup = synthetic_test_scan_setup(None);
    let said = |sample: StoreSample, name: Option<&str>| {
        finalize_sample(sample, name, window, &setup, None, &[]).read_log
    };
    let read = |label, records_read, records_in_window, metrics_read| SourceRead {
        label,
        records_in_window,
        records_read,
        metrics_read,
    };
    let hour = "written between 2026-12-26T03:00:00.000Z and 2026-12-26T04:00:00.000Z.";

    let mut logs = sample_of(kind::TELEMETRY_LOGS, false);
    logs.reads.push(read("logs", 500, 12_034, None));
    assert_eq!(
        said(logs, Some("checkout")),
        [format!(
            "service \"checkout\" ({CHECKOUT}): read the 500 newest logs of the 12034 {hour}"
        )],
    );

    // Of an application more than one signal is read; this one has no name any more.
    let mut shop = sample_of(kind::TELEMETRY_SESSION_REPLAYS, true);
    shop.reads.push(read("logs", 2, 2, None));
    shop.reads.push(read("sessions", 40, 90, None));
    assert_eq!(
        said(shop, None),
        [
            format!("RUM application {CHECKOUT}: read the 2 newest logs of the 2 {hour}"),
            format!("RUM application {CHECKOUT}: read the 40 newest sessions of the 90 {hour}"),
        ],
    );

    // Which of its metrics were read, and why more of them than its share.
    let metrics = |new_metrics_read, extra_metric_reads| {
        let mut sample = sample_of(kind::TELEMETRY_METRICS, false);
        sample.reads.push(read("data points", 120, 9_000, Some(12)));
        sample.new_metrics_read = new_metrics_read;
        sample.extra_metric_reads = extra_metric_reads;
        said(sample, Some("checkout"))
    };
    let begin = format!(
        "service \"checkout\" ({CHECKOUT}): read 120 data points, one of each series, of 12 of its metrics"
    );
    assert_eq!(
        metrics(0, 0),
        [format!(
            "{begin} (its busiest, others in turn), of the 9000 {hour}"
        )],
    );
    assert_eq!(
        metrics(3, 2),
        [format!(
            "{begin} (its busiest, 3 new, others in turn, 2 with reads that other services left), of the 9000 {hour}"
        )],
    );
    Ok(())
}

#[tokio::test]
async fn what_a_store_excludes_is_not_looked_at_and_takes_no_place() {
    let mut sample = sample_of(kind::TELEMETRY_LOGS, false);
    sample.exclusions = vec!["http".to_string(), "attributes.number_3".to_string()];
    add(
        &mut sample,
        "attributes.http.url",
        "https://example.com/ada",
    );
    // One more than a scan keeps apart, without the one that is left out.
    for number in 0..=TELEMETRY_SCAN_MAX_LOCATIONS_PER_STORE {
        add(&mut sample, &format!("attributes.number_{number}"), "x");
    }
    assert!(!sample.location_kinds.contains_key("attributes.number_3"));
    assert_eq!(sample.bytes_read, 500);

    let result = finished(sample, &synthetic_test_scan_setup(None)).await;
    assert!(result.is_complete, "{:?}", result.warnings);
}

/// OneUptime AI is told of the same neighbours of a field by every scan of the same telemetry
/// (#20513).
#[tokio::test]
async fn a_field_no_detector_placed_has_the_neighbours_that_the_scan_met_first() -> TestResult {
    let mut sample = sample_of(kind::TELEMETRY_LOGS, false);
    for number in 0..5 {
        add(
            &mut sample,
            "attributes.kundennr",
            &format!("KD-{number}x7Q"),
        );
    }
    let names: Vec<String> = (0..30).map(|number| format!("field_{number}")).collect();
    for name in &names {
        add(&mut sample, &format!("attributes.{name}"), "x");
    }
    let result = finished(sample, &synthetic_test_scan_setup(None)).await;
    let field = result
        .unplaced_fields
        .iter()
        .find(|field| field.location == "attributes.kundennr")
        .ok_or("the field was placed")?;
    assert_eq!(field.neighbours, names[..field.neighbours.len()]);
    assert_eq!(field.neighbours.len(), 20);
    Ok(())
}

#[tokio::test]
async fn a_scan_gives_a_telemetry_store_no_fingerprints_and_no_number_of_records() {
    let mut sample = sample_of(kind::TELEMETRY_LOGS, false);
    add(&mut sample, "attributes.user.email", "ada@example.com");
    add(&mut sample, "attributes.contact", "bob@example.com");
    add(&mut sample, "attributes.password", "hunter2hunter2");
    sample.reads.push(SourceRead {
        label: "logs",
        records_in_window: 9_000,
        records_read: 3,
        metrics_read: None,
    });

    // A service's spans hold the same values: they are no copy of its logs.
    let mut result = finished(sample, &synthetic_test_scan_setup(None)).await;
    let found = places(&result);
    assert!(found.contains(&"attributes.contact"), "{found:?}");
    assert!(found.contains(&"attributes.user.email"), "{found:?}");
    assert!(result.fingerprints.is_empty());
    assert!(result.plaintext_password_fields.is_empty());
    // The hour's records are not all the store holds.
    assert_eq!(result.estimated_records, None);

    // One of them is excluded while the scan runs.
    leave_out(&mut result, &["user.email".to_string()]);
    let found = places(&result);
    assert!(found.contains(&"attributes.contact"), "{found:?}");
    assert!(!found.contains(&"attributes.user.email"), "{found:?}");
}

#[test]
fn each_hour_the_model_begins_with_other_stores() -> TestResult {
    let names: Vec<String> = (1..=4).map(|number| format!("k:{number}")).collect();
    let order = |at: &str| -> TestResult<Vec<usize>> {
        Ok(order_for_model(
            &names,
            DateTime::parse_from_rfc3339(at)?.to_utc(),
        ))
    };
    // As the Node server ordered them.
    assert_eq!(order("2026-01-01T12:00:00Z")?, [3, 0, 1, 2]);
    assert_eq!(order("2026-01-01T12:59:59Z")?, [3, 0, 1, 2]);
    assert_eq!(order("2026-01-01T13:00:00Z")?, [3, 0, 2, 1]);
    assert_eq!(order("2026-01-01T14:00:00Z")?, [3, 2, 1, 0]);

    // Of many stores, each is among the first ones at some hour of the next days.
    let stores: Vec<String> = (0..60).map(|number| format!("Logs|{number}")).collect();
    let first = Utc::now();
    let mut had_a_turn: Vec<usize> = (0..200)
        .flat_map(|hours| {
            let order = order_for_model(&stores, first + Duration::hours(hours));
            order.into_iter().take(10)
        })
        .collect();
    had_a_turn.sort_unstable();
    had_a_turn.dedup();
    assert_eq!(had_a_turn.len(), stores.len());
    Ok(())
}

#[tokio::test]
async fn what_the_model_finds_stays_with_its_store() -> TestResult {
    let setup = synthetic_test_scan_setup(Some(synthetic_test_model_context(60_000.0, 60_000.0)?));
    let bodies = [
        "Order shipped",
        "Ticket for Maria Gonzalez at 14 Calle Mayor, order delivered",
        "Queue is empty",
        "Cache was cleared",
    ];
    let mut bytes_left = 1_000_000;
    let samples: Vec<StoreSample> = bodies
        .iter()
        .zip(1..)
        .map(|(body, number)| {
            let owner = format!("00000000-0000-4000-8000-00000000000{number}");
            let mut sample = StoreSample::new(owner, kind::TELEMETRY_LOGS, false, 500, false);
            let kind = DataStoreLocationKind::Body;
            sample.add_value("body", kind, body, &mut bytes_left, None);
            sample
        })
        .collect();
    let until = Utc::now();
    let window = TelemetryReadWindow {
        project_id: Uuid::nil(),
        since: until - Duration::hours(1),
        until,
    };
    let found: Vec<bool> = recognize_samples(&samples, &setup, until)
        .await
        .into_iter()
        .zip(samples)
        .map(|(recognized, sample)| {
            finalize_sample(sample, None, window, &setup, recognized, &[])
                .locations
                .iter()
                .flat_map(|found| &found.classifications)
                .any(|found| found.found.data_type_id == "person-name")
        })
        .collect();
    assert_eq!(found, [false, true, false, false]);
    Ok(())
}
