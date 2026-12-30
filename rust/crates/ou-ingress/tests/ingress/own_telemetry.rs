//! The ingress's own telemetry, as a collector gets it: what the sidecar
//! logs, its certificate jobs' runs and its process's metrics, as the service
//! `ingress`; and the runs its jobs count.

use std::sync::Arc;
use std::time::Duration;

use ou_ingress::from_app::Set;
use ou_ingress::from_database::Job;
use ou_ingress::Env;
use ou_runtime::app_metrics::cron::RUN_COUNT;
use ou_runtime::testing::port_of_its_own;
use serde_json::{json, Value};

use crate::cli::{ended, start};
use crate::support::{
    env_of, json_answer, read_error, until_stopped, with, App, Failure, FakeClock, Ingress, Rows,
    TestResult, BOUND,
};

/// A stand-in for an OpenTelemetry collector.
async fn collector() -> Result<App, Failure> {
    let collector = App::start().await?;
    collector.answer_with(json_answer(200, &json!({})));
    Ok(collector)
}

/// `env`, with the ingress's telemetry sent to `collector` when
/// `DISABLE_TELEMETRY` is not `disabled`'s `true`.
fn sending_to(collector: &App, disabled: &str, env: Env) -> Env {
    let endpoint = format!("http://127.0.0.1:{}/otlp", collector.port);
    with(
        env,
        &[
            ("DISABLE_TELEMETRY", disabled),
            ("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", &endpoint),
            (
                "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
                "x-oneuptime-token=an-ingestion-key",
            ),
            ("OTEL_BLRP_SCHEDULE_DELAY", "100"),
        ],
    )
}

/// The attribute `key` of `holder`, a resource or a point.
fn attribute<'a>(holder: &'a Value, key: &str) -> Option<&'a str> {
    holder["attributes"]
        .as_array()?
        .iter()
        .find(|attribute| attribute["key"] == key)?["value"]["stringValue"]
        .as_str()
}

/// What `collector` was sent of `signal`, each with the key and as the
/// service `ingress`.
fn sent(collector: &App, signal: &str, of: &str) -> Vec<Value> {
    let mut sent = Vec::new();
    for request in collector.requests() {
        if request.path != format!("/otlp/v1/{signal}") {
            continue;
        }
        assert_eq!(request.method, "POST");
        assert_eq!(
            request.header("x-oneuptime-token"),
            Some("an-ingestion-key")
        );
        let resource = &request.json()[format!("resource{of}s")][0];
        assert_eq!(
            attribute(&resource["resource"], "service.name"),
            Some("ingress")
        );
        sent.push(resource[format!("scope{of}s")][0].clone());
    }
    sent
}

/// The lines `collector` was sent: each one's severity and words.
fn lines(collector: &App) -> Result<Vec<(u64, String)>, Failure> {
    let records: Vec<Value> = sent(collector, "logs", "Log")
        .iter()
        .flat_map(|scope| scope["logRecords"].as_array().cloned().unwrap_or_default())
        .collect();
    records
        .iter()
        .map(|record| {
            let severity = record["severityNumber"].as_u64().ok_or("no severity")?;
            let words = record["body"]["stringValue"].as_str().ok_or("no words")?;
            Ok((severity, words.to_string()))
        })
        .collect()
}

/// Waits until `collector` was sent a line that holds `words`.
async fn wait_for_line(collector: &App, words: &str) -> TestResult {
    let waiting = async {
        while !lines(collector)?
            .iter()
            .any(|(_, line)| line.contains(words))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok::<(), Failure>(())
    };
    tokio::time::timeout(BOUND, waiting).await?
}

