//! The crate beside what Node's own code answered for the same inputs:
//! `tests/fixtures/node_capacity.json.gz` was written by the Node server (`9d77202ce4e`), running
//! `OpenStackCapacityRefresh.refresh` itself with its three reads stubbed
//! (`OpenStackResourceService.getCapacityRows` and `getInstancesOnHosts`,
//! `MetricService.aggregateBy`), over seeded random clouds refreshed one to three times each,
//! every run carrying on from the last; and `getOpenStackFlavorRequest`,
//! `parseOpenStackResourcesQuery` and `getOpenStackForecast` over inputs of their own.

use chrono::{DateTime, Utc};
use ou_kubernetes::js::number_value;
use ou_openstack::capacity::{flavor_request, parse_resources_query, FlavorSize, InstancesOnHost};
use ou_openstack::capacity_refresh::{
    is_due, real_usage_from_peaks, refresh_snapshot, with_forecasts, CapacityRows, HostPeak,
    PreviousSnapshot, RefreshReads,
};
use ou_openstack::capacity_series::capacity_resource_metrics;
use ou_openstack::capacity_snapshot::{
    ResourceRow, FORECAST_EVERY_MINUTES, MISMATCH_EVERY_MINUTES,
};
use ou_openstack::forecast::{
    openstack_forecast, read_capacity_history, GrowthSample, HistoryPoint,
};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NODE: &[u8] = include_bytes!("../fixtures/node_capacity.json.gz");

/// One section of what Node answered.
fn section(name: &str) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let node: Value = serde_json::from_reader(flate2::read::GzDecoder::new(NODE))?;
    let cases = node[name].as_array().cloned().unwrap_or_default();
    if cases.is_empty() {
        return Err(format!("the fixture has no {name}").into());
    }
    Ok(cases)
}

fn rows(value: &Value) -> Result<Vec<ResourceRow>, serde_json::Error> {
    serde_json::from_value(value.clone())
}

fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    DateTime::parse_from_rfc3339(text).map(|at| at.with_timezone(&Utc))
}

/// `new Date(text).getTime()` of an ISO date, as a number of milliseconds.
fn time_of(value: &Value) -> Option<f64> {
    value
        .as_str()
        .and_then(|text| at(text).ok())
        .map(|at| at.timestamp_millis() as f64)
}

/// `Number(point.value)`.
fn number_of(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => ou_kubernetes::js_builtins::string_to_number(text),
        Value::Null => 0.0,
        _ => f64::NAN,
    }
}

fn peaks(points: &Value) -> Vec<HostPeak> {
    points
        .as_array()
        .into_iter()
        .flatten()
        .map(|point| HostPeak {
            host: point["attributes"]["hostname"].as_str().map(str::to_string),
            value: number_of(&point["value"]),
        })
        .collect()
}

fn history(points: &[Value]) -> Vec<HistoryPoint> {
    points
        .iter()
        .map(|point| HistoryPoint {
            attributes: point["attributes"].as_object().cloned().unwrap_or_default(),
            time: time_of(&point["timestamp"]),
            value: number_of(&point["value"]),
        })
        .collect()
}

/// Whether two doubles are within `ulps` units in the last place of each other.
fn within_ulps(a: f64, b: f64, ulps: u64) -> bool {
    if a == b {
        return true;
    }
    if a.is_sign_negative() != b.is_sign_negative() {
        return false;
    }
    a.to_bits().abs_diff(b.to_bits()) <= ulps
}

