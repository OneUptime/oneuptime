//! A pod that has finished, as those of a CronJob do, holds nothing of what it requested, and the
//! cluster reports it until somebody deletes it (#17732).

use crate::anomalies::{unusual, Project};
use chrono::{DateTime, Duration as ChronoDuration, Timelike, Utc};
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

/// Phases, as `k8s.pod.phase` numbers them.
const RUNNING: f64 = 2.0;
const SUCCEEDED: f64 = 3.0;
const FAILED: f64 = 4.0;

const REQUESTED: &str = "k8s.container.cpu_request";
const PHASE: &str = "k8s.pod.phase";

/// A pod of the cluster `place.0`, in the namespace `place.1`.
struct Pod<'a> {
    place: (&'a str, &'a str),
    uid: String,
    cpu: f64,
    phase: f64,
}

impl Pod<'_> {
    /// What the cluster reports of it at a time.
    fn rows(&self, project: &Project, at: DateTime<Utc>) -> [Value; 2] {
        [(REQUESTED, self.cpu), (PHASE, self.phase)].map(|(metric, value)| {
            let fields = json!({
                "name": metric,
                "metricPointType": "Gauge",
                "value": value,
                "attributes": {
                    "resource.k8s.cluster.name": self.place.0,
                    "resource.k8s.namespace.name": self.place.1,
                    "resource.k8s.pod.uid": self.uid,
                },
            });
            project.row(Uuid::nil(), "time", at, fields)
        })
    }
}

/// A step that adds up what the pods of a cluster have requested, or those of one namespace.
fn requested_in(cluster: &str, namespace: Option<&str>) -> (&'static str, Value) {
    let config = json!({
        "clusterIdentifier": cluster,
        "resourceFilters": { "namespace": namespace },
        "rollingTime": "Past 5 Minutes",
        "metricViewConfig": {
            "queryConfigs": [{
                "metricAliasData": { "metricVariable": "a" },
                "metricQueryData": {
                    "filterData": { "metricName": REQUESTED, "aggegationType": "Sum" }
                }
            }]
        }
    });
    ("kubernetesMonitor", config)
}

#[tokio::test]
async fn finished_pods_do_not_count_however_many_they_are() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let (jobs, shop) = (("production", "jobs"), ("production", "shop"));
    let pod = |place, uid: &str, cpu, phase| Pod {
        place,
        uid: uid.to_string(),
        cpu,
        phase,
    };
    let mut pods = vec![
        pod(jobs, "scheduler", 2.0, RUNNING),
        pod(shop, "web", 40.0, RUNNING),
        pod(shop, "migration", 8.0, SUCCEEDED),
    ];
    pods.extend((0..5_010).map(|number| {
        let phase = if number % 2 == 0 { SUCCEEDED } else { FAILED };
        pod(jobs, &format!("job-{number}"), 1.0, phase)
    }));
    let at = project.now - ChronoDuration::seconds(90);
    let rows: Vec<Value> = pods.iter().flat_map(|pod| pod.rows(&project, at)).collect();
    project.insert("MetricItemV3", &rows).await?;

    for (namespace, requested) in [(Some("jobs"), 2), (None, 42)] {
        for (threshold, incidents) in [(requested, 1), (requested + 1, 0)] {
            let condition = json!({
                "checkOn": "Metric Value",
                "filterType": "Greater Than Or Equal To",
                "value": threshold,
                "metricMonitorOptions": { "metricAlias": "a" }
            });
            let step = requested_in("production", namespace);
            let opened = project
                .incidents_of(monitor_type::KUBERNETES, step, condition)
                .await?;
            assert_eq!(opened, incidents, "{threshold} in {namespace:?}");
        }
    }
    Ok(())
}

/// The weeks before are read like the check itself: without the pods that had finished in the
/// hour, and with those that ran in it and have finished since.
#[tokio::test]
async fn what_is_normal_is_read_without_the_pods_that_had_finished_then() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let reading = project.now - ChronoDuration::seconds(90);
    let hour = reading
        - ChronoDuration::minutes(i64::from(reading.minute()))
        - ChronoDuration::seconds(i64::from(reading.second()));
    // One pod runs all the time. The eight others of the weeks before are `then` in that phase.
    let pods_of = |cluster, others: &str, phase, web_cpu| {
        let mut pods = vec![Pod {
            place: (cluster, "shop"),
            uid: "web".to_string(),
            cpu: web_cpu,
            phase: RUNNING,
        }];
        pods.extend((0..8).map(|number| Pod {
            place: (cluster, "shop"),
            uid: format!("{others}-{number}"),
            cpu: 2.0,
            phase,
        }));
        pods
    };
    let mut rows = Vec::new();
    for (cluster, then) in [("had-finished", SUCCEEDED), ("finished-since", RUNNING)] {
        for (weeks, place) in [(1, 0..12), (2, 0..12)]
            .into_iter()
            .flat_map(|(weeks, places)| places.map(move |place| (weeks, place)))
        {
            let at = hour - ChronoDuration::weeks(weeks) + ChronoDuration::minutes(5 * place);
            let web_cpu = 2.0 + (place % 5 - 2) as f64 / 10.0;
            for pod in pods_of(cluster, "earlier", then, web_cpu) {
                rows.extend(pod.rows(&project, at));
            }
        }
        // Three days ago, in the same hour, and now the earlier ones have finished.
        for pod in &pods_of(cluster, "earlier", SUCCEEDED, 2.0)[1..] {
            let [_, phase] = pod.rows(&project, hour - ChronoDuration::days(3));
            rows.push(phase);
            rows.extend(pod.rows(&project, reading));
        }
        for pod in pods_of(cluster, "now", RUNNING, 2.0) {
            rows.extend(pod.rows(&project, reading));
        }
    }
    project.insert("MetricItemV3", &rows).await?;

    for (cluster, incidents) in [("had-finished", 1), ("finished-since", 0)] {
        let step = requested_in(cluster, None);
        let condition = unusual("Metric Value", "Anomalously High");
        let opened = project
            .incidents_of(monitor_type::KUBERNETES, step, condition)
            .await?;
        assert_eq!(opened, incidents, "{cluster}");
    }
    Ok(())
}
