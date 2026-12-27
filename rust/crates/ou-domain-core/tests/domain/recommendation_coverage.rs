//! Which recommended monitors a project has already, as the Recommendations pages and the
//! baseline alerts ask it. The questions and the monitors are the Dashboard's own: its code
//! writes them to `recommended_monitors.json.gz`
//! (`packages/Common/Tests/Types/Monitor/Recommendation/RustRecommendationCoverageGuard.test.ts`).

use crate::support::*;
use flate2::read::GzDecoder;
use ou_db_pg::UserPermission;
use ou_domain_core::MonitorRecord;
use ou_model_hooks::monitor_fingerprint::step_fingerprint;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::io::Read;

const RECOMMENDED: &[u8] = include_bytes!("../fixtures/recommended_monitors.json.gz");
/// The recommendation that most of these tests ask about.
const HIGH_CPU: &str = "Host:host-high-cpu";
const OPERATIONAL: &str = "26000000-0000-4000-8000-00000000000a";

/// A recommendation: what a page asks about it, and what the Dashboard makes from it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Recommended {
    key: String,
    monitor_type: String,
    fingerprints: Vec<String>,
    monitor_steps: Value,
    /// The steps that earlier versions of OneUptime made from it.
    earlier_steps: Vec<Value>,
}

/// A step that no recommendation has, and the text the Dashboard's code writes of it.
#[derive(Deserialize)]
struct OtherStep {
    what: String,
    step: Value,
    fingerprint: Option<String>,
}

#[derive(Deserialize)]
struct Written {
    recommended: Vec<Recommended>,
    others: Vec<OtherStep>,
}

fn written() -> Res<Written> {
    let mut text = String::new();
    GzDecoder::new(RECOMMENDED).read_to_string(&mut text)?;
    Ok(serde_json::from_str(&text)?)
}

impl Recommended {
    fn high_cpu() -> Res<Self> {
        let mut all = written()?.recommended.into_iter();
        Ok(all.find(|each| each.key == HIGH_CPU).ok_or(HIGH_CPU)?)
    }

    fn question(&self) -> Value {
        json!({
            "key": self.key,
            "monitorType": self.monitor_type,
            "fingerprints": self.fingerprints,
        })
    }

    /// The step the Dashboard makes from it.
    fn step(&self) -> Value {
        self.monitor_steps["value"]["monitorStepsInstanceArray"][0].clone()
    }

    /// A monitor of its type with these steps.
    fn monitor(&self, number: usize, name: &str, steps: &[Value]) -> MonitorRecord {
        MonitorRecord {
            id: id(number),
            project_id: PROJECT.to_string(),
            name: name.to_string(),
            monitor_type: self.monitor_type.clone(),
            current_monitor_status_id: OPERATIONAL.to_string(),
            is_active: true,
            monitor_steps: Some(json!({
                "_type": "MonitorSteps",
                "value": { "monitorStepsInstanceArray": steps },
            })),
            ..MonitorRecord::default()
        }
    }
}

/// The id of the monitor `number` of a test.
fn id(number: usize) -> String {
    format!("27000000-0000-4000-8000-{number:012}")
}

/// The monitor that covers each of the questions that has one, by the question's key.
async fn covered(asked: Call<'_>, questions: &[Value]) -> Res<Map<String, Value>> {
    let reply = asked.json(json!({ "questions": questions })).send().await?;
    reply.assert_ok();
    let covered = reply.json["covered"].as_object();
    Ok(covered.ok_or("no answer")?.clone())
}

fn asking(fx: &Fixture) -> Call<'_> {
    fx.post("/api/monitor/recommendation-coverage")
}

/// The monitor that covers each of these recommendations, as the owner is told, or no text.
async fn covering(fx: &Fixture, recommended: &[Recommended]) -> Res<Vec<String>> {
    let questions: Vec<Value> = recommended.iter().map(Recommended::question).collect();
    let mut answer = Map::new();
    for some in questions.chunks(500) {
        answer.extend(covered(asking(fx).by_owner(), some).await?);
    }
    let monitor = |each: &Recommended| answer.get(&each.key).and_then(Value::as_str);
    let monitors = recommended.iter().map(monitor);
    Ok(monitors
        .map(|id| id.unwrap_or_default().to_string())
        .collect())
}

/// The monitor that covers one recommendation.
async fn monitor_of(fx: &Fixture, recommended: &Recommended) -> Res<String> {
    Ok(covering(fx, std::slice::from_ref(recommended))
        .await?
        .concat())
}

