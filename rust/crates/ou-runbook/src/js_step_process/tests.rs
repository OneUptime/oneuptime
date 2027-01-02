use super::http_calls::MAX_ERROR_MESSAGE_CHARS;
use super::*;
use crate::js_step_sandbox::{
    call_check, decide, CheckAnswer, SandboxDecision, StepNetwork, StepNetworkReason, StepUser,
    StepUserReason,
};
use crate::runner_runtime::JsStepEvaluator as _;
use flate2::write::GzEncoder;
use flate2::Compression;
use ou_http_kit::AllowlistEntry;
use ou_sandbox::{
    AgentTlsOptions, BodyFailure, DnsLookup as _, MAX_HTTP_CONFIG_BYTES, MAX_HTTP_REQUEST_BYTES,
    MAX_HTTP_RESPONSE_BYTES, MAX_HTTP_URL_BYTES, MAX_PENDING_HTTP_REQUESTS,
};
use serde_json::json;
use std::io::Write as _;
use std::net::{IpAddr, Ipv4Addr};
use std::os::unix::fs::PermissionsExt as _;
use std::sync::atomic::AtomicUsize;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader, DuplexStream};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct ScriptedBridge {
    fail: bool,
}

#[async_trait]
impl HttpBridge for ScriptedBridge {
    async fn execute(
        &self,
        request: HttpBridgeRequest,
    ) -> Result<HttpBridgeResponse, SandboxError> {
        if self.fail {
            return Err(SandboxError::HttpError("blocked by policy".to_string()));
        }
        Ok(HttpBridgeResponse {
            status: 200,
            status_text: "OK".to_string(),
            headers: vec![("content-type".to_string(), "application/json".to_string())],
            body: format!(r#"{{"url":"{}"}}"#, request.url).into_bytes(),
            body_failure: None,
        })
    }
}

#[test]
fn sandbox_environment_signal_names_and_step_outcomes_cover_every_branch() {
    let base = BTreeMap::from([
        ("TZ".to_string(), "UTC".to_string()),
        ("NODE_ENV".to_string(), "production".to_string()),
        ("SSL_CERT_FILE".to_string(), String::new()),
        ("ONEUPTIME_RUNNER_KEY".to_string(), "secret-key".to_string()),
    ]);
    let env = sandbox_environment(&base);
    assert_eq!(env.get("TZ").map(String::as_str), Some("UTC"));
    assert_eq!(env.get("NODE_ENV").map(String::as_str), Some("production"));
    assert!(!env.contains_key("SSL_CERT_FILE"));
    assert!(!env.contains_key("ONEUPTIME_RUNNER_KEY"));
    assert_eq!(
        env.get("PATH").map(String::as_str),
        Some(DEFAULT_SANDBOX_PATH)
    );
    assert_eq!(env.get("LANG").map(String::as_str), Some("C.UTF-8"));

    for (sig, expected) in [
        (1, "signal SIGHUP"),
        (2, "signal SIGINT"),
        (3, "signal SIGQUIT"),
        (4, "signal SIGILL"),
        (6, "signal SIGABRT"),
        (7, "signal SIGBUS"),
        (8, "signal SIGFPE"),
        (9, "signal SIGKILL"),
        (11, "signal SIGSEGV"),
        (13, "signal SIGPIPE"),
        (15, "signal SIGTERM"),
        (25, "signal SIGXFSZ"),
        (31, "signal SIGSYS"),
        (99, "signal 99"),
    ] {
        assert_eq!(signal_name(sig), expected);
    }

    assert_eq!(
        step_outcome(ProcessEnd {
            timed_out: true,
            ..ProcessEnd::default()
        })
        .error_message
        .as_deref(),
        Some(STEP_RAN_OUT_OF_TIME_MESSAGE)
    );
    assert_eq!(
        step_outcome(ProcessEnd {
            reply_too_large: true,
            ..ProcessEnd::default()
        })
        .error_message
        .as_deref(),
        Some(STEP_REPLY_TOO_LARGE_MESSAGE)
    );
    assert_eq!(
        step_outcome(ProcessEnd {
            channel_misused: true,
            ..ProcessEnd::default()
        })
        .error_message
        .as_deref(),
        Some(STEP_HTTP_CHANNEL_MISUSED_MESSAGE)
    );
    assert!(
        step_outcome(ProcessEnd {
            result: Some(RunnerJobResult {
                success: true,
                output: "ok".to_string(),
                structured_output: None,
                exit_code: None,
                error_message: None,
            }),
            ..ProcessEnd::default()
        })
        .success
    );
    assert_eq!(
        step_outcome(ProcessEnd {
            exit: Some(std::process::ExitStatus::from_raw(
                i32::from(exit::NO_PRIVILEGE) << 8
            )),
            ..ProcessEnd::default()
        })
        .error_message
        .as_deref(),
        Some(STEP_NO_PRIVILEGE_MESSAGE)
    );
    assert_eq!(
        step_outcome(ProcessEnd {
            exit: Some(std::process::ExitStatus::from_raw(
                i32::from(exit::NO_FILTER) << 8
            )),
            ..ProcessEnd::default()
        })
        .error_message
        .as_deref(),
        Some(STEP_NO_NETWORK_FILTER_MESSAGE)
    );
    assert!(step_outcome(ProcessEnd {
        exit: Some(std::process::ExitStatus::from_raw(42 << 8)),
        ..ProcessEnd::default()
    })
    .error_message
    .is_some_and(|m| m.contains("exit code 42")));
    assert!(step_outcome(ProcessEnd {
        exit: Some(std::process::ExitStatus::from_raw(9)),
        ..ProcessEnd::default()
    })
    .error_message
    .is_some_and(|m| m.contains("signal SIGKILL")));
    assert!(step_outcome(ProcessEnd::default())
        .error_message
        .is_some_and(|m| m.contains("exit code none")));

    let cmd = StepProcessCommand {
        program: PathBuf::from("/usr/bin/runner"),
        args: vec![RUN_JAVASCRIPT_STEP_FLAG.to_string()],
        sandbox: StepSandboxPrograms {
            launcher: Some(PathBuf::from("/usr/bin/launcher")),
            no_network: Some(PathBuf::from("/usr/bin/no-net")),
            identities: 60000..=60010,
        },
    };
    let dec_none = SandboxDecision {
        user: StepUser::RunnerUser {
            reason: StepUserReason::NotInstalled,
            detail: "none".to_string(),
        },
        network: StepNetwork::Shared {
            reason: StepNetworkReason::NotInstalled,
            detail: "none".to_string(),
        },
        inherited_descriptors: Vec::new(),
    };
    assert_eq!(cmd.step_program(&dec_none).len(), 2);
    let dec_no_net = SandboxDecision {
        user: StepUser::OwnUser,
        network: StepNetwork::None,
        inherited_descriptors: Vec::new(),
    };
    assert_eq!(cmd.step_program(&dec_no_net).len(), 3);
    assert!(StepProcessCommand::of_this_binary().is_ok());
}

/// The network of a test's Runner, which answers as a call's path asks: `/hang` never; `/told`
/// once the test says; `/body/<n>` with `n` bytes; `/headers/<n>` with a header of `n` bytes and
/// no body; `/echo` with what it was sent; anything else with its own URL.
#[derive(Debug)]
struct TestNetwork {
    seen: Mutex<Vec<HttpBridgeRequest>>,
    running: Arc<AtomicUsize>,
    told: tokio::sync::Semaphore,
}

/// A request being made: over when it is dropped, answered or not.
struct Running(Arc<AtomicUsize>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl TestNetwork {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            seen: Mutex::new(Vec::new()),
            running: Arc::new(AtomicUsize::new(0)),
            told: tokio::sync::Semaphore::new(0),
        })
    }

    fn running(&self) -> usize {
        self.running.load(Ordering::SeqCst)
    }

    fn seen(&self) -> usize {
        self.seen.lock().len()
    }

    /// What the last request made was allowed to bring back, and to take.
    fn last_limits(&self) -> Option<(usize, u64)> {
        let seen = self.seen.lock();
        seen.last()
            .map(|request| (request.max_response_bytes, request.timeout_ms))
    }
}

