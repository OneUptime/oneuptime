//! What the probe logs while it runs a check, or the test of a monitor, says none of the values
//! that OneUptime names beside its steps, whatever part of the program logs it.

use super::own_faults::{hands_out, is_told, Told};
use super::*;
use crate::monitors::network::HostResolver;
use crate::test_support::loopback_ssrf_policy;
use ou_runtime::testing::PrintedLog;
use std::net::{Ipv4Addr, SocketAddr};
use tracing::subscriber::set_default;

const HOST: &str = "db-7q.internal.example.com";

/// Logs the host it is asked for in a task of its own, as a library's connection does, and says
/// that it is this one.
#[derive(Debug)]
struct SayingResolver;

#[async_trait::async_trait]
impl HostResolver for SayingResolver {
    async fn lookup(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        let host = host.to_uppercase();
        let says = async move { tracing::warn!("asks for {host}") };
        tokio::spawn(says.with_current_subscriber()).await?;
        Ok(vec![(Ipv4Addr::LOCALHOST, port).into()])
    }
}

#[tokio::test]
async fn no_line_says_a_secret_of_a_check_while_it_runs() -> TestResult {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let work = json!([{
        "_id": "mon-1",
        "projectId": "proj-1",
        "monitorType": "Port",
        "monitorSteps": { "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": {
                "id": "step-0",
                "monitorDestination": { "_type": "Hostname", "value": HOST },
                "monitorDestinationPort": { "_type": "Port", "value": port },
                "secretValuesToHide": [HOST],
            },
        }] } },
    }]);
    let told = Told::default();
    let app = Router::new()
        .route("/probe-ingest/monitor/list", hands_out(work.clone()))
        .route("/probe-ingest/monitor-test/list", hands_out(work))
        .route(
            "/probe-ingest/probe/response/ingest-batch",
            is_told("checks"),
        )
        .route(
            "/probe-ingest/probe/response/monitor-test-ingest/{test_id}",
            is_told("test"),
        )
        .with_state(Arc::clone(&told));
    let cfg = daemon_config(&format!("http://{}", serve(app).await?), &[])?;
    let daemon = ProbeDaemon::new(cfg.clone())?.with_executor(
        MonitorExecutor::from_config(&cfg)
            .with_ssrf_policy(loopback_ssrf_policy())
            .with_host_resolver(SayingResolver),
    );
    // With it, no line is left out because another test's thread did not want it.
    let _heard = capture_logs();
    let printed = PrintedLog::default();
    let _printing = printed.listen(None);
    let _keeping = set_default(daemon.recent_problems().tee_current_subscriber());

    // What was logged since, on standard output and for the probe's page.
    let logged = |already: usize| -> String {
        let check_in = daemon.build_alive_check_in(Utc::now()).to_string();
        let printed: Vec<String> = printed.lines().split_off(already);
        format!("{}\n{check_in}", printed.join("\n"))
    };
    let mut already = 0;
    for is_test in [false, true] {
        if is_test {
            assert_eq!(daemon.poll_and_execute_monitor_tests_once().await?, 1);
        } else {
            assert_eq!(daemon.poll_and_execute_monitors_once().await?.0, 1);
        }
        let logged = logged(already);
        assert!(
            logged.matches("asks for [REDACTED]").count() >= 2,
            "{logged}"
        );
        assert!(!logged.to_lowercase().contains(HOST), "{logged}");
        already = printed.lines().len();
        daemon.recent_problems().mark_check_in_answered();
    }
    // It was the host of the check, and it is hidden no longer.
    daemon.batcher().flush().await;
    assert_eq!(told.lock().len(), 2);
    tracing::warn!("{HOST} was asked for");
    let logged = logged(already);
    assert_eq!(logged.matches(HOST).count(), 2, "{logged}");
    Ok(())
}