/// Where `ours` and `node` differ, by path: none when equal, a whole number exactly and a
/// fraction within two units in the last place. serde_json reads a fraction of Node's JSON to
/// within one of the double Node wrote (its default, best-effort parsing), and the inputs are
/// exact in binary, so anything further apart is a difference in what was worked out.
fn differences(ours: &Value, node: &Value, path: &str, found: &mut Vec<String>) {
    match (ours, node) {
        (Value::Number(a), Value::Number(b)) => {
            // A whole number is written without a fraction, as JSON.stringify writes it.
            let written_as_fraction = a.is_f64() && !b.is_f64();
            let fraction = a.is_f64() || b.is_f64();
            let same = !written_as_fraction
                && match (a.as_f64(), b.as_f64()) {
                    (Some(x), Some(y)) if fraction => within_ulps(x, y, 2),
                    _ => a == b,
                };
            if !same {
                found.push(format!("{path}: {a} where Node wrote {b}"));
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                found.push(format!(
                    "{path}: {} items where Node had {}",
                    a.len(),
                    b.len()
                ));
                return;
            }
            for (index, (x, y)) in a.iter().zip(b).enumerate() {
                differences(x, y, &format!("{path}[{index}]"), found);
            }
        }
        (Value::Object(a), Value::Object(b)) => {
            for key in a.keys().chain(b.keys().filter(|key| !a.contains_key(*key))) {
                match (a.get(key), b.get(key)) {
                    (Some(x), Some(y)) => differences(x, y, &format!("{path}.{key}"), found),
                    (Some(x), None) => found.push(format!("{path}.{key}: {x} where Node had none")),
                    (None, Some(y)) => found.push(format!("{path}.{key}: none where Node had {y}")),
                    (None, None) => {}
                }
            }
        }
        _ => {
            if ours != node {
                found.push(format!("{path}: {ours} where Node wrote {node}"));
            }
        }
    }
}

/// `ours` is `node`, as [`differences`] reads them.
fn assert_same(ours: &Value, node: &Value, what: &str) {
    let mut found = Vec::new();
    differences(ours, node, "", &mut found);
    assert!(found.is_empty(), "{what}: {}", found.join("\n"));
}

fn called(input: &Value, call: &str) -> bool {
    input["calls"]
        .as_array()
        .is_some_and(|calls| calls.iter().any(|made| made == call))
}

#[test]
fn a_refresh_works_out_the_snapshot_and_the_series_node_did() -> TestResult {
    let refreshes = section("refreshes")?;
    let mut with_previous = 0;
    let mut with_forecasts_read = 0;
    let mut with_mismatches = 0;
    for (index, case) in refreshes.iter().enumerate() {
        let input = &case["input"];
        let capacity_rows = CapacityRows {
            hypervisors: rows(&input["rows"]["hypervisors"])?,
            bare_metal_providers: rows(&input["rows"]["bareMetalProviders"])?,
            flavors: rows(&input["rows"]["flavors"])?,
            storage_pools: rows(&input["rows"]["storagePools"])?,
            external_networks: rows(&input["rows"]["externalNetworks"])?,
        };
        // A cloud's second and third runs carry on from the snapshot of the run before.
        let previous_value = match input["previousFrom"].as_u64() {
            Some(from) => refreshes
                .get(usize::try_from(from)?)
                .map(|before| &before["output"]["snapshot"]),
            None => Some(&input["previous"]).filter(|previous| !previous.is_null()),
        };
        if previous_value.is_some() {
            with_previous += 1;
        }
        let previous = PreviousSnapshot::from_value(previous_value);
        let now = at(input["now"].as_str().unwrap_or_default())?;

        // The reads Node made are the ones that were due.
        let mismatches_due = is_due(
            previous.mismatches_checked_at.as_deref(),
            MISMATCH_EVERY_MINUTES,
            now,
        );
        let forecasts_due = is_due(
            previous.forecasts_read_at.as_deref(),
            FORECAST_EVERY_MINUTES,
            now,
        );
        assert_eq!(called(input, "instances"), mismatches_due, "case {index}");
        assert_eq!(
            called(input, "metric:openstack_capacity_allocated"),
            forecasts_due,
            "case {index}"
        );

        let instances: Option<Vec<InstancesOnHost>> = if mismatches_due {
            input["instances"]
                .as_array()
                .map(|rows| serde_json::from_value(Value::Array(rows.clone())))
                .transpose()?
        } else {
            None
        };
        if instances.is_some() {
            with_mismatches += 1;
        }
        let real_usage = if forecasts_due && input["cpu"].is_array() && input["memory"].is_array() {
            Some(real_usage_from_peaks(
                &peaks(&input["cpu"]),
                &peaks(&input["memory"]),
            ))
        } else {
            None
        };

        let mut snapshot = refresh_snapshot(
            &capacity_rows,
            &previous,
            &RefreshReads {
                instances,
                real_usage,
            },
            now,
        );
        if forecasts_due {
            if let Some(points) = input["history"].as_array() {
                snapshot = with_forecasts(snapshot, &read_capacity_history(&history(points)), now);
                with_forecasts_read += 1;
            }
        }
        let metrics = capacity_resource_metrics(
            input["cloudName"].as_str().unwrap_or_default(),
            now,
            &snapshot,
        );

        let ours = serde_json::to_value(&snapshot)?;
        let mut node = case["output"]["snapshot"].clone();
        // A snapshot this server wrote before the port held `{}` for a zone's overcommit, which
        // Node's code carries on as it is while what hosts use goes unread; here it is read as
        // no readings, `[]`, which is what the page reads it as.
        if let (Some(zones), Some(previous_zones)) = (
            node["zones"].as_array_mut(),
            previous_value.and_then(|previous| previous["zones"].as_array()),
        ) {
            for zone in zones {
                if zone["overcommit"] == json!({})
                    && previous_zones
                        .iter()
                        .any(|old| old["overcommit"] == json!({}))
                {
                    zone["overcommit"] = json!([]);
                }
            }
        }
        assert_same(&ours, &node, &format!("case {index}: the snapshot"));
        assert_same(
            &Value::Array(metrics),
            &case["output"]["resourceMetrics"],
            &format!("case {index}: the series"),
        );
    }
    // The fixture reaches every branch the refresh has.
    assert!(with_previous > 100, "{with_previous}");
    assert!(with_forecasts_read > 100, "{with_forecasts_read}");
    assert!(with_mismatches > 100, "{with_mismatches}");
    Ok(())
}