#[async_trait]
impl HttpBridge for TestNetwork {
    async fn execute(
        &self,
        request: HttpBridgeRequest,
    ) -> Result<HttpBridgeResponse, SandboxError> {
        self.running.fetch_add(1, Ordering::SeqCst);
        let _running = Running(Arc::clone(&self.running));
        self.seen.lock().push(HttpBridgeRequest {
            body: None,
            ..request.clone()
        });
        let path = request
            .url
            .strip_prefix("https://example.test/")
            .unwrap_or_default();
        let size = |kind: &str| path.strip_prefix(kind)?.parse::<usize>().ok();
        let mut headers = vec![("content-type".to_string(), "text/plain".to_string())];
        let body = if path == "hang" {
            std::future::pending::<()>().await;
            Vec::new()
        } else if path == "told" {
            let told = self.told.acquire().await;
            told.map_err(|error| SandboxError::HttpError(error.to_string()))?
                .forget();
            Vec::new()
        } else if path == "refused" {
            return Err(SandboxError::HttpError("blocked by policy".to_string()));
        } else if path == "echo" {
            request.body.unwrap_or_default()
        } else if let Some(size) = size("headers/") {
            headers.push(("x-large".to_string(), "h".repeat(size)));
            Vec::new()
        } else if let Some(size) = size("body/") {
            vec![b'b'; size]
        } else {
            request.url.into_bytes()
        };
        let received = body.len();
        let fits = received <= request.max_response_bytes;
        Ok(HttpBridgeResponse {
            status: 200,
            status_text: "OK".to_string(),
            headers,
            body: if fits { body } else { Vec::new() },
            body_failure: (!fits).then_some(BodyFailure::TooLarge { received }),
        })
    }
}

fn request_to(path: &str) -> HttpBridgeRequest {
    HttpBridgeRequest {
        method: "GET".to_string(),
        url: format!("https://example.test/{path}"),
        headers: BTreeMap::new(),
        body: None,
        timeout_ms: 30_000,
        max_response_bytes: MAX_HTTP_RESPONSE_BYTES,
        reject_unauthorized: None,
        tls_options: AgentTlsOptions::default(),
        connect_within_ms: 30_000,
        decompress: true,
    }
}

fn step_request(script: &str) -> StepRequest {
    StepRequest {
        script: script.to_string(),
        args: json!({}),
        timeout_ms: 20_000,
        memory_limit_bytes: 128 * 1024 * 1024,
        private_network_hint: String::new(),
    }
}

