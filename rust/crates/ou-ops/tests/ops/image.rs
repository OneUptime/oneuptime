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

/// While a database restarts, no pod stands behind its address, and nobody answers there.
#[tokio::test]
async fn a_try_that_gets_no_answer_is_given_up_for_the_next() -> TestResult {
    // Nor does a system whose queue of connections is full.
    let socket = tokio::net::TcpSocket::new_v4()?;
    socket.bind(([127, 0, 0, 1], 0).into())?;
    let listener = socket.listen(1)?;
    let address = listener.local_addr()?;
    let mut in_the_queue = Vec::new();
    let a_moment = Duration::from_millis(100);
    while let Ok(Ok(opened)) =
        tokio::time::timeout(a_moment, tokio::net::TcpStream::connect(address)).await
    {
        in_the_queue.push(opened);
    }

    let args = WaitForArgs {
        name: "clickhouse".to_string(),
        host: address.ip().to_string(),
        port: address.port(),
    };
    let pause = Duration::from_millis(50);
    let mut out = Vec::new();
    let waited =
        tokio::time::timeout(Duration::from_secs(2), wait_for(&args, pause, &mut out)).await;
    assert!(waited.is_err());
    let said = String::from_utf8(out)?;
    assert!(said.lines().count() > 1, "it tried once: {said}");

    let takes_them = tokio::spawn(async move { while listener.accept().await.is_ok() {} });
    let mut out = Vec::new();
    let code = tokio::time::timeout(BOUND, wait_for(&args, pause, &mut out)).await?;
    takes_them.abort();
    assert_eq!(code, 0);
    let reachable = format!("clickhouse reachable at {address}\n");
    assert!(String::from_utf8(out)?.ends_with(&reachable));
    Ok(())
}