#[test]
fn a_flavor_asks_placement_for_what_node_s_request_did() -> TestResult {
    for (index, case) in section("flavorRequests")?.iter().enumerate() {
        let input = &case["input"];
        let number = |name: &str| input[name].as_f64();
        let specs: Vec<(String, Value)> = case["specs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|pair| Some((pair[0].as_str()?.to_string(), pair[1].clone())))
            .collect();
        let request = flavor_request(&FlavorSize {
            vcpus: number("vcpus"),
            ram_mib: number("ramMib"),
            disk_gib: number("diskGib"),
            ephemeral_gib: number("ephemeralGib"),
            swap_mib: number("swapMib"),
            extra_specs: &specs,
        });
        let resources: Vec<Value> = request
            .resources
            .entries()
            .into_iter()
            .map(|(class, amount)| json!([class, number_value(*amount)]))
            .collect();
        let ours = json!({
            "resources": resources,
            "requiredTraits": request.required_traits,
            "forbiddenTraits": request.forbidden_traits,
        });
        assert_eq!(ours, case["output"], "case {index}: {specs:?}");
    }
    Ok(())
}

#[test]
fn a_resources_query_is_read_as_node_read_it() -> TestResult {
    for case in section("resourceQueries")? {
        let text = case["text"].as_str().unwrap_or_default();
        let parsed: Vec<Value> = parse_resources_query(Some(text))
            .entries()
            .into_iter()
            .map(|(class, amount)| json!([class, number_value(*amount)]))
            .collect();
        assert_eq!(Value::Array(parsed), case["output"], "{text:?}");
    }
    Ok(())
}

#[test]
fn a_forecast_says_what_node_s_said() -> TestResult {
    for (index, case) in section("forecasts")?.iter().enumerate() {
        let samples: Vec<GrowthSample> = case["samples"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|sample| GrowthSample {
                time: sample["time"].as_f64().unwrap_or(f64::NAN),
                value: sample["used"].as_f64().unwrap_or(f64::NAN),
            })
            .collect();
        let forecast = openstack_forecast(
            &samples,
            case["capacity"].as_f64(),
            case["minimumHours"].as_f64(),
        );
        assert_same(
            &serde_json::to_value(forecast)?,
            &case["output"],
            &format!("case {index}"),
        );
    }
    Ok(())
}