/// Every recommendation for every kind of resource, and every baseline alert for a whole fleet,
/// is known as set up once the Dashboard made its monitor, and not before.
#[tokio::test]
async fn a_monitor_made_from_a_recommendation_covers_it() -> TestResult {
    let fx = Fixture::new()?;
    let recommended = written()?.recommended;
    let before = covering(&fx, &recommended).await?;
    assert!(before.iter().all(String::is_empty), "{before:?}");
    for (number, each) in recommended.iter().enumerate() {
        fx.store.insert_monitor(MonitorRecord {
            monitor_steps: Some(each.monitor_steps.clone()),
            ..each.monitor(number, &each.key, &[])
        });
    }
    let monitors = covering(&fx, &recommended).await?;
    let numbered = recommended.iter().zip(monitors).enumerate();
    let missed: Vec<&str> = numbered
        .filter(|(number, (_, monitor))| *monitor != id(*number))
        .map(|(_, (each, _))| each.key.as_str())
        .collect();
    assert!(missed.is_empty(), "{missed:?}");
    Ok(())
}

/// What an older version made still counts, but what this version makes comes first.
#[tokio::test]
async fn a_monitor_made_by_an_older_version_covers_its_recommendation() -> TestResult {
    let fx = Fixture::new()?;
    let mut recommended = written()?.recommended;
    recommended.retain(|each| !each.earlier_steps.is_empty());
    let versions = recommended.iter().map(|each| each.earlier_steps.len());
    let versions = versions.max().ok_or("no older version made another step")?;
    for version in 0..versions {
        for (number, each) in recommended.iter().enumerate() {
            if let Some(step) = each.earlier_steps.get(version) {
                fx.store
                    .insert_monitor(each.monitor(number, "A", std::slice::from_ref(step)));
            }
        }
        let monitors = covering(&fx, &recommended).await?;
        for (each, monitor) in recommended.iter().zip(monitors) {
            assert!(!monitor.is_empty(), "{} {version}", each.key);
        }
    }
    let first = recommended.len();
    for (number, each) in recommended.iter().enumerate() {
        fx.store
            .insert_monitor(each.monitor(first + number, "Z", &[each.step()]));
    }
    let monitors = covering(&fx, &recommended).await?;
    for (number, (each, monitor)) in recommended.iter().zip(monitors).enumerate() {
        assert_eq!(monitor, id(first + number), "{}", each.key);
    }
    Ok(())
}

/// A monitor that watches another resource or metric, with another filter, threshold or window,
/// does not cover a recommendation. Its names, and what it opens, may be changed.
#[tokio::test]
async fn a_monitor_covers_only_what_watches_for_the_same() -> TestResult {
    let fx = Fixture::new()?;
    let high_cpu = Recommended::high_cpu()?;
    let criteria = "/value/monitorCriteria/value/monitorCriteriaInstanceArray/0/value";
    let watched = "/value/hostMonitor";
    let query = "/value/hostMonitor/metricViewConfig/queryConfigs/0";
    let changes = [
        (true, format!("{criteria}/name"), json!("Too busy")),
        (true, format!("{criteria}/incidents"), json!([])),
        (true, format!("{query}/metricAliasData/title"), json!("CPU")),
        (false, format!("{watched}/hostIdentifier"), json!("web-2")),
        (
            false,
            format!("{watched}/rollingTime"),
            json!("Past 10 Minutes"),
        ),
        (false, format!("{criteria}/filters/0/value"), json!(90)),
        (
            false,
            format!("{criteria}/filters/0/filterType"),
            json!("Less Than"),
        ),
        (
            false,
            format!("{query}/metricQueryData/filterData/metricName"),
            json!("system.memory.utilization"),
        ),
        (
            false,
            format!("{query}/metricQueryData/filterData/attributes/state"),
            json!("idle"),
        ),
    ];
    for (covers, place, value) in changes {
        let mut step = high_cpu.step();
        let there = step.pointer_mut(&place).ok_or_else(|| place.clone())?;
        assert_ne!(*there, value, "{place}");
        *there = value;
        fx.store.insert_monitor(high_cpu.monitor(1, "CPU", &[step]));
        let monitor = if covers { id(1) } else { String::new() };
        assert_eq!(monitor_of(&fx, &high_cpu).await?, monitor, "{place}");
    }
    let step = [high_cpu.step()];
    for elsewhere in [
        MonitorRecord {
            monitor_type: "Metrics".to_string(),
            ..high_cpu.monitor(1, "CPU", &step)
        },
        MonitorRecord {
            project_id: OTHER_PROJECT.to_string(),
            current_monitor_status_id: "26000000-0000-4000-8000-00000000000b".to_string(),
            ..high_cpu.monitor(2, "CPU", &step)
        },
    ] {
        fx.store.insert_monitor(elsewhere);
        assert_eq!(monitor_of(&fx, &high_cpu).await?, "");
    }
    Ok(())
}