/// Waits up to ten seconds for `condition`.
async fn eventually(mut condition: impl FnMut() -> bool) -> bool {
    for _ in 0..2_000 {
        if condition() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    condition()
}

/// Serves a step's process as the Runner does, on `network`, until the process is done.
fn serve(
    request: StepRequest,
    network: &Arc<TestNetwork>,
    stdin: DuplexStream,
    stdout: DuplexStream,
) -> JoinHandle<ChannelRead> {
    let bridge = Arc::clone(network) as Arc<dyn HttpBridge>;
    tokio::spawn(async move {
        let mut calls = HttpCalls::new(bridge, Instant::now() + Duration::from_secs(60));
        let read = serve_step(&request, stdin, stdout, &mut calls).await;
        calls.stop().await;
        read
    })
}

/// A step's process a test plays: it may write the Runner anything, whatever its interpreter
/// would.
struct PlayedStep {
    stdout: DuplexStream,
    stdin: ChannelReader<DuplexStream>,
    runner: JoinHandle<ChannelRead>,
}

impl PlayedStep {
    /// Started on `network`, its request read.
    async fn start(network: &Arc<TestNetwork>) -> Result<Self, Box<dyn std::error::Error>> {
        let (runner_stdin, step_stdin) = tokio::io::duplex(64 * 1024);
        let (step_stdout, runner_stdout) = tokio::io::duplex(64 * 1024);
        let runner = serve(
            step_request("return 1;"),
            network,
            runner_stdin,
            runner_stdout,
        );
        let mut stdin = ChannelReader::new(step_stdin);
        let request = stdin
            .line(MAX_SANDBOX_REQUEST_BYTES)
            .await
            .map_err(|end| format!("no request: {end:?}"))?;
        assert_eq!(
            serde_json::from_slice::<StepRequest>(&request)?.script,
            "return 1;"
        );
        Ok(Self {
            stdout: step_stdout,
            stdin,
            runner,
        })
    }

    async fn say(&mut self, message: &StepMessage) -> TestResult {
        Ok(self.stdout.write_all(&json_line(message)).await?)
    }

    async fn call(&mut self, id: u64, mut request: HttpBridgeRequest) -> TestResult {
        let body = request.body.take();
        self.say(&StepMessage::Http {
            id,
            request: Box::new(request),
            body_bytes: body.as_ref().map(Vec::len),
        })
        .await?;
        Ok(self.stdout.write_all(&body.unwrap_or_default()).await?)
    }

    /// The Runner's next answer.
    async fn answer(&mut self) -> Result<(u64, CallOutcome), Box<dyn std::error::Error>> {
        let answer = next_answer(&mut self.stdin);
        Ok(tokio::time::timeout(Duration::from_secs(10), answer)
            .await?
            .ok_or("the Runner answers no more")?)
    }

    /// What the Runner made of the step, once it has written `bytes` and nothing more.
    async fn ending_with(
        mut self,
        bytes: &[u8],
    ) -> Result<ChannelRead, Box<dyn std::error::Error>> {
        self.stdout.write_all(bytes).await?;
        drop(self.stdout);
        Ok(tokio::time::timeout(Duration::from_secs(10), self.runner).await??)
    }

    /// The step's result, and what the Runner made of it.
    async fn end(self) -> Result<ChannelRead, Box<dyn std::error::Error>> {
        let result = json_line(&StepMessage::Result {
            success: true,
            output: "done".to_string(),
            error_message: None,
        });
        self.ending_with(&result).await
    }
}

fn is_done(read: &ChannelRead) -> bool {
    read.result
        .as_ref()
        .is_some_and(|result| result.success && result.output == "done")
}

/// A step's calls are made and answered, a refused one with why (Node's "a call is reserved, made,
/// and its envelope answered to the step", "a failed request answers with its reason").
#[tokio::test]
async fn a_steps_calls_are_made_and_answered() -> TestResult {
    let network = TestNetwork::new();
    let mut step = PlayedStep::start(&network).await?;
    step.call(7, request_to("orders")).await?;
    let (id, response) = step.answer().await?;
    let response = response?;
    assert_eq!((id, response.status), (7, 200));
    assert_eq!(response.body, b"https://example.test/orders");

    // A body goes each way as it is, whatever its bytes.
    let every_byte: Vec<u8> = (0..=u8::MAX).cycle().take(100_000).collect();
    let upload = HttpBridgeRequest {
        body: Some(every_byte.clone()),
        ..request_to("echo")
    };
    step.call(8, upload).await?;
    let (id, response) = step.answer().await?;
    assert_eq!(id, 8);
    assert!(response?.body == every_byte);

    step.call(9, request_to("refused")).await?;
    let (id, response) = step.answer().await?;
    assert_eq!(id, 9);
    assert_eq!(
        response.err(),
        Some(SandboxError::HttpError("blocked by policy".to_string()))
    );
    assert!(is_done(&step.end().await?));
    Ok(())
}

/// A step has at most a hundred calls in flight, by the Runner's own count: one more is refused
/// and never made. A place is free by the time the step reads its call's answer.
#[tokio::test]
async fn a_step_has_a_hundred_calls_in_flight_at_most() -> TestResult {
    let network = TestNetwork::new();
    let mut step = PlayedStep::start(&network).await?;
    let limit = MAX_PENDING_HTTP_REQUESTS as u64;
    for id in 1..limit {
        step.call(id, request_to("hang")).await?;
    }
    step.call(limit, request_to("told")).await?;
    assert!(eventually(|| network.running() == MAX_PENDING_HTTP_REQUESTS).await);

    let refused = |outcome: CallOutcome| {
        outcome.err()
            == Some(SandboxError::HttpError(
                "Too many pending HTTP requests".to_string(),
            ))
    };
    step.call(limit + 1, request_to("orders")).await?;
    let (id, outcome) = step.answer().await?;
    assert_eq!(id, limit + 1);
    assert!(refused(outcome));
    assert_eq!(network.seen(), MAX_PENDING_HTTP_REQUESTS);

    // Fifty times over, so that a place given back a moment too late would show.
    for round in 0..50 {
        network.told.add_permits(1);
        let (id, outcome) = step.answer().await?;
        assert_eq!(id, limit + round);
        assert!(outcome.is_ok(), "round {round}: {outcome:?}");
        step.call(limit + round + 1, request_to("told")).await?;
    }
    assert!(is_done(&step.end().await?));
    assert_eq!(network.running(), 0);
    Ok(())
}

/// A call whose number is in flight is not the step's interpreter talking, so the step is
/// stopped; a number whose call was answered may be used again.
#[tokio::test]
async fn a_number_in_flight_sent_again_stops_the_step() -> TestResult {
    let network = TestNetwork::new();
    let mut step = PlayedStep::start(&network).await?;
    for _ in 0..2 {
        step.call(3, request_to("orders")).await?;
        assert!(step.answer().await?.1.is_ok());
    }
    step.call(4, request_to("hang")).await?;
    step.call(4, request_to("orders")).await?;
    let read = tokio::time::timeout(Duration::from_secs(10), step.runner).await??;
    assert!(read.misused);
    assert!(read.result.is_none());
    assert_eq!(network.running(), 0);
    assert!(
        network
            .seen
            .lock()
            .iter()
            .filter(|made| made.url.ends_with("orders"))
            .count()
            == 2
    );
    Ok(())
}

/// What a call may be, and what a step's calls may send together, by the Runner's own count. A
/// call over it is refused in the interpreter's words and never made; one no interpreter would
/// write stops the step.
#[tokio::test]
async fn a_steps_calls_are_no_larger_than_a_script_may_make_them() -> TestResult {
    let network = TestNetwork::new();
    let bridge = Arc::clone(&network) as Arc<dyn HttpBridge>;
    let mut calls = HttpCalls::new(bridge, Instant::now() + Duration::from_secs(60));
    let refused = |why: &str| CallStart::Refused(why.to_string());

    // The largest URL a script may give, and all its config may write into it, percent-encoded.
    let config = "%20".repeat(MAX_HTTP_CONFIG_BYTES - 64);
    let url = |length: usize| request_to(&format!("{}?q={config}", "u".repeat(length)));
    assert_eq!(calls.start(1, url(MAX_HTTP_URL_BYTES)), CallStart::Made);
    assert_eq!(
        calls.start(2, url(4 * MAX_HTTP_URL_BYTES)),
        refused("HTTP request URL exceeded the allowed size.")
    );

    let settings_too_large = refused("HTTP request config exceeded the allowed size.");
    let half = MAX_HTTP_CONFIG_BYTES + 1;
    let headers = HttpBridgeRequest {
        headers: BTreeMap::from([
            ("x-a".into(), "a".repeat(half)),
            ("x-b".into(), "b".repeat(half)),
        ]),
        ..request_to("orders")
    };
    assert_eq!(calls.start(3, headers), settings_too_large);
    let keys = HttpBridgeRequest {
        headers: BTreeMap::from([("x-a".into(), "a".repeat(half))]),
        tls_options: AgentTlsOptions {
            pfx: Some(vec![0; half]),
            ..AgentTlsOptions::default()
        },
        ..request_to("orders")
    };
    assert_eq!(calls.start(4, keys), settings_too_large);

    // Together: what a script's data may come to once it is sent as a form, and no more.
    let upload = || HttpBridgeRequest {
        body: Some(vec![b'z'; MAX_HTTP_REQUEST_BYTES]),
        ..request_to("orders")
    };
    assert_eq!(calls.start(5, upload()), CallStart::Made);
    assert_eq!(calls.start(6, upload()), CallStart::Made);
    assert_eq!(
        calls.start(7, upload()),
        refused("Sandbox HTTP requests exceeded the allowed cumulative request size.")
    );
    for _ in 0..3 {
        assert!(matches!(
            calls.next_end().await,
            Some(CallEnd::ToAnswer(_, Ok(_)))
        ));
    }
    assert_eq!(network.seen(), 3);

    // A larger body, or a larger line, than any script's: the Runner does not even read it.
    let mut step = PlayedStep::start(&network).await?;
    step.say(&StepMessage::Http {
        id: 1,
        request: Box::new(request_to("orders")),
        body_bytes: Some(MAX_HTTP_REQUEST_BYTES + 1),
    })
    .await?;
    let read = tokio::time::timeout(Duration::from_secs(10), step.runner).await??;
    assert!(read.misused);

    let mut step = PlayedStep::start(&network).await?;
    let line = vec![b' '; MAX_SANDBOX_HTTP_CALL_LINE_BYTES + 1];
    let _ = step.stdout.write_all(&line).await;
    let read = tokio::time::timeout(Duration::from_secs(10), step.runner).await??;
    assert!(read.misused);
    assert_eq!(network.seen(), 3);
    Ok(())
}

/// All a step's process sends for its calls, whether they are made or not, is no more than the
/// channel may hold.
#[tokio::test]
async fn a_step_that_sends_more_than_its_channel_may_hold_is_stopped() -> TestResult {
    let network = TestNetwork::new();
    let mut step = PlayedStep::start(&network).await?;
    let uploads = MAX_SANDBOX_HTTP_CHANNEL_BYTES / MAX_HTTP_REQUEST_BYTES;
    for id in 0..uploads as u64 {
        let upload = HttpBridgeRequest {
            body: Some(vec![b'z'; MAX_HTTP_REQUEST_BYTES]),
            ..request_to("orders")
        };
        step.call(id, upload).await?;
        let (answered, _) = step.answer().await?;
        assert_eq!(answered, id);
    }
    step.say(&StepMessage::Http {
        id: 100,
        request: Box::new(request_to("orders")),
        body_bytes: Some(MAX_HTTP_REQUEST_BYTES),
    })
    .await?;
    let read = tokio::time::timeout(Duration::from_secs(10), step.runner).await??;
    assert!(read.misused);
    Ok(())
}

/// A call is allowed to bring back, and to take, no more than its step has left, whatever it
/// asks for; and a step's responses together no more than one run's may, those in flight at once
/// included. A response over it keeps its status and headers, and a call that brings nothing back
/// is still made.
#[tokio::test]
async fn a_steps_responses_bring_back_no_more_than_a_runs_may() -> TestResult {
    const HALF_AND_MORE: usize = 6 * 1024 * 1024;
    let network = TestNetwork::new();
    let mut step = PlayedStep::start(&network).await?;
    let greedy = |path: &str| HttpBridgeRequest {
        max_response_bytes: usize::MAX,
        timeout_ms: u64::MAX,
        ..request_to(path)
    };
    step.call(1, greedy(&format!("body/{HALF_AND_MORE}")))
        .await?;
    let (_, response) = step.answer().await?;
    assert_eq!(response?.body.len(), HALF_AND_MORE);
    let (bytes, timeout_ms) = network.last_limits().ok_or("no request")?;
    assert_eq!(bytes, MAX_HTTP_RESPONSE_BYTES);
    assert!(timeout_ms <= 60_000, "{timeout_ms}");

    // Two at once, each within what was left when it began.
    let rest = MAX_HTTP_RESPONSE_BYTES - HALF_AND_MORE;
    step.call(2, greedy("told")).await?;
    step.call(3, greedy(&format!("body/{rest}"))).await?;
    let (id, response) = step.answer().await?;
    assert_eq!((id, response?.body.len()), (3, rest));
    assert_eq!(network.last_limits().map(|(bytes, _)| bytes), Some(rest));
    network.told.add_permits(1);
    assert!(step.answer().await?.1.is_ok());

    // Nothing is left: a body is refused, with what came before it, and no body is no trouble.
    step.call(4, greedy("body/1")).await?;
    let (_, response) = step.answer().await?;
    let response = response?;
    assert_eq!(response.status, 200);
    assert!(response
        .headers
        .iter()
        .any(|(name, _)| name == "content-type"));
    assert!(response.body.is_empty());
    assert_eq!(
        response.body_failure,
        Some(BodyFailure::TooLarge { received: 1 })
    );
    step.call(5, greedy("body/0")).await?;
    let (_, response) = step.answer().await?;
    assert_eq!(response?.body_failure, None);
    assert!(is_done(&step.end().await?));

    // Two that end after each other but began together: the second no longer fits.
    let mut step = PlayedStep::start(&network).await?;
    for id in 1..=2 {
        step.call(id, greedy(&format!("body/{HALF_AND_MORE}")))
            .await?;
    }
    let mut bodies = Vec::new();
    for _ in 0..2 {
        let response = step.answer().await?.1?;
        assert_eq!(response.status, 200);
        bodies.push((response.body.len(), response.body_failure));
    }
    assert_eq!(
        bodies,
        [
            (HALF_AND_MORE, None),
            (
                0,
                Some(BodyFailure::TooLarge {
                    received: HALF_AND_MORE
                })
            )
        ]
    );
    Ok(())
}

/// The answers of a step's calls are counted together while they are read: a hundred of ten
/// megabytes, asked for at once, bring ten megabytes and not a thousand, whether they come as they
/// are or packed (#17282).
#[tokio::test]
async fn a_steps_answers_are_counted_together_while_they_are_read() -> TestResult {
    const MIB: usize = 1024 * 1024;
    let zeros = vec![0; MAX_HTTP_RESPONSE_BYTES];
    let mut packed = GzEncoder::new(Vec::new(), Compression::best());
    packed.write_all(&zeros)?;
    for (header, body) in [
        ("", zeros),
        ("content-encoding: gzip\r\n", packed.finish()?),
    ] {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let url = format!("http://{}/", listener.local_addr()?);
        let length = body.len();
        let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {length}\r\n{header}\r\n");
        let answer = Arc::new([head.into_bytes(), body].concat());
        let server = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let answer = Arc::clone(&answer);
                tokio::spawn(async move {
                    let mut request = [0; 4096];
                    let _ = socket.read(&mut request).await;
                    let _ = socket.write_all(&answer).await;
                });
            }
        });

        let policy = SsrfPolicy {
            allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
            ..SsrfPolicy::default()
        };
        let bridge = Arc::new(PinnedHttpBridge::new(policy));
        let mut calls = HttpCalls::new(bridge, Instant::now() + Duration::from_secs(60));
        for id in 0..MAX_PENDING_HTTP_REQUESTS as u64 {
            let request = HttpBridgeRequest {
                url: url.clone(),
                ..request_to("")
            };
            assert_eq!(calls.start(id, request), CallStart::Made);
        }
        let mut read = 0;
        while let Some(end) = calls.next_end().await {
            let CallEnd::ToAnswer(_, Ok(response)) = end else {
                return Err(format!("not answered: {end:?}").into());
            };
            let failed_after = response.body_failure.as_ref().map(BodyFailure::received);
            read += failed_after.unwrap_or(response.body.len());
        }
        server.abort();
        assert!(
            read.abs_diff(MAX_HTTP_RESPONSE_BYTES) < MIB,
            "{header}: {read} bytes were read"
        );
    }
    Ok(())
}

