//! A database's engine readings read from a metrics batch, beside what Node's
//! `DatabaseEngineReadingsScan` read from the same batches: `fixtures/node_engine_readings_scan.json.gz`
//! was written by the Node server's own code (`9d77202ce4e`).

use ou_telemetry::database_engine_readings::{accumulate, finish, Accumulators};
use ou_telemetry::otlp_codec::decode_metrics_json;
use serde_json::{json, Value};
use std::collections::BTreeMap;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NODE: &[u8] = include_bytes!("../fixtures/node_engine_readings_scan.json.gz");

#[test]
fn a_batch_is_read_for_the_templates_queries_as_node_read_it() -> TestResult {
    let scans: Value = serde_json::from_reader(flate2::read::GzDecoder::new(NODE))?;
    let mut read_some = 0;
    for scan in scans.as_array().ok_or("scans")? {
        let request = json!({ "resourceMetrics": [{
            "resource": { "attributes": [] },
            "scopeMetrics": scan["scopeMetrics"],
        }] });
        let decoded = decode_metrics_json(request.to_string().as_bytes())?;
        let scope_metrics = &decoded.resource_metrics[0].scope_metrics;
        let mut accumulators = Accumulators::new();
        let mut read = accumulate(&mut accumulators, scope_metrics);
        if scan["twice"].as_bool().unwrap_or_default() {
            read += accumulate(&mut accumulators, scope_metrics);
        }
        assert_eq!(
            read as u64,
            scan["read"].as_u64().unwrap_or_default(),
            "{scan}"
        );
        let theirs: BTreeMap<String, f64> = serde_json::from_value(scan["values"].clone())?;
        let ours = finish(&accumulators);
        assert_eq!(ours.len(), theirs.len(), "{scan}");
        for (key, value) in &theirs {
            let ours = ours.get(key).copied().unwrap_or(f64::NAN);
            assert!(
                ours == *value || (ours - value).abs() <= 1e-9 * value.abs(),
                "{key}: {ours} against {value}"
            );
        }
        read_some += usize::from(read > 0);
    }
    assert!(read_some > 20, "{read_some}");
    Ok(())
}
