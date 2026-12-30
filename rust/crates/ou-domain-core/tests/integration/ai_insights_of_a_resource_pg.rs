//! What AI Insights and AI Logs tell of one cluster, or of one host: what keeps happening there,
//! what an investigation's report says about it, and nothing the reader may not see.

use chrono::{DateTime, Duration, Utc};
use ou_db_pg::testing::{fresh_pool, store_record};
use ou_db_pg::UserPermission;
use ou_testkit::or_skip;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::r3_t2_network_ai_pg::{
    build_harness, post_user, register_user, seed_label, seed_project, seed_user, TestHarness,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const INSIGHTS: &str = "/kubernetes-cluster/ai-access/insights";
const LOGS: &str = "/kubernetes-cluster/ai-access/logs";

/// The report of an investigation that got no short summary of its own.
const REPORT: &str = "**Summary**
Checkout runs out of memory at 512Mi [C1].

**Suggested next steps**
1. Raise the memory limit of checkout to 1Gi [C1].
2. Watch its heap for a day.";
const SUMMARY: &str = "Checkout runs out of memory at 512Mi.";
const FIRST_STEP: &str = "Raise the memory limit of checkout to 1Gi.";

/// A project whose incidents have the label "Shop" or "Payroll".
struct World {
    pool: PgPool,
    h: TestHarness,
    project: Uuid,
    shop: Uuid,
    payroll: Uuid,
    now: DateTime<Utc>,
}

impl World {
    async fn new(pool: PgPool) -> TestResult<Self> {
        let project = seed_project(&pool, "Shop Co").await?;
        Ok(Self {
            h: build_harness(pool.clone(), project).await?,
            shop: seed_label(&pool, project, "Shop").await?,
            payroll: seed_label(&pool, project, "Payroll").await?,
            pool,
            project,
            now: Utc::now(),
        })
    }

    fn hours_ago(&self, hours: i64) -> Value {
        json!((self.now - Duration::hours(hours)).to_rfc3339())
    }

    /// Stores a record of the project, and answers its id.
    async fn store(&self, table: &str, row: Value) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let mut record = json!({ "_id": id, "version": 1, "projectId": self.project });
        extend(&mut record, row);
        self.link(table, record).await?;
        Ok(id)
    }

    /// Stores a row as it is.
    async fn link(&self, table: &str, row: Value) -> TestResult {
        let row: &Map<String, Value> = row.as_object().ok_or("a row")?;
        store_record(&self.pool, table, row).await?;
        Ok(())
    }

    /// An incident of `hours` ago with this label, linked by `linked`: a table, and the column
    /// and the id of what it links to.
    async fn incident(
        &self,
        (title, series): (&str, Value),
        hours: i64,
        label: Uuid,
        (linked, column, to): (&str, &str, Uuid),
    ) -> TestResult<Uuid> {
        let incident = self
            .store(
                "Incident",
                json!({
                    "title": title,
                    "slug": format!("incident-{hours}-hours-ago"),
                    "createdAt": self.hours_ago(hours),
                    "seriesLabels": series,
                    "currentIncidentStateId": Uuid::new_v4(),
                    "incidentSeverityId": Uuid::new_v4(),
                }),
            )
            .await?;
        self.link(linked, json!({ "incidentId": incident, column: to }))
            .await?;
        self.link(
            "IncidentLabel",
            json!({ "incidentId": incident, "labelId": label }),
        )
        .await?;
        Ok(incident)
    }

    /// An investigation of an incident that completed, `hours` ago.
    async fn investigation(
        &self,
        incident: Uuid,
        hours: i64,
        tldr: Option<&str>,
    ) -> TestResult<Uuid> {
        self.store(
            "AIRun",
            json!({
                "runType": "Investigation",
                "status": "Completed",
                "title": "Investigation of an incident",
                "analysisTldr": tldr,
                "triggeredByIncidentId": incident,
                "createdAt": self.hours_ago(hours),
                "completedAt": self.hours_ago(hours),
            }),
        )
        .await
    }

    /// Somebody of the project with these permissions: their session, and their id.
    async fn person(
        &self,
        name: &str,
        permissions: Vec<UserPermission>,
    ) -> TestResult<(String, Uuid)> {
        let user = seed_user(&self.pool, &format!("{name}@example.com"), name).await?;
        let session = register_user(&self.h.resolver, self.project, user, permissions)?;
        Ok((session, user))
    }

    /// Who may do what a member does, with what has the label "Shop" only.
    async fn shop_member(&self) -> TestResult<String> {
        let of_shop = UserPermission::allow("ProjectMember").with_labels([self.shop.to_string()]);
        Ok(self.person("shop", vec![of_shop]).await?.0)
    }

    async fn page(&self, path: &str, session: &str, about: Value) -> TestResult<Value> {
        let (status, body) = post_user(&self.h.app, path, session, self.project, about).await?;
        assert!(status.is_success(), "{path}: {status} {body}");
        Ok(body)
    }
}

