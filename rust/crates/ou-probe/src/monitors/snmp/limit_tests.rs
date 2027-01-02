//! How much one poll reads of a device, whatever it is asked for and whatever the device answers.

use super::*;
use crate::monitors::answers_memory;
use crate::test_support::SnmpAgent;
use ou_runtime::shared_memory::SharedMemory;
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const MIB: usize = 1024 * 1024;
const COLUMN: &str = "1.3.6.1.4.1.32473.1.1";

fn vb(oid: &str, value: SnmpValue) -> SnmpVarbind {
    let oid = oid.to_string();
    SnmpVarbind { oid, value }
}

/// A device with a table of one column and `rows` rows, each cell a text of `length` letters.
async fn device(rows: usize, length: usize) -> std::io::Result<SnmpAgent> {
    let text = || SnmpValue::OctetString(vec![b'x'; length]);
    let cell = |row| vb(&format!("{COLUMN}.{row}"), text());
    SnmpAgent::holding((1..=rows).map(cell).collect()).await
}

/// A poll that walks the table of [`device`] for each of `tables`, up to `max_rows` rows.
fn poll_of(agent: &SnmpAgent, tables: usize, max_rows: usize) -> SnmpPollConfig {
    let table = |number| {
        json!({
            "key": format!("table-{number}"), "columnOids": [COLUMN], "maxRows": max_rows,
        })
    };
    SnmpPollConfig::from_json(&json!({
        "snmpVersion": "2c", "hostname": "127.0.0.1", "port": agent.address.port(),
        "retries": 0, "oids": [{ "oid": format!("{COLUMN}.1") }],
        "tables": (1..=tables).map(table).collect::<Vec<_>>(),
    }))
}

/// How many rows were read of each table, or why none was.
fn rows_read(polled: &SnmpMonitorResponse) -> Vec<Result<usize, &str>> {
    let tables = polled.table_results.iter().flatten();
    tables
        .map(|table| match &table.failure_cause {
            Some(cause) => Err(cause.as_str()),
            None => Ok(table.rows.len()),
        })
        .collect()
}

/// OneUptime lets a device have so many, and the request of a monitor may name any number.
#[test]
fn a_poll_walks_as_many_tables_columns_and_rows_as_a_device_may_have() {
    for (asked, walked) in [
        (json!(null), 200),
        (json!(0), 200),
        (json!(1), 1),
        (json!(250), 250),
        (json!(251), 250),
        (json!(u64::MAX), 250),
    ] {
        let config = json!({ "tables": [{ "key": "ports", "maxRows": asked }] });
        let tables = SnmpPollConfig::from_json(&config).tables;
        let max_rows: Vec<usize> = tables.iter().map(|table| table.max_rows).collect();
        assert_eq!(max_rows, [walked], "{asked}");
    }

    let oids: Vec<String> = (0..30).map(|number| format!("{COLUMN}.{number}")).collect();
    // One that is named twice is walked once.
    let twice: Vec<&String> = oids.iter().flat_map(|oid| [oid, oid]).collect();
    let table = |number| json!({ "key": format!("table-{number}"), "columnOids": twice, "labelOids": twice });
    let config = json!({ "tables": (0..30).map(table).collect::<Vec<_>>() });
    let tables = SnmpPollConfig::from_json(&config).tables;
    assert_eq!(tables.len(), 20);
    for table in tables {
        assert_eq!(table.column_oids, oids[..20], "{}", table.key);
        assert_eq!(table.label_oids, oids[..20], "{}", table.key);
    }
}

/// Each object that a monitor names was looked for among all the others: of so many, for minutes.
#[test]
fn a_poll_tells_its_objects_apart_however_many_it_names() {
    let begun = Instant::now();
    let oids: Vec<String> = (0..60_000)
        .map(|number| format!("{COLUMN}.{number}"))
        .collect();
    let named: Vec<Value> = oids.iter().map(|oid| json!({ "oid": oid })).collect();
    let config = SnmpPollConfig::from_json(&json!({ "oids": named }));
    let (asked, names) = collect_query_oids(&config);
    assert_eq!(asked, oids);
    let value = || SnmpValue::Integer(1);
    let answers: Vec<SnmpVarbind> = oids.into_iter().map(|oid| vb(&oid, value())).collect();
    let told = build_oid_responses(&config, &answers, &names);
    assert_eq!(told.len(), answers.len());
    let took = begun.elapsed();
    assert!(took < Duration::from_secs(20), "{took:?}");
}