/// A call the script gave up is stopped, is never answered, and frees its place; its number may
/// then be another call's, which gets its own answer.
#[tokio::test]
async fn a_call_the_script_gave_up_is_stopped_and_frees_its_place() -> TestResult {
    let network = TestNetwork::new();
    let mut step = PlayedStep::start(&network).await?;
    let limit = MAX_PENDING_HTTP_REQUESTS as u64;
    for id in 1..=limit {
        step.call(id, request_to("hang")).await?;
    }
    assert!(eventually(|| network.running() == MAX_PENDING_HTTP_REQUESTS).await);
    step.say(&StepMessage::GiveUp { id: 5 }).await?;
    step.call(5, request_to("orders")).await?;
    let (id, response) = step.answer().await?;
    assert_eq!(id, 5);
    assert_eq!(response?.body, b"https://example.test/orders");
    assert!(eventually(|| network.running() == MAX_PENDING_HTTP_REQUESTS - 1).await);

    // Given up a moment after it was answered: there is nothing to stop.
    step.say(&StepMessage::GiveUp { id: 5 }).await?;

    // However fast calls are made and given up, no more are being made than may be in flight.
    for id in 1_000..3_000 {
        step.call(id, request_to("hang")).await?;
        step.say(&StepMessage::GiveUp { id }).await?;
        assert!(network.running() <= 2 * MAX_PENDING_HTTP_REQUESTS);
    }
    step.call(6_000, request_to("orders")).await?;
    let (id, response) = step.answer().await?;
    assert_eq!((id, response?.status), (6_000, 200));
    assert!(is_done(&step.end().await?));
    assert_eq!(network.running(), 0);
    Ok(())
}