fn extend(record: &mut Value, with: Value) {
    if let (Value::Object(record), Value::Object(with)) = (record, with) {
        record.extend(with);
    }
}

/// A cluster whose checkout pods restart again and again. One of three incidents of one monitor
/// was investigated; an incident about the payroll was, too.
struct Cluster {
    id: Uuid,
    investigated: Uuid,
    run: Uuid,
    payroll_run: Uuid,
}

async fn cluster(world: &World) -> TestResult<Cluster> {
    let id = world
        .store(
            "KubernetesCluster",
            json!({ "name": "shop", "slug": "shop", "clusterIdentifier": "shop" }),
        )
        .await?;
    let labelled = |label: Uuid| json!({ "kubernetesClusterId": id, "labelId": label });
    for label in [world.shop, world.payroll] {
        world
            .link("KubernetesClusterLabel", labelled(label))
            .await?;
    }
    let on_it = ("IncidentKubernetesCluster", "kubernetesClusterId", id);
    let monitor = Uuid::new_v4();
    let restarting = "Pods are restarting - Pod: checkout-1";
    let series = json!({ "k8s.cluster.name": "shop", "k8s.pod.name": "checkout-1" });
    let mut raised = Vec::new();
    for hours in [50, 26, 3] {
        let pods = (restarting, series.clone());
        let incident = world.incident(pods, hours, world.shop, on_it).await?;
        world
            .link(
                "IncidentMonitor",
                json!({ "incidentId": incident, "monitorId": monitor }),
            )
            .await?;
        raised.push(incident);
    }
    let long_ago = ("Certificate expired", Value::Null);
    world.incident(long_ago, 24 * 40, world.shop, on_it).await?;
    let payroll = ("Payroll is late", Value::Null);
    let payroll = world.incident(payroll, 5, world.payroll, on_it).await?;

    let investigated = raised[1];
    let run = world.investigation(investigated, 26, None).await?;
    world
        .store(
            "IncidentFeed",
            json!({
                "incidentId": investigated,
                "aiRunId": run,
                "incidentFeedEventType": "RootCause",
                "feedInfoInMarkdown": REPORT,
                "displayColor": "#3b82f6",
            }),
        )
        .await?;
    let payroll_run = world
        .investigation(payroll, 5, Some("The salary export waits for a key."))
        .await?;
    Ok(Cluster {
        id,
        investigated,
        run,
        payroll_run,
    })
}

/// A command OneUptime AI ran, `step` of what `of` says.
async fn command(world: &World, step: &str, status: &str, of: Value) -> TestResult<Uuid> {
    let mut job = json!({
        "stepId": step,
        "stepType": "Kubectl",
        "status": status,
        "origin": "AiInvestigation",
        "script": "kubectl get pods",
        "timeoutInMs": 30_000,
        "claimDeadlineAt": world.hours_ago(0),
        "createdAt": world.hours_ago(2),
    });
    extend(&mut job, of);
    world.store("RunnerJob", job).await
}

