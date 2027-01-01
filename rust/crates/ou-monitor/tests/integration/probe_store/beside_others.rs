//! A probe checks the monitors of several projects. What one of them has saved in the steps of its
//! monitors keeps none of the others from being checked.

use super::{
    fixture, monitor, monitor_probe, monitor_status, port_steps, probe, project, MonitorSeed,
    TestResult,
};
use chrono::{Duration, Utc};
use ou_monitor::claimed_monitor::{monitor_for_probe, read_test_steps, ClaimedMonitorRow};
use ou_runtime::testing::OtherWork;
use ou_testkit::or_skip;
use ou_wire::{storable_json, SERDE_JSON_KEY};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use uuid::Uuid;

/// What a probe is handed of steps that somebody saved.
#[derive(Debug, Clone, Copy, PartialEq)]
enum HandedOut {
    /// All of them, the key that serde_json keeps for itself without its `$`.
    AsSaved,
    /// A step that measures nothing: with what was saved in it, no probe could read the answer.
    AnEmptyStep,
    /// None: they are not to be read here either.
    None,
}

/// What was saved in steps, the steps with it, and what a probe is handed of them.
type Saved = (&'static str, Value, HandedOut);

fn saved_steps() -> Result<Vec<Saved>, Box<dyn Error>> {
    let ordinary = port_steps()?;
    let with = |note: Value| {
        let mut steps = ordinary.clone();
        steps["value"]["monitorStepsInstanceArray"][0]["value"]["note"] = note;
        steps
    };
    // What a step says is the sixth level of the steps it is one of.
    let down_to = |level: usize| with((6..level).fold(json!([]), |inner, _| json!([inner])));
    Ok(vec![
        (
            "the key",
            with(json!({ SERDE_JSON_KEY: 5 })),
            HandedOut::AsSaved,
        ),
        (
            "the key with a text",
            with(json!({ SERDE_JSON_KEY: "[1]" })),
            HandedOut::AsSaved,
        ),
        // PostgreSQL has the shorter name first, which the probe is sent last.
        (
            "the key after another",
            with(json!({ "id": 1, SERDE_JSON_KEY: 5 })),
            HandedOut::AsSaved,
        ),
        ("125 levels", down_to(125), HandedOut::AnEmptyStep),
        ("124 levels", down_to(124), HandedOut::AsSaved),
        ("too large a number", with(json!("1e400")), HandedOut::None),
        ("nothing else", ordinary.clone(), HandedOut::AsSaved),
    ])
}

/// Makes a number of the text that [`saved_steps`] has for it, as an `UPDATE` by hand can: nothing
/// here that reads JSON has room for it.
async fn write_the_number(pool: &PgPool, table: &str) -> Result<(), sqlx::Error> {
    let place = "{value,monitorStepsInstanceArray,0,value,note}";
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{table}" SET "monitorSteps" = jsonb_set("monitorSteps", '{place}', '1e400')
           WHERE "monitorSteps" #>> '{place}' = '1e400'"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

/// That a probe of any release can read its answer with these in it, and is handed of the steps
/// `saved` what it is to be.
fn assert_handed_out(handed_out: &Value, (name, saved, expected): (&str, &Value, HandedOut)) {
    match expected {
        HandedOut::AsSaved => assert_eq!(handed_out, &*storable_json(saved), "{name}"),
        HandedOut::None => assert_eq!(handed_out, &Value::Null, "{name}"),
        HandedOut::AnEmptyStep => {
            let mut step = handed_out["value"]["monitorStepsInstanceArray"][0]["value"].clone();
            assert!(step["id"].take().is_string(), "{name}");
            let nothing = json!({
                "id": null, "requestType": "GET",
                "monitorCriteria": {
                    "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [] },
                },
            });
            assert_eq!(step, nothing, "{name}");
        }
    }
}

/// What the probe is sent, read as a probe of any release reads it.
fn read_by_a_probe(items: &[Value]) -> TestResult {
    let sent = json!({ "data": items });
    let read: Value = serde_json::from_str(&sent.to_string())?;
    assert_eq!(read, sent);
    Ok(())
}

#[tokio::test]
async fn steps_that_cannot_be_read_keep_no_other_monitor_from_its_check() -> TestResult {
    let fx = or_skip!(fixture().await?);
    let pool = &fx.pool;
    let probe_id = probe(pool, "k", "P", true).await?;
    let mut monitors = Vec::new();
    for (name, steps, handed_out) in saved_steps()? {
        // Each is another project's.
        let project_id = project(pool, Uuid::new_v4()).await?;
        let seed = MonitorSeed {
            id: Uuid::new_v4(),
            project_id,
            status_id: monitor_status(pool, project_id).await?,
            monitor_type: "Port",
            interval: None,
            steps: steps.clone(),
        };
        let id = monitor(pool, seed).await?;
        let due = Utc::now() - Duration::minutes(1);
        monitor_probe(pool, project_id, probe_id, id, Some(due)).await?;
        let for_probe = monitor_for_probe(&ClaimedMonitorRow {
            monitor_id: id.to_string(),
            monitor_type: Some("Port".to_string()),
            monitor_steps: Some(steps),
            ..ClaimedMonitorRow::default()
        });
        monitors.push((name, id, for_probe["monitorSteps"].clone(), handed_out));
    }
    write_the_number(pool, "Monitor").await?;

    // Once from the steps as they were saved, and once from those that are kept since.
    for _ in 0..2 {
        let claim = fx
            .store
            .claim_monitors(&probe_id.to_string(), 100, None)
            .await?;
        read_by_a_probe(&claim.monitors)?;
        assert_eq!(claim.monitors.len(), monitors.len());
        for (name, id, steps, expected) in &monitors {
            let mut handed_out = claim.monitors.iter();
            let handed_out = handed_out.find(|monitor| monitor["_id"] == json!(id));
            let handed_out = &handed_out.ok_or(*name)?["monitorSteps"];
            assert_handed_out(handed_out, (name, steps, *expected));
        }
        sqlx::query(r#"UPDATE "MonitorProbe" SET "nextPingAt" = now() - interval '1 minute'"#)
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// A secret and a device bring more into steps than was saved in them.
#[tokio::test]
async fn what_is_filled_in_keeps_no_other_monitor_from_its_check() -> TestResult {
    let fx = or_skip!(fixture().await?);
    let pool = &fx.pool;
    let probe_id = probe(pool, "k", "P", true).await?;
    let step_with = |field: &str, value: Value| {
        let mut steps = port_steps()?;
        steps["value"]["monitorStepsInstanceArray"][0]["value"][field] = value;
        Ok::<Value, Box<dyn Error>>(steps)
    };
    let script = format!("getTotpCode('{SERDE_JSON_KEY}')");
    let of_a_device = |id: Uuid| json!({ "networkDeviceId": id });
    let (silent, answering) = (Uuid::new_v4(), Uuid::new_v4());
    let header = json!({ "{{monitorSecrets.name}}": "1" });
    let mut monitors = Vec::new();
    for (name, monitor_type, steps, secret) in [
        (
            "a header's name",
            "API",
            step_with("requestHeaders", header.clone())?,
            Some(("name", SERDE_JSON_KEY, "Text")),
        ),
        (
            "a code's name",
            "Custom JavaScript Code",
            step_with("customCode", json!(script))?,
            Some((SERDE_JSON_KEY, "JBSWY3DPEHPK3PXP", "TOTP")),
        ),
        (
            "a device that cannot be read",
            "Network Device",
            step_with("networkDeviceMonitor", of_a_device(silent))?,
            None,
        ),
        (
            "a device",
            "Network Device",
            step_with("networkDeviceMonitor", of_a_device(answering))?,
            None,
        ),
        (
            "a header",
            "API",
            step_with("requestHeaders", header)?,
            Some(("name", "x-key", "Text")),
        ),
    ] {
        let project_id = project(pool, Uuid::new_v4()).await?;
        let seed = MonitorSeed {
            id: Uuid::new_v4(),
            project_id,
            status_id: monitor_status(pool, project_id).await?,
            monitor_type,
            interval: None,
            steps: steps.clone(),
        };
        let id = monitor(pool, seed).await?;
        let due = Utc::now() - Duration::minutes(1);
        monitor_probe(pool, project_id, probe_id, id, Some(due)).await?;
        if let Some((name, value, kind)) = secret {
            sqlx::query(
                r#"INSERT INTO "MonitorSecret" ("version", "projectId", "name", "secretValue",
                     "secretType", "monitorAccess")
                   VALUES (1, $1, $2, $3, $4, 'All Monitors')"#,
            )
            .bind(project_id)
            .bind(name)
            .bind(value)
            .bind(kind)
            .execute(pool)
            .await?;
        }
        for (device, login) in [(silent, r#"{"username": 1e400}"#), (answering, "{}")] {
            if steps.to_string().contains(&device.to_string()) {
                sqlx::query(
                    r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug",
                         "hostname", "snmpVersion", "snmpCommunityString", "snmpV3Auth")
                       VALUES ($1, 1, $2, 'Switch', $1::text, '10.20.0.1', 'v2c', 'read', $3::jsonb)"#,
                )
                .bind(device)
                .bind(project_id)
                .bind(login)
                .execute(pool)
                .await?;
            }
        }
        monitors.push((name, id));
    }

    let claim = fx
        .store
        .claim_monitors(&probe_id.to_string(), 100, None)
        .await?;
    read_by_a_probe(&claim.monitors)?;
    let mut handed_out = Vec::new();
    for (name, id) in &monitors {
        let monitor = claim.monitors.iter().find(|one| one["_id"] == json!(id));
        let steps = monitor.ok_or(*name)?["monitorSteps"].clone();
        handed_out.push((*name, steps));
    }
    let [header_name, code_name, silent, answering, filled_in] = &handed_out[..] else {
        return Err("five monitors".into());
    };
    for (name, steps) in [header_name, code_name] {
        assert_handed_out(steps, (name, &Value::Null, HandedOut::AnEmptyStep));
    }
    let step = |steps: &Value| steps["value"]["monitorStepsInstanceArray"][0]["value"].clone();
    assert_eq!(step(&silent.1)["snmpMonitor"]["hostname"], Value::Null);
    assert_eq!(step(&answering.1)["snmpMonitor"]["hostname"], "10.20.0.1");
    assert_eq!(
        step(&filled_in.1)["requestHeaders"],
        json!({ "x-key": "1" })
    );
    Ok(())
}

#[tokio::test]
async fn a_test_that_cannot_be_read_keeps_no_other_from_being_run() -> TestResult {
    let fx = or_skip!(fixture().await?);
    let pool = &fx.pool;
    let probe_id = probe(pool, "k", "P", true).await?;
    let mut tests = Vec::new();
    for (name, steps, handed_out) in saved_steps()? {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorTest" ("_id", "version", "projectId", "monitorType", "probeId",
                 "monitorSteps", "isInQueue")
               VALUES ($1, 1, $2, 'Port', $3, $4, true)"#,
        )
        .bind(id)
        .bind(project(pool, Uuid::new_v4()).await?)
        .bind(probe_id)
        .bind(&steps)
        .execute(pool)
        .await?;
        if handed_out != HandedOut::None {
            tests.push((name, id, read_test_steps(&steps), handed_out));
        }
    }
    write_the_number(pool, "MonitorTest").await?;

    let claimed = fx
        .store
        .claim_monitor_tests(&probe_id.to_string(), 100)
        .await?;
    read_by_a_probe(&claimed)?;
    assert_eq!(claimed.len(), tests.len());
    for (name, id, steps, expected) in &tests {
        let handed_out = claimed.iter().find(|test| test["_id"] == json!(id));
        let handed_out = &handed_out.ok_or(*name)?["monitorSteps"];
        assert_handed_out(handed_out, (name, steps, *expected));
    }
    Ok(())
}

/// Steps of a website that is healthy on one status code only, which its criteria name as `code`.
fn healthy_on(code: &str, online: Uuid) -> Value {
    let criteria = |filter_type: &str, status: Uuid| {
        json!({ "_type": "MonitorCriteriaInstance", "value": {
            "filterCondition": "Any",
            "filters": [{
                "checkOn": "Response Status Code", "filterType": filter_type, "value": code,
            }],
            "changeMonitorStatus": true, "monitorStatusId": status,
        } })
    };
    let all = json!([
        criteria("Equal To", online),
        criteria("Not Equal To", Uuid::new_v4())
    ]);
    json!({ "_type": "MonitorSteps", "value": {
        "defaultMonitorStatusId": online,
        "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
            "id": "a", "requestType": "GET",
            "monitorDestination": { "_type": "URL", "value": "https://example.com" },
            "monitorCriteria": {
                "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": all },
            },
        } }],
    } })
}