/// A call takes no longer than it says, and says so.
#[tokio::test]
async fn a_call_that_takes_longer_than_it_may_is_stopped() -> TestResult {
    let network = TestNetwork::new();
    let mut step = PlayedStep::start(&network).await?;
    let impatient = HttpBridgeRequest {
        timeout_ms: 20,
        ..request_to("hang")
    };
    step.call(1, impatient).await?;
    let (_, outcome) = step.answer().await?;
    assert_eq!(
        outcome.err(),
        Some(SandboxError::HttpError(
            "timeout of 20ms exceeded".to_string()
        ))
    );
    assert_eq!(network.running(), 0);
    Ok(())
}

/// A process that does not read its answers is sent no more of them, and has no more calls made,
/// until it reads: what waits for it does not grow with what it asks for.
#[tokio::test]
async fn a_step_that_does_not_read_its_answers_gets_no_more() -> TestResult {
    const CALLS: u64 = 600;
    const ANSWER_BYTES: usize = 64 * 1024;
    let network = TestNetwork::new();
    let step = PlayedStep::start(&network).await?;
    let PlayedStep {
        stdout,
        mut stdin,
        runner,
    } = step;
    let calling = tokio::spawn(async move {
        let mut stdout = stdout;
        for id in 0..CALLS {
            let line = json_line(&StepMessage::Http {
                id,
                request: Box::new(request_to(&format!("headers/{ANSWER_BYTES}"))),
                body_bytes: None,
            });
            stdout.write_all(&line).await?;
        }
        Ok::<_, std::io::Error>(stdout)
    });
    assert!(eventually(|| network.seen() >= 16).await);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let made = network.seen();
    assert!(
        made < 200,
        "{made} calls were made for a step that reads nothing"
    );
    assert!(!calling.is_finished());

    // It reads: every call is answered, those over what it may have in flight with a refusal.
    let mut answered = std::collections::BTreeSet::new();
    for _ in 0..CALLS {
        let answer = tokio::time::timeout(Duration::from_secs(10), next_answer(&mut stdin)).await?;
        let (id, outcome) = answer.ok_or("the Runner answers no more")?;
        if let Err(refusal) = outcome {
            assert_eq!(refusal.to_string(), "Too many pending HTTP requests");
        }
        answered.insert(id);
    }
    assert_eq!(answered.len() as u64, CALLS);
    drop(calling.await??);
    assert!(
        !tokio::time::timeout(Duration::from_secs(10), runner)
            .await??
            .misused
    );
    Ok(())
}

/// The step's result is no larger than a step may report, whatever its process sent; and
/// anything but the channel's messages stops the step.
#[tokio::test]
async fn a_steps_result_is_cut_and_anything_else_stops_it() -> TestResult {
    let network = TestNetwork::new();
    let result = |output: String, error_message: Option<String>| {
        json_line(&StepMessage::Result {
            success: false,
            output,
            error_message,
        })
    };
    let reported = |read: ChannelRead| read.result.ok_or("no result");

    // What the step's own process cut is reported as it is.
    let cut = truncate_bytes(
        &"é".repeat(MAX_BASH_OUTPUT_BYTES),
        MAX_BASH_OUTPUT_BYTES - 1,
    );
    let step = PlayedStep::start(&network).await?;
    let read = step
        .ending_with(&result(cut.clone(), Some("no such order".into())))
        .await?;
    let honest = reported(read)?;
    assert_eq!(honest.output, cut);
    assert_eq!(honest.error_message.as_deref(), Some("no such order"));

    let step = PlayedStep::start(&network).await?;
    let error = "e".repeat(3 * MAX_ERROR_MESSAGE_CHARS);
    let read = step
        .ending_with(&result("o".repeat(400_000), Some(error)))
        .await?;
    let greedy = reported(read)?;
    assert!(greedy.output.len() < MAX_BASH_OUTPUT_BYTES + 100);
    assert!(greedy.output.ends_with("... [output truncated]"));
    assert_eq!(
        greedy.error_message,
        Some("e".repeat(MAX_ERROR_MESSAGE_CHARS) + TRUNCATED_OUTPUT_MARKER)
    );

    let step = PlayedStep::start(&network).await?;
    let read = step
        .ending_with(&result("o".repeat(MAX_SANDBOX_REPLY_BYTES), None))
        .await?;
    assert!(read.reply_too_large);
    assert!(read.result.is_none());

    for nonsense in ["not-json\n", "{\"not\":\"a call\"}\n", "no-newline", "\n"] {
        let step = PlayedStep::start(&network).await?;
        let read = step.ending_with(nonsense.as_bytes()).await?;
        assert!(read.misused, "{nonsense:?}");
        assert!(read.result.is_none(), "{nonsense:?}");
    }

    // A process that ends says nothing more: it neither misused its channel nor has a result.
    let step = PlayedStep::start(&network).await?;
    let read = step.ending_with(b"").await?;
    assert!(!read.misused && !read.reply_too_large && read.result.is_none());
    Ok(())
}