/// Every incident of the window counts, whether anybody investigated it or not; those of one
/// monitor are one problem, and it says what its report concludes and suggests.
#[tokio::test]
async fn a_clusters_insights_tell_what_keeps_happening_there() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let world = World::new(pool).await?;
    let shop = cluster(&world).await?;
    let member = vec![UserPermission::allow("ProjectMember")];
    let (member, _) = world.person("member", member).await?;
    let about = json!({ "clusterId": shop.id });

    let page = world.page(INSIGHTS, &member, about.clone()).await?;
    assert_eq!(page["totals"]["occurrences"], 4, "{page}");
    assert_eq!(page["totals"]["investigations"], 2, "{page}");
    assert_eq!(page["totals"]["recurringProblems"], 1, "{page}");
    assert_eq!(page["problems"].as_array().map(Vec::len), Some(2), "{page}");
    let problem = &page["problems"][0];
    assert_eq!(problem["title"], "Pods are restarting", "{page}");
    assert_eq!(problem["occurrenceCount"], 3, "{page}");
    assert_eq!(problem["investigationCount"], 1, "{page}");
    assert_eq!(problem["latestSubject"]["id"], json!(shop.investigated));
    assert_eq!(problem["latestFinding"]["text"], SUMMARY, "{page}");
    assert_eq!(problem["latestFinding"]["source"], "report", "{page}");
    assert_eq!(problem["latestNextStep"], FIRST_STEP, "{page}");
    // The pod is a part of the cluster. The cluster itself, which the series names too, is not.
    let pod = json!({ "key": "k8s.pod.name", "name": "Pod", "value": "checkout-1", "count": 3 });
    assert_eq!(problem["objects"], json!([pod]), "{page}");
    assert_eq!(page["hotspots"][0]["value"], "checkout-1", "{page}");
    assert_eq!(page["hotspots"][0]["occurrenceCount"], 3, "{page}");
    assert_eq!(page["insights"][0]["kind"], "RecurringProblem", "{page}");
    assert_eq!(page["insights"][0]["nextStep"], FIRST_STEP, "{page}");

    // The payroll's incident is another team's: not a word of it, and it is not counted either.
    let shop_member = world.shop_member().await?;
    let page = world.page(INSIGHTS, &shop_member, about).await?;
    assert_eq!(page["totals"]["occurrences"], 3, "{page}");
    assert_eq!(page["totals"]["investigations"], 1, "{page}");
    let told = page.to_string();
    assert!(
        !told.contains("Payroll") && !told.contains("salary"),
        "{told}"
    );
    Ok(())
}

/// What was done there: which incident a failed command was for, what of OneUptime AI's own
/// findings is about this cluster, and which fix waits for somebody else than the reader.
#[tokio::test]
async fn a_clusters_insights_tell_what_was_done_and_found_there() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let world = World::new(pool).await?;
    let shop = cluster(&world).await?;
    let member = vec![UserPermission::allow("ProjectMember")];
    let (member, reader) = world.person("member", member).await?;

    let of_run = json!({ "kubernetesClusterId": shop.id, "aiRunId": shop.run });
    let failed = command(&world, "command-1", "Failed", of_run.clone()).await?;
    command(&world, "command-2", "TimedOut", of_run.clone()).await?;
    command(&world, "command-3", "Completed", of_run).await?;
    // Whether OneUptime AI can reach the cluster is no part of what it did there.
    let test = json!({ "kubernetesClusterId": shop.id });
    command(&world, "ai-access-test-1-member", "Failed", test).await?;

    world
        .store(
            "AutoRemediationSuggestion",
            json!({
                "status": "Suggested",
                "executionMode": "RequireApproval",
                "kubernetesClusterId": shop.id,
                "incidentId": shop.investigated,
                "firstApprovedByUserId": reader,
                "rationaleMarkdown": "Raise the limit",
            }),
        )
        .await?;

    let finding = |title: &str, of: Value| {
        let mut finding = json!({
            "title": title,
            "insightType": "LogErrorSpike",
            "status": "ActionRequired",
            "severity": "Medium",
            "fingerprint": "log-error-spike:shop",
            "detailMarkdown": "More errors than usual",
            "firstSeenAt": world.hours_ago(4),
            "lastSeenAt": world.hours_ago(1),
        });
        extend(&mut finding, of);
        world.store("AIInsight", finding)
    };
    let named = |id: Uuid| format!("log-error-spike:{id}:checkout");
    let by_name = finding("By its name", json!({ "fingerprint": named(shop.id) })).await?;
    let exception = world
        .store("TelemetryException", json!({ "primaryEntityId": shop.id }))
        .await?;
    let by_exception = json!({ "telemetryExceptionId": exception, "severity": "High" });
    let by_exception = finding("By its exception", by_exception).await?;
    finding(
        "Of another",
        json!({ "fingerprint": named(Uuid::new_v4()) }),
    )
    .await?;
    for (title, status) in [("Dealt with", "Resolved"), ("Only noted", "Detected")] {
        let of = json!({ "fingerprint": named(shop.id), "status": status });
        finding(title, of).await?;
    }

    let about = json!({ "clusterId": shop.id });
    let page = world.page(INSIGHTS, &member, about).await?;
    assert_eq!(page["totals"]["commands"], 3, "{page}");
    assert_eq!(page["totals"]["failedCommands"], 1, "{page}");
    assert_eq!(page["totals"]["timedOutCommands"], 1, "{page}");
    let commands = page["failedCommandList"].as_array().ok_or("no commands")?;
    assert_eq!(commands.len(), 1, "{page}");
    assert_eq!(commands[0]["id"], json!(failed), "{page}");
    assert_eq!(commands[0]["subject"]["id"], json!(shop.investigated));

    let found = page["preventiveInsights"].as_array().ok_or("no findings")?;
    let found: Vec<&Value> = found.iter().map(|finding| &finding["id"]).collect();
    assert_eq!(found, [&json!(by_exception), &json!(by_name)], "{page}");

    assert_eq!(page["fixOutcomes"]["awaitingApproval"], 1, "{page}");
    let insights = page["insights"].as_array().ok_or("no insights")?;
    let waits = |insight: &&Value| insight["kind"] == "FixesAwaitingApproval";
    let waiting = insights.iter().find(waits).ok_or("no fix waits")?;
    assert_eq!(waiting["approvedFirstByReaderCount"], 1, "{page}");
    assert!(!page.to_string().contains("Raise the limit"), "{page}");
    Ok(())
}

