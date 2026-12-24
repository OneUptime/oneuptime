//! What the answers to one run's requests hold in memory together: ten megabytes at most, however
//! many are read at once (#17282). Node counts them so too (`HTTPResponseBodyBudget`).

use async_trait::async_trait;
use flate2::write::GzEncoder;
use flate2::Compression;
use ou_http_kit::{AllowlistEntry, BodyBudget, SsrfPolicy};
use ou_sandbox::{
    BodyFailure, HttpBridge, HttpBridgeAnswer, HttpBridgeRequest, HttpBridgeResponse,
    PinnedHttpBridge, SandboxError, SandboxOptions, SandboxRunner, MAX_HTTP_RESPONSE_BYTES,
};
use serde_json::{json, Value};
use std::io::Write as _;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const MIB: usize = 1024 * 1024;

/// The bridge scripts have on a server, adding up what it read of its answers' bodies.
#[derive(Debug)]
struct AddingUp {
    bridge: PinnedHttpBridge,
    read: AtomicUsize,
}

impl AddingUp {
    fn new() -> Arc<Self> {
        let policy = SsrfPolicy {
            allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
            ..SsrfPolicy::default()
        };
        Arc::new(Self {
            bridge: PinnedHttpBridge::new(policy),
            read: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl HttpBridge for AddingUp {
    async fn execute(
        &self,
        request: HttpBridgeRequest,
    ) -> Result<HttpBridgeResponse, SandboxError> {
        self.bridge.execute(request).await
    }

    async fn execute_within(
        &self,
        request: HttpBridgeRequest,
        budget: &BodyBudget,
    ) -> Result<HttpBridgeAnswer, SandboxError> {
        let answer = self.bridge.execute_within(request, budget).await?;
        let response = &answer.response;
        let failed_after = response.body_failure.as_ref().map(BodyFailure::received);
        self.read.fetch_add(
            failed_after.unwrap_or(response.body.len()),
            Ordering::SeqCst,
        );
        Ok(answer)
    }
}

/// A server that ends with the test.
struct Server(JoinHandle<()>);

impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The address of a server on 127.0.0.1 that answers every request with `body`, and `headers`.
async fn server(headers: &str, body: &[u8]) -> Result<(String, Server), std::io::Error> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let url = format!("http://{}/", listener.local_addr()?);
    let mut answer = format!(
        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n{headers}\r\n",
        body.len()
    )
    .into_bytes();
    answer.extend_from_slice(body);
    let answer = Arc::new(answer);
    let serving = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let answer = Arc::clone(&answer);
            tokio::spawn(async move {
                let mut request = [0; 4096];
                let _ = socket.read(&mut request).await;
                let _ = socket.write_all(&answer).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    Ok((url, Server(serving)))
}

/// What `script` returns, its requests sent through `bridge`.
async fn run(bridge: &Arc<AddingUp>, script: &str) -> Result<Value, String> {
    let bridge = Arc::clone(bridge) as Arc<dyn HttpBridge>;
    let options = SandboxOptions {
        http_bridge: Some(bridge),
        script_timeout_ms: 60_000,
        ..SandboxOptions::default()
    };
    let result = SandboxRunner::new().run_code(script, options).await;
    match result.script_error {
        Some(error) => Err(error),
        None => Ok(result.return_value.into()),
    }
}

/// A hundred answers of ten megabytes, asked for at once, take ten megabytes and not a thousand,
/// whether they come as they are or packed into some ten kilobytes each. One that is read before
/// the others begin is the only one the script gets.
#[tokio::test]
async fn a_hundred_answers_at_once_are_counted_together_while_they_are_read() -> TestResult {
    let zeros = vec![0; MAX_HTTP_RESPONSE_BYTES];
    let mut packed = GzEncoder::new(Vec::new(), Compression::best());
    packed.write_all(&zeros)?;
    for (headers, body) in [
        ("", zeros),
        ("content-encoding: gzip\r\n", packed.finish()?),
    ] {
        let (url, _server) = server(headers, &body).await?;
        let bridge = AddingUp::new();
        let told = run(
            &bridge,
            &format!(
                "return await Promise.all(Array.from({{ length: 100 }}, () =>
                   axios.get('{url}').then(() => 'taken', (error) => error.message)));"
            ),
        )
        .await?;
        let told = told.as_array().ok_or("no answers")?;
        assert_eq!(told.len(), 100);
        let taken = told
            .iter()
            .filter(|words| **words == json!("taken"))
            .count();
        assert!(taken <= 1, "{headers}: {taken} answers were taken");
        for words in told.iter().filter(|words| **words != json!("taken")) {
            let words = words.as_str().unwrap_or_default();
            assert!(
                words.starts_with("Remote response exceeded the allowed "),
                "{headers}: {words}"
            );
        }
        let read = bridge.read.load(Ordering::SeqCst);
        assert!(
            read.abs_diff(MAX_HTTP_RESPONSE_BYTES) < MIB,
            "{headers}: {read} bytes were read"
        );
    }
    Ok(())
}

/// Answers that hold ten megabytes together are all taken, though nothing is left of the budget
/// by the time the script has them. The next one is refused.
#[tokio::test]
async fn answers_that_fit_together_are_all_taken() -> TestResult {
    let (url, _server) = server("", &vec![b'a'; MIB]).await?;
    let told = run(
        &AddingUp::new(),
        &format!(
            "const answers = await Promise.all(Array.from({{ length: 10 }}, () =>
               axios.get('{url}', {{ responseType: 'arraybuffer' }})));
             const next = await axios.get('{url}').catch((error) => error.message);
             return [answers.map((answer) => answer.data.length), next];"
        ),
    )
    .await?;
    assert_eq!(
        told,
        json!([
            vec![MIB; 10],
            "Remote response exceeded the allowed cumulative size."
        ])
    );
    Ok(())
}