#[tokio::test]
async fn read_bounded_keeps_the_start_of_what_it_reads() {
    let kept = read_bounded(std::io::Cursor::new(b"abcdefghij".to_vec()), 4).await;
    assert_eq!(kept, "abcd");
}

/// Runs `script` as a step's process does, with the Runner's side serving it on `network`.
async fn run_script(
    script: &str,
    network: &Arc<TestNetwork>,
) -> Result<RunnerJobResult, Box<dyn std::error::Error>> {
    let (runner_stdin, step_stdin) = tokio::io::duplex(64 * 1024);
    let (step_stdout, runner_stdout) = tokio::io::duplex(64 * 1024);
    let process = tokio::spawn(run_step_process_io(step_stdin, step_stdout));
    let runner = serve(step_request(script), network, runner_stdin, runner_stdout);
    let read = tokio::time::timeout(Duration::from_secs(60), runner).await??;
    assert_eq!(process.await?, 0);
    assert!(!read.misused && !read.reply_too_large, "{read:?}");
    Ok(read.result.ok_or("no result")?)
}

/// A step's own process and the Runner, talking to each other: the script's calls and their
/// answers, and what a refused one tells it.
#[tokio::test]
async fn a_script_gets_the_answers_to_its_calls() -> TestResult {
    let network = TestNetwork::new();
    let result = run_script(
        r#"
            const res = await axios.get("https://example.test/ping");
            console.log("got:" + res.status);
            try {
                await axios.get("https://example.test/refused");
            } catch (error) {
                console.log("refused:" + error.message);
            }
            return res.data;
        "#,
        &network,
    )
    .await?;
    assert!(result.success, "{result:?}");
    assert_eq!(
        result.output,
        "got:200\nrefused:blocked by policy\nReturn: https://example.test/ping"
    );
    Ok(())
}

/// A script may send, and be sent, as much as a run may: a body near the limit crosses the
/// channel both ways. Written as JSON, one over about 6 MB was more than a line may hold, and its
/// step was stopped as one that misuses its channel.
#[tokio::test]
async fn a_scripts_large_bodies_cross_the_channel() -> TestResult {
    let network = TestNetwork::new();
    let result = run_script(
        r#"
            const sent = "z".repeat(9 * 1024 * 1024);
            await axios.post("https://example.test/told", sent);
            const got = await axios.get("https://example.test/body/7340032");
            return got.data.length;
        "#,
        &{
            network.told.add_permits(1);
            Arc::clone(&network)
        },
    )
    .await?;
    assert_eq!(result.error_message, None);
    assert_eq!(result.output, "Return: 7340032");
    Ok(())
}

/// A script that waits for a server to come up, each try with a timeout of its own, may try more
/// often than it may have calls in flight: a try it gave up takes no place.
#[tokio::test]
async fn a_script_may_try_again_more_often_than_it_may_have_calls_in_flight() -> TestResult {
    let network = TestNetwork::new();
    let result = run_script(
        r#"
            const tries = {};
            for (let i = 0; i < 130; i++) {
                try {
                    await axios.get("https://example.test/hang", { timeout: 2 });
                } catch (error) {
                    tries[error.message] = (tries[error.message] || 0) + 1;
                }
            }
            const res = await axios.get("https://example.test/up");
            return JSON.stringify(tries) + res.data;
        "#,
        &network,
    )
    .await?;
    assert_eq!(result.error_message, None);
    assert_eq!(
        result.output,
        r#"Return: {"timeout of 2ms exceeded":130}https://example.test/up"#
    );
    assert_eq!(network.running(), 0);
    // Its server's addresses have to share the try's own time.
    let first = network.seen.lock().first().cloned();
    assert_eq!(first.map(|request| request.connect_within_ms), Some(2));
    Ok(())
}

/// Once the Runner answers no more, a script's calls fail at once, and say why.
#[tokio::test]
async fn a_scripts_calls_fail_once_the_runner_closes_the_channel() -> TestResult {
    let (mut runner_stdin, step_stdin) = tokio::io::duplex(64 * 1024);
    let (step_stdout, runner_stdout) = tokio::io::duplex(64 * 1024);
    let process = tokio::spawn(run_step_process_io(step_stdin, step_stdout));
    let request = step_request(
        r#"
            const messages = [];
            for (const path of ["first", "second"]) {
                try {
                    await axios.get("https://example.test/" + path);
                } catch (error) {
                    messages.push(error.message);
                }
            }
            return messages.join("|");
        "#,
    );
    runner_stdin.write_all(&json_line(&request)).await?;
    let mut lines = BufReader::new(runner_stdout).lines();
    let call = lines.next_line().await?.ok_or("no call")?;
    assert!(matches!(
        serde_json::from_str(&call)?,
        StepMessage::Http { .. }
    ));
    drop(runner_stdin);
    let result = lines.next_line().await?.ok_or("no result")?;
    let StepMessage::Result { output, .. } = serde_json::from_str(&result)? else {
        return Err(format!("not a result: {result}").into());
    };
    let closed = "The Runner closed the step's HTTP channel.";
    assert_eq!(output, format!("Return: {closed}|{closed}"));
    assert_eq!(process.await?, 0);

    // The step's process opens no socket of its own, for these or any other call.
    let (to_runner, _messages) = mpsc::unbounded_channel();
    let bridge = ChannelHttpBridge {
        next_id: AtomicU64::new(0),
        to_runner,
        waiting: Arc::new(WaitingCalls::new(None)),
    };
    assert!(!bridge.opens_sockets());
    Ok(())
}