/// AI Logs say what a completed investigation found: in its short summary, or else in the summary
/// its report opens with.
#[tokio::test]
async fn a_clusters_logs_say_what_the_report_of_an_investigation_concludes() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let world = World::new(pool).await?;
    let shop = cluster(&world).await?;
    let member = vec![UserPermission::allow("ProjectMember")];
    let (member, _) = world.person("member", member).await?;
    let about = json!({ "clusterId": shop.id });

    let logs = world.page(LOGS, &member, about.clone()).await?;
    let runs = logs["investigations"].as_array().ok_or("no list")?;
    assert_eq!(runs.len(), 2, "{logs}");
    assert_eq!(runs[0]["aiRunId"], json!(shop.payroll_run), "{logs}");
    assert_eq!(
        runs[0]["analysisTldr"], "The salary export waits for a key.",
        "{logs}"
    );
    assert!(runs[0].get("reportSummary").is_none(), "{logs}");
    assert_eq!(runs[1]["aiRunId"], json!(shop.run), "{logs}");
    assert_eq!(runs[1]["reportSummary"], SUMMARY, "{logs}");
    assert!(runs[1].get("analysisTldr").is_none(), "{logs}");
    assert_eq!(runs[1]["incident"]["id"], json!(shop.investigated));

    let shop_member = world.shop_member().await?;
    let logs = world.page(LOGS, &shop_member, about).await?;
    let runs = logs["investigations"].as_array().ok_or("no list")?;
    assert_eq!(runs.len(), 1, "{logs}");
    assert_eq!(runs[0]["aiRunId"], json!(shop.run), "{logs}");
    Ok(())
}

/// A host's page is about its incidents and alerts, and names the disk that fills up, not the
/// host it stands on.
#[tokio::test]
async fn a_hosts_insights_name_the_part_of_it_that_fails() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let world = World::new(pool).await?;
    let host = json!({ "name": "web-1", "slug": "web-1", "hostIdentifier": "web-1" });
    let host = world.store("Host", host).await?;
    let on_it = ("IncidentHost", "hostId", host);
    let series = json!({ "host.name": "web-1", "mountpoint": "/data" });
    let full = ("Disk is full", series.clone());
    let incident = world.incident(full, 30, world.shop, on_it).await?;
    let alert = json!({
        "title": "Disk is full",
        "createdAt": world.hours_ago(6),
        "seriesLabels": series,
        "currentAlertStateId": Uuid::new_v4(),
        "alertSeverityId": Uuid::new_v4(),
    });
    let alert = world.store("Alert", alert).await?;
    let linked = json!({ "alertId": alert, "hostId": host });
    world.link("AlertHost", linked).await?;
    let found = Some("Old logs fill /data.");
    world.investigation(incident, 30, found).await?;

    let member = vec![UserPermission::allow("ProjectMember")];
    let (member, _) = world.person("member", member).await?;
    let about = json!({ "resourceType": "Host", "resourceId": host });
    let path = "/resource-ai-access/insights";
    let page = world.page(path, &member, about).await?;
    assert_eq!(page["totals"]["occurrences"], 2, "{page}");
    assert_eq!(page["totals"]["investigations"], 1, "{page}");
    let problem = &page["problems"][0];
    assert_eq!(problem["occurrenceCount"], 2, "{page}");
    assert_eq!(problem["latestFinding"]["text"], "Old logs fill /data.");
    assert_eq!(problem["latestFinding"]["source"], "tldr", "{page}");
    let disk = json!({ "key": "mountpoint", "name": "Mount", "value": "/data", "count": 2 });
    assert_eq!(problem["objects"], json!([disk]), "{page}");
    Ok(())
}
