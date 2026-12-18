//! The usage refresh beside what Node's own refresh answered: `tests/fixtures/node_refresh.json.gz`
//! was written by running `OpenStackUsageRefresh.refresh` of the Node server (`9d77202ce4e`) as
//! `OpenStack:RefreshUsage` ran it, with every read and write it makes stubbed, on timelines of
//! readings of 30 random clouds: every quarter of an hour, across midnights and month ends, after
//! silences of hours and days, and daily for weeks, so a month's days are there to compare against.
//! Each reading read what the ones before it wrote, kept as Postgres's jsonb keeps it.
//!
//! Each reading is replayed in Node's order: the reads it made (every call is in the fixture, with
//! what it was answered, in order), then what it wrote, the snapshot it kept, the projects the
//! budgets read, and whether it went on to remove old rows. A reading that failed to read the
//! comparison or the waste carries the last snapshot's on, as Node did.

mod common;

use chrono::{DateTime, Utc};
use common::{at, differences, fixture, resource_rows, text, waste_rows, TestResult};
use ou_openstack::capacity::InstancesOnHost;
use ou_openstack::capacity_refresh::CapacityRows;
use ou_openstack::js::iso;
use ou_openstack::price_list::read_price_list_text;
use ou_openstack::spend::read_rated_by_period_text;
use ou_openstack::usage::UsageRows;
use ou_openstack::usage_refresh::{
    comparison_of, comparison_on_failure, comparison_step, day_quantities, deletes_old_rows,
    months_to_read, read_spend_snapshot, refresh_reading, reused_waste, waste_on_failure,
    ComparisonStep, RefreshInputs, UsageDomainRow, UsagePeriodRow, UsageProjectRow,
};
use ou_openstack::waste::read_waste;
use serde_json::{json, Value};

const NODE: &[u8] = include_bytes!("fixtures/node_refresh.json.gz");

type Error = Box<dyn std::error::Error>;

/// Node's calls of one reading, taken in order.
struct Calls<'a> {
    calls: &'a [Value],
    at: usize,
}

impl<'a> Calls<'a> {
    /// The next call, which must be of `kind`.
    fn next(&mut self, kind: &str) -> Result<&'a Value, Error> {
        let call = self
            .calls
            .get(self.at)
            .ok_or_else(|| format!("Node made no call of {kind} here"))?;
        if call[0] != json!(kind) {
            return Err(format!("this reads {kind} where Node called {}", call[0]).into());
        }
        self.at += 1;
        Ok(call)
    }

    /// The next call, a read of `period`'s rows; `None` where it failed.
    fn period(&mut self, period: &str) -> Result<Option<Vec<UsagePeriodRow>>, Error> {
        let call = self.next("period")?;
        if call[1] != json!(period) {
            return Err(format!("this reads {period} where Node read {}", call[1]).into());
        }
        if call[2] == json!("throws") {
            return Ok(None);
        }
        call[2]
            .as_array()
            .ok_or("rows")?
            .iter()
            .map(|row| -> Result<UsagePeriodRow, Error> {
                Ok(UsagePeriodRow {
                    open_stack_project_id: text(&row["openStackProjectId"]).unwrap_or_default(),
                    name: text(&row["name"]),
                    domain_id: text(&row["domainId"]),
                    domain_name: text(&row["domainName"]),
                    quantities: serde_json::from_str(row["quantities"].as_str().ok_or("text")?)?,
                })
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some)
    }

    /// The next call, a read the waste rules make; `None` where it failed.
    fn waste(&mut self, kind: &str) -> Result<Option<&'a Value>, Error> {
        let call = self.next(kind)?;
        Ok((call[1] != json!("throws")).then_some(&call[1]))
    }
}

fn optional_at(value: &Value) -> Result<Option<DateTime<Utc>>, Error> {
    match value {
        Value::Null => Ok(None),
        value => at(value).map(Some),
    }
}

/// `getComparison`, with Node's reads.
fn comparison(
    calls: &mut Calls<'_>,
    previous: Option<&Value>,
    price_list: Option<&ou_openstack::price_list::PriceList>,
    now: DateTime<Utc>,
) -> Result<Value, Error> {
    let days = match comparison_step(previous, price_list, now) {
        ComparisonStep::NoFullDay => return Ok(Value::Null),
        ComparisonStep::Reuse(comparison) => return Ok(comparison),
        ComparisonStep::Read(days) => days,
    };
    let Some(last_month) = calls.period(&days.last_month_through_day)? else {
        return Ok(comparison_on_failure(previous));
    };
    let Some(last_month) = day_quantities(&last_month) else {
        return Ok(Value::Null);
    };
    let Some(this_month) = calls.period(&days.through_day)? else {
        return Ok(comparison_on_failure(previous));
    };
    let Some(this_month) = day_quantities(&this_month) else {
        return Ok(Value::Null);
    };
    Ok(serde_json::to_value(comparison_of(
        &days,
        &this_month,
        &last_month,
        price_list,
    ))?)
}