/// The names of a step's calls are looked up a few at a time, and a lookup nothing can stop
/// keeps its place until it is over: a step that makes and gives up calls to names nobody
/// answers for holds no more of the Runner's threads.
#[tokio::test]
async fn a_steps_lookups_take_few_threads_even_when_its_calls_are_given_up() -> TestResult {
    static RUNNING: AtomicUsize = AtomicUsize::new(0);
    static MOST: AtomicUsize = AtomicUsize::new(0);
    static ANSWERED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    fn slow(_host: &str, _port: u16) -> std::io::Result<Vec<IpAddr>> {
        let running = RUNNING.fetch_add(1, Ordering::SeqCst) + 1;
        MOST.fetch_max(running, Ordering::SeqCst);
        while !ANSWERED.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        RUNNING.fetch_sub(1, Ordering::SeqCst);
        Ok(vec![IpAddr::from([192, 0, 2, 1])])
    }

    let dns = Arc::new(StepDnsLookup::resolving_with(slow));
    for attempt in 0..100 {
        let name = format!("{attempt}.example.test");
        let given_up = tokio::time::timeout(Duration::from_millis(1), dns.lookup(&name, 443)).await;
        assert!(given_up.is_err());
    }
    let most = MOST.load(Ordering::SeqCst);
    assert!((1..=16).contains(&most), "{most} lookups at once");
    ANSWERED.store(true, Ordering::SeqCst);
    let found = dns.lookup("orders.example.test", 443).await?;
    assert_eq!(found, [IpAddr::from([192, 0, 2, 1])]);
    Ok(())
}

/// What a shell standing in for a step's process prints to make a call.
fn printed_call(id: u64, path: &str) -> String {
    let line = json_line(&StepMessage::Http {
        id,
        request: Box::new(request_to(path)),
        body_bytes: None,
    });
    format!("printf '%s' '{}'", String::from_utf8_lossy(&line))
}

fn shell(script: String) -> Launch {
    Launch {
        program: OsString::from("/bin/sh"),
        args: vec![OsString::from("-c"), OsString::from(script)],
        identity: None,
    }
}

/// No call outlives its step, however the step ends: with its result, at its deadline, by a
/// misuse, or because nobody waits for it any more. When the step is over its calls are too.
#[tokio::test]
async fn no_call_outlives_its_step() -> TestResult {
    let result =
        r#"printf '{"kind":"result","success":true,"output":"done","errorMessage":null}\n'"#;
    let hang = printed_call(1, "hang");
    let run = |script: String, network: &Arc<TestNetwork>, deadline: Duration| {
        let bridge = Arc::clone(network) as Arc<dyn HttpBridge>;
        async move {
            let environment = BTreeMap::new();
            run_process(
                shell(script),
                step_request("return 1;"),
                bridge,
                &environment,
                deadline,
            )
            .await
        }
    };
    let long = Duration::from_secs(30);

    let network = TestNetwork::new();
    let end = run(
        format!("read _r; {hang}; sleep 0.3; {result}"),
        &network,
        long,
    )
    .await;
    assert!(end.result.is_some_and(|result| result.output == "done"));
    assert_eq!((network.seen(), network.running()), (1, 0));

    let network = TestNetwork::new();
    let deadline = Duration::from_millis(400);
    let end = run(format!("read _r; {hang}; sleep 30"), &network, deadline).await;
    assert!(end.timed_out);
    assert_eq!((network.seen(), network.running()), (1, 0));

    let network = TestNetwork::new();
    let script = format!("read _r; {hang}; sleep 0.3; {hang}; sleep 30");
    let end = run(script, &network, long).await;
    assert!(end.channel_misused);
    assert_eq!((network.seen(), network.running()), (1, 0));

    // Its future is dropped: its calls end, and so does every process it started.
    let folder = TempDir::new()?;
    let pid_file = folder.path().join("pid");
    let network = TestNetwork::new();
    let script = format!(
        "read _r; {hang}; sleep 300 & echo $! > '{}'; wait",
        pid_file.display()
    );
    let abandoned = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::select! {
            _ = run(script, &network, long) => false,
            started = eventually(|| {
                network.running() == 1
                    && std::fs::read_to_string(&pid_file).is_ok_and(|pid| pid.ends_with('\n'))
            }) => started,
        }
    })
    .await?;
    assert!(abandoned);
    assert!(eventually(|| network.running() == 0).await);
    let pid = std::fs::read_to_string(&pid_file)?.trim().to_string();
    let is_gone = || {
        ou_js_step_sandbox::identity::ProcessStatus::of(&pid)
            .is_none_or(|status| matches!(status.state, Some('Z' | 'X')))
    };
    assert!(eventually(is_gone).await, "process {pid} still runs");
    Ok(())
}