/// Any step of a monitor can cover a recommendation. Of several such monitors the first by name
/// is named, an archived one or one that is turned off too.
#[tokio::test]
async fn the_first_monitor_by_name_with_such_a_step_is_named() -> TestResult {
    let fx = Fixture::new()?;
    let high_cpu = Recommended::high_cpu()?;
    let website = json!({
        "_type": "MonitorStep",
        "value": { "monitorDestination": { "_type": "URL", "value": "https://example.com" } },
    });
    let steps = [website.clone(), high_cpu.step()];
    fx.store
        .insert_monitor(high_cpu.monitor(1, "A website", &[website]));
    assert_eq!(monitor_of(&fx, &high_cpu).await?, "");
    fx.store
        .insert_monitor(high_cpu.monitor(2, "Web 3", &steps));
    assert_eq!(monitor_of(&fx, &high_cpu).await?, id(2));
    fx.store.insert_monitor(MonitorRecord {
        is_monitoring_off: true,
        ..high_cpu.monitor(3, "Web 2", &steps)
    });
    assert_eq!(monitor_of(&fx, &high_cpu).await?, id(3));
    fx.store.insert_monitor(MonitorRecord {
        is_archived: true,
        ..high_cpu.monitor(4, "Web 1", &steps)
    });
    assert_eq!(monitor_of(&fx, &high_cpu).await?, id(4));
    fx.store
        .insert_monitor(high_cpu.monitor(5, "Web 4", &steps));
    assert_eq!(monitor_of(&fx, &high_cpu).await?, id(4));
    Ok(())
}

/// A member whose team reads only the monitors with a label is told of those alone.
#[tokio::test]
async fn a_member_limited_to_a_label_is_told_only_of_its_monitors() -> TestResult {
    const PRODUCTION: &str = "28000000-0000-4000-8000-000000000001";
    const STAGING: &str = "28000000-0000-4000-8000-000000000002";
    let fx = Fixture::new()?;
    fx.make_member_rows(vec![
        UserPermission::allow("ProjectMember").with_labels([PRODUCTION])
    ]);
    let high_cpu = Recommended::high_cpu()?;
    let labelled = |number: usize, name: &str, label: &str| MonitorRecord {
        label_ids: vec![label.to_string()],
        ..high_cpu.monitor(number, name, &[high_cpu.step()])
    };
    let questions = [high_cpu.question()];
    fx.store.insert_monitor(labelled(1, "A", STAGING));
    assert!(covered(asking(&fx).by_member(), &questions)
        .await?
        .is_empty());
    fx.store.insert_monitor(labelled(2, "B", PRODUCTION));
    let told = covered(asking(&fx).by_member(), &questions).await?;
    assert_eq!(told[HIGH_CPU], json!(id(2)));
    assert_eq!(monitor_of(&fx, &high_cpu).await?, id(1));
    Ok(())
}

/// A service's page lists the alert on failed units or on stopped Windows services, and a cluster's
/// Events page the one on its warnings, once the Dashboard made them from the recommendation; those
/// of another host or cluster do not, nor that of a service the alert leaves out by its name.
#[tokio::test]
async fn a_page_finds_the_monitor_made_from_a_recommendation() -> TestResult {
    let fx = Fixture::new()?;
    for (number, each) in written()?.recommended.iter().enumerate() {
        if !each.key.starts_with("fleet ") {
            fx.store
                .insert_monitor(each.monitor(number, &each.key, &[each.step()]));
        }
    }
    let unit_on = |host: &str| {
        json!({
            "kind": "SystemdUnit",
            "serviceName": "nginx.service",
            "hostId": id(0),
            "hostIdentifier": host,
        })
    };
    let windows_service = |name: &str| {
        json!({
            "kind": "WindowsService",
            "serviceName": name,
            "startupMode": "auto_start",
            "hostId": id(0),
            "hostIdentifier": r#"Host "Zürich\1""#,
        })
    };
    let cluster = |name: &str| json!({ "clusterIdentifier": name });
    let services = "/api/monitor/host-service-monitors";
    let warnings = "/api/monitor/kubernetes-warning-events-monitors";
    for (path, question, listed) in [
        (
            services,
            unit_on(r#"Host "Zürich\1""#),
            json!(["Host:host-systemd-unit-failed"]),
        ),
        (services, unit_on("web-2"), json!([])),
        (
            services,
            windows_service("Spooler"),
            json!(["Host:host-windows-service-stopped"]),
        ),
        (services, windows_service("sppsvc"), json!([])),
        (
            warnings,
            cluster(r#"Kubernetes "Zürich\1""#),
            json!(["Kubernetes:k8s-warning-events"]),
        ),
        (warnings, cluster("prod-eu"), json!([])),
    ] {
        let reply = fx.post(path).by_owner().json(question).send().await?;
        reply.assert_ok();
        let found = reply.json["matches"].as_array();
        let found = found.or(reply.json["monitors"].as_array());
        let names: Vec<&Value> = found
            .ok_or("no answer")?
            .iter()
            .map(|each| each.pointer("/monitor/name").unwrap_or(&each["name"]))
            .collect();
        assert_eq!(json!(names), listed, "{path}");
    }
    Ok(())
}

/// A step that no recommendation has, as somebody may write one through the API, reads as the
/// Dashboard's code reads it.
#[test]
fn any_step_reads_as_the_dashboard_reads_it() -> TestResult {
    let others = written()?.others;
    assert!(!others.is_empty());
    for other in others {
        assert_eq!(
            step_fingerprint(&other.step),
            other.fingerprint,
            "{}",
            other.what
        );
    }
    Ok(())
}
