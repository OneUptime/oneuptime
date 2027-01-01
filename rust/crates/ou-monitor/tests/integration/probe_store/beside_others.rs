//! A probe checks the monitors of several projects. What one of them has saved in the steps of its
//! monitors keeps none of the others from being checked.

use super::{
    fixture, monitor, monitor_probe, monitor_status, port_steps, probe, project, MonitorSeed,
    TestResult,
};
use chrono::{Duration, Utc};
use ou_monitor::claimed_monitor::{monitor_for_probe, read_test_steps, ClaimedMonitorRow};
use ou_testkit::or_skip;
use ou_wire::SERDE_JSON_KEY;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use uuid::Uuid;

/// What a probe is handed of steps that somebody saved.
#[derive(Debug, Clone, Copy, PartialEq)]
enum HandedOut {
    /// All of them.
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
            HandedOut::AnEmptyStep,
        ),
        (
            "the key with a text",
            with(json!({ SERDE_JSON_KEY: "[1]" })),
            HandedOut::AnEmptyStep,
        ),
        // PostgreSQL has the shorter name first, which the probe is sent last.
        (
            "the key after another",
            with(json!({ "id": 1, SERDE_JSON_KEY: 5 })),
            HandedOut::AnEmptyStep,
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
        HandedOut::AsSaved => assert_eq!(handed_out, saved, "{name}"),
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