/// A claim reads criteria for a limited time. A monitor that it has none left for is handed out
/// with hints that hold for any criteria, until a later claim makes its own.
#[tokio::test]
async fn hints_there_was_no_time_for_are_made_by_a_later_claim() -> TestResult {
    let fx = or_skip!(fixture().await?);
    let pool = &fx.pool;
    let probe_id = probe(pool, "k", "P", true).await?;
    let project_id = project(pool, Uuid::new_v4()).await?;
    let status_id = monitor_status(pool, project_id).await?;
    let seed = MonitorSeed {
        id: Uuid::new_v4(),
        project_id,
        status_id,
        monitor_type: "Website",
        interval: None,
        steps: healthy_on("404", status_id),
    };
    let id = monitor(pool, seed).await?;
    monitor_probe(pool, project_id, probe_id, id, None).await?;
    let without_time = fx.store.clone();
    let without_time = without_time.with_criteria_read_for(std::time::Duration::ZERO);
    for (store, healthy_codes, retries_slow_ones, are_kept) in [
        (&without_time, json!([]), true, false),
        (&fx.store, json!([[404, 404]]), false, true),
        (&without_time, json!([[404, 404]]), false, true),
    ] {
        let due = r#"UPDATE "MonitorProbe" SET "nextPingAt" = now() - interval '1 minute'"#;
        sqlx::query(due).execute(pool).await?;
        let claim = store
            .claim_monitors(&probe_id.to_string(), 100, None)
            .await?;
        let steps = &claim.monitors.first().ok_or("no monitor")?["monitorSteps"]["value"];
        let step = &steps["monitorStepsInstanceArray"][0]["value"];
        assert_eq!(step["useHeadRequest"], false);
        assert_eq!(step["healthyErrorStatusCodes"], healthy_codes);
        assert_eq!(step["retrySlowResponses"], retries_slow_ones);
        let criteria = &step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"];
        assert_eq!(criteria, &json!([]));
        let kept: bool = sqlx::query_scalar(
            r#"SELECT "probeMonitorSteps" IS NOT NULL FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(pool)
        .await?;
        assert_eq!(kept, are_kept);
    }
    Ok(())
}

/// The hints for a probe were made by reading every criteria again for each of four hundred status
/// codes, in one go, while the monitors of everybody else waited.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn long_criteria_of_one_project_hold_up_no_other() -> TestResult {
    let fx = or_skip!(fixture().await?);
    let pool = &fx.pool;
    let probe_id = probe(pool, "k", "P", true).await?;
    let code = format!("{:0>20000}", 404);
    let (long, other) = (Uuid::new_v4(), Uuid::new_v4());
    for (project_id, code, monitors) in [(long, code.as_str(), 10), (other, "404", 1)] {
        project(pool, project_id).await?;
        let status_id = monitor_status(pool, project_id).await?;
        for _ in 0..monitors {
            let seed = MonitorSeed {
                id: Uuid::new_v4(),
                project_id,
                status_id,
                monitor_type: "Website",
                interval: None,
                steps: healthy_on(code, status_id),
            };
            let id = monitor(pool, seed).await?;
            let due = Utc::now() - Duration::minutes(monitors);
            monitor_probe(pool, project_id, probe_id, id, Some(due)).await?;
        }
    }

    let store = fx.store.clone();
    let (claim, longest_wait) = tokio::spawn(async move {
        let others = OtherWork::begin();
        tokio::task::yield_now().await;
        others.longest_wait();
        let claim = store.claim_monitors(&probe_id.to_string(), 100, None).await;
        (claim, others.longest_wait())
    })
    .await?;
    let claim = claim?;
    assert_eq!(claim.monitors.len(), 11);
    for monitor in &claim.monitors {
        let step = &monitor["monitorSteps"]["value"]["monitorStepsInstanceArray"][0]["value"];
        let hints = [
            "useHeadRequest",
            "healthyErrorStatusCodes",
            "retrySlowResponses",
        ];
        assert_eq!(
            hints.map(|hint| step[hint].clone()),
            [json!(false), json!([[404, 404]]), json!(false)],
            "{}",
            monitor["projectId"]
        );
    }
    assert!(
        longest_wait < std::time::Duration::from_millis(500),
        "others waited for {longest_wait:?}"
    );
    Ok(())
}
