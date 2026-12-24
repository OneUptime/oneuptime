//! The share of a function that a Profiles monitor judges: it adds up the values of samples, so it
//! is read from profiles of one unit, whichever kinds of profile the monitor reads.

use crate::anomalies::Project;
use chrono::Duration as ChronoDuration;
use ou_monitor::criteria_types::monitor_type;
use serde_json::json;
use std::error::Error;
use uuid::Uuid;

/// `render` takes 60% of the CPU time of a host and 1% of its heap, whose bytes are a thousand
/// times as many as the nanoseconds. Another host sends more samples than both.
#[tokio::test]
async fn a_share_is_of_the_unit_with_the_most_samples_whatever_is_read(
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let tables = [
        "ProfileItemV3",
        "ProfileSampleItemV3",
        "ProfileStackV1",
        "MonitorLogV4",
    ];
    let Some(project) = Project::with_tables(&tables).await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let at = project.now - ChronoDuration::seconds(90);
    let (mut profiles, mut samples) = (Vec::new(), Vec::new());
    for (host, profile_type, unit, stacks) in [
        (
            "web",
            "cpu",
            "nanoseconds",
            vec![("render", 600), ("parse", 300), ("idle", 100)],
        ),
        (
            "web",
            "inuse_space",
            "bytes",
            vec![("load", 990_000), ("render", 10_000)],
        ),
        ("build", "samples", "count", vec![("link", 1); 9]),
    ] {
        let profile_id = Uuid::new_v4().to_string();
        let profile = json!({
            "profileId": profile_id, "profileType": profile_type, "unit": unit,
            "sampleCount": stacks.len(), "entityKeys": [host],
        });
        profiles.push(project.row(service, "startTime", at, profile));
        for (function, value) in stacks {
            let sample = json!({
                "profileId": profile_id, "profileType": profile_type, "value": value,
                "stacktrace": [format!("{function}@app.js:12"), "main@app.js:3"],
            });
            samples.push(project.row(service, "time", at, sample));
        }
    }
    project.insert("ProfileItemV3", &profiles).await?;
    project.insert("ProfileSampleItemV3", &samples).await?;

    let of_cpu = (60.0, 3, vec!["cpu"]);
    for (kinds, (share, count, read), left_out) in [
        // Every kind of profile.
        (json!({}), of_cpu.clone(), vec!["inuse_space"]),
        // A text that the names of both have.
        (
            json!({ "profileType": "U" }),
            of_cpu.clone(),
            vec!["inuse_space"],
        ),
        (
            json!({ "profileTypes": ["cpu", "inuse_space"] }),
            of_cpu.clone(),
            vec!["inuse_space"],
        ),
        // The samples of the other host are none of what the monitor reads.
        (
            json!({ "profileTypes": ["cpu", "samples"] }),
            of_cpu,
            vec![],
        ),
        (
            json!({ "profileTypes": ["inuse_space"] }),
            (1.0, 2, vec!["inuse_space"]),
            vec![],
        ),
    ] {
        let mut step = json!({
            "lastXSecondsOfProfiles": 300, "entityKeys": ["web"], "functionName": "Render",
        });
        if let (Some(step), Some(kinds)) = (step.as_object_mut(), kinds.as_object()) {
            step.extend(kinds.clone());
        }
        let half = json!({
            "checkOn": "Function Share (in %)", "filterType": "Greater Than", "value": 50,
        });
        let settings = ("profileMonitor", step);
        let monitor = project
            .monitor(monitor_type::PROFILES, settings, half)
            .await?;
        let opened = project.incidents_opened(monitor, project.now).await?;
        assert_eq!(opened, usize::from(share > 50.0), "{kinds}");
        let check = project.log_of_check(monitor, project.now).await?;
        let judged = &check["functionShare"];
        assert_eq!(judged["sharePercent"].as_f64(), Some(share), "{kinds}");
        assert_eq!(judged["windowSampleCount"], count, "{kinds}");
        assert_eq!(judged["profileTypes"], json!(read), "{kinds}");
        assert_eq!(judged["leftOutProfileTypes"], json!(left_out), "{kinds}");
    }

    let reasons: Vec<String> =
        sqlx::query_scalar(r#"SELECT COALESCE("rootCause", '') FROM "Incident""#)
            .fetch_all(&project.pool)
            .await?;
    assert_eq!(reasons.len(), 4);
    let found = "CPU time - Function Share (in %) was 60, above the 50 threshold.";
    for reason in reasons {
        assert!(reason.contains(found), "{reason}");
    }
    Ok(())
}