/// `getWaste`, with Node's reads.
fn waste(
    calls: &mut Calls<'_>,
    previous: Option<&Value>,
    usage_rows: &UsageRows,
    price_list: Option<&ou_openstack::price_list::PriceList>,
    now: DateTime<Utc>,
) -> Result<(Value, Value), Error> {
    if let Some(kept) = reused_waste(previous, now) {
        return Ok(kept);
    }
    let Some(rows) = calls.waste("wasteRows")? else {
        return Ok(waste_on_failure(previous));
    };
    let Some(capacity) = calls.waste("capacityRows")? else {
        return Ok(waste_on_failure(previous));
    };
    let Some(instances) = calls.waste("instances")? else {
        return Ok(waste_on_failure(previous));
    };
    let capacity = CapacityRows {
        hypervisors: resource_rows(&capacity["hypervisors"])?,
        flavors: resource_rows(&capacity["flavors"])?,
        ..CapacityRows::default()
    };
    let instances: Option<Vec<InstancesOnHost>> = serde_json::from_value(instances.clone())?;
    let findings = read_waste(
        &waste_rows(rows),
        &capacity,
        instances.as_deref(),
        usage_rows,
        price_list,
        now,
    );
    Ok((serde_json::to_value(findings)?, json!(iso(now))))
}

/// One reading replayed; the snapshot it kept, when it was saved.
fn replay(
    step: &Value,
    previous: Option<&Value>,
    found: &mut Vec<String>,
) -> Result<Option<Value>, Error> {
    let now = at(&step["now"])?;
    let last_read_at = optional_at(&step["lastReadAt"])?;
    let price_list = read_price_list_text(step["priceListText"].as_str().ok_or("a price list")?);
    let previous = read_spend_snapshot(previous);
    let usage_rows: UsageRows = serde_json::from_value(step["usageRows"].clone())?;
    let projects: Vec<UsageProjectRow> = step["named"]["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| UsageProjectRow {
            open_stack_project_id: text(&row["openStackProjectId"]).unwrap_or_default(),
            name: text(&row["name"]),
            domain_id: text(&row["domainId"]),
            rated: read_rated_by_period_text(row["rated"].as_str()),
        })
        .collect();
    let domains: Vec<UsageDomainRow> = step["named"]["domains"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| UsageDomainRow {
            domain_id: text(&row["domainId"]).unwrap_or_default(),
            name: text(&row["name"]),
        })
        .collect();

    let mut calls = Calls {
        calls: step["calls"].as_array().ok_or("calls")?,
        at: 0,
    };
    calls.next("usageRows")?;
    calls.next("projects")?;
    let mut stored = Vec::new();
    for month in months_to_read(last_read_at, now) {
        let rows = calls.period(&month)?.ok_or("a month's rows that failed")?;
        stored.push((month, rows));
    }
    let comparison = comparison(&mut calls, previous, price_list.as_ref(), now)?;
    let waste = waste(&mut calls, previous, &usage_rows, price_list.as_ref(), now)?;

    let reading = refresh_reading(&RefreshInputs {
        last_read_at,
        previous,
        price_list: price_list.as_ref(),
        now,
        usage_rows: &usage_rows,
        projects: &projects,
        domains: &domains,
        stored: &stored,
        comparison,
        waste,
    });

    let save = &calls.next("save")?[1];
    differences(
        &serde_json::to_value(&reading.writes)?,
        &save["rows"],
        "rows",
        found,
    );
    differences(&reading.snapshot, &save["snapshot"], "snapshot", found);
    let read_at = json!(iso(now));
    let last = last_read_at.map_or(Value::Null, |last| json!(iso(last)));
    differences(&read_at, &save["readAt"], "readAt", found);
    differences(&last, &save["lastReadAt"], "lastReadAt", found);

    let saved = step["saved"] == json!(true);
    if saved && deletes_old_rows(last_read_at, now) {
        calls.next("delete")?;
    }
    if calls.at != calls.calls.len() {
        found.push(format!("Node went on to call {}", calls.calls[calls.at][0]));
    }
    let result = &step["result"];
    differences(
        &serde_json::to_value(&reading.projects)?,
        &result["projects"],
        "projects",
        found,
    );
    if result["rowsWritten"] != json!(reading.writes.len()) || result["wasSaved"] != json!(saved) {
        found.push(format!(
            "rowsWritten {} wasSaved {saved} where Node said {result}",
            reading.writes.len()
        ));
    }
    Ok(saved.then(|| save["snapshot"].clone()))
}

#[test]
fn every_reading_writes_and_keeps_what_node_did() -> TestResult {
    let node = fixture(NODE)?;
    let timelines = node["timelines"].as_array().cloned().unwrap_or_default();
    let mut failures = Vec::new();
    let mut readings = 0;
    let mut rows = 0;
    for (index, timeline) in timelines.iter().enumerate() {
        let steps = timeline["steps"].as_array().cloned().unwrap_or_default();
        let mut previous: Option<Value> =
            steps.first().and_then(|step| step.get("previous")).cloned();
        for (number, step) in steps.iter().enumerate() {
            let mut found = Vec::new();
            match replay(step, previous.as_ref(), &mut found) {
                Ok(saved) => {
                    if let Some(snapshot) = saved {
                        previous = Some(snapshot);
                    }
                }
                Err(error) => found.push(error.to_string()),
            }
            readings += 1;
            rows += step["result"]["rowsWritten"].as_u64().unwrap_or(0);
            if !found.is_empty() {
                failures.push(format!(
                    "timeline {index}, reading {number}: {}",
                    found.join("\n  ")
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(
        readings > 800 && rows > 3_000,
        "{readings} readings, {rows} rows"
    );
    Ok(())
}