#[tokio::test]
async fn the_ingress_sends_its_lines_its_jobs_runs_and_its_processs_metrics() -> TestResult {
    let app = App::start().await?;
    app.answer_with(json_answer(503, &json!({"message": "Starting up"})));
    let collector = collector().await?;
    let port = port_of_its_own()?.to_string();
    let env = sending_to(&collector, "false", with(app.env(), &[("PORT", &port)]));
    let (stop, running) = start(&[], env);
    let failed = "Could not copy the custom domains' certificates from the app to disk";
    wait_for_line(&collector, failed).await?;
    let _ = stop.send(());
    assert_eq!(ended(running).await?, 0);

    assert!(lines(&collector)?
        .iter()
        .any(|(severity, line)| *severity == 17 && line.starts_with(failed)));
    // The metrics are sent as it ends, too.
    let metrics: Vec<Value> = sent(&collector, "metrics", "Metric")
        .iter()
        .flat_map(|scope| scope["metrics"].as_array().cloned().unwrap_or_default())
        .collect();
    let named = |name: &str| metrics.iter().find(|metric| metric["name"] == name);
    let runs = named("oneuptime.cron.run.count").ok_or("no runs")?;
    let failed_run = |point: &Value| {
        attribute(point, "cron.job") == Some(Set::CustomDomains.job())
            && attribute(point, "outcome") == Some("error")
    };
    assert!(
        runs["sum"]["dataPoints"]
            .as_array()
            .is_some_and(|points| points.iter().any(failed_run)),
        "{runs}"
    );
    assert!(named("process.runtime.nodejs.memory.rss").is_some());
    Ok(())
}

#[tokio::test]
async fn with_its_switch_at_true_the_ingress_sends_nothing() -> TestResult {
    let app = App::start().await?;
    let collector = collector().await?;
    let port = port_of_its_own()?.to_string();
    let env = sending_to(&collector, "true", with(app.env(), &[("PORT", &port)]));
    let (stop, running) = start(&[], env);
    let copying = async {
        while app.requests().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(BOUND, copying).await?;
    let _ = stop.send(());
    assert_eq!(ended(running).await?, 0);
    assert!(collector.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn copying_from_the_database_it_sends_the_lines_that_log_level_lets_through() -> TestResult {
    let collector = collector().await?;
    let env = env_of(&[
        ("DATABASE_HOST", "127.0.0.1"),
        ("DATABASE_PORT", &port_of_its_own()?.to_string()),
        ("PORT", &port_of_its_own()?.to_string()),
        ("LOG_LEVEL", "WARN"),
    ]);
    let (stop, running) = start(&["--from-database"], sending_to(&collector, "false", env));
    wait_for_line(&collector, "could not connect to PostgreSQL").await?;
    let _ = stop.send(());
    assert_eq!(ended(running).await?, 0);
    let sent = lines(&collector)?;
    assert!(sent.iter().all(|(severity, _)| *severity >= 13), "{sent:?}");
    Ok(())
}

/// The runs of `job` that ended as `outcome`, so far in this process.
fn runs(job: &str, outcome: &str) -> f64 {
    RUN_COUNT.sum_of(&[
        ("cron.job", job),
        ("cron.runner", "node_cron"),
        ("outcome", outcome),
    ])
}

#[tokio::test]
async fn each_run_of_a_job_is_counted_by_whether_it_copied() -> TestResult {
    let ingress = Ingress::new()?;
    let refused = "password authentication failed";
    let mut rows = Rows::new();
    rows.acme_after = Box::new(move |_, _| Err(read_error(refused)));
    rows.uploaded = Box::new(move |_| Err(read_error(refused)));
    let failing = ingress.copies_from_database(Arc::new(rows), Env::new());
    let copying = ingress.copies_from_database(Arc::new(Rows::new()), Env::new());
    for job in [Job::LetsEncrypt, Job::Uploaded] {
        let (failed, copied) = (runs(job.name(), "error"), runs(job.name(), "success"));
        let _ = failing.run_once(job).await;
        let _ = copying.run_once(job).await;
        assert!(runs(job.name(), "error") > failed, "{job:?}");
        assert!(runs(job.name(), "success") > copied, "{job:?}");
    }
    Ok(())
}

#[tokio::test]
async fn your_own_certificate_that_cannot_be_served_counts_as_a_run_that_failed() -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::with_clock(FakeClock::stopping_after(1))?;
    let env = with(
        app.env(),
        &[
            ("SSL_CERTIFICATE_FILE", "/nonexistent/oneuptime/host.crt"),
            (
                "SSL_CERTIFICATE_KEY_FILE",
                "/nonexistent/oneuptime/host.key",
            ),
            ("HOST", "oneuptime.acme.com"),
        ],
    );
    let from_app = ingress.copies_from_app(env);
    let job = Set::PrimaryHost.job();
    let failed = runs(job, "error");
    until_stopped(&ingress.clock, from_app.keep_copying(Set::PrimaryHost)).await?;
    assert!(runs(job, "error") > failed);
    Ok(())
}
