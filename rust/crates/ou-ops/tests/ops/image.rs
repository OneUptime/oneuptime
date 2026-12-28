//! What the Helm chart runs inside the app image: `oneuptime wait-for`.

use std::time::Duration;

use ou_ops::wait_for::{wait_for, WaitForArgs};

use crate::common::{closed_port, TestResult};

const BOUND: Duration = Duration::from_secs(20);

#[tokio::test]
async fn it_waits_until_the_datastore_takes_connections_as_the_init_containers_do() -> TestResult {
    let port = closed_port().await?;
    let opener = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        tokio::net::TcpListener::bind(("127.0.0.1", port)).await
    });
    let args = WaitForArgs {
        name: "postgres".to_string(),
        host: "127.0.0.1".to_string(),
        port,
    };
    let mut out = Vec::new();
    let code =
        tokio::time::timeout(BOUND, wait_for(&args, Duration::from_millis(50), &mut out)).await?;
    let _listener = tokio::time::timeout(BOUND, opener).await???;
    let said = String::from_utf8(out)?;
    let waiting = format!("waiting for postgres at 127.0.0.1:{port} ...\n");
    assert_eq!(code, 0);
    assert!(said.starts_with(&waiting), "{said}");
    assert!(
        said.ends_with(&format!(
            "{waiting}postgres reachable at 127.0.0.1:{port}\n"
        )),
        "{said}"
    );
    // A datastore that answers at once: one line.
    let mut out = Vec::new();
    let code = tokio::time::timeout(
        BOUND,
        wait_for(
            &WaitForArgs {
                name: "clickhouse".to_string(),
                host: "localhost".to_string(),
                port,
            },
            Duration::from_millis(50),
            &mut out,
        ),
    )
    .await?;
    assert_eq!(
        (code, String::from_utf8(out)?),
        (0, format!("clickhouse reachable at localhost:{port}\n"))
    );
    Ok(())
}