#[tokio::test]
async fn run_process_and_evaluator_cover_spawn_ok_timeout_stderr_and_release_identity() -> TestResult
{
    let base_env = BTreeMap::new();
    let bridge: Arc<dyn HttpBridge> = Arc::new(ScriptedBridge { fail: false });
    let sample_req = StepRequest {
        script: "return 1;".to_string(),
        args: json!({}),
        timeout_ms: 2_000,
        memory_limit_bytes: 16 * 1024 * 1024,
        private_network_hint: String::new(),
    };

    // 1. Non-existent binary -> spawn error
    let missing = run_process(
        Launch {
            program: OsString::from("/nonexistent-ou-step-bin-xyz"),
            args: Vec::new(),
            identity: None,
        },
        sample_req.clone(),
        Arc::clone(&bridge),
        &base_env,
        Duration::from_secs(2),
    )
    .await;
    assert!(missing.log.contains("Could not start"));

    // 2. Shell script reading request, writing stderr + Result JSON
    let ok_end = run_process(
        Launch {
            program: OsString::from("/bin/sh"),
            args: vec![
                OsString::from("-c"),
                OsString::from(
                    r#"read _req; echo "step-stderr" >&2; printf '{"kind":"result","success":true,"output":"shell-ok","errorMessage":null}\n'"#,
                ),
            ],
            identity: None,
        },
        sample_req.clone(),
        Arc::clone(&bridge),
        &base_env,
        Duration::from_secs(5),
    )
    .await;
    assert!(ok_end
        .result
        .is_some_and(|r| r.success && r.output == "shell-ok"));
    assert!(ok_end.log.contains("step-stderr"));

    // 3. Process exiting without result (code 7)
    let early_end = run_process(
        Launch {
            program: OsString::from("/bin/sh"),
            args: vec![OsString::from("-c"), OsString::from("exit 7")],
            identity: None,
        },
        sample_req.clone(),
        Arc::clone(&bridge),
        &base_env,
        Duration::from_secs(5),
    )
    .await;
    assert!(early_end.result.is_none());
    assert_eq!(early_end.exit.and_then(|s| s.code()), Some(7));

    // 4. Process exceeding deadline -> timed_out + process group killed
    let slow_end = run_process(
        Launch {
            program: OsString::from("/bin/sh"),
            args: vec![OsString::from("-c"), OsString::from("sleep 10")],
            identity: None,
        },
        sample_req.clone(),
        Arc::clone(&bridge),
        &base_env,
        Duration::from_millis(60),
    )
    .await;
    assert!(slow_end.timed_out);

    // 5. ProcessJsStepEvaluator builders, decision(), sandbox_report(), and release_identity
    let eval = ProcessJsStepEvaluator::trusting_this_process(StepProcessCommand {
        program: PathBuf::from("/bin/sh"),
        args: vec![
            "-c".to_string(),
            r#"read _req; printf '{"kind":"result","success":true,"output":"eval-ok","errorMessage":null}\n'"#.to_string(),
        ],
        sandbox: StepSandboxPrograms {
            launcher: None,
            no_network: None,
            identities: 65000..=65001,
        },
    })
    .with_deadline_grace(Duration::from_millis(500));
    let report = eval.sandbox_report().await;
    assert!(report.is_some());
    let _ = eval
        .evaluate("return 1;", &json!({}), true, Duration::from_secs(2))
        .await;
    let _ = eval
        .evaluate_from_environment("return 1;", &json!({}), Duration::from_secs(2), &base_env)
        .await;

    // 6. IdentityLease drop + release_identity (missing launcher, failing launcher, ok launcher)
    let sandbox = Arc::new(StepSandbox {
        decision: OnceCell::new(),
        identities: SandboxIdentityPool::new(65432..=65436),
    });
    let id1 = sandbox.identities.acquire()?;
    release_identity(id1, Arc::clone(&sandbox), Some(PathBuf::from("/bin/true"))).await;
    let id2 = sandbox.identities.acquire()?;
    release_identity(id2, Arc::clone(&sandbox), Some(PathBuf::from("/bin/false"))).await;
    let id3 = sandbox.identities.acquire()?;
    release_identity(
        id3,
        Arc::clone(&sandbox),
        Some(PathBuf::from("/nonexistent-launcher-xyz")),
    )
    .await;
    let id4 = sandbox.identities.acquire()?;
    let lease = IdentityLease {
        identity: id4,
        sandbox: Arc::clone(&sandbox),
        launcher: Some(PathBuf::from("/bin/true")),
        released: false,
    };
    drop(lease);
    tokio::time::sleep(Duration::from_millis(25)).await;

    // 7. ProcessJsStepEvaluator with mock executable launcher (check/run/reap) + call_check/decide
    let tmp = TempDir::new()?;
    let launcher_path = tmp.path().join("mock-launcher.sh");
    std::fs::write(
        &launcher_path,
        "#!/bin/sh\nif [ \"$1\" = \"check\" ] || [ \"$1\" = \"reap\" ]; then exit 0; fi\nread _req\necho 'launcher-log' >&2\nprintf '{\"kind\":\"result\",\"success\":true,\"output\":\"launched-ok\",\"errorMessage\":null}\\n'\n",
    )?;
    std::fs::set_permissions(&launcher_path, std::fs::Permissions::from_mode(0o755))?;
    let non_exec = tmp.path().join("not-exec.sh");
    std::fs::write(&non_exec, "#!/bin/sh\nexit 0\n")?;
    std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644))?;
    let fail_check = tmp.path().join("fail-check.sh");
    std::fs::write(&fail_check, "#!/bin/sh\nexit 9\n")?;
    std::fs::set_permissions(&fail_check, std::fs::Permissions::from_mode(0o755))?;

    assert_eq!(call_check(&launcher_path).await, CheckAnswer::Exited(0));
    assert_eq!(call_check(&non_exec).await, CheckAnswer::NotRunnable);
    assert_eq!(call_check(&fail_check).await, CheckAnswer::Exited(9));
    assert_eq!(
        call_check(&tmp.path().join("missing-bin")).await,
        CheckAnswer::NotFound
    );
    let dec = decide(&StepSandboxPrograms {
        launcher: Some(launcher_path.clone()),
        no_network: Some(fail_check.clone()),
        identities: 65100..=65101,
    })
    .await;
    assert!(dec.own_user());

    let eval_launched = ProcessJsStepEvaluator::trusting_this_process(StepProcessCommand {
        program: PathBuf::from("/bin/true"),
        args: Vec::new(),
        sandbox: StepSandboxPrograms {
            launcher: Some(launcher_path.clone()),
            no_network: None,
            identities: 65100..=65100,
        },
    });
    let launched_res = eval_launched
        .evaluate("return 1;", &json!({}), false, Duration::from_secs(3))
        .await;
    assert!(launched_res.success, "launched_res={launched_res:?}");
    assert_eq!(launched_res.output, "launched-ok");

    // 8. run_step_process_io error paths: missing newline, invalid JSON, HTTP bridge error answer
    let (in_r1, mut in_w1) = tokio::io::duplex(128);
    let (out_r1, out_w1) = tokio::io::duplex(128);
    drop(in_w1.shutdown().await);
    assert_eq!(run_step_process_io(in_r1, out_w1).await, 2);
    drop(out_r1);

    let (in_r2, mut in_w2) = tokio::io::duplex(128);
    let (out_r2, out_w2) = tokio::io::duplex(128);
    in_w2.write_all(b"not-valid-json\n").await?;
    drop(in_w2);
    assert_eq!(run_step_process_io(in_r2, out_w2).await, 2);
    drop(out_r2);

    // HTTP bridge error answer path in run_step_process_io
    let (in_r3, mut in_w3) = tokio::io::duplex(64 * 1024);
    let (out_r3, out_w3) = tokio::io::duplex(64 * 1024);
    let err_req = StepRequest {
        script: r#"try { await axios.get("https://example.com"); return "unexpected"; } catch (e) { return "caught:" + e.message; }"#.to_string(),
        args: json!({}),
        timeout_ms: 5_000,
        memory_limit_bytes: 16 * 1024 * 1024,
        private_network_hint: String::new(),
    };
    let mut err_req_bytes = serde_json::to_vec(&err_req)?;
    err_req_bytes.push(b'\n');
    in_w3.write_all(&err_req_bytes).await?;
    let worker3 = tokio::spawn(run_step_process_io(in_r3, out_w3));
    let mut reader3 = BufReader::new(out_r3);
    let mut line3 = String::new();
    reader3.read_line(&mut line3).await?;
    let msg3: StepMessage = serde_json::from_str(&line3)?;
    if let StepMessage::Http { id, .. } = msg3 {
        let [answer, _] = HttpAnswer::written(id, Err("egress blocked".to_string()));
        in_w3.write_all(&answer).await?;
    }
    let mut res_line3 = String::new();
    reader3.read_line(&mut res_line3).await?;
    let final3: StepMessage = serde_json::from_str(&res_line3)?;
    assert!(matches!(final3, StepMessage::Result { success: true, .. }));
    assert_eq!(worker3.await?, 0);

    Ok(())
}