/// The name that a monitor gives an object is as long as somebody made it.
#[test]
fn an_object_is_told_once_however_often_a_device_names_it() {
    let (uptime, other) = ("1.3.6.1.2.1.1.3.0", "1.3.6.1.2.1.1.5.0");
    let config = json!({ "oids": [{ "oid": uptime, "name": "Uptime" }, { "oid": uptime }] });
    let config = SnmpPollConfig::from_json(&config);
    let (_, names) = collect_query_oids(&config);
    let answers = [(uptime, 1), (other, 2), (uptime, 3)];
    let answers = answers.map(|(oid, number)| vb(oid, SnmpValue::Integer(number)));
    let told = build_oid_responses(&config, &answers, &names);
    let told: Vec<_> = told
        .iter()
        .map(|object| (object.oid.as_str(), object.name.as_deref(), &object.value))
        .collect();
    assert_eq!(told, [(uptime, Some("Uptime"), &json!(1))]);
}

/// A monitor may name a column by as long a text as it likes, and it was written out for every row
/// before the first name was asked for.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_names_of_a_tables_rows_are_asked_for_a_few_at_a_time() -> TestResult {
    let agent = device(250, 1).await?;
    let mut poll = poll_of(&agent, 1, 250);
    let long = |number| format!("1.3.{number}{}", ".1".repeat(50_000));
    poll.tables[0].label_oids = (1..=20).map(long).collect();
    ou_testkit::forget_most_memory()?;
    let before = ou_testkit::most_memory_kb()?;
    let polled = poll_snmp_monitor(&poll).await;
    let took = ou_testkit::most_memory_kb()? - before;
    assert_eq!(rows_read(&polled), [Ok(250)]);
    assert!(took < 100_000, "{took} kB");
    Ok(())
}

/// How long the texts of a device are is up to the device. What does not fit is missing from the
/// result, and the device is there all the same.
#[tokio::test]
async fn a_poll_reads_as_much_of_a_device_as_fits_into_its_memory() -> TestResult {
    let length = 50_000;
    let agent = device(250, length).await?;
    // Each of the tables takes 12 MB.
    let polled = poll_snmp_monitor(&poll_of(&agent, 7, 250)).await;
    assert!(polled.is_online, "{}", polled.failure_cause);
    let too_large = Err("The device's answers take more than 64 MB of memory, which is more than OneUptime reads of one. Ask it for fewer tables, columns or OIDs.");
    let whole = Ok(250);
    assert_eq!(
        rows_read(&polled),
        [whole, whole, whole, whole, whole, too_large, too_large]
    );
    Ok(())
}

/// What the devices of all checks answer shares the memory that the answers of websites and
/// databases share.
#[tokio::test]
async fn a_check_waits_for_the_memory_that_the_answers_of_its_device_need() -> TestResult {
    let agent = device(50, 50_000).await?;
    let mut poll = poll_of(&agent, 1, 250);
    poll.timeout = Duration::from_millis(500);
    // 1 MB for each check, and 8 MB for all together, which others hold.
    let all: &'static SharedMemory = Box::leak(Box::new(SharedMemory::of_megabytes(1, 8)));
    let held = || {
        let mut others = [all.share(), all.share()];
        let is_held = |other: &mut ou_runtime::shared_memory::MemoryShare| {
            other.hold_at_least(9 * MIB).is_ok()
        };
        assert!(others.iter_mut().all(is_held));
        others
    };

    let others = held();
    let check = async { (poll_snmp_monitor(&poll).await, answers_memory::is_short()) };
    let (polled, is_short) = answers_memory::counted_in(all, check).await;
    assert_eq!(
        rows_read(&polled),
        [Err("The probe had no memory left to read the answer.")]
    );
    assert!(
        is_short,
        "the check says nothing of a device that it did not read"
    );
    drop(others);

    let others = held();
    poll.timeout = Duration::from_secs(20);
    let hold_it_for = Duration::from_secs(2);
    let gives_them_back = async {
        while !answers_memory::is_short() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        tokio::time::sleep(hold_it_for).await;
        drop(others);
    };
    let check = async {
        let (polled, ()) = tokio::join!(poll_snmp_monitor(&poll), gives_them_back);
        (polled, answers_memory::is_short())
    };
    let (polled, is_short) = answers_memory::counted_in(all, check).await;
    assert_eq!(rows_read(&polled), [Ok(50)]);
    assert!(!is_short);
    // The device answered at once, and nobody is told that it took the time of the wait.
    let took = Duration::from_secs_f64(polled.response_time_in_ms / 1000.0);
    assert!(took < hold_it_for, "{took:?}");
    // The check has ended: what it held is free again.
    held();
    Ok(())
}
