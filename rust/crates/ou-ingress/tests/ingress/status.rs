//! The status checks, as the Node sidecar answers them on `PORT`, and nginx's
//! master process, as `NginxHealthCheck` asks for it.

use std::sync::Arc;

use async_trait::async_trait;
use ou_ingress::readiness::nginx_problem;
use ou_ingress::status::{listen, port_of, serve, Readiness};
use ou_ingress::DEFAULT_STATUS_PORT;
use ou_runtime::testing::port_of_its_own;
use serde_json::json;

use crate::support::{env_of, status_of, TestResult, BOUND};

#[test]
fn the_port_is_port_or_7851_as_number_or_7851_reads_it() {
    let port = |value: &str| port_of(&env_of(&[("PORT", value)]));
    assert_eq!(port_of(&env_of(&[])), DEFAULT_STATUS_PORT);
    assert_eq!(DEFAULT_STATUS_PORT, 7851);
    assert_eq!(port("8080"), 8080);
    assert_eq!(port(" 8080 "), 8080);
    assert_eq!(port("0"), 7851);
    assert_eq!(port(""), 7851);
    assert_eq!(port("eighty"), 7851);
    assert_eq!(port("70000"), 7851);
}

/// Readiness that says what a test tells it.
#[derive(Debug)]
struct Says(Option<&'static str>);

#[async_trait]
impl Readiness for Says {
    async fn problem(&self) -> Option<String> {
        self.0.map(str::to_string)
    }
}

#[tokio::test]
async fn liveness_asks_nothing_and_readiness_says_why_not() -> TestResult {
    for (readiness, ready) in [
        (Says(None), (200, json!({"status": "ok"}))),
        (
            Says(Some("Not ready: copying.")),
            (503, json!({"message": "Not ready: copying."})),
        ),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let (close, closed) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(serve(listener, Arc::new(readiness), async {
            let _ = closed.await;
        }));
        let ok = Some((200, json!({"status": "ok"})));
        assert_eq!(status_of(port, "/status").await, ok);
        assert_eq!(status_of(port, "/status/live").await, ok);
        assert_eq!(status_of(port, "/status/ready").await, Some(ready));
        assert_eq!(
            status_of(port, "/status/ready/").await,
            Some((404, json!({"message": "Not found"})))
        );
        let client = reqwest::Client::new();
        let deleted = client
            .delete(format!("http://127.0.0.1:{port}/status"))
            .send()
            .await?;
        assert_eq!(deleted.status().as_u16(), 405);
        assert_eq!(
            deleted
                .headers()
                .get("content-type")
                .map(|value| value.as_bytes().to_vec()),
            Some(b"application/json".to_vec())
        );
        let _ = close.send(());
        tokio::time::timeout(BOUND, server).await???;
    }
    Ok(())
}

#[tokio::test]
async fn listens_on_every_address_and_fails_when_the_port_is_taken() -> TestResult {
    let port = port_of_its_own()?;
    let listener = listen(port).await?;
    assert_eq!(listener.local_addr()?.port(), port);
    drop(listener);
    // Taken on IPv4: IPv6 is refused it too, where it covers both, and the
    // IPv4 fallback is.
    let taken = std::net::TcpListener::bind(("0.0.0.0", port))?;
    assert!(listen(port).await.is_err());
    drop(taken);
    Ok(())
}

#[tokio::test]
async fn nginx_runs_when_its_pid_file_names_a_process_that_runs() -> TestResult {
    let directory = tempfile::Builder::new().prefix("nginx-pid-").tempdir()?;
    let pid_file = directory.path().join("nginx.pid");
    let shown = pid_file.display().to_string();
    // No PID file: not the ingress's container, and nothing is asked.
    assert_eq!(nginx_problem(&pid_file).await, None);
    let said = |contents: &str| {
        let pid_file = pid_file.clone();
        let contents = contents.to_string();
        async move {
            std::fs::write(&pid_file, contents).ok()?;
            nginx_problem(&pid_file).await
        }
    };
    assert_eq!(said(&format!("{}\n", std::process::id())).await, None);
    // PID 1 runs, as root when this is not: EPERM says it runs.
    assert_eq!(said("1").await, None);
    assert_eq!(
        said("999999999").await.as_deref(),
        Some("Nginx master process (PID 999999999) is not running.")
    );
    assert_eq!(
        said("9999999999").await.as_deref(),
        Some("Nginx master process (PID 9999999999) is not running.")
    );
    for invalid in ["", "  ", "nginx", "-5", "12a"] {
        assert_eq!(
            said(invalid).await,
            Some(format!("Invalid nginx PID file contents at {shown}.")),
            "{invalid:?}"
        );
    }
    for invalid in ["0", "9007199254740992", "99999999999999999999999"] {
        assert_eq!(
            said(invalid).await,
            Some(format!("Invalid nginx master PID {invalid} in {shown}.")),
            "{invalid:?}"
        );
    }
    // A PID file that cannot be read.
    std::fs::remove_file(&pid_file)?;
    std::fs::create_dir(&pid_file)?;
    assert_eq!(
        nginx_problem(&pid_file).await,
        Some(format!(
            "Unable to read nginx PID file at {shown}: EISDIR: illegal operation on a directory, open '{shown}'."
        ))
    );
    Ok(())
}
